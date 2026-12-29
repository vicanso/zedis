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

//! Hash field writes that carry their TTL decision.
//!
//! On Redis 8.0+ `HSETEX` sets a field and its expiry in one command; the
//! caller passes `atomic` from the feature probe (`ServerCommand::HSetEx`),
//! never from a version number. Elsewhere it is `HSET` followed by
//! `HEXPIRE` / `HPERSIST` — two commands, and a window in which the field
//! exists without its TTL. `HSET` also discards a field's existing TTL (a
//! server rule since 7.4), so *keeping* a TTL across a value edit is only
//! possible through `HSETEX KEEPTTL`.

#[cfg(target_family = "wasm")]
use crate::bridge::{BridgePipeline as _, BridgeQuery as _};
use crate::conn::RedisAsyncConn;
use crate::error::Error;
use crate::floors;
use crate::server_db::ServerDb;
use indexmap::IndexMap;
use redis::{Cmd, Pipeline, Value, cmd, pipe};
use std::collections::BTreeMap;

type Result<T, E = Error> = std::result::Result<T, E>;

/// Maximum fields packed into one `HPEXPIRETIME` / `HPEXPIREAT` command,
/// and commands packed per pipeline round trip.
const HASH_FIELD_BATCH: usize = 500;

/// What a field write does to that field's TTL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldTtl {
    /// Leave the TTL alone (`HSETEX KEEPTTL`). The `HSET` fallback cannot
    /// honour this — the server drops the TTL together with the old value.
    Keep,
    /// Remove any TTL.
    Persist,
    /// Set the TTL, in seconds.
    Expire(i64),
}

impl FieldTtl {
    /// The editor's convention: `None` keeps, a non-positive value removes,
    /// `Some(secs)` sets.
    pub fn from_editor(ttl: Option<i64>) -> Self {
        match ttl {
            None => FieldTtl::Keep,
            Some(secs) if secs > 0 => FieldTtl::Expire(secs),
            Some(_) => FieldTtl::Persist,
        }
    }
}

/// `HSETEX key [KEEPTTL | EX secs] FIELDS n field value…`.
fn hsetex_cmd_many(key: &str, pairs: &[(&[u8], &[u8])], ttl: FieldTtl) -> Cmd {
    let mut c = cmd("HSETEX");
    c.arg(key);
    match ttl {
        FieldTtl::Keep => {
            c.arg("KEEPTTL");
        }
        FieldTtl::Expire(secs) => {
            c.arg("EX").arg(secs);
        }
        FieldTtl::Persist => {}
    }
    c.arg("FIELDS").arg(pairs.len());
    for (field, value) in pairs {
        c.arg(*field).arg(*value);
    }
    c
}

/// `HSETEX key [KEEPTTL | EX secs] FIELDS 1 field value`.
fn hsetex_cmd(key: &str, field: &[u8], value: &[u8], ttl: FieldTtl) -> Cmd {
    hsetex_cmd_many(key, &[(field, value)], ttl)
}

/// The pre-8.0 shape: `HSET`, then `HEXPIRE` if a TTL was asked for.
///
/// Neither `Keep` nor `Persist` sends a second command, and for the same
/// reason: `HSET` discards the field's TTL, so after it the field has none
/// — nothing to keep, nothing left to persist. `Persist` used to send an
/// `HPERSIST` that could only ever be a no-op, and on a server without
/// field TTLs at all (Redis < 7.4, Valkey < 9.0) that is an *unknown
/// command*, so the write reported a failure for every field added without
/// one.
fn push_fallback(p: &mut Pipeline, key: &str, field: &[u8], value: &[u8], ttl: FieldTtl) {
    p.cmd("HSET").arg(key).arg(field).arg(value);
    if let FieldTtl::Expire(secs) = ttl {
        p.cmd("HEXPIRE").arg(key).arg(secs).arg("FIELDS").arg(1).arg(field);
    }
}

/// Set `field` to `value` with the given TTL decision; returns whether the
/// field was created rather than overwritten. With `atomic` (the server
/// has `HSETEX`) that is one MULTI — `HEXISTS` for the created flag, then
/// the `HSETEX` — otherwise `HSET` plus its TTL command in one pipeline.
pub async fn write_hash_field(
    at: &ServerDb,
    key: &str,
    field: &[u8],
    value: &[u8],
    ttl: FieldTtl,
    atomic: bool,
) -> Result<bool> {
    let conn = &mut at.connection().await?;
    if atomic {
        let mut p = pipe();
        p.atomic().cmd("HEXISTS").arg(key).arg(field);
        p.add_command(hsetex_cmd(key, field, value, ttl));
        let (existed, _set): (i64, i64) = p.query_async(conn).await?;
        return Ok(existed == 0);
    }
    let mut p = pipe();
    push_fallback(&mut p, key, field, value, ttl);
    let replies: Vec<Value> = p.query_async(conn).await?;
    Ok(matches!(replies.first(), Some(Value::Int(1))))
}

/// Set multiple `(field, value)` pairs with a shared TTL decision in a single
/// round-trip, returning how many fields were newly created rather than
/// overwritten. Duplicate field names in `pairs` collapse to the last value.
pub async fn write_hash_fields(
    at: &ServerDb,
    key: &str,
    pairs: &[(&[u8], &[u8])],
    ttl: FieldTtl,
    atomic: bool,
) -> Result<usize> {
    if pairs.is_empty() {
        return Ok(0);
    }
    let mut deduped: Vec<(&[u8], &[u8])> = Vec::with_capacity(pairs.len());
    for &(field, value) in pairs {
        if let Some(existing) = deduped.iter_mut().find(|(f, _)| *f == field) {
            existing.1 = value;
        } else {
            deduped.push((field, value));
        }
    }
    let conn = &mut at.connection().await?;
    if atomic {
        let mut p = pipe();
        p.atomic();
        for &(field, _) in &deduped {
            p.cmd("HEXISTS").arg(key).arg(field);
        }
        p.add_command(hsetex_cmd_many(key, &deduped, ttl));
        let replies: Vec<Value> = p.query_async(conn).await?;
        let created = replies
            .iter()
            .take(deduped.len())
            .filter(|v| matches!(v, Value::Int(0)))
            .count();
        return Ok(created);
    }
    let mut p = pipe();
    let mut hset = cmd("HSET");
    hset.arg(key);
    for &(field, value) in &deduped {
        hset.arg(field).arg(value);
    }
    p.add_command(hset);
    if let FieldTtl::Expire(secs) = ttl {
        let mut hexpire = cmd("HEXPIRE");
        hexpire.arg(key).arg(secs).arg("FIELDS").arg(deduped.len());
        for &(field, _) in &deduped {
            hexpire.arg(field);
        }
        p.add_command(hexpire);
    }
    let replies: Vec<Value> = p.query_async(conn).await?;
    let created = match replies.first() {
        Some(Value::Int(n)) if *n > 0 => *n as usize,
        _ => 0,
    };
    Ok(created)
}

/// Rename a field while writing its value: the new field is written with
/// the TTL decision and the old one deleted, in one MULTI. A rename cannot
/// carry the old field's TTL over — `Keep` leaves the new field without one.
pub async fn rename_hash_field(
    at: &ServerDb,
    key: &str,
    old_field: &[u8],
    new_field: &[u8],
    value: &[u8],
    ttl: FieldTtl,
    atomic: bool,
) -> Result<()> {
    let conn = &mut at.connection().await?;
    let mut p = pipe();
    p.atomic();
    if atomic {
        p.add_command(hsetex_cmd(key, new_field, value, ttl));
    } else {
        push_fallback(&mut p, key, new_field, value, ttl);
    }
    p.cmd("HDEL").arg(key).arg(old_field);
    let _: Vec<Value> = p.query_async(conn).await?;
    Ok(())
}

/// `HLEN`.
pub async fn hash_len(at: &ServerDb, key: &str) -> Result<usize> {
    Ok(cmd("HLEN").arg(key).query_async(&mut at.connection().await?).await?)
}

/// One `HSCAN` round: the next cursor (0 when the scan is complete) and the
/// field → value pairs, bytes kept as answered. `keyword` filters field
/// names by substring ([`contains_pattern`]).
pub async fn hash_scan(
    at: &ServerDb,
    key: &str,
    keyword: Option<&str>,
    cursor: u64,
    count: usize,
) -> Result<(u64, Vec<(Vec<u8>, Vec<u8>)>)> {
    Ok(cmd("HSCAN")
        .arg(key)
        .arg(cursor)
        .arg("MATCH")
        .arg(contains_pattern(keyword))
        .arg("COUNT")
        .arg(count)
        .query_async(&mut at.connection().await?)
        .await?)
}

/// `HTTL key FIELDS n field…` (`floors::HASH_FIELD_TTL`): one answer per
/// field, in order, in seconds — `-1` for a field without a TTL, `-2` for a
/// field that is not there.
pub async fn hash_field_ttls(at: &ServerDb, key: &str, fields: &[&[u8]]) -> Result<Vec<i64>> {
    if fields.is_empty() {
        return Ok(Vec::new());
    }
    let mut c = cmd("HTTL");
    c.arg(key).arg("FIELDS").arg(fields.len());
    for field in fields {
        c.arg(*field);
    }
    Ok(c.query_async(&mut at.connection().await?).await?)
}

fn hpexpiretime_cmd(key: &[u8], fields: &[&[u8]]) -> Cmd {
    let mut c = cmd("HPEXPIRETIME");
    c.arg(key).arg("FIELDS").arg(fields.len());
    for field in fields {
        c.arg(*field);
    }
    c
}

fn hpexpireat_cmd(key: &[u8], unix_ms: i64, fields: &[&[u8]]) -> Cmd {
    let mut c = cmd("HPEXPIREAT");
    c.arg(key).arg(unix_ms).arg("FIELDS").arg(fields.len());
    for field in fields {
        c.arg(*field);
    }
    c
}

/// Group `(field, unix_ms)` pairs into chunked `HPEXPIREAT` commands:
/// duplicate field names keep the last timestamp, non-positive timestamps
/// (`<= 0`) are ignored so an unset (`-1`) or zero value never deletes a
/// field, and fields sharing the same `unix_ms` are batched up to
/// [`HASH_FIELD_BATCH`] per command.
fn build_hpexpireat_commands(key: &[u8], expiries: &[(&[u8], i64)]) -> Vec<Cmd> {
    if expiries.is_empty() {
        return Vec::new();
    }
    let mut deduped: IndexMap<&[u8], i64> = IndexMap::with_capacity(expiries.len());
    for &(field, unix_ms) in expiries {
        deduped.insert(field, unix_ms);
    }
    let mut by_expiry: BTreeMap<i64, Vec<&[u8]>> = BTreeMap::new();
    for (field, unix_ms) in deduped {
        if unix_ms > 0 {
            by_expiry.entry(unix_ms).or_default().push(field);
        }
    }
    let mut cmds = Vec::new();
    for (unix_ms, fields) in by_expiry {
        for chunk in fields.chunks(HASH_FIELD_BATCH) {
            cmds.push(hpexpireat_cmd(key, unix_ms, chunk));
        }
    }
    cmds
}

pub(crate) async fn hash_field_expire_times_ms_conn(
    conn: &mut RedisAsyncConn,
    key: &[u8],
    fields: &[&[u8]],
) -> Result<Vec<i64>> {
    if fields.is_empty() {
        return Ok(Vec::new());
    }
    if fields.len() <= HASH_FIELD_BATCH {
        return Ok(hpexpiretime_cmd(key, fields).query_async(conn).await?);
    }
    let cmds: Vec<Cmd> = fields
        .chunks(HASH_FIELD_BATCH)
        .map(|chunk| hpexpiretime_cmd(key, chunk))
        .collect();
    let mut out = Vec::with_capacity(fields.len());
    for batch in cmds.chunks(HASH_FIELD_BATCH) {
        let mut p = pipe();
        for c in batch {
            p.add_command(c.clone());
        }
        let replies: Vec<Vec<i64>> = p.query_async(conn).await?;
        for chunk_ttls in replies {
            out.extend(chunk_ttls);
        }
    }
    Ok(out)
}

pub(crate) async fn hash_field_pexpire_at_conn(
    conn: &mut RedisAsyncConn,
    key: &[u8],
    expiries: &[(&[u8], i64)],
) -> Result<()> {
    let cmds = build_hpexpireat_commands(key, expiries);
    send_hpexpireat_commands(conn, &cmds).await
}

async fn send_hpexpireat_commands(conn: &mut RedisAsyncConn, cmds: &[Cmd]) -> Result<()> {
    if cmds.is_empty() {
        return Ok(());
    }
    if let [single] = cmds {
        let _: Vec<i64> = single.query_async(conn).await?;
        return Ok(());
    }
    for batch in cmds.chunks(HASH_FIELD_BATCH) {
        let mut p = pipe();
        for c in batch {
            p.add_command(c.clone());
        }
        let _: Vec<Value> = p.query_async(conn).await?;
    }
    Ok(())
}

/// `HPEXPIRETIME key FIELDS n field…` (`floors::HASH_FIELD_TTL`, Redis 7.4 /
/// Valkey 9.0): per-field absolute Unix expiration timestamp in milliseconds,
/// in order — `> 0` when expiring, `-1` for a field without a TTL, `-2` for a
/// missing field or key. Large slices are chunked and pipelined on the key's
/// slot.
pub async fn hash_field_expire_times_ms(at: &ServerDb, key: &str, fields: &[&[u8]]) -> Result<Vec<i64>> {
    if fields.is_empty() {
        return Ok(Vec::new());
    }
    let client = at.client().await?;
    if !client.supports(floors::HASH_FIELD_TTL) {
        return Err(Error::Invalid {
            message: "HPEXPIRETIME requires Redis 7.4 or Valkey 9.0+".to_string(),
        });
    }
    let mut conn = client.connection();
    hash_field_expire_times_ms_conn(&mut conn, key.as_bytes(), fields).await
}

/// `HPEXPIREAT key unix-ms FIELDS n field…` (`floors::HASH_FIELD_TTL`, Redis
/// 7.4 / Valkey 9.0): sets per-field absolute Unix millisecond expirations,
/// batching fields that share the same timestamp and pipelining distinct
/// timestamps in a single round trip on the key's slot. Non-positive
/// timestamps (`<= 0`) are ignored.
pub async fn hash_field_pexpire_at(at: &ServerDb, key: &str, expiries: &[(&[u8], i64)]) -> Result<()> {
    let cmds = build_hpexpireat_commands(key.as_bytes(), expiries);
    if cmds.is_empty() {
        return Ok(());
    }
    let client = at.client().await?;
    if !client.supports(floors::HASH_FIELD_TTL) {
        return Err(Error::Invalid {
            message: "HPEXPIREAT requires Redis 7.4 or Valkey 9.0+".to_string(),
        });
    }
    let mut conn = client.connection();
    send_hpexpireat_commands(&mut conn, &cmds).await
}

/// One field's TTL, its value left alone (`floors::HASH_FIELD_TTL`):
/// `HEXPIRE key secs FIELDS 1 field` to set it, `HPERSIST key FIELDS 1
/// field` to take it away. Answers whether the field was there — `false`
/// (`-2`) for one deleted since it was listed; a field that had no TTL to
/// take away (`-1`) was there. `secs` is at least 1: `0` would delete it.
pub async fn set_hash_field_ttl(at: &ServerDb, key: &str, field: &[u8], ttl: Option<u64>) -> Result<bool> {
    let mut c = match ttl {
        Some(secs) => {
            let mut c = cmd("HEXPIRE");
            c.arg(key).arg(secs);
            c
        }
        None => {
            let mut c = cmd("HPERSIST");
            c.arg(key);
            c
        }
    };
    c.arg("FIELDS").arg(1).arg(field);
    let codes: Vec<i64> = c.query_async(&mut at.connection().await?).await?;
    Ok(codes.first().is_some_and(|code| *code != -2))
}

/// Set the same TTL (`secs >= 1`) on multiple hash fields in a single
/// `HEXPIRE key secs FIELDS n field…` command (`floors::HASH_FIELD_TTL`).
pub async fn set_hash_fields_ttl(at: &ServerDb, key: &str, fields: &[&[u8]], secs: u64) -> Result<()> {
    if fields.is_empty() || secs == 0 {
        return Ok(());
    }
    let mut c = cmd("HEXPIRE");
    c.arg(key).arg(secs).arg("FIELDS").arg(fields.len());
    for field in fields {
        c.arg(*field);
    }
    let _: Vec<i64> = c.query_async(&mut at.connection().await?).await?;
    Ok(())
}

/// `HDEL key field…`; answers how many were there to delete.
pub async fn hash_delete_fields(at: &ServerDb, key: &str, fields: &[&[u8]]) -> Result<usize> {
    if fields.is_empty() {
        return Ok(0);
    }
    let mut c = cmd("HDEL");
    c.arg(key);
    for field in fields {
        c.arg(*field);
    }
    Ok(c.query_async(&mut at.connection().await?).await?)
}

/// The `MATCH` pattern of a collection scan: everything, or everything that
/// contains the keyword. The keyword is used as typed — a `*` or `?` in it
/// is a glob, which is what the filter box has always meant.
pub(crate) fn contains_pattern(keyword: Option<&str>) -> String {
    match keyword {
        Some(keyword) => format!("*{keyword}*"),
        None => "*".to_string(),
    }
}

/// `HRANDFIELD key count WITHVALUES` — sample random `(field, value)` pairs
/// from a hash (Redis 6.2+).
pub async fn hash_rand_field(at: &ServerDb, key: &str, count: isize) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let raw: Vec<Vec<u8>> = cmd("HRANDFIELD")
        .arg(key)
        .arg(count)
        .arg("WITHVALUES")
        .query_async(&mut at.connection().await?)
        .await?;
    let mut pairs = Vec::with_capacity(raw.len() / 2);
    let mut iter = raw.into_iter();
    while let (Some(field), Some(value)) = (iter.next(), iter.next()) {
        pairs.push((field, value));
    }
    Ok(pairs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use redis::Arg;

    fn words(c: &Cmd) -> Vec<String> {
        c.args_iter()
            .map(|a| match a {
                Arg::Simple(bytes) => String::from_utf8_lossy(bytes).into_owned(),
                _ => String::new(),
            })
            .collect()
    }

    fn pipeline_words(p: &Pipeline) -> Vec<Vec<String>> {
        p.cmd_iter().map(words).collect()
    }

    #[test]
    fn editor_ttl_convention() {
        assert_eq!(FieldTtl::from_editor(None), FieldTtl::Keep);
        assert_eq!(FieldTtl::from_editor(Some(-1)), FieldTtl::Persist);
        assert_eq!(FieldTtl::from_editor(Some(0)), FieldTtl::Persist);
        assert_eq!(FieldTtl::from_editor(Some(30)), FieldTtl::Expire(30));
    }

    #[test]
    fn hsetex_spells_each_decision() {
        assert_eq!(
            words(&hsetex_cmd("k", b"f", b"v", FieldTtl::Keep)),
            ["HSETEX", "k", "KEEPTTL", "FIELDS", "1", "f", "v"]
        );
        assert_eq!(
            words(&hsetex_cmd("k", b"f", b"v", FieldTtl::Expire(60))),
            ["HSETEX", "k", "EX", "60", "FIELDS", "1", "f", "v"]
        );
        assert_eq!(
            words(&hsetex_cmd("k", b"f", b"v", FieldTtl::Persist)),
            ["HSETEX", "k", "FIELDS", "1", "f", "v"]
        );
    }

    #[test]
    fn fallback_is_hset_then_the_ttl_command() {
        let mut p = pipe();
        push_fallback(&mut p, "k", b"f", b"v", FieldTtl::Expire(60));
        assert_eq!(
            pipeline_words(&p),
            [
                vec!["HSET", "k", "f", "v"],
                vec!["HEXPIRE", "k", "60", "FIELDS", "1", "f"]
            ]
        );
        // `HSET` discards the field's TTL, so neither of these has anything
        // left to do — and on a server without field TTLs at all, sending
        // `HPERSIST` anyway failed every write that asked for no TTL.
        for ttl in [FieldTtl::Persist, FieldTtl::Keep] {
            let mut p = pipe();
            push_fallback(&mut p, "k", b"f", b"v", ttl);
            assert_eq!(pipeline_words(&p), [vec!["HSET", "k", "f", "v"]], "{ttl:?}");
        }
    }

    #[test]
    fn hpexpiretime_spells_fields_and_count() {
        assert_eq!(
            words(&hpexpiretime_cmd(b"k", &[b"f1", b"f2"])),
            ["HPEXPIRETIME", "k", "FIELDS", "2", "f1", "f2"]
        );
    }

    #[test]
    fn hpexpireat_batches_shared_timestamps_dedups_and_chunks() {
        let cmds = build_hpexpireat_commands(
            b"k",
            &[
                (b"a", 2_000),
                (b"b", 1_000),
                (b"c", 2_000),
                (b"a", 3_000), // overwrites earlier timestamp for `a`
                (b"persist", -1),
                (b"zero", 0),
            ],
        );
        let rendered: Vec<Vec<String>> = cmds.iter().map(words).collect();
        assert_eq!(
            rendered,
            vec![
                vec!["HPEXPIREAT", "k", "1000", "FIELDS", "1", "b"],
                vec!["HPEXPIREAT", "k", "2000", "FIELDS", "1", "c"],
                vec!["HPEXPIREAT", "k", "3000", "FIELDS", "1", "a"],
            ]
        );

        let shared = build_hpexpireat_commands(b"k", &[(b"f1", 5_000), (b"f2", 5_000)]);
        assert_eq!(shared.len(), 1);
        assert_eq!(
            words(&shared[0]),
            ["HPEXPIREAT", "k", "5000", "FIELDS", "2", "f1", "f2"]
        );

        let many_fields: Vec<Vec<u8>> = (0..(HASH_FIELD_BATCH + 25))
            .map(|i| format!("f{i}").into_bytes())
            .collect();
        let many_refs: Vec<(&[u8], i64)> = many_fields.iter().map(|f| (f.as_slice(), 9_000)).collect();
        let chunked = build_hpexpireat_commands(b"k", &many_refs);
        assert_eq!(chunked.len(), 2);
        assert_eq!(words(&chunked[0])[3..5], ["FIELDS", &HASH_FIELD_BATCH.to_string()]);
        assert_eq!(words(&chunked[1])[3..5], ["FIELDS", "25"]);
    }
}
