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

//! Search, aggregation, explain/profile, tag value, and spellcheck commands.

#[cfg(target_family = "wasm")]
use crate::bridge::BridgeQuery as _;
use crate::error::Error;
use crate::reply;
use crate::server_db::ServerDb;
use redis::{Cmd, Value, cmd};

use super::Result;
use super::parse::{parse_aggregate, parse_search, parse_spellcheck, pretty_value, profile_section};
use super::types::{AggregateOptions, AggregateResult, SearchOptions, SearchResult, SpellingSuggestion};

/// `PARAMS n name value …` — binary-safe values, so a vector blob goes out
/// as the exact bytes the field's TYPE expects.
pub(super) fn push_params(c: &mut Cmd, params: &[(String, Vec<u8>)]) {
    if params.is_empty() {
        return;
    }
    c.arg("PARAMS").arg(params.len() * 2);
    for (name, value) in params {
        c.arg(name.as_str()).arg(value.as_slice());
    }
}

fn push_dialect(c: &mut Cmd, dialect: Option<u32>) {
    if let Some(d) = dialect {
        c.arg("DIALECT").arg(d);
    }
}

/// `FT.EXPLAIN index query [PARAMS …] [DIALECT n]` — a parameterised query
/// cannot even be planned without its bindings ("No such parameter").
pub(super) fn explain_cmd(index: &str, query: &str, params: &[(String, Vec<u8>)], dialect: Option<u32>) -> Cmd {
    let mut c = cmd("FT.EXPLAIN");
    c.arg(index).arg(query);
    push_params(&mut c, params);
    push_dialect(&mut c, dialect);
    c
}

/// `FT.EXPLAIN index query [DIALECT n]` — the query's execution plan as
/// the server's own indented tree, one bulk string with embedded
/// newlines. Also valid for the query half of an aggregation (the plan
/// covers the filter expression, not the pipeline).
pub async fn ft_explain(
    at: &ServerDb,
    index: &str,
    query: &str,
    params: &[(String, Vec<u8>)],
    dialect: Option<u32>,
) -> Result<String> {
    let conn = &mut at.connection().await?;
    let value: Value = explain_cmd(index, query, params, dialect).query_async(conn).await?;
    reply::text(&value).ok_or_else(|| Error::Invalid {
        message: format!("FT.EXPLAIN {index} returned unexpected shape"),
    })
}

/// `FT.PROFILE index SEARCH|AGGREGATE QUERY query [PARAMS …] [DIALECT n]`.
pub(super) fn profile_cmd(
    index: &str,
    aggregate: bool,
    query: &str,
    params: &[(String, Vec<u8>)],
    dialect: Option<u32>,
) -> Cmd {
    let mut c = cmd("FT.PROFILE");
    c.arg(index)
        .arg(if aggregate { "AGGREGATE" } else { "SEARCH" })
        .arg("QUERY")
        .arg(query);
    push_params(&mut c, params);
    push_dialect(&mut c, dialect);
    c
}

/// `FT.PROFILE` — run the query and return the profile section
/// (parsing/iterator timings) rendered as indented text. The reply nests
/// differently per module version and RESP transport, so instead of
/// committing to a schema the raw tree is pretty-printed — robust the same
/// way the other parsers here are.
pub async fn ft_profile(
    at: &ServerDb,
    index: &str,
    aggregate: bool,
    query: &str,
    params: &[(String, Vec<u8>)],
    dialect: Option<u32>,
) -> Result<String> {
    let conn = &mut at.connection().await?;
    let value: Value = profile_cmd(index, aggregate, query, params, dialect)
        .query_async(conn)
        .await?;
    let profile = profile_section(&value);
    let mut out = String::new();
    pretty_value(profile, 0, &mut out);
    if out.trim().is_empty() {
        return Err(Error::Invalid {
            message: format!("FT.PROFILE {index} returned unexpected shape"),
        });
    }
    Ok(out)
}

/// Build an `FT.SEARCH` invocation. Options that are "empty" simply omit
/// their clause.
pub(super) fn search_cmd(index: &str, query: &str, opts: &SearchOptions) -> Cmd {
    let mut c = cmd("FT.SEARCH");
    c.arg(index).arg(query);
    if !opts.return_fields.is_empty() {
        c.arg("RETURN").arg(opts.return_fields.len());
        for f in &opts.return_fields {
            c.arg(f.as_str());
        }
    }
    if !opts.highlight_fields.is_empty() {
        c.arg("HIGHLIGHT").arg("FIELDS").arg(opts.highlight_fields.len());
        for f in &opts.highlight_fields {
            c.arg(f.as_str());
        }
        if let (Some(open), Some(close)) = (&opts.highlight_open, &opts.highlight_close) {
            c.arg("TAGS").arg(open.as_str()).arg(close.as_str());
        }
    }
    if let Some(field) = &opts.sort_by
        && !field.is_empty()
    {
        c.arg("SORTBY").arg(field.as_str());
        if opts.sort_desc {
            c.arg("DESC");
        } else {
            c.arg("ASC");
        }
    }
    let (offset, count) = opts.limit;
    c.arg("LIMIT").arg(offset).arg(count);
    push_params(&mut c, &opts.params);
    push_dialect(&mut c, opts.dialect);
    c
}

pub async fn ft_search(at: &ServerDb, index: &str, query: &str, opts: &SearchOptions) -> Result<SearchResult> {
    let conn = &mut at.connection().await?;
    let value: Value = search_cmd(index, query, opts).query_async(conn).await?;
    parse_search(&value).ok_or_else(|| Error::Invalid {
        message: format!("FT.SEARCH {index} returned unexpected shape"),
    })
}

/// A reducer argument as it goes on the wire: a field name takes the `@`
/// sigil; one that has it already, or a numeric literal (QUANTILE's
/// percentile), is passed as written.
fn reducer_arg(arg: &str) -> String {
    if !arg.starts_with('@') && !is_numeric_literal(arg) {
        format!("@{arg}")
    } else {
        arg.to_string()
    }
}

/// Every field an aggregate reads — grouped by, or reduced over — spelled
/// `@field`, once each in order of first use.
fn aggregate_fields(opts: &AggregateOptions) -> Vec<String> {
    let mut fields: Vec<String> = Vec::new();
    let grouped = opts.group_by.iter().map(|f| format!("@{f}"));
    let reduced = opts
        .reducer
        .iter()
        .flat_map(|reducer| reducer.args.iter())
        .map(|arg| reducer_arg(arg))
        .filter(|arg| arg.starts_with('@'));
    for field in grouped.chain(reduced) {
        if !fields.contains(&field) {
            fields.push(field);
        }
    }
    fields
}

/// `FT.AGGREGATE`. With `load_fields` — valkey-search — the grouped and
/// reduced fields are `LOAD`ed ahead of the GROUPBY: that pipeline works on
/// what `LOAD` put in its working set and nothing else, a SORTABLE field
/// being no shortcut there as it is on RediSearch, so without it a GROUPBY
/// on `@kind` put every match in one bucket named by nothing and answered a
/// single `count`. RediSearch is sent no `LOAD`: there a SORTABLE field is
/// read from the index, and `LOAD` would read the hash instead.
pub(super) fn aggregate_cmd(index: &str, query: &str, opts: &AggregateOptions, load_fields: bool) -> Cmd {
    aggregate_cmd_with_cursor(index, query, opts, load_fields, None)
}

pub(super) fn aggregate_cmd_with_cursor(
    index: &str,
    query: &str,
    opts: &AggregateOptions,
    load_fields: bool,
    cursor_count: Option<u32>,
) -> Cmd {
    let mut c = cmd("FT.AGGREGATE");
    c.arg(index).arg(query);
    if !opts.group_by.is_empty() {
        if load_fields {
            let fields = aggregate_fields(opts);
            c.arg("LOAD").arg(fields.len());
            for field in &fields {
                c.arg(field.as_str());
            }
        }
        c.arg("GROUPBY").arg(opts.group_by.len());
        for f in &opts.group_by {
            // GROUPBY fields use `@field` form on the wire.
            c.arg(format!("@{}", f.as_str()));
        }
        if let Some(reducer) = &opts.reducer
            && let Some(func) = &reducer.func
        {
            c.arg("REDUCE").arg(func.as_str()).arg(reducer.args.len());
            for arg in &reducer.args {
                c.arg(reducer_arg(arg));
            }
            if let Some(alias) = &reducer.alias {
                c.arg("AS").arg(alias.as_str());
            }
        }
    }
    if cursor_count.is_none()
        && let Some((offset, count)) = opts.limit
    {
        c.arg("LIMIT").arg(offset).arg(count);
    }
    if let Some(read_count) = cursor_count {
        c.arg("WITHCURSOR").arg("COUNT").arg(read_count.max(1));
    }
    push_params(&mut c, &opts.params);
    push_dialect(&mut c, opts.dialect);
    c
}

pub async fn ft_aggregate(at: &ServerDb, index: &str, query: &str, opts: &AggregateOptions) -> Result<AggregateResult> {
    // valkey-search reads only what `LOAD` put in the working set (see
    // `aggregate_cmd`).
    let load_fields = at.client().await?.is_valkey();
    let conn = &mut at.connection().await?;
    let value: Value = aggregate_cmd(index, query, opts, load_fields).query_async(conn).await?;
    parse_aggregate(&value).ok_or_else(|| Error::Invalid {
        message: format!("FT.AGGREGATE {index} returned unexpected shape"),
    })
}

pub(super) fn is_numeric_literal(s: &str) -> bool {
    s.trim().parse::<f64>().is_ok()
}

/// `FT.TAGVALS index field` — every distinct value of a TAG field. Not
/// paginated by the server, so the caller decides how many to show.
pub async fn ft_tagvals(at: &ServerDb, index: &str, field: &str) -> Result<Vec<String>> {
    let conn = &mut at.connection().await?;
    let value: Value = cmd("FT.TAGVALS").arg(index).arg(field).query_async(conn).await?;
    Ok(match value {
        Value::Array(items) | Value::Set(items) => items.iter().filter_map(reply::text).collect(),
        _ => Vec::new(),
    })
}

/// A TAG value as it is written inside `@field:{…}`: the query syntax
/// reads punctuation and spaces as separators, so each one is escaped.
pub fn escape_tag_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 4);
    for c in value.chars() {
        if c.is_whitespace() || r#",.<>{}[]"':;!@#$%^&*()-+=~/\|"#.contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `FT.SPELLCHECK index query [DIALECT n]` — for each term the index
/// does not know, the closest terms it does, best first.
pub async fn ft_spellcheck(
    at: &ServerDb,
    index: &str,
    query: &str,
    dialect: Option<u32>,
) -> Result<Vec<SpellingSuggestion>> {
    let conn = &mut at.connection().await?;
    let mut c = cmd("FT.SPELLCHECK");
    c.arg(index).arg(query);
    push_dialect(&mut c, dialect);
    let value: Value = c.query_async(conn).await?;
    Ok(parse_spellcheck(&value))
}
