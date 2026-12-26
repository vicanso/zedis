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

//! Bounded, type-aware value sampling over [`ServerDb`] (ADR 10).
//!
//! Shared by Value Search's inline preview and Bridge MCP's `inspect_key` so
//! neither issues unbounded `GET` or `HGETALL` calls against large keys.

use crate::array_ops::{self, ArrayEntry};
#[cfg(target_family = "wasm")]
use crate::bridge::BridgeQuery as _;
use crate::error::Error;
use crate::floors;
use crate::hash_fields::{hash_len, hash_scan};
use crate::keyspace::key_type_and_ttl;
use crate::list_ops::{list_len, list_range};
use crate::reply_format::redis_value_to_json;
use crate::server_db::ServerDb;
use crate::set_ops::{set_card, set_scan};
use crate::stream_ops::{StreamEntry, stream_len, stream_page};
use crate::string_ops::string_range;
use crate::zset_ops::{ScoredMember, zset_card, zset_range};
use redis::{Value, cmd};
use serde_json::Value as Json;

type Result<T, E = Error> = std::result::Result<T, E>;

/// Explicit sample bounds passed to [`sample_key_value`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySampleLimits {
    pub max_string_bytes: usize,
    pub max_items: usize,
    pub max_stream_items: usize,
    pub include_metadata: bool,
}

impl Default for KeySampleLimits {
    fn default() -> Self {
        Self {
            max_string_bytes: 512 * 1024,
            max_items: 200,
            max_stream_items: 50,
            include_metadata: false,
        }
    }
}

/// Raw bounded payload sampled from Redis without lossy UTF-8 flattening.
#[derive(Debug, Clone, PartialEq)]
pub enum SampledPayload {
    String(Vec<u8>),
    Hash(Vec<(Vec<u8>, Vec<u8>)>),
    List(Vec<Vec<u8>>),
    Set(Vec<Vec<u8>>),
    Zset(Vec<ScoredMember>),
    Stream(Vec<StreamEntry>),
    Json(Vec<u8>),
    Array(Vec<ArrayEntry>),
    InfoPairs(Vec<(String, Json)>),
    Unsupported(String),
}

/// Bounded snapshot of one key's type, optional metadata, and raw payload sample.
#[derive(Debug, Clone, PartialEq)]
pub struct KeySample {
    pub key: String,
    pub exists: bool,
    pub key_type: String,
    pub ttl_seconds: Option<i64>,
    pub memory_bytes: Option<i64>,
    pub encoding: Option<String>,
    pub length: Option<i64>,
    pub partial: bool,
    pub payload: SampledPayload,
}

struct SampleMeta {
    ttl_seconds: Option<i64>,
    memory_bytes: Option<i64>,
    encoding: Option<String>,
}

async fn read_metadata(at: &ServerDb, key: &str, ttl: i64, include_metadata: bool) -> SampleMeta {
    if !include_metadata {
        return SampleMeta {
            ttl_seconds: (ttl >= 0).then_some(ttl),
            memory_bytes: None,
            encoding: None,
        };
    }
    let mut conn = match at.connection().await {
        Ok(conn) => conn,
        Err(_) => {
            return SampleMeta {
                ttl_seconds: (ttl >= 0).then_some(ttl),
                memory_bytes: None,
                encoding: None,
            };
        }
    };
    let memory_bytes = cmd("MEMORY")
        .arg("USAGE")
        .arg(key)
        .arg("SAMPLES")
        .arg(0)
        .query_async::<i64>(&mut conn)
        .await
        .ok();
    let encoding = cmd("OBJECT")
        .arg("ENCODING")
        .arg(key)
        .query_async::<String>(&mut conn)
        .await
        .ok();
    SampleMeta {
        ttl_seconds: (ttl >= 0).then_some(ttl),
        memory_bytes,
        encoding,
    }
}

async fn info_pairs_payload(at: &ServerDb, command: &str, key: &str) -> SampledPayload {
    let Ok(mut conn) = at.connection().await else {
        return SampledPayload::InfoPairs(Vec::new());
    };
    let raw: Option<Value> = cmd(command).arg(key).query_async(&mut conn).await.ok();
    let Some(raw) = raw else {
        return SampledPayload::InfoPairs(Vec::new());
    };
    let pairs = match redis_value_to_json(&raw, true) {
        Json::Object(map) => map.into_iter().collect(),
        other => vec![("info".to_string(), other)],
    };
    SampledPayload::InfoPairs(pairs)
}

async fn sample_array_key(at: &ServerDb, key: &str, max_items: usize) -> Result<(Option<i64>, bool, SampledPayload)> {
    let client = at.client().await?;
    if !client.supports(floors::ARRAY) {
        return Ok((None, false, SampledPayload::Unsupported("array".to_string())));
    }
    let page = array_ops::array_page(at, key, 0, max_items.max(1)).await?;
    let partial = !page.done || page.info.count > page.entries.len();
    let length = i64::try_from(page.info.count).ok();
    Ok((length, partial, SampledPayload::Array(page.entries)))
}

async fn sample_typed_payload(
    at: &ServerDb,
    key: &str,
    key_type: &str,
    limits: KeySampleLimits,
) -> Result<(Option<i64>, bool, SampledPayload)> {
    match key_type {
        "string" => {
            let (slice, total) = string_range(at, key, 0, limits.max_string_bytes).await?;
            let partial = total > slice.len() as u64;
            let length = i64::try_from(total).ok();
            Ok((length, partial, SampledPayload::String(slice)))
        }
        "hash" => {
            let total = hash_len(at, key).await.ok();
            let (cursor, mut pairs) = hash_scan(at, key, None, 0, limits.max_items.max(1)).await?;
            let overflow = pairs.len() > limits.max_items;
            if overflow {
                pairs.truncate(limits.max_items);
            }
            let partial = cursor != 0 || overflow || total.is_some_and(|t| t > pairs.len());
            let length = total.and_then(|t| i64::try_from(t).ok());
            Ok((length, partial, SampledPayload::Hash(pairs)))
        }
        "list" => {
            let total = list_len(at, key).await.ok();
            let items = if limits.max_items == 0 {
                Vec::new()
            } else {
                list_range(at, key, 0, limits.max_items - 1).await?
            };
            let partial = total.is_some_and(|t| t > items.len());
            let length = total.and_then(|t| i64::try_from(t).ok());
            Ok((length, partial, SampledPayload::List(items)))
        }
        "set" => {
            let total = set_card(at, key).await.ok();
            let (cursor, mut members) = set_scan(at, key, None, 0, limits.max_items.max(1)).await?;
            let overflow = members.len() > limits.max_items;
            if overflow {
                members.truncate(limits.max_items);
            }
            let partial = cursor != 0 || overflow || total.is_some_and(|t| t > members.len());
            let length = total.and_then(|t| i64::try_from(t).ok());
            Ok((length, partial, SampledPayload::Set(members)))
        }
        "zset" => {
            let total = zset_card(at, key).await.ok();
            let items = if limits.max_items == 0 {
                Vec::new()
            } else {
                zset_range(at, key, false, 0, limits.max_items - 1).await?
            };
            let partial = total.is_some_and(|t| t > items.len());
            let length = total.and_then(|t| i64::try_from(t).ok());
            Ok((length, partial, SampledPayload::Zset(items)))
        }
        "stream" => {
            let total = stream_len(at, key).await.ok();
            let (entries, overflow) = if limits.max_stream_items == 0 {
                (Vec::new(), false)
            } else {
                let (_, mut entries) =
                    stream_page(at, key, None, limits.max_stream_items.saturating_add(1), false).await?;
                let overflow = entries.len() > limits.max_stream_items;
                if overflow {
                    entries.truncate(limits.max_stream_items);
                }
                (entries, overflow)
            };
            let partial = overflow || total.is_some_and(|t| t > entries.len());
            let length = total.and_then(|t| i64::try_from(t).ok());
            Ok((length, partial, SampledPayload::Stream(entries)))
        }
        "ReJSON-RL" | "json" => {
            let raw: Option<Vec<u8>> = cmd("JSON.GET")
                .arg(key)
                .query_async(&mut at.connection().await?)
                .await
                .ok();
            let mut bytes = raw.unwrap_or_default();
            let partial = bytes.len() > limits.max_string_bytes;
            if partial {
                bytes.truncate(limits.max_string_bytes);
            }
            Ok((None, partial, SampledPayload::Json(bytes)))
        }
        "array" => sample_array_key(at, key, limits.max_items).await,
        "vectorset" => {
            let length: Option<i64> = cmd("VCARD")
                .arg(key)
                .query_async(&mut at.connection().await?)
                .await
                .ok();
            let payload = info_pairs_payload(at, "VINFO", key).await;
            Ok((length, false, payload))
        }
        "TSDB-TYPE" => Ok((None, false, info_pairs_payload(at, "TS.INFO", key).await)),
        "MBbloom--" => Ok((None, false, info_pairs_payload(at, "BF.INFO", key).await)),
        "MBbloomCF" => Ok((None, false, info_pairs_payload(at, "CF.INFO", key).await)),
        "CMSk-TYPE" | "CMSk--" => Ok((None, false, info_pairs_payload(at, "CMS.INFO", key).await)),
        "TopK-TYPE" => Ok((None, false, info_pairs_payload(at, "TOPK.INFO", key).await)),
        "TDIS-TYPE" => Ok((None, false, info_pairs_payload(at, "TDIGEST.INFO", key).await)),
        other => Ok((None, false, SampledPayload::Unsupported(other.to_string()))),
    }
}

/// Captures a bounded [`KeySample`] for `key`, respecting `limits` so giant
/// strings and containers never load unbounded payloads.
pub async fn sample_key_value(at: &ServerDb, key: &str, limits: KeySampleLimits) -> Result<KeySample> {
    let (key_type, ttl) = key_type_and_ttl(at, key).await?;
    if key_type == "none" || ttl == -2 {
        return Ok(KeySample {
            key: key.to_string(),
            exists: false,
            key_type,
            ttl_seconds: None,
            memory_bytes: None,
            encoding: None,
            length: None,
            partial: false,
            payload: SampledPayload::Unsupported("none".to_string()),
        });
    }

    let meta = read_metadata(at, key, ttl, limits.include_metadata).await;
    let (length, partial, payload) = sample_typed_payload(at, key, &key_type, limits).await?;

    Ok(KeySample {
        key: key.to_string(),
        exists: true,
        key_type,
        ttl_seconds: meta.ttl_seconds,
        memory_bytes: meta.memory_bytes,
        encoding: meta.encoding,
        length,
        partial,
        payload,
    })
}

/// Renders a bounded [`KeySample`] into plain text via [`zedis_core::codec::decode_summary`].
pub fn format_key_sample_text(sample: &KeySample) -> String {
    if !sample.exists {
        return "(key does not exist)".to_string();
    }
    match &sample.payload {
        SampledPayload::String(bytes) => zedis_core::codec::decode_summary(bytes).1,
        SampledPayload::Hash(pairs) => pairs
            .iter()
            .map(|(f, v)| {
                format!(
                    "{}: {}",
                    String::from_utf8_lossy(f),
                    zedis_core::codec::decode_summary(v).1
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        SampledPayload::List(items) | SampledPayload::Set(items) => items
            .iter()
            .map(|item| zedis_core::codec::decode_summary(item).1)
            .collect::<Vec<_>>()
            .join("\n"),
        SampledPayload::Zset(items) => items
            .iter()
            .map(|(m, s)| format!("{} ({s})", zedis_core::codec::decode_summary(m).1))
            .collect::<Vec<_>>()
            .join("\n"),
        SampledPayload::Stream(entries) => entries
            .iter()
            .map(|(id, fields)| {
                let pairs: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", zedis_core::codec::decode_summary(v).1))
                    .collect();
                format!("{id} -> {{{}}}", pairs.join(", "))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        SampledPayload::Json(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        SampledPayload::Array(entries) => entries
            .iter()
            .map(|entry| {
                format!(
                    "[{}] {}",
                    entry.index,
                    zedis_core::codec::decode_summary(&entry.value).1
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        SampledPayload::InfoPairs(pairs) => {
            let map: serde_json::Map<String, Json> = pairs.iter().cloned().collect();
            serde_json::to_string_pretty(&Json::Object(map)).unwrap_or_default()
        }
        SampledPayload::Unsupported(other) => format!("(type: {other} — open in editor to view)"),
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;
    use crate::config::RedisServer;
    use crate::{ScriptedRespCarrier, register_test_server, resp_array, resp_bulk};
    use futures::executor::block_on;

    #[test]
    fn sample_key_value_uses_bounded_reads_never_get_or_hgetall() {
        let carrier = ScriptedRespCarrier::standalone("8.8.0");
        let guard = register_test_server(RedisServer::default(), carrier.clone());
        let at = ServerDb::new(guard.server_id(), 0);

        // String key uses STRLEN + GETRANGE (never GET).
        carrier.enqueue_reply(&["TYPE", "s:big"], resp_bulk(b"string"));
        carrier.enqueue_reply(&["TTL", "s:big"], b":120\r\n");
        carrier.enqueue_reply(&["STRLEN", "s:big"], b":10\r\n");
        carrier.enqueue_reply(&["GETRANGE", "s:big"], resp_bulk(b"hello"));

        let s_sample = block_on(sample_key_value(
            &at,
            "s:big",
            KeySampleLimits {
                max_string_bytes: 5,
                max_items: 10,
                max_stream_items: 10,
                include_metadata: false,
            },
        ))
        .expect("string sample");
        assert!(s_sample.partial);
        assert_eq!(s_sample.length, Some(10));
        assert_eq!(s_sample.ttl_seconds, Some(120));
        assert_eq!(s_sample.payload, SampledPayload::String(b"hello".to_vec()));

        // Hash key uses HLEN + HSCAN (never HGETALL).
        carrier.enqueue_reply(&["TYPE", "h:big"], resp_bulk(b"hash"));
        carrier.enqueue_reply(&["TTL", "h:big"], b":-1\r\n");
        carrier.enqueue_reply(&["HLEN", "h:big"], b":1\r\n");
        carrier.enqueue_reply(
            &["HSCAN", "h:big"],
            resp_array(&[
                resp_bulk(b"0").as_slice(),
                resp_array(&[resp_bulk(b"f1").as_slice(), resp_bulk(b"v1").as_slice()]).as_slice(),
            ]),
        );

        let h_sample = block_on(sample_key_value(&at, "h:big", KeySampleLimits::default())).expect("hash sample");
        assert!(!h_sample.partial);
        assert_eq!(
            h_sample.payload,
            SampledPayload::Hash(vec![(b"f1".to_vec(), b"v1".to_vec())])
        );

        // Array key uses ARINFO + ARSCAN gated by floors::ARRAY.
        carrier.enqueue_reply(&["TYPE", "arr:1"], resp_bulk(b"array"));
        carrier.enqueue_reply(&["TTL", "arr:1"], b":-1\r\n");
        carrier.enqueue_reply(
            &["ARINFO", "arr:1"],
            resp_array(&[
                resp_bulk(b"count").as_slice(),
                b":1\r\n",
                resp_bulk(b"len").as_slice(),
                b":1\r\n",
            ]),
        );
        carrier.enqueue_reply(
            &["ARSCAN", "arr:1"],
            resp_array(&[resp_array(&[b":0\r\n", resp_bulk(b"elem0").as_slice()]).as_slice()]),
        );
        let a_sample = block_on(sample_key_value(&at, "arr:1", KeySampleLimits::default())).expect("array sample");
        assert!(!a_sample.partial);
        assert_eq!(
            a_sample.payload,
            SampledPayload::Array(vec![ArrayEntry {
                index: 0,
                value: b"elem0".to_vec()
            }])
        );

        let cmds: Vec<String> = carrier
            .recorded_commands()
            .into_iter()
            .map(|parts| parts.join(" "))
            .collect();
        assert!(
            !cmds.iter().any(|c| c.starts_with("GET ")),
            "must never send GET: {cmds:?}"
        );
        assert!(
            !cmds.iter().any(|c| c.starts_with("HGETALL ")),
            "must never send HGETALL: {cmds:?}"
        );
        assert!(cmds.iter().any(|c| c.starts_with("GETRANGE s:big")), "{cmds:?}");
        assert!(cmds.iter().any(|c| c.starts_with("HSCAN h:big")), "{cmds:?}");
        assert!(cmds.iter().any(|c| c.starts_with("ARSCAN arr:1")), "{cmds:?}");
    }

    #[test]
    fn stream_sampling_distinguishes_exact_boundary_from_overflow() {
        let carrier = ScriptedRespCarrier::standalone("8.8.0");
        let guard = register_test_server(RedisServer::default(), carrier.clone());
        let at = ServerDb::new(guard.server_id(), 0);

        let stream_entries = |count: usize| {
            let entries: Vec<Vec<u8>> = (1..=count)
                .map(|i| {
                    let id = format!("{i}-0");
                    resp_array(&[
                        resp_bulk(id.as_bytes()).as_slice(),
                        resp_array(&[resp_bulk(b"f").as_slice(), resp_bulk(b"v").as_slice()]).as_slice(),
                    ])
                })
                .collect();
            let refs: Vec<&[u8]> = entries.iter().map(Vec::as_slice).collect();
            resp_array(&refs)
        };

        // Exact boundary: XLEN == max_stream_items (2) -> XRANGE COUNT 3 returns 2 entries -> partial = false.
        carrier.enqueue_reply(&["TYPE", "st:exact"], resp_bulk(b"stream"));
        carrier.enqueue_reply(&["TTL", "st:exact"], b":-1\r\n");
        carrier.enqueue_reply(&["XLEN", "st:exact"], b":2\r\n");
        carrier.enqueue_reply(&["XRANGE", "st:exact"], stream_entries(2));

        let exact = block_on(sample_key_value(
            &at,
            "st:exact",
            KeySampleLimits {
                max_string_bytes: 1024,
                max_items: 10,
                max_stream_items: 2,
                include_metadata: false,
            },
        ))
        .expect("exact stream sample");
        assert!(!exact.partial, "XLEN == max_stream_items must not mark partial");
        assert_eq!(exact.length, Some(2));
        match &exact.payload {
            SampledPayload::Stream(entries) => assert_eq!(entries.len(), 2),
            other => panic!("expected stream payload, got {other:?}"),
        }

        // Overflow: XLEN == 3, max_stream_items == 2 -> XRANGE COUNT 3 returns 3 entries -> truncated to 2, partial = true.
        carrier.enqueue_reply(&["TYPE", "st:over"], resp_bulk(b"stream"));
        carrier.enqueue_reply(&["TTL", "st:over"], b":-1\r\n");
        carrier.enqueue_reply(&["XLEN", "st:over"], b":3\r\n");
        carrier.enqueue_reply(&["XRANGE", "st:over"], stream_entries(3));

        let over = block_on(sample_key_value(
            &at,
            "st:over",
            KeySampleLimits {
                max_string_bytes: 1024,
                max_items: 10,
                max_stream_items: 2,
                include_metadata: false,
            },
        ))
        .expect("overflow stream sample");
        assert!(over.partial, "XLEN > max_stream_items must mark partial");
        assert_eq!(over.length, Some(3));
        match &over.payload {
            SampledPayload::Stream(entries) => assert_eq!(entries.len(), 2),
            other => panic!("expected stream payload, got {other:?}"),
        }

        let xrange_cmds: Vec<Vec<String>> = carrier
            .recorded_commands()
            .into_iter()
            .filter(|args| args.first().map(String::as_str) == Some("XRANGE"))
            .collect();
        assert_eq!(xrange_cmds[0].last().map(String::as_str), Some("3"));
        assert_eq!(xrange_cmds[1].last().map(String::as_str), Some("3"));
    }
}
