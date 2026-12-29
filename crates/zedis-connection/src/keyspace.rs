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

//! Keys as the key tree and the key header see them: scanned, typed, sized,
//! renamed, given a TTL, created, deleted — one at a time or by the prefix.
//!
//! What happens *inside* a key's value is the business of the module for its
//! type (`hash_fields.rs`, `list_ops.rs`, …, `key_ops.rs` for the one-shot
//! operations of the key menu).

#[cfg(target_family = "wasm")]
use crate::bridge::{BridgePipeline as _, BridgeQuery as _};
use crate::conn::RedisAsyncConn;
use crate::error::Error;
use crate::floors;
use crate::manager::{ExpireCondition, HeatMetric, HeatProbe};
use crate::reply::is_cross_slot;
use crate::server_db::ServerDb;
use futures::stream::{self, StreamExt};
use redis::{FromRedisValue, Value, cmd, pipe};
use regex::Regex;
use tracing::{debug, warn};

type Result<T, E = Error> = std::result::Result<T, E>;

/// Keys matched per `SCAN` round when an operation walks a whole prefix.
const PREFIX_SCAN_COUNT: u64 = 1_000;
/// Rounds a prefix walk makes before it stops: it bounds one click, and what
/// is left is reached by clicking again.
const PREFIX_SCAN_ROUNDS: usize = 100;
/// The same bound for a delete — and for the count that precedes it, which
/// has to make the same walk or the confirmation would show one number and
/// the click remove another. Wider than the TTL walk's: a delete is the
/// operation people run on a whole prefix, and a click that leaves most of
/// it standing is the surprise the confirmation exists to prevent.
const DELETE_SCAN_ROUNDS: usize = 200;
/// Keys `MEMORY USAGE` is asked about when a prefix is sized before it is
/// deleted: enough for an average, few enough that the question costs
/// nothing next to the walk.
const MEMORY_SAMPLE: usize = 32;
/// `TYPE` commands per pipeline when typing a page of keys.
const TYPE_PIPELINE_CHUNK: usize = 500;
/// `TYPE` commands in flight on a cluster, where keys cannot be pipelined
/// across nodes.
const TYPE_CONCURRENCY: usize = 100;

/// A page of a scan: the cursors to continue from (one per master — all zero
/// when the scan is complete) and `(key, type, ttl)` rows.
pub type ScanPage = (Vec<u64>, Vec<(String, String, i64)>);

/// One round of the key tree's scan; `cursors` is `None` to start one.
///
/// `name_filter` is the keyword box read as a regex: the names `pattern`
/// let through are narrowed by it here, since `SCAN` has no regex, and only
/// the ones kept are asked their type and TTL. A round can therefore answer
/// no rows and cursors that are not done — the caller pages on, as it does
/// for a `MATCH` that is sparse.
pub async fn scan_page(
    at: &ServerDb,
    cursors: Option<Vec<u64>>,
    pattern: &str,
    count: u64,
    with_ttl: bool,
    type_filter: Option<&str>,
    name_filter: Option<&Regex>,
) -> Result<ScanPage> {
    at.client()
        .await?
        .scan_matching(cursors, pattern, count, with_ttl, type_filter, name_filter)
        .await
}

/// `TYPE` of every key, in order. Pipelined where one connection reaches
/// every key; on a cluster the keys live on different nodes, so they go out
/// concurrently instead, and a key whose `TYPE` fails reads as `""`.
pub async fn key_types(at: &ServerDb, keys: Vec<String>) -> Result<Vec<String>> {
    let client = at.client().await?;
    let conn = client.connection();
    if client.is_cluster() {
        return Ok(stream::iter(keys)
            .map(|key| {
                let mut conn = conn.clone();
                async move {
                    cmd("TYPE")
                        .arg(&key)
                        .query_async::<String>(&mut conn)
                        .await
                        .unwrap_or_default()
                }
            })
            .buffered(TYPE_CONCURRENCY)
            .collect()
            .await);
    }
    let mut conn = conn;
    let mut types = Vec::with_capacity(keys.len());
    for chunk in keys.chunks(TYPE_PIPELINE_CHUNK) {
        let mut pipeline = pipe();
        for key in chunk {
            pipeline.cmd("TYPE").arg(key);
        }
        let answered: Vec<String> = pipeline.query_async(&mut conn).await?;
        types.extend(answered);
    }
    Ok(types)
}

/// `TYPE` and `TTL` of one key, in one round trip. A TTL of `-2` is the
/// server saying the key is not there.
pub async fn key_type_and_ttl(at: &ServerDb, key: &str) -> Result<(String, i64)> {
    Ok(pipe()
        .cmd("TYPE")
        .arg(key)
        .cmd("TTL")
        .arg(key)
        .query_async(&mut at.connection().await?)
        .await?)
}

/// What the key weighs: `MEMORY USAGE`, or the cheaper exact answer its type
/// has (`STRLEN`).
pub async fn key_memory_usage(at: &ServerDb, key: &str, key_type: &str) -> Result<u64> {
    at.client().await?.memory_usage(key, key_type).await
}

/// The header's decorations: `OBJECT ENCODING` (when asked for) and whichever
/// of `OBJECT FREQ` / `IDLETIME` the eviction policy makes meaningful. Never
/// fails — a server without them simply has no chip.
pub async fn key_object_meta(at: &ServerDb, key: &str, with_encoding: bool, heat: HeatProbe) -> (String, HeatMetric) {
    match at.client().await {
        Ok(client) => client.object_meta(key, with_encoding, heat).await,
        Err(e) => {
            debug!(key, error = %e, "object meta skipped");
            (String::new(), HeatMetric::default())
        }
    }
}

/// `DUMP key`.
pub async fn dump_key(at: &ServerDb, key: &str) -> Result<Vec<u8>> {
    Ok(cmd("DUMP").arg(key).query_async(&mut at.connection().await?).await?)
}

/// What the recycle bin keeps of a key about to be deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySnapshot {
    /// The `DUMP` payload, as `RESTORE` takes it back.
    pub payload: Vec<u8>,
    /// `PTTL` at the time: `-1` for no expiry.
    pub pttl_ms: i64,
}

/// `DUMP` + `PTTL` of a key, for the recycle bin — or `None`, with the reason
/// logged, whenever there is nothing worth keeping: the value is estimated
/// (`MEMORY USAGE`, asked *before* the `DUMP` so a huge value is never
/// serialised just to be thrown away) or measured to be over its cap, the key
/// is already gone, or `DUMP` failed. Never an error: the bin is a safety net
/// and must not turn a working delete into a failed one.
pub async fn snapshot_key(at: &ServerDb, key: &str, max_memory: i64, max_payload: usize) -> Option<KeySnapshot> {
    let conn = &mut match at.connection().await {
        Ok(conn) => conn,
        Err(e) => {
            warn!(key, error = %e, "trash: no connection, deleting permanently");
            return None;
        }
    };
    match cmd("MEMORY")
        .arg("USAGE")
        .arg(key)
        .query_async::<Option<i64>>(conn)
        .await
    {
        Ok(Some(estimated)) if estimated > max_memory => {
            warn!(key, estimated, "trash: value too large, deleting permanently");
            return None;
        }
        // Nil: the key is already gone; the DUMP below settles it.
        Ok(_) => {}
        Err(e) => debug!(key, error = %e, "trash: MEMORY USAGE unavailable, relying on post-DUMP cap"),
    }
    let payload: Option<Vec<u8>> = match cmd("DUMP").arg(key).query_async(conn).await {
        Ok(payload) => payload,
        Err(e) => {
            warn!(key, error = %e, "trash: DUMP failed, deleting permanently");
            return None;
        }
    };
    // Nil reply: the key vanished between the delete request and now.
    let payload = payload?;
    if payload.len() > max_payload {
        warn!(
            key,
            size = payload.len(),
            "trash: payload too large, deleting permanently"
        );
        return None;
    }
    let pttl_ms: i64 = cmd("PTTL").arg(key).query_async(conn).await.unwrap_or(-1);
    Some(KeySnapshot { payload, pttl_ms })
}

/// `DEL key`.
pub async fn delete_key(at: &ServerDb, key: &str) -> Result<()> {
    Ok(cmd("DEL").arg(key).query_async(&mut at.connection().await?).await?)
}

/// `DELEX key IFDEQ <digest>` — conditionally deletes a string key only when
/// its server-side XXH3-64 hex digest matches `digest` (Redis 8.4+, see
/// [`floors::DELEX`]). Returns `true` when deleted (`1`), `false` when the key
/// was absent or its value changed (`0`).
pub async fn delete_key_if_digest_eq(at: &ServerDb, key: &str, digest: &str) -> Result<bool> {
    let client = at.client().await?;
    if !client.supports_delex() {
        return Err(Error::Invalid {
            message: "DELEX requires Redis 8.4+".to_string(),
        });
    }
    let mut conn = client.connection();
    let deleted: i64 = cmd("DELEX")
        .arg(key)
        .arg("IFDEQ")
        .arg(digest)
        .query_async(&mut conn)
        .await?;
    Ok(deleted > 0)
}

/// Delete the given keys, wherever in a cluster each one lives (`UNLINK`
/// where the server has it).
pub async fn delete_keys(at: &ServerDb, keys: Vec<String>) -> Result<()> {
    at.client().await?.unlike_keys_scattered(keys).await
}

/// Delete every key matching `pattern`: scan a round, delete what it found,
/// again — bounded, so one click cannot run for ever on a huge prefix.
/// What one pass over a prefix reaches — the answer to "delete this
/// folder?" before it is asked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrefixImpact {
    /// Keys the pass matched.
    pub keys: u64,
    /// Whether the cursors came back to zero. `false` means the pass stopped
    /// at its round limit and the prefix holds more than `keys`.
    pub complete: bool,
    /// `MEMORY USAGE` over up to [`MEMORY_SAMPLE`] of the matched keys —
    /// (keys asked, bytes) — or `None` where the server would not say.
    pub sampled: Option<(u64, u64)>,
}

impl PrefixImpact {
    /// The prefix's size, scaled up from the sample; `None` without one.
    pub fn estimated_bytes(&self) -> Option<u64> {
        let (asked, bytes) = self.sampled.filter(|(asked, _)| *asked > 0)?;
        Some((bytes as f64 / asked as f64 * self.keys as f64) as u64)
    }
}

/// What [`delete_keys_matching`] would reach: the same walk, counting
/// instead of deleting. The number is the pass's, not the prefix's — a
/// walk that stops at its round limit says so in `complete` — so what the
/// confirmation shows is what the click does.
pub async fn count_keys_matching(at: &ServerDb, pattern: &str) -> Result<PrefixImpact> {
    let client = at.client().await?;
    let mut cursors: Option<Vec<u64>> = None;
    let mut keys = 0u64;
    let mut complete = false;
    let mut sample: Vec<String> = Vec::new();
    for _ in 0..DELETE_SCAN_ROUNDS {
        let (next, keys_per_node) = client.scan_nodes(cursors, pattern, PREFIX_SCAN_COUNT, None).await?;
        for node_keys in keys_per_node {
            keys += node_keys.len() as u64;
            let room = MEMORY_SAMPLE.saturating_sub(sample.len());
            sample.extend(node_keys.into_iter().take(room));
        }
        if next.iter().sum::<u64>() == 0 {
            complete = true;
            break;
        }
        cursors = Some(next);
    }
    let sampled = if client.supports(floors::MEMORY_USAGE) {
        sample_memory(at, &sample).await
    } else {
        None
    };
    Ok(PrefixImpact {
        keys,
        complete,
        sampled,
    })
}

/// `MEMORY USAGE` over `keys`: (keys asked, bytes), or `None` when the
/// server refuses — a proxy without the command, an ACL without `@memory`.
/// Never an error: a count without a size is still a count.
async fn sample_memory(at: &ServerDb, keys: &[String]) -> Option<(u64, u64)> {
    if keys.is_empty() {
        return None;
    }
    let client = at.client().await.ok()?;
    let rows = match client
        .pipeline_per_key(keys, |key| {
            let mut p = pipe();
            p.cmd("MEMORY").arg("USAGE").arg(key);
            p
        })
        .await
    {
        Ok(rows) => rows,
        Err(e) => {
            debug!(error = %e, "MEMORY USAGE unavailable, the prefix goes unsized");
            return None;
        }
    };
    let (mut asked, mut bytes) = (0u64, 0u64);
    for row in rows {
        match row.first() {
            Some(Value::Nil) | None => {}
            Some(value) => match u64::from_redis_value_ref(value) {
                Ok(size) => {
                    asked += 1;
                    bytes += size;
                }
                Err(e) => {
                    debug!(error = %e, "MEMORY USAGE reply unreadable, the prefix goes unsized");
                    return None;
                }
            },
        }
    }
    (asked > 0).then_some((asked, bytes))
}

/// `UNLINK` every key matching `pattern`, over at most
/// [`DELETE_SCAN_ROUNDS`] SCAN rounds. `true` when the walk reached the end
/// of the keyspace; `false` when the round limit stopped it, so keys may be
/// left — which the caller must not report as all gone.
pub async fn delete_keys_matching(at: &ServerDb, pattern: &str) -> Result<bool> {
    let client = at.client().await?;
    let mut cursors: Option<Vec<u64>> = None;
    for _ in 0..DELETE_SCAN_ROUNDS {
        let (next, keys_per_node) = client.scan_nodes(cursors, pattern, PREFIX_SCAN_COUNT, None).await?;
        client.unlike_keys(keys_per_node).await?;
        if next.iter().sum::<u64>() == 0 {
            return Ok(true);
        }
        cursors = Some(next);
    }
    Ok(false)
}

/// Cross-slot fallback when `RENAME` / `RENAMENX` is refused on a cluster
/// because `old` and `new` hash to different slots: `PTTL` + `DUMP` on the
/// source slot, `RESTORE` (with `REPLACE` only when `overwrite`) on the
/// target slot, and `DEL` on the source slot only after `RESTORE` succeeds.
async fn rename_key_cross_slot(conn: &mut RedisAsyncConn, old: &str, new: &str, overwrite: bool) -> Result<bool> {
    let (pttl_ms, payload): (i64, Option<Vec<u8>>) = pipe()
        .cmd("PTTL")
        .arg(old)
        .cmd("DUMP")
        .arg(old)
        .query_async(conn)
        .await?;
    let Some(payload) = payload else {
        return Err(Error::from(redis::RedisError::from((
            redis::ErrorKind::Server(redis::ServerErrorKind::ResponseError),
            "ERR no such key",
        ))));
    };
    let mut restore = cmd("RESTORE");
    restore.arg(new).arg(pttl_ms.max(0)).arg(&payload);
    if overwrite {
        restore.arg("REPLACE");
    }
    match restore.query_async::<()>(conn).await {
        Ok(()) => {}
        Err(err) if !overwrite && err.to_string().contains("BUSYKEY") => {
            return Ok(false);
        }
        Err(err) => return Err(err.into()),
    }
    let _: () = cmd("DEL").arg(old).query_async(conn).await?;
    Ok(true)
}

/// `RENAME`, or `RENAMENX` unless `overwrite` — then `false` means the new
/// name is taken and nothing moved. On a cluster where `old` and `new` hash
/// to different slots (`CrossSlot`), falls back to `PTTL` + `DUMP` →
/// `RESTORE` → `DEL`.
pub async fn rename_key(at: &ServerDb, old: &str, new: &str, overwrite: bool) -> Result<bool> {
    let conn = &mut at.connection().await?;
    let res: std::result::Result<bool, redis::RedisError> = if overwrite {
        cmd("RENAME")
            .arg(old)
            .arg(new)
            .query_async::<()>(conn)
            .await
            .map(|()| true)
    } else {
        cmd("RENAMENX")
            .arg(old)
            .arg(new)
            .query_async::<i64>(conn)
            .await
            .map(|renamed| renamed == 1)
    };
    match res {
        Ok(renamed) => Ok(renamed),
        Err(err) if is_cross_slot(&err) => rename_key_cross_slot(conn, old, new, overwrite).await,
        Err(err) => Err(err.into()),
    }
}

/// Refuse a duration `EXPIRE` of zero. `EXPIRE key 0` sets a TTL already in
/// the past, which the server answers by deleting the key — never what a TTL
/// field meant. Every duration `EXPIRE` this crate sends passes here, so a
/// caller that let a zero through fails instead of deleting data.
pub(crate) fn expire_seconds(seconds: u64) -> Result<u64> {
    if seconds == 0 {
        return Err(Error::Invalid {
            message: "a TTL must be at least 1 second: EXPIRE with 0 deletes the key".to_string(),
        });
    }
    Ok(seconds)
}

/// `EXPIRE key seconds`.
pub async fn expire_key(at: &ServerDb, key: &str, seconds: u64) -> Result<()> {
    let seconds = expire_seconds(seconds)?;
    Ok(cmd("EXPIRE")
        .arg(key)
        .arg(seconds)
        .query_async(&mut at.connection().await?)
        .await?)
}

/// `EXPIREAT key unix-seconds`.
pub async fn expire_key_at(at: &ServerDb, key: &str, unix_secs: i64) -> Result<()> {
    Ok(cmd("EXPIREAT")
        .arg(key)
        .arg(unix_secs)
        .query_async(&mut at.connection().await?)
        .await?)
}

/// `PERSIST key` — drop the expiry. Redis answers 1 if a TTL was removed,
/// 0 if the key is missing or already persistent; both are success here,
/// matching [`expire_key`]'s ignore of the integer reply. Folders and
/// multi-select go through [`set_keys_ttl`] with `ttl_secs = None`.
pub async fn persist_key(at: &ServerDb, key: &str) -> Result<()> {
    Ok(cmd("PERSIST").arg(key).query_async(&mut at.connection().await?).await?)
}

/// Batch TTL target: either persist (`PERSIST`) or expire within an inclusive
/// `[min, max]` second range (sampled independently per key to avoid thundering
/// herd expirations).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtlTarget {
    Persist,
    Seconds { min: u64, max: u64 },
}

/// Set (or, with `None`, remove) the TTL of each key; one answer per key, in
/// order — `false` where `condition` (`NX` / `XX` / `GT` / `LT`) held it back
/// or the key is gone.
pub async fn set_keys_ttl(
    at: &ServerDb,
    keys: Vec<String>,
    ttl_secs: Option<u64>,
    condition: Option<ExpireCondition>,
) -> Result<Vec<bool>> {
    at.client()
        .await?
        .set_ttl_keys_scattered(keys, ttl_secs, condition)
        .await
}

/// [`set_keys_ttl`] with a jitter-capable [`TtlTarget`], returning `Some(applied_ttl)`
/// for each key changed (`-1` when persisted) and `None` when skipped/missing.
pub async fn set_keys_ttl_target(
    at: &ServerDb,
    keys: Vec<String>,
    target: TtlTarget,
    condition: Option<ExpireCondition>,
) -> Result<Vec<Option<i64>>> {
    at.client()
        .await?
        .set_ttl_keys_target_scattered(keys, target, condition)
        .await
}

/// [`set_keys_ttl`] for every key matching `pattern`: the keys it changed,
/// and how many it left alone. Bounded like [`delete_keys_matching`].
pub async fn set_ttl_matching(
    at: &ServerDb,
    pattern: &str,
    ttl_secs: Option<u64>,
    condition: Option<ExpireCondition>,
) -> Result<(Vec<String>, usize)> {
    let target = match ttl_secs {
        Some(secs) => TtlTarget::Seconds { min: secs, max: secs },
        None => TtlTarget::Persist,
    };
    let (changed, skipped) = set_ttl_matching_target(at, pattern, target, condition).await?;
    Ok((changed.into_iter().map(|(k, _)| k).collect(), skipped))
}

/// [`set_keys_ttl_target`] for every key matching `pattern`: `(key, applied_ttl)`
/// pairs for keys that changed, plus the skipped count. Bounded like [`delete_keys_matching`].
pub async fn set_ttl_matching_target(
    at: &ServerDb,
    pattern: &str,
    target: TtlTarget,
    condition: Option<ExpireCondition>,
) -> Result<(Vec<(String, i64)>, usize)> {
    let client = at.client().await?;
    let mut cursors: Option<Vec<u64>> = None;
    let mut changed = Vec::new();
    let mut skipped = 0usize;
    for _ in 0..PREFIX_SCAN_ROUNDS {
        let (next, keys_per_node) = client.scan_nodes(cursors, pattern, PREFIX_SCAN_COUNT, None).await?;
        let keys: Vec<String> = keys_per_node.into_iter().flatten().collect();
        let applied = client
            .set_ttl_keys_target_scattered(keys.clone(), target, condition)
            .await?;
        for (key, outcome) in keys.into_iter().zip(applied) {
            if let Some(ttl) = outcome {
                changed.push((key, ttl));
            } else {
                skipped += 1;
            }
        }
        if next.iter().sum::<u64>() == 0 {
            break;
        }
        cursors = Some(next);
    }
    Ok((changed, skipped))
}

/// Create a key by running its type's first write (`SET k v`, `HSET k f v`,
/// `RPUSH k item`, …) and, when given, `EXPIRE`. `false` — and nothing sent —
/// when a key of that name already exists.
pub async fn create_key(
    at: &ServerDb,
    key: &str,
    command: &str,
    args: &[String],
    ttl_secs: Option<u64>,
) -> Result<bool> {
    // Checked before anything is written: a key created and then expired at
    // once would look like a successful create of a key that is gone.
    let ttl_secs = ttl_secs.map(expire_seconds).transpose()?;
    let conn = &mut at.connection().await?;
    let exists: bool = cmd("EXISTS").arg(key).query_async(conn).await?;
    if exists {
        return Ok(false);
    }
    let _: () = cmd(command).arg(key).arg(args).query_async(conn).await?;
    if let Some(seconds) = ttl_secs {
        let _: () = cmd("EXPIRE").arg(key).arg(seconds).query_async(conn).await?;
    }
    Ok(true)
}

/// `PUBLISH`, or `SPUBLISH` for a sharded channel; answers how many
/// subscribers received it.
pub async fn publish(at: &ServerDb, channel: &str, message: &str, sharded: bool) -> Result<u64> {
    Ok(cmd(if sharded { "SPUBLISH" } else { "PUBLISH" })
        .arg(channel)
        .arg(message)
        .query_async(&mut at.connection().await?)
        .await?)
}

/// Best-effort read-only structure probe for a list of `(pattern, primary_type, example_key)`
/// targets produced by `SchemaAccumulator::top_probe_targets`.
///
/// Only field names and inferred scalar/JSON types (`integer`, `float`, `boolean`,
/// `timestamp`, `uuid`, `json`, `string`, `array`, `object`, `binary`) are returned —
/// raw values never leave this function.
pub async fn probe_pattern_fields(
    at: &ServerDb,
    targets: Vec<(String, String, String)>,
) -> Vec<(String, Vec<(String, String)>)> {
    if targets.is_empty() {
        return Vec::new();
    }
    let Ok(mut conn) = at.connection().await else {
        return Vec::new();
    };
    let mut results = Vec::new();
    for (pattern, primary_type, key) in targets {
        let fields: Vec<(String, String)> = match primary_type.as_str() {
            "hash" => {
                let res: redis::RedisResult<(u64, Vec<Vec<u8>>)> = cmd("HSCAN")
                    .arg(&key)
                    .arg(0)
                    .arg("COUNT")
                    .arg(50)
                    .query_async(&mut conn)
                    .await;
                match res {
                    Ok((_, items)) => items
                        .chunks(2)
                        .filter_map(|pair| {
                            if pair.len() == 2 {
                                let name = String::from_utf8_lossy(&pair[0]).into_owned();
                                let vtype = zedis_core::schema::infer_scalar_type(&pair[1]).to_string();
                                Some((name, vtype))
                            } else {
                                None
                            }
                        })
                        .collect(),
                    Err(_) => Vec::new(),
                }
            }
            "string" => {
                let res: redis::RedisResult<Vec<u8>> =
                    cmd("GETRANGE").arg(&key).arg(0).arg(8191).query_async(&mut conn).await;
                match res {
                    Ok(bytes) if !bytes.is_empty() => zedis_core::schema::infer_json_object_fields(&bytes),
                    _ => Vec::new(),
                }
            }
            "ReJSON-RL" | "json" => {
                let res: redis::RedisResult<Vec<u8>> = cmd("JSON.GET").arg(&key).query_async(&mut conn).await;
                match res {
                    Ok(bytes) if !bytes.is_empty() => zedis_core::schema::infer_json_object_fields(&bytes),
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        };
        if !fields.is_empty() {
            results.push((pattern, fields));
        }
    }
    results
}

/// A bounded, deterministic snapshot of a key's state for the live Key Timeline / Watch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyTimelineProbe {
    pub exists: bool,
    pub key_type: String,
    pub ttl_secs: i64,
    pub snapshot_text: String,
}

/// Capture a bounded, deterministically-ordered text snapshot of `key` for
/// the Key Timeline / Watch feature.
///
/// - Strings / JSON are capped at 64 KiB and pretty-printed when valid JSON.
/// - Hashes and Sets are sampled via `HSCAN` / `SSCAN` (up to 200 items) and sorted
///   lexicographically so two snapshots of an unchanged collection produce an identical string.
/// - Lists and ZSets are sampled via `LRANGE` / `ZRANGE` (up to 200 items).
pub async fn capture_key_timeline_snapshot(at: &ServerDb, key: &str) -> Result<KeyTimelineProbe> {
    let mut conn = at.connection().await?;
    let (key_type, ttl_secs): (String, i64) = pipe()
        .cmd("TYPE")
        .arg(key)
        .cmd("TTL")
        .arg(key)
        .query_async(&mut conn)
        .await?;
    if key_type == "none" || ttl_secs == -2 {
        return Ok(KeyTimelineProbe {
            exists: false,
            key_type: "none".to_string(),
            ttl_secs: -2,
            snapshot_text: String::new(),
        });
    }

    const MAX_BYTES: isize = 65_535;
    const MAX_ITEMS: isize = 200;

    let snapshot_text = match key_type.as_str() {
        "string" => {
            let bytes: Vec<u8> = cmd("GETRANGE")
                .arg(key)
                .arg(0)
                .arg(MAX_BYTES)
                .query_async(&mut conn)
                .await
                .unwrap_or_default();
            let raw = String::from_utf8_lossy(&bytes).into_owned();
            if let Ok(json_val) = serde_json::from_str::<serde_json::Value>(&raw) {
                serde_json::to_string_pretty(&json_val).unwrap_or(raw)
            } else {
                raw
            }
        }
        "ReJSON-RL" | "json" => {
            let bytes: Vec<u8> = cmd("JSON.GET")
                .arg(key)
                .query_async(&mut conn)
                .await
                .unwrap_or_default();
            let capped = if bytes.len() > MAX_BYTES as usize {
                &bytes[..MAX_BYTES as usize]
            } else {
                &bytes[..]
            };
            let raw = String::from_utf8_lossy(capped).into_owned();
            if let Ok(json_val) = serde_json::from_str::<serde_json::Value>(&raw) {
                serde_json::to_string_pretty(&json_val).unwrap_or(raw)
            } else {
                raw
            }
        }
        "hash" => {
            let (_, items): (u64, Vec<Vec<u8>>) = cmd("HSCAN")
                .arg(key)
                .arg(0)
                .arg("COUNT")
                .arg(MAX_ITEMS)
                .query_async(&mut conn)
                .await
                .unwrap_or_default();
            let mut pairs: Vec<(String, String)> = items
                .chunks(2)
                .filter_map(|pair| {
                    if pair.len() == 2 {
                        Some((
                            String::from_utf8_lossy(&pair[0]).into_owned(),
                            String::from_utf8_lossy(&pair[1]).into_owned(),
                        ))
                    } else {
                        None
                    }
                })
                .collect();
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            pairs
                .into_iter()
                .map(|(k, v)| format!("{k}: {v}"))
                .collect::<Vec<_>>()
                .join("\n")
        }
        "list" => {
            let items: Vec<Vec<u8>> = cmd("LRANGE")
                .arg(key)
                .arg(0)
                .arg(MAX_ITEMS - 1)
                .query_async(&mut conn)
                .await
                .unwrap_or_default();
            items
                .iter()
                .enumerate()
                .map(|(idx, v)| format!("[{idx}] {}", String::from_utf8_lossy(v)))
                .collect::<Vec<_>>()
                .join("\n")
        }
        "set" => {
            let (_, members): (u64, Vec<Vec<u8>>) = cmd("SSCAN")
                .arg(key)
                .arg(0)
                .arg("COUNT")
                .arg(MAX_ITEMS)
                .query_async(&mut conn)
                .await
                .unwrap_or_default();
            let mut list: Vec<String> = members
                .into_iter()
                .map(|m| String::from_utf8_lossy(&m).into_owned())
                .collect();
            list.sort();
            list.join("\n")
        }
        "zset" => {
            let items: Vec<(Vec<u8>, f64)> = cmd("ZRANGE")
                .arg(key)
                .arg(0)
                .arg(MAX_ITEMS - 1)
                .arg("WITHSCORES")
                .query_async(&mut conn)
                .await
                .unwrap_or_default();
            items
                .into_iter()
                .map(|(m, s)| format!("{}: {s}", String::from_utf8_lossy(&m)))
                .collect::<Vec<_>>()
                .join("\n")
        }
        other => format!("(type: {other})"),
    };

    Ok(KeyTimelineProbe {
        exists: true,
        key_type,
        ttl_secs,
        snapshot_text,
    })
}

#[cfg(test)]
mod expire_seconds_tests {
    use super::expire_seconds;

    #[test]
    fn a_zero_second_expire_is_never_sent() {
        assert!(expire_seconds(0).is_err());
        assert_eq!(expire_seconds(1).ok(), Some(1));
    }
}

#[cfg(test)]
mod prefix_impact_tests {
    use super::PrefixImpact;

    #[test]
    fn the_estimate_scales_the_sample_and_is_absent_without_one() {
        let sized = PrefixImpact {
            keys: 1_000,
            complete: true,
            sampled: Some((10, 2_500)),
        };
        assert_eq!(sized.estimated_bytes(), Some(250_000));
        let without_sample = PrefixImpact {
            keys: 1_000,
            complete: false,
            sampled: None,
        };
        assert_eq!(without_sample.estimated_bytes(), None);
        // A sample that asked nothing (every key gone by the time it ran).
        let empty = PrefixImpact {
            sampled: Some((0, 0)),
            ..sized
        };
        assert_eq!(empty.estimated_bytes(), None);
    }
}

#[cfg(test)]
mod cross_slot_error_tests {
    use super::is_cross_slot;

    #[test]
    fn recognizes_direct_and_bridged_cross_slot_errors() {
        let direct = redis::RedisError::from((
            redis::ErrorKind::Server(redis::ServerErrorKind::CrossSlot),
            "Keys in request don't hash to the same slot",
        ));
        assert!(is_cross_slot(&direct));

        let bridged = redis::RedisError::from((
            redis::ErrorKind::Extension,
            "redis bridge",
            "CrossSlot: Keys in request don't hash to the same slot".to_string(),
        ));
        assert!(is_cross_slot(&bridged));

        let no_such_key = redis::RedisError::from((
            redis::ErrorKind::Server(redis::ServerErrorKind::ResponseError),
            "ERR no such key",
        ));
        assert!(!is_cross_slot(&no_such_key));
    }
}
