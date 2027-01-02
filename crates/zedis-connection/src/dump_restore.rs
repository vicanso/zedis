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

//! Framed dump/restore codec and Redis I/O helpers.
//!
//! File layout (little-endian throughout):
//!
//! ```text
//! "ZDIS"          (4 bytes)  magic
//! u16             format version
//! u16             flags (reserved)
//! u32             header_len
//! header_len B    header JSON
//! repeated entries:
//!   u32           key_len
//!   key_len B     key bytes (raw)
//!   i64           pttl_ms (-1 = no TTL)
//!   u8            type_hint (0=unknown,1=string,2=list,3=set,4=zset,5=hash,6=stream)
//!   u32           payload_len
//!   payload_len B payload bytes (Redis DUMP output)
//! "ZEND"          (4 bytes)  footer magic
//! u32             CRC32 over every byte before the footer magic
//! ```

use super::conn::RedisAsyncConn;
use super::manager::{RedisClient, get_connection_manager};
#[cfg(target_family = "wasm")]
use crate::bridge::{BridgePipeline as _, BridgeQuery as _};
use crate::error::Error;
use crate::logical_copy::restore_or_recreate_chunk;
use crate::reply;
use crate::server_db::ServerDb;
use futures::future::try_join_all;
use redis::cmd;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

type Result<T, E = Error> = std::result::Result<T, E>;

// The `.zdis` (`.zedis-dump`) framed codec — header, generic `Read`/`Write`
// reader & writer, and IEEE CRC32 — is shared across desktop files and
// browser in-memory buffers; only filesystem path helpers remain desktop-only.
pub(crate) const MAGIC_HEADER: &[u8; 4] = b"ZDIS";

mod file;
#[cfg(not(target_family = "wasm"))]
pub use file::preview_dump_conflicts;
pub use file::{DUMP_FOOTER_LEN, DumpHeader, DumpReader, DumpWriter, preview_dump_bytes_conflicts};

/// Type hint stored alongside each entry. Display-only; restore does not depend on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum TypeHint {
    Unknown = 0,
    String = 1,
    List = 2,
    Set = 3,
    ZSet = 4,
    Hash = 5,
    Stream = 6,
    Array = 7,
}

impl TypeHint {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::String,
            2 => Self::List,
            3 => Self::Set,
            4 => Self::ZSet,
            5 => Self::Hash,
            6 => Self::Stream,
            7 => Self::Array,
            _ => Self::Unknown,
        }
    }

    fn from_redis_type(s: &str) -> Self {
        match s {
            "string" => Self::String,
            "list" => Self::List,
            "set" => Self::Set,
            "zset" => Self::ZSet,
            "hash" => Self::Hash,
            "stream" => Self::Stream,
            "array" => Self::Array,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpEntry {
    pub key: Vec<u8>,
    /// -1 means no TTL.
    pub pttl_ms: i64,
    pub type_hint: TypeHint,
    pub payload: Vec<u8>,
}

impl DumpEntry {
    /// Exact byte length of this entry once framed inside a `.zedis-dump`
    /// stream (`u32` key len + key + `i64` pttl + `u8` type + `u32` payload len + payload).
    pub fn encoded_len(&self) -> usize {
        4 + self.key.len() + 8 + 1 + 4 + self.payload.len()
    }
}

/// What to do when `RESTORE` hits an existing key (`BUSYKEY`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictMode {
    /// Leave the destination key unchanged (default).
    #[default]
    Skip,
    /// `RESTORE … REPLACE` — overwrite the destination.
    Overwrite,
    /// Stop the whole import on the first conflict.
    Abort,
}

impl ConflictMode {
    pub const ALL: [ConflictMode; 3] = [ConflictMode::Skip, ConflictMode::Overwrite, ConflictMode::Abort];

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(ConflictMode::Skip)
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&m| m == self).unwrap_or(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreStatus {
    Written,
    Skipped,
    /// Written, but by commands rather than `RESTORE`: the target could not
    /// read the payload and the key was re-created by type from the source
    /// (`logical_copy`, ADR 16). Told apart so the log can say so.
    Recreated,
    Failed(String),
}

// ---------------------------------------------------------------------------
// Redis I/O
// ---------------------------------------------------------------------------

/// Dumps a slice of keys with bounded concurrency. Missing or expired keys are skipped.
pub async fn dump_keys_chunk(at: &ServerDb, keys: &[String]) -> Result<Vec<DumpEntry>> {
    let conn = &mut at.connection().await?;
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let futures = keys.iter().map(|key| {
        let mut c = conn.clone();
        let key = key.clone();
        async move { dump_single_key(&mut c, key).await }
    });
    let results = try_join_all(futures).await?;
    Ok(results.into_iter().flatten().collect())
}

async fn dump_single_key(conn: &mut RedisAsyncConn, key: String) -> Result<Option<DumpEntry>> {
    let key_str = key.as_str();
    // All three commands target the same key, so they hit the same cluster slot —
    // safe to pipeline. Folding them into one round-trip is ~3x faster than three
    // sequential awaits.
    let (pttl, ty, payload): (i64, String, Option<Vec<u8>>) = redis::pipe()
        .cmd("PTTL")
        .arg(key_str)
        .cmd("TYPE")
        .arg(key_str)
        .cmd("DUMP")
        .arg(key_str)
        .query_async(conn)
        .await?;
    // DUMP returning nil is the authoritative "key gone" signal; PTTL == -2 / TYPE == "none"
    // can race against expiration but DUMP cannot lie about whether it produced bytes.
    let Some(payload) = payload else {
        return Ok(None);
    };
    Ok(Some(DumpEntry {
        key: key_str.as_bytes().to_vec(),
        pttl_ms: if pttl < 0 { -1 } else { pttl },
        type_hint: TypeHint::from_redis_type(&ty),
        payload,
    }))
}

/// A dumped key's TTL as of `now_ms`, from what `PTTL` said at the dump
/// and the time the dump began (`created_at_ms`, a little before any one
/// key was read, so the answer errs long rather than short): `None` once
/// that time has run out — the key would have expired by now, and
/// restoring it with its old TTL brought it back. No TTL (`-1`), or no
/// recorded time, is kept as it is.
pub fn ttl_left(pttl_ms: i64, created_at_ms: i64, now_ms: i64) -> Option<i64> {
    if pttl_ms < 0 || created_at_ms <= 0 {
        return Some(pttl_ms);
    }
    let left = pttl_ms - (now_ms - created_at_ms).max(0);
    (left > 0).then_some(left)
}

/// `RESTORE key ttl payload` — put one dumped key back. No `REPLACE`: a key
/// that exists again is a `BUSYKEY` error for the caller to show, never an
/// overwrite. `pttl_ms` is what `PTTL` said when the key was dumped; a key
/// without a TTL reported -1 there, which `RESTORE` spells 0.
pub async fn restore_key(at: &ServerDb, key: &str, pttl_ms: i64, payload: &[u8]) -> Result<()> {
    Ok(cmd("RESTORE")
        .arg(key)
        .arg(pttl_ms.max(0))
        .arg(payload)
        .query_async(&mut at.connection().await?)
        .await?)
}

/// Restores a slice of entries. Concurrency is bounded by the slice length.
pub async fn restore_keys_chunk(
    at: &ServerDb,
    entries: &[DumpEntry],
    conflict: ConflictMode,
) -> Result<Vec<RestoreStatus>> {
    let conn = &mut at.connection().await?;
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let futures = entries.iter().map(|entry| {
        let mut c = conn.clone();
        let entry = entry.clone();
        async move { restore_single_key(&mut c, entry, conflict).await }
    });
    try_join_all(futures).await
}

async fn restore_single_key(
    conn: &mut RedisAsyncConn,
    entry: DumpEntry,
    conflict: ConflictMode,
) -> Result<RestoreStatus> {
    let ttl_arg: i64 = if entry.pttl_ms < 0 { 0 } else { entry.pttl_ms };
    let mut command = cmd("RESTORE");
    command.arg(&entry.key).arg(ttl_arg).arg(&entry.payload);
    if matches!(conflict, ConflictMode::Overwrite) {
        command.arg("REPLACE");
    }
    match command.query_async::<()>(conn).await {
        Ok(()) => Ok(RestoreStatus::Written),
        Err(err) => {
            // Redis returns `BUSYKEY Target key name already exists.` when a key is present
            // and REPLACE wasn't supplied.
            let msg = err.to_string();
            if msg.contains("BUSYKEY") {
                match conflict {
                    ConflictMode::Skip => Ok(RestoreStatus::Skipped),
                    ConflictMode::Abort => Err(Error::Invalid {
                        message: format!(
                            "key {} already exists at destination",
                            String::from_utf8_lossy(&entry.key)
                        ),
                    }),
                    ConflictMode::Overwrite => Ok(RestoreStatus::Failed(msg)),
                }
            } else {
                Ok(RestoreStatus::Failed(msg))
            }
        }
    }
}

/// Batch `EXISTS` for binary key names. Returns one bool per key (order
/// preserved). One `EXISTS` per key through [`RedisClient::pipeline_per_key`],
/// so a batch that spans slots works on a cluster too.
pub async fn keys_exist(client: &RedisClient, keys: &[Vec<u8>]) -> Result<Vec<bool>> {
    let replies = client
        .pipeline_per_key(keys, |key| {
            let mut pipeline = redis::pipe();
            pipeline.cmd("EXISTS").arg(key);
            pipeline
        })
        .await?;
    Ok(replies
        .iter()
        .map(|reply| reply.first().and_then(reply::int).is_some_and(|n| n > 0))
        .collect())
}

/// Dry-run conflict scan for a server-to-server copy: `EXISTS` for every
/// key on the destination, nothing written. The counterpart of
/// [`preview_dump_conflicts`] for keys that are still on a source server
/// rather than in a file.
pub async fn preview_key_conflicts(
    server_id: &str,
    db: usize,
    keys: &[String],
    sample_limit: usize,
    cancel: &AtomicBool,
) -> Result<ConflictPreview> {
    const BATCH: usize = 64;
    let client = get_connection_manager().get_client(server_id, db).await?;
    let mut preview = ConflictPreview {
        total: keys.len() as u64,
        ..Default::default()
    };
    for chunk in keys.chunks(BATCH) {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let batch: Vec<Vec<u8>> = chunk.iter().map(|key| key.as_bytes().to_vec()).collect();
        let exists = keys_exist(&client, &batch).await?;
        for (key, is_there) in chunk.iter().zip(exists) {
            if is_there {
                preview.conflicting += 1;
                if preview.sample_keys.len() < sample_limit {
                    preview.sample_keys.push(key.clone());
                }
            } else {
                preview.free += 1;
            }
        }
    }
    preview.cancelled = cancel.load(Ordering::Acquire);
    Ok(preview)
}

/// Result of a dry-run conflict scan against a dump file, or of the keys
/// of a server-to-server copy against the destination.
#[derive(Debug, Clone, Default)]
pub struct ConflictPreview {
    pub total: u64,
    pub conflicting: u64,
    pub free: u64,
    /// First N conflicting key names for the UI list.
    pub sample_keys: Vec<String>,
    pub cancelled: bool,
}

/// Copy a single key's value (and remaining TTL) to another server / db
/// via `DUMP` on the source and `RESTORE` on the target — or, where the
/// target does not read the source's payloads (Redis and Valkey number
/// their RDB versions apart), re-created by type from the source. Source
/// and target may be the same server (e.g. a cross-db copy). Returns
/// `Ok(None)` when the source key no longer exists, otherwise the outcome.
pub async fn copy_key(
    source_id: String,
    source_db: usize,
    target_id: String,
    target_db: usize,
    key: String,
    conflict: ConflictMode,
) -> Result<Option<RestoreStatus>> {
    let source = ServerDb::new(source_id, source_db);
    let entries = dump_keys_chunk(&source, std::slice::from_ref(&key)).await?;
    let Some(entry) = entries.into_iter().next() else {
        return Ok(None);
    };
    let target = ServerDb::new(target_id, target_db);
    let mut statuses = restore_or_recreate_chunk(&source, &target, std::slice::from_ref(&entry), conflict).await?;
    Ok(statuses.pop())
}

/// One cursor-stepped `SCAN` batch across all masters for pattern-based
/// export or copy. Returns `(keys, next_cursors, done)` where `done` is true
/// when every master cursor has returned to `0`.
pub async fn scan_pattern_batch(
    at: &ServerDb,
    pattern: &str,
    key_type: Option<&str>,
    cursors: Option<Vec<u64>>,
    count: usize,
) -> Result<(Vec<String>, Vec<u64>, bool)> {
    let client = at.client().await?;
    let count = count.max(1) as u64;
    let (next_cursors, keys) = match key_type.filter(|t| !t.is_empty()) {
        Some(t) => {
            let (next, rows) = client.scan(cursors, pattern, count, false, Some(t)).await?;
            let keys = rows.into_iter().map(|(k, _, _)| k).collect();
            (next, keys)
        }
        None => {
            let (next, per_node) = client.scan_nodes(cursors, pattern, count, None).await?;
            let keys = per_node.into_iter().flatten().collect();
            (next, keys)
        }
    };
    let done = next_cursors.iter().all(|&c| c == 0);
    Ok((keys, next_cursors, done))
}

/// Bounded read-only dry-run conflict scan for pattern-based server copies:
/// samples up to `max_keys` matching keys on `source` via `SCAN`, then
/// checks `EXISTS` against `target`.
pub async fn preview_pattern_conflicts(
    source: &ServerDb,
    target: &ServerDb,
    patterns: &[String],
    types: &[String],
    max_keys: usize,
    sample_limit: usize,
    cancel: &AtomicBool,
) -> Result<ConflictPreview> {
    const MAX_ROUNDS_PER_PAIR: usize = 20;
    const SCAN_BATCH_COUNT: usize = 100;
    let max_keys = max_keys.max(1);
    let mut keys = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let type_filters: Vec<Option<&str>> = if types.is_empty() {
        vec![None]
    } else {
        types.iter().map(|t| Some(t.as_str())).collect()
    };

    'outer: for pattern in patterns {
        for &key_type in &type_filters {
            let mut cursors: Option<Vec<u64>> = None;
            for _ in 0..MAX_ROUNDS_PER_PAIR {
                if cancel.load(Ordering::Acquire) || keys.len() >= max_keys {
                    break 'outer;
                }
                let (batch, next, done) =
                    scan_pattern_batch(source, pattern, key_type, cursors, SCAN_BATCH_COUNT).await?;
                for key in batch {
                    if seen.insert(key.clone()) {
                        keys.push(key);
                        if keys.len() >= max_keys {
                            break 'outer;
                        }
                    }
                }
                if done {
                    break;
                }
                cursors = Some(next);
            }
        }
    }

    if cancel.load(Ordering::Acquire) {
        return Ok(ConflictPreview {
            cancelled: true,
            ..Default::default()
        });
    }
    preview_key_conflicts(target.server_id(), target.db(), &keys, sample_limit, cancel).await
}

/// Copies a batch of keys from `source` to `target` using `DUMP`/`RESTORE`
/// with logical recreation fallback on cross-engine incompatibilities.
pub async fn copy_keys_batch(
    source: &ServerDb,
    target: &ServerDb,
    keys: &[String],
    conflict: ConflictMode,
) -> Result<Vec<RestoreStatus>> {
    let entries = dump_keys_chunk(source, keys).await?;
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    restore_or_recreate_chunk(source, target, &entries, conflict).await
}

/// Returns the server's `notify-keyspace-events` configuration string
/// (empty when disabled).
pub async fn get_keyspace_events_config(at: &ServerDb) -> Result<String> {
    Ok(crate::server_config::config_get_one(at, "notify-keyspace-events")
        .await?
        .unwrap_or_default())
}

#[cfg(test)]
mod ttl_left_tests {
    use super::ttl_left;

    #[test]
    fn a_dumped_ttl_counts_down_from_the_dump() {
        let dumped_at = 1_000_000;
        assert_eq!(
            ttl_left(-1, dumped_at, dumped_at + 5_000),
            Some(-1),
            "no TTL stays none"
        );
        assert_eq!(ttl_left(10_000, dumped_at, dumped_at + 4_000), Some(6_000));
        assert_eq!(ttl_left(10_000, dumped_at, dumped_at + 10_000), None, "expired by now");
        assert_eq!(ttl_left(10_000, dumped_at, dumped_at + 60_000), None);
        assert_eq!(ttl_left(10_000, 0, dumped_at), Some(10_000), "no time recorded");
        assert_eq!(
            ttl_left(10_000, dumped_at, dumped_at - 5),
            Some(10_000),
            "a clock behind the file"
        );
    }
}
