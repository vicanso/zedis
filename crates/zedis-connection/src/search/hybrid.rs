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

//! Hybrid search (`FT.HYBRID`, Redis 8.4+) and hybrid profiling
//! (`FT.PROFILE <index> HYBRID [LIMITED] QUERY ...`, Redis 8.8+).

#[cfg(target_family = "wasm")]
use crate::bridge::BridgeQuery as _;
use crate::error::Error;
use crate::floors;
use crate::reply;
use crate::server_db::ServerDb;
use redis::{Cmd, Value, cmd};

use super::{SearchHit, SearchResult, pretty_value, push_params};

type Result<T, E = Error> = std::result::Result<T, E>;

fn args_has_params(args: &[String]) -> bool {
    args.iter().any(|arg| arg.eq_ignore_ascii_case("PARAMS"))
}

fn hybrid_cmd(index: &str, args: &[String], params: &[(String, Vec<u8>)]) -> Result<Cmd> {
    if index.trim().is_empty() {
        return Err(Error::Invalid {
            message: "FT.HYBRID requires an index name".to_string(),
        });
    }
    if args.is_empty() {
        return Err(Error::Invalid {
            message: "FT.HYBRID requires query clauses after the index name".to_string(),
        });
    }
    let mut c = cmd("FT.HYBRID");
    c.arg(index);
    for arg in args {
        c.arg(arg.as_str());
    }
    if !params.is_empty() && !args_has_params(args) {
        push_params(&mut c, params);
    }
    Ok(c)
}

fn profile_hybrid_cmd(index: &str, limited: bool, args: &[String], params: &[(String, Vec<u8>)]) -> Result<Cmd> {
    if index.trim().is_empty() {
        return Err(Error::Invalid {
            message: "FT.PROFILE HYBRID requires an index name".to_string(),
        });
    }
    if args.is_empty() {
        return Err(Error::Invalid {
            message: "FT.PROFILE HYBRID requires query clauses after QUERY".to_string(),
        });
    }
    let mut c = cmd("FT.PROFILE");
    c.arg(index).arg("HYBRID");
    if limited {
        c.arg("LIMITED");
    }
    c.arg("QUERY");
    for arg in args {
        c.arg(arg.as_str());
    }
    if !params.is_empty() && !args_has_params(args) {
        push_params(&mut c, params);
    }
    Ok(c)
}

/// Execute `FT.HYBRID <index> <args...>` (Redis 8.4+, `floors::FT_HYBRID`).
pub async fn ft_hybrid(at: &ServerDb, index: &str, args: &[String]) -> Result<SearchResult> {
    ft_hybrid_with_params(at, index, args, &[]).await
}

/// Execute `FT.HYBRID <index> <args...> [PARAMS ...]` (Redis 8.4+, `floors::FT_HYBRID`).
pub async fn ft_hybrid_with_params(
    at: &ServerDb,
    index: &str,
    args: &[String],
    params: &[(String, Vec<u8>)],
) -> Result<SearchResult> {
    let client = at.client().await?;
    if !client.supports(floors::FT_HYBRID) {
        return Err(Error::Invalid {
            message: "FT.HYBRID requires Redis 8.4 or later".to_string(),
        });
    }
    let command = hybrid_cmd(index, args, params)?;
    let mut conn = client.connection();
    let value: Value = command.query_async(&mut conn).await?;
    parse_hybrid(&value).ok_or_else(|| Error::Invalid {
        message: format!("FT.HYBRID {index} returned unexpected shape"),
    })
}

/// Execute `FT.PROFILE <index> HYBRID [LIMITED] QUERY <args...>` (Redis 8.8+,
/// `floors::FT_PROFILE_HYBRID`) and return both the [`SearchResult`] and the
/// formatted execution profile tree.
pub async fn ft_profile_hybrid(
    at: &ServerDb,
    index: &str,
    limited: bool,
    args: &[String],
    params: &[(String, Vec<u8>)],
) -> Result<(SearchResult, String)> {
    let client = at.client().await?;
    if !client.supports(floors::FT_PROFILE_HYBRID) {
        return Err(Error::Invalid {
            message: "FT.PROFILE HYBRID requires Redis 8.8 or later".to_string(),
        });
    }
    let command = profile_hybrid_cmd(index, limited, args, params)?;
    let mut conn = client.connection();
    let value: Value = command.query_async(&mut conn).await?;
    parse_profile_hybrid(&value).ok_or_else(|| Error::Invalid {
        message: format!("FT.PROFILE {index} HYBRID returned unexpected shape"),
    })
}

fn value_as_field_string(v: &Value) -> String {
    reply::text(v).unwrap_or_else(|| reply::display(v))
}

fn push_hit_pair(sh: &mut SearchHit, key: String, val: Value) {
    match key.to_ascii_lowercase().as_str() {
        "__key" => {
            sh.doc_id = value_as_field_string(&val);
        }
        "id" => {
            if sh.doc_id.is_empty() {
                sh.doc_id = value_as_field_string(&val);
            }
        }
        "extra_attributes" | "values" => {
            if let Some(nested) = reply::pairs(&val) {
                for (fk, fv) in nested {
                    if fk.eq_ignore_ascii_case("__key") && sh.doc_id.is_empty() {
                        sh.doc_id = value_as_field_string(&fv);
                    } else {
                        sh.fields.push((fk, value_as_field_string(&fv)));
                    }
                }
            } else {
                sh.fields.push((key, value_as_field_string(&val)));
            }
        }
        _ => {
            sh.fields.push((key, value_as_field_string(&val)));
        }
    }
}

fn parse_hybrid_pairs(entries: Vec<(String, Value)>) -> Option<SearchResult> {
    let mut result = SearchResult::default();
    let mut saw_total = false;
    let mut saw_results = false;
    for (k, v) in entries {
        match k.to_ascii_lowercase().as_str() {
            "total_results" => {
                saw_total = true;
                result.total = reply::uint(&v).unwrap_or_default();
            }
            "results" => {
                saw_results = true;
                let items = match reply::unwrap_attribute(&v) {
                    Value::Array(items) | Value::Set(items) => items,
                    _ => continue,
                };
                for hit in items {
                    let Some(hit_pairs) = reply::pairs(hit) else {
                        continue;
                    };
                    let mut sh = SearchHit::default();
                    for (hk, hv) in hit_pairs {
                        push_hit_pair(&mut sh, hk, hv);
                    }
                    result.hits.push(sh);
                }
            }
            _ => {}
        }
    }
    if !saw_total && !saw_results {
        return None;
    }
    if !saw_total {
        result.total = result.hits.len() as u64;
    }
    Some(result)
}

fn array_pairs(items: &[Value]) -> Option<Vec<(String, Value)>> {
    if !items.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(items.len() / 2);
    for pair in items.chunks(2) {
        let [key, val] = pair else { return None };
        out.push((reply::text(key)?, reply::unwrap_attribute(val).clone()));
    }
    Some(out)
}

pub(super) fn parse_hybrid(value: &Value) -> Option<SearchResult> {
    let entries = reply::pairs(value)?;
    parse_hybrid_pairs(entries)
}

pub(super) fn parse_profile_hybrid(value: &Value) -> Option<(SearchResult, String)> {
    match reply::unwrap_attribute(value) {
        Value::Map(_) => {
            let entries = reply::pairs(value)?;
            let profile_val = entries
                .iter()
                .find(|(k, _)| k.to_ascii_lowercase().contains("profile"))
                .map(|(_, v)| v.clone())?;
            let result = parse_hybrid_pairs(entries)?;
            let mut out = String::new();
            pretty_value(&profile_val, 0, &mut out);
            if out.trim().is_empty() {
                return None;
            }
            Some((result, out))
        }
        Value::Array(items) => {
            // Redis 8.8/8.10 RESP2 appends the unnamed profile array at the end
            // of the flat key-value reply, making the outer array odd-length:
            // ["total_results", N, "results", [...], "warnings", [], "execution_time", "...", ["Shards", ...]].
            if items.len() >= 3 && !items.len().is_multiple_of(2) {
                let prefix = array_pairs(&items[..items.len() - 1])?;
                let result = parse_hybrid_pairs(prefix)?;
                let mut out = String::new();
                pretty_value(&items[items.len() - 1], 0, &mut out);
                if out.trim().is_empty() {
                    return None;
                }
                return Some((result, out));
            }
            // Defensive fallback for 2-element `[results, profile]` replies.
            if items.len() == 2 {
                let result = parse_hybrid(&items[0])?;
                let mut out = String::new();
                pretty_value(&items[1], 0, &mut out);
                if out.trim().is_empty() {
                    return None;
                }
                return Some((result, out));
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use redis::Arg;

    fn bs(s: &str) -> Value {
        Value::BulkString(s.as_bytes().to_vec())
    }

    fn cmd_args(c: &Cmd) -> Vec<Vec<u8>> {
        c.args_iter()
            .map(|a| match a {
                Arg::Simple(bytes) => bytes.to_vec(),
                _ => Vec::new(),
            })
            .collect()
    }

    #[test]
    fn builds_ft_hybrid_and_profile_hybrid_commands_with_separate_tokens() {
        let clauses: Vec<String> =
            shlex::split(r#"SEARCH "@title:redis" VSIM @vec $v KNN 2 K 10 COMBINE RRF 0"#).expect("valid shlex");
        let params = vec![("v".to_string(), vec![0, 0, 128, 63])];

        let hybrid = cmd_args(&hybrid_cmd("idx:docs", &clauses, &params).expect("hybrid cmd"));
        assert_eq!(
            &hybrid[..12],
            [
                b"FT.HYBRID".to_vec(),
                b"idx:docs".to_vec(),
                b"SEARCH".to_vec(),
                b"@title:redis".to_vec(),
                b"VSIM".to_vec(),
                b"@vec".to_vec(),
                b"$v".to_vec(),
                b"KNN".to_vec(),
                b"2".to_vec(),
                b"K".to_vec(),
                b"10".to_vec(),
                b"COMBINE".to_vec(),
            ]
        );
        assert_eq!(
            &hybrid[12..],
            [
                b"RRF".to_vec(),
                b"0".to_vec(),
                b"PARAMS".to_vec(),
                b"2".to_vec(),
                b"v".to_vec(),
                vec![0, 0, 128, 63],
            ]
        );

        let profile = cmd_args(&profile_hybrid_cmd("idx:docs", true, &clauses, &params).expect("profile cmd"));
        assert_eq!(
            &profile[..6],
            [
                b"FT.PROFILE".to_vec(),
                b"idx:docs".to_vec(),
                b"HYBRID".to_vec(),
                b"LIMITED".to_vec(),
                b"QUERY".to_vec(),
                b"SEARCH".to_vec(),
            ]
        );
        assert_eq!(profile.last(), Some(&vec![0, 0, 128, 63]));

        // Explicit PARAMS inside args is never duplicated.
        let mut with_explicit_params = clauses;
        with_explicit_params.extend([
            "PARAMS".to_string(),
            "2".to_string(),
            "v".to_string(),
            "raw".to_string(),
        ]);
        let raw_args = cmd_args(&hybrid_cmd("idx:docs", &with_explicit_params, &params).expect("hybrid cmd"));
        assert_eq!(
            raw_args.iter().filter(|a| a.as_slice() == b"PARAMS").count(),
            1,
            "PARAMS must not be appended twice"
        );
    }

    #[test]
    fn hybrid_command_validation_rejects_empty_index_or_clauses() {
        assert!(hybrid_cmd("", &["SEARCH".into(), "*".into()], &[]).is_err());
        assert!(hybrid_cmd("idx", &[], &[]).is_err());
        assert!(profile_hybrid_cmd("", false, &["SEARCH".into(), "*".into()], &[]).is_err());
        assert!(profile_hybrid_cmd("idx", false, &[], &[]).is_err());
    }

    #[test]
    fn parses_resp2_and_resp3_hybrid_replies() {
        let resp2 = Value::Array(vec![
            bs("total_results"),
            Value::Int(2),
            bs("results"),
            Value::Array(vec![
                Value::Array(vec![
                    bs("__key"),
                    bs("doc:1"),
                    bs("__score"),
                    bs("0.032258"),
                    bs("text_score"),
                    bs("1.25"),
                ]),
                Value::Array(vec![bs("title"), bs("hello")]),
            ]),
            bs("warnings"),
            Value::Array(vec![]),
            bs("execution_time"),
            bs("0.42"),
        ]);
        let r2 = parse_hybrid(&resp2).expect("parse RESP2 FT.HYBRID");
        assert_eq!(r2.total, 2);
        assert_eq!(r2.hits.len(), 2);
        assert_eq!(r2.hits[0].doc_id, "doc:1");
        assert_eq!(
            r2.hits[0].fields,
            vec![
                ("__score".to_string(), "0.032258".to_string()),
                ("text_score".to_string(), "1.25".to_string()),
            ]
        );
        // LOAD without __key omits doc_id cleanly while preserving loaded fields.
        assert_eq!(r2.hits[1].doc_id, "");
        assert_eq!(r2.hits[1].fields, vec![("title".to_string(), "hello".to_string())]);

        let resp3 = Value::Map(vec![
            (bs("total_results"), Value::Int(1)),
            (
                bs("results"),
                Value::Array(vec![Value::Map(vec![
                    (bs("__key"), bs("doc:9")),
                    (bs("__score"), Value::Double(0.75)),
                    (bs("vector_score"), Value::Double(0.91)),
                ])]),
            ),
            (bs("warnings"), Value::Array(vec![])),
            (bs("execution_time"), Value::Double(0.18)),
        ]);
        let r3 = parse_hybrid(&resp3).expect("parse RESP3 FT.HYBRID");
        assert_eq!(r3.total, 1);
        assert_eq!(r3.hits.len(), 1);
        assert_eq!(r3.hits[0].doc_id, "doc:9");
        assert_eq!(
            r3.hits[0].fields,
            vec![
                ("__score".to_string(), "0.75".to_string()),
                ("vector_score".to_string(), "0.91".to_string()),
            ]
        );
    }

    #[test]
    fn parses_resp2_and_resp3_profile_hybrid_replies() {
        // Redis 8.10 RESP2 shape: 8 key/value pairs + 9th unnamed profile array.
        let resp2 = Value::Array(vec![
            bs("total_results"),
            Value::Int(1),
            bs("results"),
            Value::Array(vec![Value::Array(vec![
                bs("__key"),
                bs("doc:1"),
                bs("__score"),
                bs("0.5"),
            ])]),
            bs("warnings"),
            Value::Array(vec![]),
            bs("execution_time"),
            bs("0.31"),
            Value::Array(vec![
                bs("Shards"),
                Value::Array(vec![Value::Array(vec![bs("Total profile time"), bs("0.20")])]),
                bs("Coordinator"),
                Value::Array(vec![bs("Total profile time"), bs("0.11")]),
            ]),
        ]);
        let (res2, tree2) = parse_profile_hybrid(&resp2).expect("parse RESP2 FT.PROFILE HYBRID");
        assert_eq!(res2.total, 1);
        assert_eq!(res2.hits[0].doc_id, "doc:1");
        assert!(tree2.contains("Shards"), "{tree2}");
        assert!(tree2.contains("Total profile time: 0.20"), "{tree2}");
        assert!(tree2.contains("Coordinator"), "{tree2}");

        // Redis 8.10 RESP3 shape: Map with "Profile" key alongside results.
        let resp3 = Value::Map(vec![
            (bs("total_results"), Value::Int(1)),
            (
                bs("results"),
                Value::Array(vec![Value::Map(vec![
                    (bs("__key"), bs("doc:2")),
                    (bs("__score"), Value::Double(0.9)),
                ])]),
            ),
            (bs("warnings"), Value::Array(vec![])),
            (bs("execution_time"), Value::Double(0.25)),
            (
                bs("Profile"),
                Value::Map(vec![
                    (
                        bs("Shards"),
                        Value::Array(vec![Value::Map(vec![(bs("Total profile time"), Value::Double(0.15))])]),
                    ),
                    (
                        bs("Coordinator"),
                        Value::Map(vec![(bs("Total profile time"), Value::Double(0.10))]),
                    ),
                ]),
            ),
        ]);
        let (res3, tree3) = parse_profile_hybrid(&resp3).expect("parse RESP3 FT.PROFILE HYBRID");
        assert_eq!(res3.total, 1);
        assert_eq!(res3.hits[0].doc_id, "doc:2");
        assert!(tree3.contains("Shards:"), "{tree3}");
        assert!(tree3.contains("Total profile time: 0.15"), "{tree3}");
        assert!(tree3.contains("Coordinator:"), "{tree3}");
    }
}
