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

//! Criterion benches for the pure hot paths behind the "millions of keys
//! at 60 FPS" pitch: fuzzy matching (the ⌘K / ⌘P palettes re-score every
//! loaded key per keystroke), RDB parsing (the offline memory analyzer
//! walks whole dump files), JSONPath evaluation (re-run per render while
//! a path is active — parse included, matching the app's call shape) and
//! key segmentation (the key-tree build splits every loaded key once per
//! rebuild). Run with `make bench` and compare reports before/after
//! touching these paths; `make lint` (clippy `--all-targets`) keeps the
//! benches compiling.
//!
//! Key segmentation is the inner loop of the key-tree build. The build
//! itself (`new_key_tree_items`) stays in the binary crate because its
//! rows are gpui view models, but the per-key work it repeats — and the
//! only part whose cost grows with the keyspace — is `key_segments`,
//! which lives here and is benched directly.
//!
//! The value diff view opens on values of a few MiB: `line_diff` and the
//! side-by-side layout it is drawn from are benched on a 1 MiB JSON value
//! pretty-printed (~120,000 lines) with scattered edits.

use criterion::{Criterion, criterion_group, criterion_main};
use flate2::Compression;
use flate2::write::GzEncoder;
use std::hint::black_box;
use std::io::Write;
use zedis_core::codec::{DataFormat, DecodeFormat, NoopViewer, decode_value};
use zedis_core::diff::{line_diff, whole_patch};
use zedis_core::fuzzy::{fuzzy_score_prepared, prepare_fuzzy_query};
use zedis_core::jsonpath::run_jsonpath;
use zedis_core::key_segments::{folder_prefixes, single_child_expanded_set, split_key_segments};
use zedis_core::rdb::RdbParser;

/// Realistic key names in the shapes the tree and palettes see.
fn key_corpus() -> Vec<String> {
    (0..10_000)
        .map(|i| match i % 4 {
            0 => format!("user:{i}:profile"),
            1 => format!("session:{i:08x}:token"),
            2 => format!("cache:product:{i}:detail"),
            _ => format!("queue:orders:{i}"),
        })
        .collect()
}

/// One palette keystroke: prepare the query once, score the whole corpus.
fn bench_fuzzy(c: &mut Criterion) {
    let corpus = key_corpus();
    c.bench_function("fuzzy_scan_10k_keys", |b| {
        b.iter(|| {
            let query = prepare_fuzzy_query(black_box("usrprof"));
            let mut hits = 0u32;
            for key in &corpus {
                if fuzzy_score_prepared(&query, key).is_some() {
                    hits += 1;
                }
            }
            black_box(hits)
        })
    });
}

/// A minimal valid RDB: `REDIS0011` header, one SELECTDB, `entries`
/// string key/value pairs in the 6-bit length form, EOF with the
/// checksum trailer zeroed (0 = checksum disabled, as Redis writes when
/// `rdbchecksum no`). Mirrors the parser's own test fixture format.
fn rdb_fixture(entries: usize) -> Vec<u8> {
    let mut data = b"REDIS0011".to_vec();
    data.push(0xFE); // SELECTDB
    data.push(0);
    for i in 0..entries {
        data.push(0x00); // type: string
        let key = format!("bench:key:{i:06}");
        data.push(key.len() as u8);
        data.extend_from_slice(key.as_bytes());
        let value = format!("value-{i:06}-0123456789abcdef");
        data.push(value.len() as u8);
        data.extend_from_slice(value.as_bytes());
    }
    data.push(0xFF); // EOF
    data.extend_from_slice(&[0u8; 8]);
    data
}

fn bench_rdb(c: &mut Criterion) {
    let data = rdb_fixture(10_000);
    c.bench_function("rdb_parse_10k_strings", |b| {
        b.iter(|| {
            let mut parser = RdbParser::new(black_box(data.as_slice())).expect("valid RDB header");
            let mut count = 0u32;
            while parser.next_entry().expect("valid RDB entry").is_some() {
                count += 1;
            }
            black_box(count)
        })
    });
}

fn json_doc(items: usize) -> String {
    let items: Vec<String> = (0..items)
        .map(|i| format!(r#"{{"id":{i},"name":"item-{i}","tags":["a","b"],"price":{i}.5}}"#))
        .collect();
    format!(r#"{{"items":[{}],"total":{}}}"#, items.join(","), items.len())
}

fn bench_jsonpath(c: &mut Criterion) {
    let doc = json_doc(1_000);
    c.bench_function("jsonpath_project_1k_items", |b| {
        b.iter(|| black_box(run_jsonpath(black_box(&doc), "$.items[*].name")))
    });
}

/// Keys whose separators are *not* all level boundaries: a cluster hash tag,
/// an ISO timestamp and an embedded JSON blob each hold the scanner in a
/// suppressed run, and the unbalanced brace pays a second full pass (the
/// fallback rescan). Real keyspaces mix these in with the plain ones.
fn awkward_key_corpus() -> Vec<String> {
    (0..10_000)
        .map(|i| match i % 4 {
            0 => format!("user:{{tenant:{i}}}:profile"),
            1 => format!("evt:2022-05-11T11:55:44.487892+00:00:{i}"),
            2 => format!(r#"item:{i}/{{"name":"x","at":"12:13:05"}}"#),
            _ => format!("broken:{{{i}:unclosed"),
        })
        .collect()
}

/// One key-tree rebuild's segmentation pass. Every loaded key is split once
/// per rebuild — an expand/collapse, a filter change or a new SCAN page all
/// pay this — so it is the part of the build whose cost tracks the keyspace.
fn bench_key_segments(c: &mut Criterion) {
    let plain = key_corpus();
    c.bench_function("key_segments_split_10k", |b| {
        b.iter(|| {
            let mut segments = 0usize;
            for key in &plain {
                segments += split_key_segments(black_box(key), ":", 10).len();
            }
            black_box(segments)
        })
    });

    let awkward = awkward_key_corpus();
    c.bench_function("key_segments_split_10k_awkward", |b| {
        b.iter(|| {
            let mut segments = 0usize;
            for key in &awkward {
                segments += split_key_segments(black_box(key), ":", 10).len();
            }
            black_box(segments)
        })
    });

    // The allocating variant: the tag-aggregate pass walks a key's folder
    // prefixes, so this one is String-bound where the splits above are not.
    c.bench_function("key_segments_folder_prefixes_10k", |b| {
        b.iter(|| {
            let mut prefixes = 0usize;
            for key in &plain {
                prefixes += folder_prefixes(black_box(key), ":", 10).len();
            }
            black_box(prefixes)
        })
    });
}

/// The key tree's *second* pass over the keyspace: for every rebuild it
/// splits each key again to find which folders have a single child, so an
/// expand/collapse pays it on top of `key_segments_split_10k`. Benched with a
/// realistic expanded set — an empty one short-circuits the whole thing,
/// which is the cheap case and not the one worth watching.
fn bench_single_child_expansion(c: &mut Criterion) {
    // A deep single-child namespace is the shape the pass exists for: the
    // chain walk has something to follow at every level.
    let deep: Vec<String> = (0..10_000)
        .map(|i| format!("app:tenant{}:user:profile:field:{i}", i % 50))
        .collect();
    let keys: Vec<&str> = deep.iter().map(String::as_str).collect();
    let open: Vec<String> = (0..50).map(|i| format!("app:tenant{i}")).collect();
    let expanded: Vec<&str> = open.iter().map(String::as_str).collect();

    c.bench_function("key_tree_single_child_expansion_10k", |b| {
        b.iter(|| {
            let set = single_child_expanded_set(
                black_box(keys.iter().copied()),
                expanded.iter().copied(),
                [],
                "",
                ":",
                10,
            );
            black_box(set.len())
        })
    });

    // Flat keys: no chain to follow, but the child map is still built over
    // every key — the cost floor of having anything expanded at all.
    let flat = key_corpus();
    let flat_keys: Vec<&str> = flat.iter().map(String::as_str).collect();
    c.bench_function("key_tree_single_child_expansion_10k_flat", |b| {
        b.iter(|| {
            let set = single_child_expanded_set(black_box(flat_keys.iter().copied()), ["user"], [], "", ":", 10);
            black_box(set.len())
        })
    });
}

/// A JSON document the size of the value diff's worst case: ~1 MiB compact,
/// ~120,000 lines pretty-printed, the shape `serde_json::to_string_pretty`
/// gives it. `edits` records get a changed field.
fn pretty_json(edits: &[usize]) -> String {
    let users: Vec<serde_json::Value> = (0..6_000)
        .map(|i| {
            serde_json::json!({
                "id": i,
                "name": format!("user-{i:06}"),
                "email": format!("user{i}@example.com"),
                "active": !edits.contains(&i),
                "score": (i * 37 % 10_000) as f64 / 100.0,
                "tags": ["ops", "vip"],
                "address": { "city": "Shanghai", "zip": format!("{:05}", i * 7 % 100_000) },
                "logins": [i % 50, i % 7, i % 13],
            })
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({ "users": users })).unwrap_or_default()
}

/// Opening the diff: the line diff, the side-by-side pairing and the fold
/// search — what runs once per diff, off the UI thread — and the layout,
/// which the view redoes whenever its width or a fold changes.
fn bench_value_diff(c: &mut Criterion) {
    let edits: Vec<usize> = (0..40).map(|k| k * 149 + 3).collect();
    let left = pretty_json(&[]);
    let right = pretty_json(&edits);
    c.bench_function("value_diff_line_diff_120k_lines", |b| {
        b.iter(|| black_box(line_diff(black_box(&left), black_box(&right)).len()))
    });

    // What the view hands the Diff component: the ops again, written out.
    c.bench_function("value_diff_whole_patch_120k_lines", |b| {
        b.iter(|| black_box(whole_patch("value", black_box(&left), black_box(&right)).text.len()))
    });
}

fn push_hessian_short_str(out: &mut Vec<u8>, s: &str) {
    let units: usize = s.encode_utf16().count();
    assert!(units <= 31, "fixture short string exceeds 31 UTF-16 code units");
    out.push(units as u8);
    out.extend_from_slice(s.as_bytes());
}

/// Unified decode pipeline hot paths: 4 KiB JSON, gzip-compressed JSON,
/// Hessian2 Dubbo POJO, and 16 KiB non-UTF-8 binary fallback.
fn bench_decode_pipeline(c: &mut Criterion) {
    let mut json_4k = String::from(r#"{"items":["#);
    for i in 0..75 {
        if i > 0 {
            json_4k.push(',');
        }
        json_4k.push_str(&format!(
            r#"{{"id":{i},"name":"user-{i:04}","role":"member","active":true}}"#
        ));
    }
    json_4k.push_str(r#"],"count":75}"#);
    assert!(json_4k.len() >= 4096, "unexpected JSON fixture size: {}", json_4k.len());
    let json_bytes = json_4k.as_bytes();
    assert_eq!(
        decode_value(json_bytes, DecodeFormat::Auto, 1000, true, &NoopViewer).format,
        DataFormat::Json
    );

    let mut gz_encoder = GzEncoder::new(Vec::new(), Compression::fast());
    gz_encoder.write_all(json_bytes).expect("write gzip JSON");
    let gzip_json = gz_encoder.finish().expect("finish gzip JSON");
    let gz_decoded = decode_value(&gzip_json, DecodeFormat::Auto, 1000, true, &NoopViewer);
    assert_eq!(gz_decoded.format, DataFormat::Preview);
    assert_eq!(gz_decoded.mime.as_deref(), Some("gzip → json"));

    let mut hessian_pojo = vec![b'C'];
    push_hessian_short_str(&mut hessian_pojo, "com.example.Order");
    hessian_pojo.push(0x94);
    push_hessian_short_str(&mut hessian_pojo, "id");
    push_hessian_short_str(&mut hessian_pojo, "user");
    push_hessian_short_str(&mut hessian_pojo, "total");
    push_hessian_short_str(&mut hessian_pojo, "paid");
    hessian_pojo.push(0x60);
    hessian_pojo.push(0x59);
    hessian_pojo.extend_from_slice(&10_042_i32.to_be_bytes());
    push_hessian_short_str(&mut hessian_pojo, "alice");
    hessian_pojo.push(0x5F);
    hessian_pojo.extend_from_slice(&12_345_i32.to_be_bytes());
    hessian_pojo.push(b'T');
    assert_eq!(
        decode_value(&hessian_pojo, DecodeFormat::Auto, 1000, true, &NoopViewer).format,
        DataFormat::Hessian2
    );

    let mut binary_16k = Vec::with_capacity(16 * 1024);
    let seed: [u8; 8] = [0xFE, 0xED, 0xFA, 0xCE, 0x00, 0x99, 0xA5, 0x5A];
    while binary_16k.len() < 16 * 1024 {
        binary_16k.extend_from_slice(&seed);
    }
    assert_eq!(
        decode_value(&binary_16k, DecodeFormat::Auto, 1000, true, &NoopViewer).format,
        DataFormat::Bytes
    );

    c.bench_function("decode_pipeline_json_4kib", |b| {
        b.iter(|| black_box(decode_value(black_box(json_bytes), DecodeFormat::Auto, 1000, true, &NoopViewer).format))
    });
    c.bench_function("decode_pipeline_gzip_json", |b| {
        b.iter(|| black_box(decode_value(black_box(&gzip_json), DecodeFormat::Auto, 1000, true, &NoopViewer).format))
    });
    c.bench_function("decode_pipeline_hessian2_pojo", |b| {
        b.iter(|| black_box(decode_value(black_box(&hessian_pojo), DecodeFormat::Auto, 1000, true, &NoopViewer).format))
    });
    c.bench_function("decode_pipeline_binary_16kib_fallback", |b| {
        b.iter(|| black_box(decode_value(black_box(&binary_16k), DecodeFormat::Auto, 1000, true, &NoopViewer).format))
    });
}

criterion_group!(
    benches,
    bench_fuzzy,
    bench_rdb,
    bench_jsonpath,
    bench_key_segments,
    bench_single_child_expansion,
    bench_value_diff,
    bench_decode_pipeline
);
criterion_main!(benches);
