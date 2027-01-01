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

//! Thin Redis / Valkey storage backends beneath `Servers`, `TrashBin`,
//! `MetricsHistory`, `PageData`, and `BatchedAudit`.

use super::*;
use crate::page_data::{AccountRows, KeyNote, MAX_ACCOUNT_BYTES, RowError, ScriptRecord};
use crate::store::{
    AuditBackend, AuditEntry, AuditPage, AuditQuery, MetricsBackend, PageDataBackend, ServerBackend, StoreFuture,
    TrashBackend, open_server_doc, seal_server_doc,
};
use crate::trash::{self, Meta};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::collections::BTreeMap;
use std::io;
use zedis_connection::RedisServer;

const SERVER_SWAP_ATTEMPTS: usize = 3;

impl ServerBackend for RedisStore {
    fn load_all(&self) -> StoreFuture<Vec<RedisServer>> {
        let store = self.clone();
        Box::pin(async move {
            let servers_key = store.key("servers");
            let pairs: Vec<(String, String)> = store
                .run(|mut conn| {
                    let servers_key = servers_key.clone();
                    async move { redis::cmd("HGETALL").arg(&servers_key).query_async(&mut conn).await }
                })
                .await?;
            let mut servers = Vec::with_capacity(pairs.len());
            for (_, doc) in pairs {
                servers.push(open_server_doc(&doc)?);
            }
            servers.sort_by(|a, b| a.id.cmp(&b.id));
            Ok(servers)
        })
    }

    fn put_entry(&self, server: RedisServer) -> StoreFuture<()> {
        let store = self.clone();
        Box::pin(async move {
            let doc = seal_server_doc(&server)?;
            let servers_key = store.key("servers");
            let versions_key = store.key("versions");
            let id = server.id;
            store
                .run(|mut conn| {
                    let servers_key = servers_key.clone();
                    let versions_key = versions_key.clone();
                    let id = id.clone();
                    let doc = doc.clone();
                    async move {
                        redis::pipe()
                            .cmd("HSET")
                            .arg(&servers_key)
                            .arg(&id)
                            .arg(&doc)
                            .ignore()
                            .cmd("HINCRBY")
                            .arg(&versions_key)
                            .arg("servers")
                            .arg(1i64)
                            .ignore()
                            .query_async::<()>(&mut conn)
                            .await
                    }
                })
                .await
        })
    }

    fn swap_entry(&self, expected: RedisServer, replacement: Option<RedisServer>) -> StoreFuture<bool> {
        let store = self.clone();
        Box::pin(async move {
            let servers_key = store.key("servers");
            let versions_key = store.key("versions");
            let id = expected.id.clone();
            let script = redis::Script::new(SERVER_SWAP_LUA);

            for _ in 0..SERVER_SWAP_ATTEMPTS {
                let current_doc: Option<String> = store
                    .run(|mut conn| {
                        let servers_key = servers_key.clone();
                        let id = id.clone();
                        async move {
                            redis::cmd("HGET")
                                .arg(&servers_key)
                                .arg(&id)
                                .query_async(&mut conn)
                                .await
                        }
                    })
                    .await?;
                let Some(current_doc) = current_doc else {
                    return Ok(false);
                };
                if open_server_doc(&current_doc)? != expected {
                    return Ok(false);
                }

                let (mode, next_doc) = match &replacement {
                    Some(next) => {
                        debug_assert_eq!(next.id, expected.id);
                        ("set", seal_server_doc(next)?)
                    }
                    None => ("del", String::new()),
                };

                let swapped: i64 = store
                    .run(|mut conn| {
                        let script = script.clone();
                        let servers_key = servers_key.clone();
                        let versions_key = versions_key.clone();
                        let id = id.clone();
                        let current_doc = current_doc.clone();
                        let next_doc = next_doc.clone();
                        async move {
                            script
                                .key(&servers_key)
                                .key(&versions_key)
                                .arg(&id)
                                .arg(&current_doc)
                                .arg(mode)
                                .arg(&next_doc)
                                .invoke_async(&mut conn)
                                .await
                        }
                    })
                    .await?;
                if swapped > 0 {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }
}

// ---- the recycle bin -----------------------------------------------------------

impl TrashBackend for RedisStore {
    fn put_sealed(
        &self,
        server_id: String,
        meta: Meta,
        sealed_payload: Vec<u8>,
        cutoff_ms: i64,
        max_entries: usize,
        max_bytes: u64,
    ) -> StoreFuture<()> {
        let store = self.clone();
        Box::pin(async move {
            let meta_doc = to_json(&meta)?;
            let trash_key = store.scoped_key("trash", &server_id);
            let payload_key = store.scoped_key("trash_payload", &server_id);
            let servers_key = store.key("trash_servers");
            let script = redis::Script::new(TRASH_PUT_LUA);
            let id = meta.id;
            let size = meta.size;
            let _: i64 = store
                .run(|mut conn| {
                    let script = script.clone();
                    let trash_key = trash_key.clone();
                    let payload_key = payload_key.clone();
                    let servers_key = servers_key.clone();
                    let server_id = server_id.clone();
                    let id = id.clone();
                    let meta_doc = meta_doc.clone();
                    let sealed_payload = sealed_payload.clone();
                    async move {
                        script
                            .key(&trash_key)
                            .key(&payload_key)
                            .key(&servers_key)
                            .arg(&server_id)
                            .arg(&id)
                            .arg(&meta_doc)
                            .arg(sealed_payload.as_slice())
                            .arg(size)
                            .arg(cutoff_ms)
                            .arg(max_entries)
                            .arg(max_bytes)
                            .arg(TRASH_TTL_SECS)
                            .invoke_async(&mut conn)
                            .await
                    }
                })
                .await?;
            Ok(())
        })
    }

    fn list_live(&self, server_id: String, cutoff_ms: i64) -> StoreFuture<Vec<Meta>> {
        let store = self.clone();
        Box::pin(async move {
            let trash_key = store.scoped_key("trash", &server_id);
            let pairs: Vec<(String, String)> = store
                .run(|mut conn| {
                    let trash_key = trash_key.clone();
                    async move { redis::cmd("HGETALL").arg(&trash_key).query_async(&mut conn).await }
                })
                .await?;
            let mut entries = Vec::new();
            for (_, doc) in pairs {
                let meta = from_json::<Meta>(&doc)?;
                if meta.deleted_at_ms > cutoff_ms {
                    entries.push(meta);
                }
            }
            entries.sort_by(|a, b| b.deleted_at_ms.cmp(&a.deleted_at_ms).then_with(|| b.id.cmp(&a.id)));
            Ok(entries)
        })
    }

    fn get_live(&self, server_id: String, id: String, cutoff_ms: i64) -> StoreFuture<Option<(Meta, Vec<u8>)>> {
        let store = self.clone();
        Box::pin(async move {
            if !trash::plain(&id) {
                return Ok(None);
            }
            let trash_key = store.scoped_key("trash", &server_id);
            let payload_key = store.scoped_key("trash_payload", &server_id);
            let (meta_doc, payload): (Option<String>, Option<Vec<u8>>) = store
                .run(|mut conn| {
                    let trash_key = trash_key.clone();
                    let payload_key = payload_key.clone();
                    let id = id.clone();
                    async move {
                        redis::pipe()
                            .cmd("HGET")
                            .arg(&trash_key)
                            .arg(&id)
                            .cmd("HGET")
                            .arg(&payload_key)
                            .arg(&id)
                            .query_async(&mut conn)
                            .await
                    }
                })
                .await?;
            let (Some(doc), Some(bytes)) = (meta_doc, payload) else {
                return Ok(None);
            };
            let meta = from_json::<Meta>(&doc)?;
            if meta.deleted_at_ms <= cutoff_ms {
                return Ok(None);
            }
            Ok(Some((meta, bytes)))
        })
    }

    fn remove(&self, server_id: String, id: String) -> StoreFuture<Option<Meta>> {
        let store = self.clone();
        Box::pin(async move {
            if !trash::plain(&id) {
                return Ok(None);
            }
            let trash_key = store.scoped_key("trash", &server_id);
            let payload_key = store.scoped_key("trash_payload", &server_id);
            let doc: Option<String> = store
                .run(|mut conn| {
                    let trash_key = trash_key.clone();
                    let payload_key = payload_key.clone();
                    let id = id.clone();
                    async move {
                        let (doc, _, _): (Option<String>, i64, i64) = redis::pipe()
                            .cmd("HGET")
                            .arg(&trash_key)
                            .arg(&id)
                            .cmd("HDEL")
                            .arg(&trash_key)
                            .arg(&id)
                            .cmd("HDEL")
                            .arg(&payload_key)
                            .arg(&id)
                            .query_async(&mut conn)
                            .await?;
                        Ok(doc)
                    }
                })
                .await?;
            doc.map(|d| from_json::<Meta>(&d)).transpose()
        })
    }

    fn remove_server(&self, server_id: String) -> StoreFuture<()> {
        let store = self.clone();
        Box::pin(async move {
            let trash_key = store.scoped_key("trash", &server_id);
            let payload_key = store.scoped_key("trash_payload", &server_id);
            let servers_key = store.key("trash_servers");
            store
                .run(|mut conn| {
                    let trash_key = trash_key.clone();
                    let payload_key = payload_key.clone();
                    let servers_key = servers_key.clone();
                    let server_id = server_id.clone();
                    async move {
                        redis::pipe()
                            .cmd("DEL")
                            .arg(&trash_key)
                            .ignore()
                            .cmd("DEL")
                            .arg(&payload_key)
                            .ignore()
                            .cmd("SREM")
                            .arg(&servers_key)
                            .arg(&server_id)
                            .ignore()
                            .query_async::<()>(&mut conn)
                            .await
                    }
                })
                .await
        })
    }

    fn purge_before(&self, cutoff_ms: i64) -> StoreFuture<usize> {
        let store = self.clone();
        Box::pin(async move {
            let servers_key = store.key("trash_servers");
            let servers: Vec<String> = store
                .run(|mut conn| {
                    let servers_key = servers_key.clone();
                    async move { redis::cmd("SMEMBERS").arg(&servers_key).query_async(&mut conn).await }
                })
                .await?;
            let mut purged = 0usize;
            for server_id in servers {
                let trash_key = store.scoped_key("trash", &server_id);
                let payload_key = store.scoped_key("trash_payload", &server_id);
                let pairs: Vec<(String, String)> = store
                    .run(|mut conn| {
                        let trash_key = trash_key.clone();
                        async move { redis::cmd("HGETALL").arg(&trash_key).query_async(&mut conn).await }
                    })
                    .await?;
                let total = pairs.len();
                let mut expired_ids = Vec::new();
                for (id, doc) in pairs {
                    if !from_json::<Meta>(&doc).is_ok_and(|m| m.deleted_at_ms > cutoff_ms) {
                        expired_ids.push(id);
                    }
                }
                if !expired_ids.is_empty() {
                    let removed_all = expired_ids.len() == total;
                    purged += expired_ids.len();
                    store
                        .run(|mut conn| {
                            let trash_key = trash_key.clone();
                            let payload_key = payload_key.clone();
                            let servers_key = servers_key.clone();
                            let server_id = server_id.clone();
                            let expired_ids = expired_ids.clone();
                            async move {
                                let mut pipe = redis::pipe();
                                for id in &expired_ids {
                                    pipe.cmd("HDEL")
                                        .arg(&trash_key)
                                        .arg(id)
                                        .ignore()
                                        .cmd("HDEL")
                                        .arg(&payload_key)
                                        .arg(id)
                                        .ignore();
                                }
                                if removed_all {
                                    pipe.cmd("SREM").arg(&servers_key).arg(&server_id).ignore();
                                }
                                pipe.query_async::<()>(&mut conn).await
                            }
                        })
                        .await?;
                } else if total == 0 {
                    store
                        .run(|mut conn| {
                            let servers_key = servers_key.clone();
                            let server_id = server_id.clone();
                            async move {
                                redis::cmd("SREM")
                                    .arg(&servers_key)
                                    .arg(&server_id)
                                    .query_async::<()>(&mut conn)
                                    .await
                            }
                        })
                        .await?;
                }
            }
            Ok(purged)
        })
    }
}

// ---- metrics history -----------------------------------------------------------

impl MetricsBackend for RedisStore {
    fn put_sample(&self, server_id: String, minute: i64, ts_ms: i64, sample_json: String) -> StoreFuture<bool> {
        let store = self.clone();
        Box::pin(async move {
            let member = format!("{minute}:{ts_ms}\n{sample_json}");
            let metrics_key = store.scoped_key("metrics", &server_id);
            let servers_key = store.key("metric_servers");
            let script = redis::Script::new(METRIC_ADD_LUA);
            let added: i64 = store
                .run(|mut conn| {
                    let script = script.clone();
                    let metrics_key = metrics_key.clone();
                    let servers_key = servers_key.clone();
                    let server_id = server_id.clone();
                    let member = member.clone();
                    async move {
                        script
                            .key(&metrics_key)
                            .key(&servers_key)
                            .arg(&server_id)
                            .arg(minute)
                            .arg(ts_ms)
                            .arg(&member)
                            .arg(METRICS_TTL_SECS)
                            .invoke_async(&mut conn)
                            .await
                    }
                })
                .await?;
            Ok(added > 0)
        })
    }

    fn read_since(&self, server_id: String, from_ms: i64, _now_ms: i64) -> StoreFuture<Vec<Box<RawValue>>> {
        let store = self.clone();
        Box::pin(async move {
            let metrics_key = store.scoped_key("metrics", &server_id);
            let members: Vec<String> = store
                .run(|mut conn| {
                    let metrics_key = metrics_key.clone();
                    async move {
                        redis::cmd("ZRANGEBYSCORE")
                            .arg(&metrics_key)
                            .arg(from_ms as f64)
                            .arg("+inf")
                            .query_async(&mut conn)
                            .await
                    }
                })
                .await?;
            let mut samples = Vec::with_capacity(members.len());
            for member in members {
                let raw_json = member.split_once('\n').map_or(member.as_str(), |(_, json)| json);
                samples.push(RawValue::from_string(raw_json.to_string()).map_err(io::Error::other)?);
            }
            Ok(samples)
        })
    }

    fn remove_server(&self, server_id: String) -> StoreFuture<()> {
        let store = self.clone();
        Box::pin(async move {
            let metrics_key = store.scoped_key("metrics", &server_id);
            let servers_key = store.key("metric_servers");
            store
                .run(|mut conn| {
                    let metrics_key = metrics_key.clone();
                    let servers_key = servers_key.clone();
                    let server_id = server_id.clone();
                    async move {
                        redis::pipe()
                            .cmd("DEL")
                            .arg(&metrics_key)
                            .ignore()
                            .cmd("SREM")
                            .arg(&servers_key)
                            .arg(&server_id)
                            .ignore()
                            .query_async::<()>(&mut conn)
                            .await
                    }
                })
                .await
        })
    }

    fn prune_before_day(&self, _oldest_day: i64, cutoff_ms: i64) -> StoreFuture<usize> {
        let store = self.clone();
        Box::pin(async move {
            let servers_key = store.key("metric_servers");
            let servers: Vec<String> = store
                .run(|mut conn| {
                    let servers_key = servers_key.clone();
                    async move { redis::cmd("SMEMBERS").arg(&servers_key).query_async(&mut conn).await }
                })
                .await?;
            let max_score = format!("({cutoff_ms}");
            let mut pruned = 0usize;
            for server_id in servers {
                let metrics_key = store.scoped_key("metrics", &server_id);
                let removed: usize = store
                    .run(|mut conn| {
                        let metrics_key = metrics_key.clone();
                        let max_score = max_score.clone();
                        async move {
                            redis::cmd("ZREMRANGEBYSCORE")
                                .arg(&metrics_key)
                                .arg("-inf")
                                .arg(&max_score)
                                .query_async(&mut conn)
                                .await
                        }
                    })
                    .await?;
                pruned += removed;
            }
            Ok(pruned)
        })
    }
}

// ---- page rows, key notes and scripts ------------------------------------------

impl PageDataBackend for RedisStore {
    fn rows(&self, account: String) -> StoreFuture<AccountRows> {
        let store = self.clone();
        Box::pin(async move {
            let key = store.scoped_key("page_rows", &account);
            let pairs: Vec<(String, String)> = store
                .run(|mut conn| {
                    let key = key.clone();
                    async move { redis::cmd("HGETALL").arg(&key).query_async(&mut conn).await }
                })
                .await?;
            let mut out = AccountRows::new();
            for (field, value) in pairs {
                if let Some((table, row_key)) = field.split_once('\0') {
                    out.entry(table.to_string())
                        .or_default()
                        .insert(row_key.to_string(), value);
                }
            }
            Ok(out)
        })
    }

    fn put_row(
        &self,
        account: String,
        table: String,
        key: String,
        value: Option<String>,
    ) -> BoxFuture<'static, Result<(), RowError>> {
        let store = self.clone();
        Box::pin(async move {
            let rows_key = store.scoped_key("page_rows", &account);
            let field = format!("{table}\0{key}");
            match value {
                Some(val) => {
                    if key.len().saturating_add(val.len()) > MAX_ACCOUNT_BYTES {
                        return Err(RowError::TooLarge);
                    }
                    let script = redis::Script::new(PAGE_ROW_PUT_LUA);
                    let ok: i64 = store
                        .run(|mut conn| {
                            let script = script.clone();
                            let rows_key = rows_key.clone();
                            let field = field.clone();
                            let val = val.clone();
                            async move {
                                script
                                    .key(&rows_key)
                                    .arg(&field)
                                    .arg(&val)
                                    .arg(MAX_ACCOUNT_BYTES)
                                    .invoke_async(&mut conn)
                                    .await
                            }
                        })
                        .await
                        .map_err(RowError::Store)?;
                    if ok == 0 {
                        return Err(RowError::TooLarge);
                    }
                    Ok(())
                }
                None => store
                    .run(|mut conn| {
                        let rows_key = rows_key.clone();
                        let field = field.clone();
                        async move {
                            redis::cmd("HDEL")
                                .arg(&rows_key)
                                .arg(&field)
                                .query_async::<()>(&mut conn)
                                .await
                        }
                    })
                    .await
                    .map_err(RowError::Store),
            }
        })
    }

    fn forget_rows(&self, account: String) -> StoreFuture<()> {
        let store = self.clone();
        Box::pin(async move {
            let rows_key = store.scoped_key("page_rows", &account);
            store
                .run(|mut conn| {
                    let rows_key = rows_key.clone();
                    async move { redis::cmd("DEL").arg(&rows_key).query_async::<()>(&mut conn).await }
                })
                .await
        })
    }

    fn list_notes(&self, server_id: String) -> StoreFuture<BTreeMap<String, KeyNote>> {
        let store = self.clone();
        Box::pin(async move {
            let notes_key = store.scoped_key("key_notes", &server_id);
            let pairs: Vec<(String, String)> = store
                .run(|mut conn| {
                    let notes_key = notes_key.clone();
                    async move { redis::cmd("HGETALL").arg(&notes_key).query_async(&mut conn).await }
                })
                .await?;
            let mut notes = BTreeMap::new();
            for (k, doc) in pairs {
                notes.insert(k, from_json::<KeyNote>(&doc)?);
            }
            Ok(notes)
        })
    }

    fn put_note(&self, server_id: String, key: String, note: Option<KeyNote>) -> StoreFuture<()> {
        let store = self.clone();
        Box::pin(async move {
            let notes_key = store.scoped_key("key_notes", &server_id);
            match note {
                Some(note) => {
                    let doc = to_json(&note)?;
                    store
                        .run(|mut conn| {
                            let notes_key = notes_key.clone();
                            let key = key.clone();
                            let doc = doc.clone();
                            async move {
                                redis::cmd("HSET")
                                    .arg(&notes_key)
                                    .arg(&key)
                                    .arg(&doc)
                                    .query_async::<()>(&mut conn)
                                    .await
                            }
                        })
                        .await
                }
                None => {
                    store
                        .run(|mut conn| {
                            let notes_key = notes_key.clone();
                            let key = key.clone();
                            async move {
                                redis::cmd("HDEL")
                                    .arg(&notes_key)
                                    .arg(&key)
                                    .query_async::<()>(&mut conn)
                                    .await
                            }
                        })
                        .await
                }
            }
        })
    }

    fn remove_server_notes(&self, server_id: String) -> StoreFuture<()> {
        let store = self.clone();
        Box::pin(async move {
            let notes_key = store.scoped_key("key_notes", &server_id);
            store
                .run(|mut conn| {
                    let notes_key = notes_key.clone();
                    async move { redis::cmd("DEL").arg(&notes_key).query_async::<()>(&mut conn).await }
                })
                .await
        })
    }

    fn list_scripts(&self) -> StoreFuture<Vec<ScriptRecord>> {
        let store = self.clone();
        Box::pin(async move {
            let scripts_key = store.key("scripts");
            let pairs: Vec<(String, String)> = store
                .run(|mut conn| {
                    let scripts_key = scripts_key.clone();
                    async move { redis::cmd("HGETALL").arg(&scripts_key).query_async(&mut conn).await }
                })
                .await?;
            let mut scripts = Vec::with_capacity(pairs.len());
            for (_, doc) in pairs {
                scripts.push(from_json::<ScriptRecord>(&doc)?);
            }
            scripts.sort_by(|a, b| a.id.cmp(&b.id));
            Ok(scripts)
        })
    }

    fn put_script(&self, script: ScriptRecord) -> StoreFuture<()> {
        let store = self.clone();
        Box::pin(async move {
            let doc = to_json(&script)?;
            let scripts_key = store.key("scripts");
            let id = script.id;
            store
                .run(|mut conn| {
                    let scripts_key = scripts_key.clone();
                    let id = id.clone();
                    let doc = doc.clone();
                    async move {
                        redis::cmd("HSET")
                            .arg(&scripts_key)
                            .arg(&id)
                            .arg(&doc)
                            .query_async::<()>(&mut conn)
                            .await
                    }
                })
                .await
        })
    }

    fn remove_script(&self, id: String) -> StoreFuture<Option<ScriptRecord>> {
        let store = self.clone();
        Box::pin(async move {
            let scripts_key = store.key("scripts");
            let doc: Option<String> = store
                .run(|mut conn| {
                    let scripts_key = scripts_key.clone();
                    let id = id.clone();
                    async move {
                        let (doc, _): (Option<String>, i64) = redis::pipe()
                            .cmd("HGET")
                            .arg(&scripts_key)
                            .arg(&id)
                            .cmd("HDEL")
                            .arg(&scripts_key)
                            .arg(&id)
                            .query_async(&mut conn)
                            .await?;
                        Ok(doc)
                    }
                })
                .await?;
            doc.map(|d| from_json::<ScriptRecord>(&d)).transpose()
        })
    }
}

// ---- audit log in Redis --------------------------------------------------------

#[derive(Serialize, Deserialize)]
pub(super) struct StoredAudit {
    pub(super) id: u64,
    pub(super) at_ms: i64,
    pub(super) account: String,
    pub(super) event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) server: Option<String>,
    pub(super) line: String,
}

impl AuditBackend for RedisStore {
    fn write_batch(&self, batch: Vec<AuditEntry>) -> StoreFuture<()> {
        let store = self.clone();
        Box::pin(async move { store.write_audit_batch(batch).await })
    }

    fn query(&self, q: AuditQuery) -> StoreFuture<AuditPage> {
        let store = self.clone();
        Box::pin(async move {
            let limit = q.limit();
            let before_id: Option<u64> = q.before.as_deref().and_then(|s| s.parse().ok());
            let max_score = match before_id {
                Some(before) => format!("({before}"),
                None => "+inf".to_string(),
            };
            let audit_key = store.key("audit");
            let mut matched: Vec<(u64, Box<RawValue>)> = Vec::with_capacity(limit);
            let mut offset = 0isize;
            const CHUNK: isize = 250;

            loop {
                let raw: Vec<String> = store
                    .run(|mut conn| {
                        let audit_key = audit_key.clone();
                        let max_score = max_score.clone();
                        async move {
                            redis::cmd("ZREVRANGEBYSCORE")
                                .arg(&audit_key)
                                .arg(&max_score)
                                .arg("-inf")
                                .arg("LIMIT")
                                .arg(offset)
                                .arg(CHUNK)
                                .query_async(&mut conn)
                                .await
                        }
                    })
                    .await?;
                let fetched = raw.len();
                for doc in raw {
                    let entry = from_json::<StoredAudit>(&doc)?;
                    if q.since_ms.is_some_and(|since| entry.at_ms < since) {
                        continue;
                    }
                    if q.until_ms.is_some_and(|until| entry.at_ms > until) {
                        continue;
                    }
                    if q.account.as_ref().is_some_and(|acc| &entry.account != acc) {
                        continue;
                    }
                    if q.event.as_ref().is_some_and(|ev| &entry.event != ev) {
                        continue;
                    }
                    if q.server.as_ref().is_some_and(|srv| entry.server.as_ref() != Some(srv)) {
                        continue;
                    }
                    let raw_line = RawValue::from_string(entry.line).map_err(io::Error::other)?;
                    matched.push((entry.id, raw_line));
                    if matched.len() == limit {
                        break;
                    }
                }
                if matched.len() == limit || (fetched as isize) < CHUNK {
                    break;
                }
                offset += CHUNK;
            }

            let mut page = AuditPage::default();
            if matched.len() == limit {
                page.next = matched.last().map(|(id, _)| id.to_string());
            }
            page.lines = matched.into_iter().map(|(_, line)| line).collect();
            Ok(page)
        })
    }

    fn prune(&self, before_ms: i64) -> StoreFuture<u64> {
        let store = self.clone();
        Box::pin(async move {
            store
                .prune_audit_bounded(
                    before_ms,
                    AUDIT_PRUNE_BATCH,
                    AUDIT_PRUNE_MAX_INSPECTED,
                    AUDIT_PRUNE_SLACK_MS,
                )
                .await
        })
    }
}

impl RedisStore {
    /// Prunes expired audit entries in bounded batches up to `max_inspected`
    /// items per call, stopping once entries exceed `before_ms + slack_ms`.
    pub(crate) async fn prune_audit_bounded(
        &self,
        before_ms: i64,
        batch_size: usize,
        max_inspected: usize,
        slack_ms: i64,
    ) -> io::Result<u64> {
        let audit_key = self.key("audit");
        let script = redis::Script::new(AUDIT_PRUNE_LUA);
        self.run(|mut conn| {
            let script = script.clone();
            let audit_key = audit_key.clone();
            async move {
                script
                    .key(&audit_key)
                    .arg(before_ms)
                    .arg(batch_size)
                    .arg(max_inspected)
                    .arg(slack_ms)
                    .invoke_async(&mut conn)
                    .await
            }
        })
        .await
    }

    /// Append a batch of audit entries directly into `{prefix}:audit`.
    pub(crate) async fn write_audit_batch(&self, batch: Vec<AuditEntry>) -> io::Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let seq_key = self.key("audit_seq");
        let audit_key = self.key("audit");
        let count = batch.len() as i64;
        let end_id: u64 = self
            .run(|mut conn| {
                let seq_key = seq_key.clone();
                async move {
                    redis::cmd("INCRBY")
                        .arg(&seq_key)
                        .arg(count)
                        .query_async(&mut conn)
                        .await
                }
            })
            .await?;
        let start_id = end_id.saturating_sub(batch.len() as u64) + 1;
        let mut docs = Vec::with_capacity(batch.len());
        for (idx, entry) in batch.into_iter().enumerate() {
            let id = start_id + idx as u64;
            let stored = StoredAudit {
                id,
                at_ms: entry.at_ms,
                account: entry.account,
                event: entry.event,
                server: entry.server,
                line: String::from_utf8_lossy(&entry.line).into_owned(),
            };
            docs.push((id, to_json(&stored)?));
        }
        if docs.is_empty() {
            return Ok(());
        }
        let ttl_secs = audit_ttl_secs(self.audit_retention_days);
        self.run(|mut conn| {
            let audit_key = audit_key.clone();
            let docs = docs.clone();
            async move {
                let mut pipe = redis::pipe();
                for (id, doc) in &docs {
                    pipe.cmd("ZADD").arg(&audit_key).arg(*id as f64).arg(doc).ignore();
                }
                match ttl_secs {
                    Some(ttl) => {
                        pipe.cmd("EXPIRE").arg(&audit_key).arg(ttl).ignore();
                    }
                    None => {
                        pipe.cmd("PERSIST").arg(&audit_key).ignore();
                    }
                }
                pipe.query_async::<()>(&mut conn).await
            }
        })
        .await
    }

    /// Reads `{prefix}:audit` entries in insertion order (`ZRANGE start stop`).
    pub(crate) async fn audit_range_asc(&self, start: isize, stop: isize) -> io::Result<Vec<String>> {
        let audit_key = self.key("audit");
        let raw: Vec<String> = self
            .run(|mut conn| {
                let audit_key = audit_key.clone();
                async move {
                    redis::cmd("ZRANGE")
                        .arg(&audit_key)
                        .arg(start)
                        .arg(stop)
                        .query_async(&mut conn)
                        .await
                }
            })
            .await?;
        raw.into_iter()
            .map(|doc| Ok(from_json::<StoredAudit>(&doc)?.line))
            .collect()
    }
}
