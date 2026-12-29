// Copyright 2026 Tree xie.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Response parsers for RediSearch (`FT.INFO`, `FT.SEARCH`, `FT.AGGREGATE`,
//! `FT.PROFILE`, `FT.SPELLCHECK`) across RESP2 and RESP3 shapes.

use crate::reply;
use redis::Value;
use std::cmp::Ordering;

use super::types::{AggregateResult, FieldSchema, IndexInfo, SearchHit, SearchResult, SpellingSuggestion};

/// FT.INFO's `*_mb` sizes are mebibytes (`bytes / 1024²`), as a decimal
/// string on RESP2 and a double on RESP3.
fn mib_to_bytes(v: &Value) -> Option<u64> {
    reply::float(v)
        .filter(|mib| mib.is_finite() && *mib >= 0.)
        .map(|mib| (mib * 1_048_576.).round() as u64)
}

/// RESP2 answers `[["TERM", term, [[score, suggestion], …]], …]`; RESP3
/// `{"results": {term: [{suggestion: score}, …]}}`. Terms the server
/// has nothing for are dropped.
pub(super) fn parse_spellcheck(v: &Value) -> Vec<SpellingSuggestion> {
    let mut out = Vec::new();
    match v {
        Value::Array(items) => {
            for item in items {
                let Value::Array(parts) = item else { continue };
                let [tag, term, suggestions] = parts.as_slice() else {
                    continue;
                };
                if !reply::text(tag).is_some_and(|tag| tag.eq_ignore_ascii_case("TERM")) {
                    continue;
                }
                let Some(term) = reply::text(term) else {
                    continue;
                };
                out.push(SpellingSuggestion {
                    term,
                    suggestions: parse_suggestions(suggestions),
                });
            }
        }
        Value::Map(entries) => {
            for (key, val) in entries {
                if !reply::text(key).is_some_and(|key| key.eq_ignore_ascii_case("results")) {
                    continue;
                }
                if let Value::Map(terms) = val {
                    for (term, suggestions) in terms {
                        let Some(term) = reply::text(term) else {
                            continue;
                        };
                        out.push(SpellingSuggestion {
                            term,
                            suggestions: parse_suggestions(suggestions),
                        });
                    }
                }
            }
        }
        _ => {}
    }
    out.retain(|entry| !entry.suggestions.is_empty());
    for entry in &mut out {
        entry
            .suggestions
            .sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
    }
    out
}

fn parse_suggestions(v: &Value) -> Vec<(String, f64)> {
    let Value::Array(items) = v else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| match item {
            // RESP2: `[score, suggestion]`.
            Value::Array(pair) => match pair.as_slice() {
                [score, suggestion] => Some((reply::text(suggestion)?, reply::float(score).unwrap_or(0.))),
                _ => None,
            },
            // RESP3: `{suggestion: score}`.
            Value::Map(entry) => entry
                .first()
                .and_then(|(suggestion, score)| Some((reply::text(suggestion)?, reply::float(score).unwrap_or(0.)))),
            _ => None,
        })
        .collect()
}

/// Bare flags an attribute array may carry that [`parse_field_definition`]
/// does not track — a slot each, never a key and its value.
const BARE_FLAGS: [&str; 6] = [
    "casesensitive",
    "withsuffixtrie",
    "unf",
    "indexempty",
    "indexmissing",
    "nocase",
];

/// The tokens [`parse_field_definition`] reads, key or flag.
const KNOWN_TOKENS: [&str; 8] = [
    "identifier",
    "attribute",
    "type",
    "weight",
    "separator",
    "sortable",
    "noindex",
    "nostem",
];

fn parse_field_definition(v: &Value) -> Option<FieldSchema> {
    // Attribute arrays mix `key value` pairs with bare flag tokens
    // (`SORTABLE`, `NOINDEX`, `NOSTEM`), so a plain pair iterator can't
    // describe them — walk linearly instead, peeking ahead for values.
    //
    // RESP3 may deliver this as a Map; in that case there are no bare
    // flags and pair extraction is sufficient.
    if let Value::Map(_) = v {
        return parse_field_definition_from_pairs(reply::pairs(v)?);
    }
    let items = match v {
        Value::Array(items) => items,
        _ => return None,
    };
    let mut field = FieldSchema::default();
    let mut legacy_name_candidate: Option<String> = None;
    let mut i = 0;
    while i < items.len() {
        let token = match reply::text(&items[i]) {
            Some(s) => s,
            None => {
                i += 1;
                continue;
            }
        };
        let lower = token.to_ascii_lowercase();
        match lower.as_str() {
            // Bare flags (no value follows).
            "sortable" => {
                field.sortable = true;
                i += 1;
            }
            "noindex" => {
                field.no_index = true;
                i += 1;
            }
            "nostem" => {
                field.no_stem = true;
                i += 1;
            }
            // Keyed values.
            "identifier" => {
                if field.name.is_empty()
                    && let Some(next) = items.get(i + 1)
                    && let Some(s) = reply::text(next)
                {
                    field.name = s;
                }
                i += 2;
            }
            "attribute" => {
                if let Some(next) = items.get(i + 1)
                    && let Some(s) = reply::text(next)
                {
                    field.name = s;
                }
                i += 2;
            }
            "type" => {
                if let Some(next) = items.get(i + 1)
                    && let Some(s) = reply::text(next)
                {
                    field.kind_str = s;
                }
                i += 2;
            }
            "weight" => {
                if let Some(next) = items.get(i + 1) {
                    field.weight = reply::text(next).and_then(|s| s.parse().ok());
                }
                i += 2;
            }
            "separator" => {
                if let Some(next) = items.get(i + 1) {
                    field.separator = reply::text(next);
                }
                i += 2;
            }
            _ => {
                // Legacy (RediSearch 1.x: `[name, type, TEXT, ...]`):
                // first bare token is the field name. Consume one slot
                // so the loop picks up the real `type` key next.
                if i == 0 && legacy_name_candidate.is_none() {
                    legacy_name_candidate = Some(token);
                    i += 1;
                } else if BARE_FLAGS.contains(&lower.as_str())
                    || items
                        .get(i + 1)
                        .and_then(reply::text)
                        .is_none_or(|next| KNOWN_TOKENS.contains(&next.to_ascii_lowercase().as_str()))
                {
                    // A flag this parser does not track (`CASESENSITIVE`,
                    // `WITHSUFFIXTRIE`, …), or one followed by a token it
                    // knows: one slot. Skipping two here swallowed the next
                    // key, so a `SORTABLE` after `CASESENSITIVE` was lost.
                    i += 1;
                } else {
                    // An unknown key with its value.
                    i += 2;
                }
            }
        }
    }
    if field.name.is_empty()
        && let Some(name) = legacy_name_candidate
    {
        field.name = name;
    }
    if field.name.is_empty() {
        return None;
    }
    Some(field)
}

fn parse_field_definition_from_pairs(entries: Vec<(String, Value)>) -> Option<FieldSchema> {
    let mut field = FieldSchema::default();
    for (k, val) in entries {
        let key = k.to_ascii_lowercase();
        match key.as_str() {
            "identifier" if field.name.is_empty() => {
                field.name = reply::text(&val).unwrap_or_default();
            }
            "attribute" => {
                field.name = reply::text(&val).unwrap_or_default();
            }
            "type" => {
                field.kind_str = reply::text(&val).unwrap_or_default();
            }
            "weight" => field.weight = reply::text(&val).and_then(|s| s.parse().ok()),
            "separator" => field.separator = reply::text(&val),
            "sortable" => field.sortable = matches!(reply::int(&val), Some(n) if n != 0),
            "noindex" => field.no_index = matches!(reply::int(&val), Some(n) if n != 0),
            "nostem" => field.no_stem = matches!(reply::int(&val), Some(n) if n != 0),
            _ => {}
        }
    }
    if field.name.is_empty() {
        return None;
    }
    Some(field)
}

pub(super) fn parse_info(value: &Value) -> Option<IndexInfo> {
    let entries = reply::pairs(value)?;
    let mut info = IndexInfo::default();
    for (k, val) in entries {
        let key = k.to_ascii_lowercase();
        match key.as_str() {
            "num_docs" => info.num_docs = reply::int(&val).unwrap_or_default().max(0) as u64,
            "max_doc_id" => info.max_doc_id = reply::int(&val).unwrap_or_default().max(0) as u64,
            "num_terms" => info.num_terms = reply::int(&val).unwrap_or_default().max(0) as u64,
            "num_records" => info.num_records = reply::int(&val).unwrap_or_default().max(0) as u64,
            // valkey-search indexes asynchronously too and spells the same
            // two facts `backfill_in_progress` / `backfill_complete_percent`;
            // without them a freshly created index there looks ready while
            // a search still answers from the part that is done.
            "indexing" | "backfill_in_progress" => info.indexing = matches!(reply::int(&val), Some(n) if n != 0),
            // Both legacy (RediSearch 1.x: `hash_indexing_failures`) and
            // modern (2.x: `indexing_failures` inside `gc_stats`/top-level)
            // spellings exist; accept either.
            "hash_indexing_failures" | "indexing_failures" => {
                info.indexing_failures = reply::int(&val).unwrap_or_default().max(0) as u64;
            }
            "inverted_sz_mb" => info.inverted_index_bytes = mib_to_bytes(&val),
            "vector_index_sz_mb" => info.vector_index_bytes = mib_to_bytes(&val),
            "doc_table_size_mb" => info.doc_table_bytes = mib_to_bytes(&val),
            "sortable_values_size_mb" => info.sortable_values_bytes = mib_to_bytes(&val),
            "key_table_size_mb" => info.key_table_bytes = mib_to_bytes(&val),
            "offset_vectors_sz_mb" => info.offset_vectors_bytes = mib_to_bytes(&val),
            "percent_indexed" | "backfill_complete_percent" => info.percent_indexed = reply::float(&val),
            "bytes_per_record_avg" => info.bytes_per_record_avg = reply::float(&val),
            "attributes" | "fields" => {
                if let Value::Array(items) = &val {
                    info.fields = items.iter().filter_map(parse_field_definition).collect();
                }
            }
            "index_definition" => {
                if let Some(def_entries) = reply::pairs(&val) {
                    for (dk, dv) in def_entries {
                        let dk = dk.to_ascii_lowercase();
                        match dk.as_str() {
                            "key_type" => {
                                info.key_type = reply::text(&dv).unwrap_or_default();
                            }
                            "prefixes" => {
                                if let Value::Array(items) = dv {
                                    info.prefixes = items.iter().filter_map(reply::text).collect();
                                }
                            }
                            "language" => {
                                info.language = reply::text(&dv);
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Some(info)
}

pub(super) fn parse_search(value: &Value) -> Option<SearchResult> {
    let items = match value {
        Value::Array(items) => items,
        // RESP3 maps for FT.SEARCH appear in newer RediSearch — fall back
        // to looking up by key.
        Value::Map(_) => {
            return parse_search_map(value);
        }
        _ => return None,
    };
    let mut iter = items.iter();
    let total = iter.next().and_then(reply::int).unwrap_or_default().max(0) as u64;
    let mut hits = Vec::new();
    while let Some(id_val) = iter.next() {
        let doc_id: String = reply::text(id_val)?;
        let fields_val = iter.next();
        let fields = fields_val
            .and_then(reply::pairs)
            .map(|pairs| {
                pairs
                    .into_iter()
                    .map(|(k, v)| (k, reply::text(&v).unwrap_or_default()))
                    .collect()
            })
            .unwrap_or_default();
        hits.push(SearchHit { doc_id, fields });
    }
    Some(SearchResult { total, hits })
}

fn parse_search_map(value: &Value) -> Option<SearchResult> {
    let pairs = reply::pairs(value)?;
    let mut result = SearchResult::default();
    for (k, v) in pairs {
        let key = k.to_ascii_lowercase();
        match key.as_str() {
            "total_results" => result.total = reply::int(&v).unwrap_or_default().max(0) as u64,
            "results" => {
                if let Value::Array(items) = v {
                    for hit in items {
                        if let Some(hit_pairs) = reply::pairs(&hit) {
                            let mut sh = SearchHit::default();
                            for (hk, hv) in hit_pairs {
                                match hk.to_ascii_lowercase().as_str() {
                                    "id" => sh.doc_id = reply::text(&hv).unwrap_or_default(),
                                    "extra_attributes" | "values" => {
                                        if let Some(field_pairs) = reply::pairs(&hv) {
                                            sh.fields = field_pairs
                                                .into_iter()
                                                .map(|(fk, fv)| (fk, reply::text(&fv).unwrap_or_default()))
                                                .collect();
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            result.hits.push(sh);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Some(result)
}

/// Locate the profile half of an `FT.PROFILE` reply: RESP3 maps carry a
/// "profile"-named entry, RESP2 replies are `[results, profile]`.
/// Anything else falls back to the whole value so at least the raw tree
/// is shown.
pub(super) fn profile_section(value: &Value) -> &Value {
    match value {
        Value::Map(items) => items
            .iter()
            .find(|(k, _)| {
                reply::text(k)
                    .map(|s| s.to_ascii_lowercase().contains("profile"))
                    .unwrap_or(false)
            })
            .map(|(_, v)| v)
            .unwrap_or(value),
        Value::Array(items) if items.len() == 2 => &items[1],
        _ => value,
    }
}

/// Render any reply value as an indented tree. Arrays that look like
/// flat key/value pair lists become `key: value` lines; nested arrays
/// indent one level per depth.
pub(super) fn pretty_value(value: &Value, depth: usize, out: &mut String) {
    let indent = "  ".repeat(depth);
    match value {
        Value::Array(items) | Value::Set(items) => {
            // `[label, scalar]` and alternating pair lists read best as lines.
            if let Some(pairs) = extract_scalar_pairs(items) {
                for (k, v) in pairs {
                    out.push_str(&format!("{indent}{k}: {v}\n"));
                }
                return;
            }
            if !items.is_empty()
                && items.len().is_multiple_of(2)
                && items.chunks(2).all(|pair| reply::text(&pair[0]).is_some())
            {
                for pair in items.chunks(2) {
                    let key = reply::text(&pair[0]).unwrap_or_default();
                    match reply::text(&pair[1]) {
                        Some(s) => out.push_str(&format!("{indent}{key}: {s}\n")),
                        None => {
                            out.push_str(&format!("{indent}{key}:\n"));
                            pretty_value(&pair[1], depth + 1, out);
                        }
                    }
                }
                return;
            }
            for item in items {
                match reply::text(item) {
                    Some(s) => out.push_str(&format!("{indent}{s}\n")),
                    None => pretty_value(item, depth + 1, out),
                }
            }
        }
        Value::Map(items) => {
            for (k, v) in items {
                let key = reply::text(k).unwrap_or_default();
                match reply::text(v) {
                    Some(s) => out.push_str(&format!("{indent}{key}: {s}\n")),
                    None => {
                        out.push_str(&format!("{indent}{key}:\n"));
                        pretty_value(v, depth + 1, out);
                    }
                }
            }
        }
        other => {
            if let Some(s) = reply::text(other) {
                out.push_str(&format!("{indent}{s}\n"));
            }
        }
    }
}

/// `[k, v, k, v, …]` with every element a scalar — the flat pair shape
/// profile entries use. `None` when anything nests or the arity is odd.
fn extract_scalar_pairs(items: &[Value]) -> Option<Vec<(String, String)>> {
    if items.is_empty() || !items.len().is_multiple_of(2) {
        return None;
    }
    items
        .chunks(2)
        .map(|pair| Some((reply::text(&pair[0])?, reply::text(&pair[1])?)))
        .collect()
}

pub(super) fn parse_aggregate(value: &Value) -> Option<AggregateResult> {
    let items = match value {
        Value::Array(items) => items,
        _ => return None,
    };
    let mut iter = items.iter();
    let total = iter.next().and_then(reply::int).unwrap_or_default().max(0) as u64;
    let mut rows = Vec::new();
    for row_val in iter {
        if let Some(pairs) = reply::pairs(row_val) {
            rows.push(
                pairs
                    .into_iter()
                    .map(|(k, v)| (k, reply::text(&v).unwrap_or_default()))
                    .collect(),
            );
        }
    }
    Some(AggregateResult { total, rows })
}
