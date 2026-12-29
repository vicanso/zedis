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

use super::index::push_field_options;
use super::parse::{parse_aggregate, parse_info, parse_search, parse_spellcheck, pretty_value, profile_section};
use super::query::{aggregate_cmd, explain_cmd, is_numeric_literal, profile_cmd, search_cmd};
use super::*;
use redis::{Arg, Cmd, Value, cmd};

fn bs(s: &str) -> Value {
    Value::BulkString(s.as_bytes().to_vec())
}

fn args(c: &Cmd) -> Vec<Vec<u8>> {
    c.args_iter()
        .map(|a| match a {
            Arg::Simple(bytes) => bytes.to_vec(),
            // `Arg` is non-exhaustive; a cursor never appears here.
            _ => Vec::new(),
        })
        .collect()
}

fn position(args: &[Vec<u8>], word: &str) -> usize {
    args.iter()
        .position(|a| a == word.as_bytes())
        .unwrap_or_else(|| panic!("{word} missing from {args:?}"))
}

#[test]
fn nostem_comes_before_sortable() {
    let field = CreateFieldSpec {
        name: "title".to_string(),
        field_type: "TEXT".to_string(),
        sortable: true,
        no_stem: true,
        no_index: false,
    };
    let mut c = cmd("FT.ALTER");
    push_field_options(&mut c, &field);
    let words: Vec<String> = c
        .args_iter()
        .filter_map(|arg| match arg {
            Arg::Simple(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(words, ["FT.ALTER", "title", "TEXT", "NOSTEM", "SORTABLE"]);
}

#[test]
fn search_cmd_binds_params_binary_safe_before_dialect() {
    let blob = vec![0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x00, 0x00];
    let opts = SearchOptions {
        limit: (0, 10),
        dialect: Some(2),
        params: vec![("BLOB".to_string(), blob.clone()), ("k".to_string(), b"3".to_vec())],
        ..Default::default()
    };
    let a = args(&search_cmd("idx", "*=>[KNN $k @v $BLOB]", &opts));
    assert_eq!(a[0], b"FT.SEARCH");
    let p = position(&a, "PARAMS");
    assert_eq!(a[p + 1], b"4", "nargs counts names and values");
    assert_eq!(a[p + 2], b"BLOB");
    assert_eq!(a[p + 3], blob, "the blob goes out byte for byte");
    assert_eq!(a[p + 4], b"k");
    assert_eq!(a[p + 5], b"3");
    let d = position(&a, "DIALECT");
    assert!(d > p, "DIALECT trails PARAMS");
    assert_eq!(a[d + 1], b"2");
    assert!(position(&a, "LIMIT") < p, "PARAMS comes after the option clauses");
}

/// A KNN query is only in distance order if it asks: RediSearch sorts by
/// the document's score otherwise, and under a `*` filter every document
/// scores the same — so the order is the index's, not the metric's.
/// `SORTBY <distance field>` is how the caller says which it wants, and
/// it has to reach the wire ahead of `PARAMS` like the other clauses.
#[test]
fn a_knn_query_can_ask_for_distance_order() {
    let opts = SearchOptions {
        limit: (0, 10),
        dialect: Some(2),
        params: vec![("BLOB".to_string(), vec![0, 0, 128, 63])],
        sort_by: Some("dist".to_string()),
        ..Default::default()
    };
    let a = args(&search_cmd("idx", "*=>[KNN 2 @v $BLOB AS dist]", &opts));
    let sort = position(&a, "SORTBY");
    assert_eq!(a[sort + 1], b"dist");
    assert!(sort < position(&a, "PARAMS"), "SORTBY is an option clause: {a:?}");
    assert!(
        !a.iter().any(|x| x == b"DESC"),
        "ascending is nearest-first and the default: {a:?}"
    );
}

/// valkey-search's aggregate pipeline reads only what `LOAD` put in its
/// working set — a SORTABLE field is no shortcut there, as it is on
/// RediSearch — so on Valkey the grouped and reduced fields are loaded
/// first, once each, ahead of GROUPBY. RediSearch is sent none: there
/// LOAD would read the hash a SORTABLE field spares. Found by the
/// valkey-bundle lane the day its image carried search 1.2 and the
/// aggregate stopped being skipped: one bucket, `count 2`, no `kind`.
#[test]
fn valkey_search_is_told_to_load_the_fields_it_groups_and_reduces() {
    let opts = AggregateOptions {
        group_by: vec!["kind".to_string()],
        reducer: Some(ReducerSpec {
            func: Some(ReducerFn::Sum),
            args: vec!["n".to_string()],
            alias: Some("total".to_string()),
        }),
        ..Default::default()
    };
    let a = args(&aggregate_cmd("idx", "@title:hello", &opts, true));
    let load = position(&a, "LOAD");
    assert_eq!(
        &a[load..load + 4],
        [b"LOAD".to_vec(), b"2".to_vec(), b"@kind".to_vec(), b"@n".to_vec()]
    );
    assert!(load < position(&a, "GROUPBY"), "{a:?}");
    let a = args(&aggregate_cmd("idx", "@title:hello", &opts, false));
    assert!(
        !a.iter().any(|x| x == b"LOAD"),
        "RediSearch reads SORTABLE fields unasked: {a:?}"
    );

    // A field grouped and reduced over is loaded once; a percentile and a
    // name already sigiled are passed as written.
    let opts = AggregateOptions {
        group_by: vec!["kind".to_string()],
        reducer: Some(ReducerSpec {
            func: Some(ReducerFn::Min),
            args: vec!["@kind".to_string(), "0.5".to_string()],
            alias: None,
        }),
        ..Default::default()
    };
    let a = args(&aggregate_cmd("idx", "*", &opts, true));
    let load = position(&a, "LOAD");
    assert_eq!(&a[load..load + 3], [b"LOAD".to_vec(), b"1".to_vec(), b"@kind".to_vec()]);
    let reduce = position(&a, "REDUCE");
    assert_eq!(&a[reduce + 3..reduce + 5], [b"@kind".to_vec(), b"0.5".to_vec()]);
    // Nothing grouped, nothing to load.
    let a = args(&aggregate_cmd("idx", "*", &AggregateOptions::default(), true));
    assert!(!a.iter().any(|x| x == b"LOAD"), "{a:?}");
}

#[test]
fn no_params_means_no_params_clause() {
    let search = args(&search_cmd("idx", "*", &SearchOptions::default()));
    let aggregate = args(&aggregate_cmd("idx", "*", &AggregateOptions::default(), false));
    let explain = args(&explain_cmd("idx", "*", &[], None));
    let profile = args(&profile_cmd("idx", false, "*", &[], None));
    for a in [search, aggregate, explain, profile] {
        assert!(!a.iter().any(|x| x == b"PARAMS"), "{a:?}");
        assert!(!a.iter().any(|x| x == b"DIALECT"), "{a:?}");
    }
}

#[test]
fn aggregate_explain_and_profile_carry_params_and_dialect() {
    let params = vec![("q".to_string(), vec![1, 2, 3, 4])];
    let aggregate = args(&aggregate_cmd(
        "idx",
        "*=>[KNN 2 @v $q]",
        &AggregateOptions {
            limit: Some((0, 5)),
            dialect: Some(2),
            params: params.clone(),
            ..Default::default()
        },
        false,
    ));
    let explain = args(&explain_cmd("idx", "*=>[KNN 2 @v $q]", &params, Some(2)));
    let profile = args(&profile_cmd("idx", true, "*=>[KNN 2 @v $q]", &params, Some(2)));
    assert_eq!(
        &profile[..4],
        [
            b"FT.PROFILE".to_vec(),
            b"idx".to_vec(),
            b"AGGREGATE".to_vec(),
            b"QUERY".to_vec()
        ]
    );
    for a in [aggregate, explain, profile] {
        let p = position(&a, "PARAMS");
        assert_eq!(a[p + 1], b"2");
        assert_eq!(a[p + 2], b"q");
        assert_eq!(a[p + 3], [1, 2, 3, 4]);
        assert_eq!(a[position(&a, "DIALECT") + 1], b"2");
    }
}

/// What valkey-search's `FT.INFO` says mid-backfill, in its own words,
/// read into the same two fields RediSearch's `indexing` /
/// `percent_indexed` fill.
#[test]
fn valkey_search_backfill_is_read_as_indexing_progress() {
    let raw = Value::Array(vec![
        bs("num_docs"),
        Value::Int(21),
        bs("backfill_in_progress"),
        Value::Int(1),
        bs("backfill_complete_percent"),
        bs("0.420000"),
        bs("mutation_queue_size"),
        Value::Int(0),
        bs("state"),
        bs("backfill_in_progress"),
    ]);
    let info = parse_info(&raw).expect("parse failed");
    assert!(info.indexing, "a backfill in progress is indexing");
    assert_eq!(info.percent_indexed, Some(0.42));

    let done = Value::Array(vec![
        bs("backfill_in_progress"),
        Value::Int(0),
        bs("backfill_complete_percent"),
        bs("1.000000"),
    ]);
    let info = parse_info(&done).expect("parse failed");
    assert!(!info.indexing);
    assert_eq!(info.percent_indexed, Some(1.0));
}

#[test]
fn info_sizes_convert_from_mebibytes_and_add_up() {
    let raw = Value::Array(vec![
        bs("num_docs"),
        Value::Int(1),
        bs("inverted_sz_mb"),
        bs("0.5"),
        bs("doc_table_size_mb"),
        Value::Double(0.25),
        bs("vector_index_sz_mb"),
        bs("2"),
        bs("percent_indexed"),
        bs("0.75"),
    ]);
    let info = parse_info(&raw).expect("parse failed");
    assert_eq!(info.inverted_index_bytes, Some(524_288));
    assert_eq!(info.doc_table_bytes, Some(262_144));
    assert_eq!(info.vector_index_bytes, Some(2_097_152));
    assert_eq!(info.sortable_values_bytes, None);
    assert_eq!(info.index_bytes(), Some(524_288 + 262_144 + 2_097_152));
    assert_eq!(info.percent_indexed, Some(0.75));
    assert_eq!(IndexInfo::default().index_bytes(), None, "nothing reported, no total");
}

#[test]
fn spellcheck_reads_both_reply_shapes_best_first() {
    let resp2 = Value::Array(vec![Value::Array(vec![
        bs("TERM"),
        bs("helo"),
        Value::Array(vec![
            Value::Array(vec![bs("0.25"), bs("help")]),
            Value::Array(vec![bs("0.5"), bs("hello")]),
        ]),
    ])]);
    let parsed = parse_spellcheck(&resp2);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].term, "helo");
    assert_eq!(parsed[0].suggestions[0], ("hello".to_string(), 0.5));
    assert_eq!(parsed[0].suggestions[1], ("help".to_string(), 0.25));

    let resp3 = Value::Map(vec![(
        bs("results"),
        Value::Map(vec![
            (
                bs("helo"),
                Value::Array(vec![Value::Map(vec![(bs("hello"), Value::Double(0.5))])]),
            ),
            (bs("known"), Value::Array(vec![])),
        ]),
    )]);
    let parsed = parse_spellcheck(&resp3);
    assert_eq!(parsed.len(), 1, "a term with no suggestions is dropped");
    assert_eq!(parsed[0].suggestions, vec![("hello".to_string(), 0.5)]);
}

#[test]
fn tag_values_are_escaped_for_the_query_syntax() {
    assert_eq!(escape_tag_value("plain"), "plain");
    assert_eq!(escape_tag_value("hello world"), "hello\\ world");
    assert_eq!(escape_tag_value("a-b.c"), "a\\-b\\.c");
}

#[test]
fn parses_modern_info_with_attributes() {
    // Minimal but realistic FT.INFO response.
    let raw = Value::Array(vec![
        bs("index_name"),
        bs("idx:posts"),
        bs("num_docs"),
        Value::Int(42),
        bs("attributes"),
        Value::Array(vec![
            Value::Array(vec![
                bs("identifier"),
                bs("title"),
                bs("attribute"),
                bs("title"),
                bs("type"),
                bs("TEXT"),
                bs("WEIGHT"),
                bs("2"),
                bs("SORTABLE"),
            ]),
            Value::Array(vec![
                bs("identifier"),
                bs("tags"),
                bs("attribute"),
                bs("tags"),
                bs("type"),
                bs("TAG"),
                bs("SEPARATOR"),
                bs(","),
                // A flag the parser does not track, then one it does:
                // one slot each.
                bs("CASESENSITIVE"),
                bs("SORTABLE"),
            ]),
        ]),
        bs("index_definition"),
        Value::Array(vec![
            bs("key_type"),
            bs("HASH"),
            bs("prefixes"),
            Value::Array(vec![bs("post:")]),
        ]),
    ]);
    let info = parse_info(&raw).expect("parse failed");
    assert_eq!(info.num_docs, 42);
    assert_eq!(info.fields.len(), 2);
    let title = &info.fields[0];
    assert_eq!(title.name.as_str(), "title");
    assert_eq!(title.kind(), FieldKind::Text);
    assert!(title.sortable);
    assert_eq!(title.weight, Some(2.0));
    let tags = &info.fields[1];
    assert_eq!(tags.kind(), FieldKind::Tag);
    assert_eq!(tags.separator.as_ref().map(|s| s.as_ref()), Some(","));
    assert!(tags.sortable, "SORTABLE after an unknown flag is still read");
    assert_eq!(info.key_type.as_str(), "HASH");
    assert_eq!(info.prefixes, vec![String::from("post:")]);
}

#[test]
fn parses_legacy_fields_alias() {
    // RediSearch 1.x used `fields` instead of `attributes` and a bare
    // string as the first element.
    let raw = Value::Array(vec![
        bs("fields"),
        Value::Array(vec![Value::Array(vec![
            bs("title"),
            bs("type"),
            bs("TEXT"),
            bs("WEIGHT"),
            bs("1"),
        ])]),
    ]);
    let info = parse_info(&raw).expect("parse failed");
    assert_eq!(info.fields.len(), 1);
    assert_eq!(info.fields[0].name.as_str(), "title");
    assert_eq!(info.fields[0].kind(), FieldKind::Text);
}

#[test]
fn parses_search_response() {
    let raw = Value::Array(vec![
        Value::Int(2),
        bs("post:1"),
        Value::Array(vec![bs("title"), bs("hello"), bs("body"), bs("world")]),
        bs("post:7"),
        Value::Array(vec![bs("title"), bs("foo")]),
    ]);
    let r = parse_search(&raw).expect("parse failed");
    assert_eq!(r.total, 2);
    assert_eq!(r.hits.len(), 2);
    assert_eq!(r.hits[0].doc_id.as_str(), "post:1");
    assert_eq!(r.hits[0].fields.len(), 2);
    assert_eq!(r.hits[0].fields[0].0.as_str(), "title");
    assert_eq!(r.hits[0].fields[0].1.as_str(), "hello");
}

#[test]
fn parses_aggregate_response() {
    let raw = Value::Array(vec![
        Value::Int(3),
        Value::Array(vec![bs("tag"), bs("rust"), bs("cnt"), bs("12")]),
        Value::Array(vec![bs("tag"), bs("go"), bs("cnt"), bs("7")]),
        Value::Array(vec![bs("tag"), bs("zig"), bs("cnt"), bs("3")]),
    ]);
    let r = parse_aggregate(&raw).expect("parse failed");
    assert_eq!(r.total, 3);
    assert_eq!(r.rows.len(), 3);
    assert_eq!(r.rows[0][0], (String::from("tag"), String::from("rust")));
    assert_eq!(r.rows[0][1], (String::from("cnt"), String::from("12")));
}

#[test]
fn reducer_arity_is_correct() {
    assert_eq!(ReducerFn::Count.arity(), 0);
    assert_eq!(ReducerFn::Sum.arity(), 1);
    assert_eq!(ReducerFn::Quantile.arity(), 2);
    assert_eq!(ReducerFn::FirstValue.arity(), 1);
}

#[test]
fn profile_section_and_pretty_printer() {
    // RESP2 shape: [results, profile]. The profile mixes flat pair
    // lists with nested iterator arrays.
    let raw = Value::Array(vec![
        Value::Array(vec![Value::Int(0)]),
        Value::Array(vec![
            Value::Array(vec![bs("Total profile time"), bs("0.5")]),
            Value::Array(vec![
                bs("Iterators profile"),
                Value::Array(vec![bs("Type"), bs("UNION"), bs("Time"), bs("0.2")]),
            ]),
        ]),
    ]);
    let mut out = String::new();
    pretty_value(profile_section(&raw), 0, &mut out);
    assert!(out.contains("Total profile time: 0.5"), "{out}");
    assert!(out.contains("Type: UNION"), "{out}");

    // RESP3 shape: a map with a Profile entry.
    let raw = Value::Map(vec![
        (bs("Results"), Value::Array(vec![Value::Int(0)])),
        (bs("Profile"), Value::Map(vec![(bs("Total profile time"), bs("1.25"))])),
    ]);
    let mut out = String::new();
    pretty_value(profile_section(&raw), 0, &mut out);
    assert!(out.contains("Total profile time: 1.25"), "{out}");
}

#[test]
fn is_numeric_literal_basic() {
    assert!(is_numeric_literal("0.5"));
    assert!(is_numeric_literal("-12"));
    assert!(is_numeric_literal("3.14e10"));
    assert!(!is_numeric_literal("hello"));
    assert!(!is_numeric_literal("@field"));
}
