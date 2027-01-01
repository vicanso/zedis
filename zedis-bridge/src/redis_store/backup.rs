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

//! Consistent Redis / Valkey backup export, empty check, clear (`--force`),
//! and restore.

use super::data::StoredAudit;
use super::{MASTER_KEY_CHECK, RedisStore, SETUP_TTL_SECS, from_json};
use crate::accounts::AccountOp;
use crate::auth::now_secs;
use crate::backup::archive::{
    BackupAuditEntry, BackupKeyNote, BackupMetricSample, BackupPageRow, BackupPayload, BackupSetupToken,
    BackupTrashEntry, decode_trash_payloads, validate_server_docs,
};
use crate::import::write_audit_batches;
use crate::key_rotation::{PreparedRotation, RawRotationSnapshot};
use crate::page_data::{KeyNote, RowError};
use crate::store::{AccountStore, AuditEntry, PageDataBackend, SetupStore};
use crate::trash::{Meta, cutoff_ms, now_ms};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde_json::value::RawValue;
use std::collections::{BTreeSet, HashMap};
use std::io;
use zedis_connection::RedisServer;

impl RedisStore {
    async fn scan_scoped_keys(&self, scope: &str) -> io::Result<Vec<String>> {
        let exact_prefix = format!("{}:{scope}", self.prefix);
        let pattern = format!("{exact_prefix}*");
        let mut cursor: u64 = 0;
        let mut found = BTreeSet::new();

        loop {
            let (next_cursor, batch): (u64, Vec<String>) = self
                .run(|mut conn| {
                    let pattern = pattern.clone();
                    async move {
                        redis::cmd("SCAN")
                            .arg(cursor)
                            .arg("MATCH")
                            .arg(&pattern)
                            .arg("COUNT")
                            .arg(500)
                            .query_async(&mut conn)
                            .await
                    }
                })
                .await?;
            for key in batch {
                if key.starts_with(&exact_prefix) {
                    found.insert(key);
                }
            }
            if next_cursor == 0 {
                break;
            }
            cursor = next_cursor;
        }
        Ok(found.into_iter().collect())
    }

    /// Whether this Redis store holds any domain data under `{prefix}:*`.
    pub(crate) async fn is_domain_empty(&self) -> io::Result<bool> {
        let counts: (u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) = self
            .run(|mut conn| {
                let accounts = self.key("accounts");
                let invites = self.key("invites");
                let signups = self.key("signups");
                let servers = self.key("servers");
                let scripts = self.key("scripts");
                let logins = self.key("logins");
                let audit = self.key("audit");
                let trash_servers = self.key("trash_servers");
                let metric_servers = self.key("metric_servers");
                let setup_token = self.key("setup_token");
                async move {
                    redis::pipe()
                        .cmd("HLEN")
                        .arg(&accounts)
                        .cmd("HLEN")
                        .arg(&invites)
                        .cmd("HLEN")
                        .arg(&signups)
                        .cmd("HLEN")
                        .arg(&servers)
                        .cmd("HLEN")
                        .arg(&scripts)
                        .cmd("HLEN")
                        .arg(&logins)
                        .cmd("ZCARD")
                        .arg(&audit)
                        .cmd("SCARD")
                        .arg(&trash_servers)
                        .cmd("SCARD")
                        .arg(&metric_servers)
                        .cmd("EXISTS")
                        .arg(&setup_token)
                        .query_async(&mut conn)
                        .await
                }
            })
            .await?;

        let sum =
            counts.0 + counts.1 + counts.2 + counts.3 + counts.4 + counts.5 + counts.6 + counts.7 + counts.8 + counts.9;
        if sum > 0 {
            return Ok(false);
        }
        if !self.scan_scoped_keys("page_rows:").await?.is_empty() {
            return Ok(false);
        }
        if !self.scan_scoped_keys("key_notes:").await?.is_empty() {
            return Ok(false);
        }
        Ok(true)
    }

    /// Exports all domain state under `{prefix}:*` without mutating Redis.
    pub(crate) async fn export_backup(&self, include_audit: bool) -> io::Result<BackupPayload> {
        let accounts_at = AccountStore::load(self).await?;
        let servers = self.export_servers_raw().await?;
        let scripts = PageDataBackend::list_scripts(self).await?;
        let page_rows = self.export_page_rows().await?;
        let key_notes = self.export_key_notes().await?;
        let trash = self.export_live_trash().await?;
        let metrics = self.export_metrics().await?;
        let setup_token = self.export_setup_token().await?;
        let audit = if include_audit {
            self.export_audit().await?
        } else {
            Vec::new()
        };

        Ok(BackupPayload {
            accounts: accounts_at.accounts,
            invites: accounts_at.invites,
            signups: accounts_at.signups,
            servers,
            scripts,
            page_rows,
            key_notes,
            trash,
            metrics,
            setup_token,
            audit,
        })
    }

    async fn export_servers_raw(&self) -> io::Result<Vec<String>> {
        let servers_key = self.key("servers");
        let mut pairs: Vec<(String, String)> = self
            .run(|mut conn| {
                let servers_key = servers_key.clone();
                async move { redis::cmd("HGETALL").arg(&servers_key).query_async(&mut conn).await }
            })
            .await?;
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(pairs.into_iter().map(|(_, doc)| doc).collect())
    }

    async fn export_page_rows(&self) -> io::Result<Vec<BackupPageRow>> {
        let key_prefix = format!("{}:page_rows:", self.prefix);
        let keys = self.scan_scoped_keys("page_rows:").await?;
        let mut out = Vec::new();
        for full_key in keys {
            let Some(account) = full_key.strip_prefix(&key_prefix) else {
                continue;
            };
            let pairs: Vec<(String, String)> = self
                .run(|mut conn| {
                    let full_key = full_key.clone();
                    async move { redis::cmd("HGETALL").arg(&full_key).query_async(&mut conn).await }
                })
                .await?;
            for (field, value) in pairs {
                if let Some((table, row_key)) = field.split_once('\0') {
                    out.push(BackupPageRow {
                        account: account.to_string(),
                        table: table.to_string(),
                        key: row_key.to_string(),
                        value,
                    });
                }
            }
        }
        Ok(out)
    }

    async fn export_key_notes(&self) -> io::Result<Vec<BackupKeyNote>> {
        let key_prefix = format!("{}:key_notes:", self.prefix);
        let keys = self.scan_scoped_keys("key_notes:").await?;
        let mut out = Vec::new();
        for full_key in keys {
            let Some(server_id) = full_key.strip_prefix(&key_prefix) else {
                continue;
            };
            let pairs: Vec<(String, String)> = self
                .run(|mut conn| {
                    let full_key = full_key.clone();
                    async move { redis::cmd("HGETALL").arg(&full_key).query_async(&mut conn).await }
                })
                .await?;
            for (redis_key, doc) in pairs {
                out.push(BackupKeyNote {
                    server_id: server_id.to_string(),
                    redis_key,
                    note: from_json::<KeyNote>(&doc)?,
                });
            }
        }
        Ok(out)
    }

    async fn export_live_trash(&self) -> io::Result<Vec<BackupTrashEntry>> {
        let servers_key = self.key("trash_servers");
        let servers: Vec<String> = self
            .run(|mut conn| {
                let servers_key = servers_key.clone();
                async move { redis::cmd("SMEMBERS").arg(&servers_key).query_async(&mut conn).await }
            })
            .await?;
        let cutoff = cutoff_ms(now_ms());
        let mut out = Vec::new();
        for server_id in servers {
            type TrashRawPairs = (Vec<(String, String)>, Vec<(String, Vec<u8>)>);
            let trash_key = self.scoped_key("trash", &server_id);
            let payload_key = self.scoped_key("trash_payload", &server_id);
            let (meta_pairs, payload_pairs): TrashRawPairs = self
                .run(|mut conn| {
                    let trash_key = trash_key.clone();
                    let payload_key = payload_key.clone();
                    async move {
                        redis::pipe()
                            .cmd("HGETALL")
                            .arg(&trash_key)
                            .cmd("HGETALL")
                            .arg(&payload_key)
                            .query_async(&mut conn)
                            .await
                    }
                })
                .await?;
            let payloads: HashMap<String, Vec<u8>> = payload_pairs.into_iter().collect();
            for (id, doc) in meta_pairs {
                let meta = from_json::<Meta>(&doc)?;
                if meta.deleted_at_ms > cutoff
                    && let Some(bytes) = payloads.get(&id)
                {
                    out.push(BackupTrashEntry {
                        server_id: server_id.clone(),
                        meta,
                        sealed_payload_b64: BASE64.encode(bytes),
                    });
                }
            }
        }
        Ok(out)
    }

    async fn export_metrics(&self) -> io::Result<Vec<BackupMetricSample>> {
        let servers_key = self.key("metric_servers");
        let servers: Vec<String> = self
            .run(|mut conn| {
                let servers_key = servers_key.clone();
                async move { redis::cmd("SMEMBERS").arg(&servers_key).query_async(&mut conn).await }
            })
            .await?;
        let mut out = Vec::new();
        for server_id in servers {
            let metrics_key = self.scoped_key("metrics", &server_id);
            let members: Vec<String> = self
                .run(|mut conn| {
                    let metrics_key = metrics_key.clone();
                    async move {
                        redis::cmd("ZRANGE")
                            .arg(&metrics_key)
                            .arg(0)
                            .arg(-1)
                            .query_async(&mut conn)
                            .await
                    }
                })
                .await?;
            for member in members {
                if let Some((head, json)) = member.split_once('\n')
                    && let Some((_, ts_str)) = head.split_once(':')
                    && let Ok(ts_ms) = ts_str.parse::<i64>()
                {
                    out.push(BackupMetricSample {
                        server_id: server_id.clone(),
                        ts_ms,
                        sample: RawValue::from_string(json.to_string()).map_err(io::Error::other)?,
                    });
                }
            }
        }
        Ok(out)
    }

    async fn export_setup_token(&self) -> io::Result<Option<BackupSetupToken>> {
        let setup_key = self.key("setup_token");
        let hash: Option<String> = self
            .run(|mut conn| {
                let setup_key = setup_key.clone();
                async move { redis::cmd("GET").arg(&setup_key).query_async(&mut conn).await }
            })
            .await?;
        Ok(hash.map(|token_sha256| BackupSetupToken::Hashed {
            token_sha256,
            created_at_secs: i64::try_from(now_secs()).unwrap_or(i64::MAX),
        }))
    }

    async fn export_audit(&self) -> io::Result<Vec<BackupAuditEntry>> {
        const CHUNK: isize = 500;
        let audit_key = self.key("audit");
        let mut out = Vec::new();
        let mut start: isize = 0;

        loop {
            let stop = start + CHUNK - 1;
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
            let count = raw.len();
            for doc in raw {
                let entry = from_json::<StoredAudit>(&doc)?;
                out.push(BackupAuditEntry {
                    at_ms: entry.at_ms,
                    account: entry.account,
                    event: entry.event,
                    server: entry.server,
                    line: entry.line,
                });
            }
            if (count as isize) < CHUNK {
                break;
            }
            start += CHUNK;
        }
        Ok(out)
    }

    async fn clear_for_restore(&self) -> io::Result<()> {
        let mut keys = vec![
            self.key("accounts"),
            self.key("invites"),
            self.key("signups"),
            self.key("servers"),
            self.key("scripts"),
            self.key("logins"),
            self.key("throttle"),
            self.key("presence"),
            self.key("setup_token"),
            self.key("audit"),
            self.key("audit_seq"),
            self.key("trash_servers"),
            self.key("metric_servers"),
        ];
        for scope in ["page_rows:", "key_notes:", "trash:", "trash_payload:", "metrics:"] {
            keys.extend(self.scan_scoped_keys(scope).await?);
        }

        let versions_key = self.key("versions");
        self.run(|mut conn| {
            let keys = keys.clone();
            let versions_key = versions_key.clone();
            async move {
                let mut pipe = redis::pipe();
                for chunk in keys.chunks(256) {
                    let mut cmd = redis::cmd("DEL");
                    for key in chunk {
                        cmd.arg(key);
                    }
                    pipe.add_command(cmd).ignore();
                }
                pipe.cmd("HINCRBY")
                    .arg(&versions_key)
                    .arg("servers")
                    .arg(1i64)
                    .ignore()
                    .cmd("HINCRBY")
                    .arg(&versions_key)
                    .arg("accounts")
                    .arg(1i64)
                    .ignore()
                    .cmd("HINCRBY")
                    .arg(&versions_key)
                    .arg("logins_revoked")
                    .arg(1i64)
                    .ignore()
                    .query_async::<()>(&mut conn)
                    .await
            }
        })
        .await
    }

    /// Restores a validated [`BackupPayload`] into this Redis store, clearing
    /// existing `{prefix}:*` domain keys first when `force` is true.
    pub(crate) async fn restore_backup(&self, payload: &BackupPayload, force: bool) -> io::Result<Vec<String>> {
        let decoded_servers = validate_server_docs(&payload.servers)?;
        let decoded_trash = decode_trash_payloads(&payload.trash)?;

        if force {
            self.clear_for_restore().await?;
        }

        let ops: Vec<AccountOp> = payload
            .accounts
            .iter()
            .cloned()
            .map(AccountOp::PutAccount)
            .chain(payload.invites.iter().cloned().map(AccountOp::PutInvite))
            .chain(payload.signups.iter().cloned().map(AccountOp::PutSignup))
            .collect();
        if !ops.is_empty() {
            let ver = AccountStore::version(self).await?;
            if AccountStore::apply(self, ver, ops).await?.is_none() {
                return Err(io::Error::other("accounts changed concurrently during restore"));
            }
        }

        if !decoded_servers.is_empty() {
            let servers_key = self.key("servers");
            let versions_key = self.key("versions");
            self.run(|mut conn| {
                let servers_key = servers_key.clone();
                let versions_key = versions_key.clone();
                let decoded_servers = decoded_servers.clone();
                async move {
                    let mut pipe = redis::pipe();
                    for (server, doc) in &decoded_servers {
                        pipe.cmd("HSET").arg(&servers_key).arg(&server.id).arg(doc).ignore();
                    }
                    pipe.cmd("HINCRBY")
                        .arg(&versions_key)
                        .arg("servers")
                        .arg(1i64)
                        .ignore()
                        .query_async::<()>(&mut conn)
                        .await
                }
            })
            .await?;
        }

        for script in &payload.scripts {
            PageDataBackend::put_script(self, script.clone()).await?;
        }
        for row in &payload.page_rows {
            PageDataBackend::put_row(
                self,
                row.account.clone(),
                row.table.clone(),
                row.key.clone(),
                Some(row.value.clone()),
            )
            .await
            .map_err(|e| match e {
                RowError::TooLarge => io::Error::other("account rows exceed size limit"),
                RowError::Store(err) => err,
            })?;
        }
        for note in &payload.key_notes {
            PageDataBackend::put_note(
                self,
                note.server_id.clone(),
                note.redis_key.clone(),
                Some(note.note.clone()),
            )
            .await?;
        }
        for item in decoded_trash {
            self.import_trash(&item.server_id, &item.meta, item.payload).await?;
        }
        for sample in &payload.metrics {
            self.import_metric(&sample.server_id, sample.ts_ms, &sample.sample)
                .await?;
        }
        if let Some(token) = &payload.setup_token {
            match token {
                BackupSetupToken::Plaintext { token } => SetupStore::put(self, token.clone()).await?,
                BackupSetupToken::Hashed { token_sha256, .. } => {
                    let setup_key = self.key("setup_token");
                    let hash = token_sha256.clone();
                    self.run(|mut conn| {
                        let setup_key = setup_key.clone();
                        let hash = hash.clone();
                        async move {
                            redis::cmd("SET")
                                .arg(&setup_key)
                                .arg(&hash)
                                .arg("EX")
                                .arg(SETUP_TTL_SECS)
                                .query_async::<()>(&mut conn)
                                .await
                        }
                    })
                    .await?;
                }
            }
        }
        if !payload.audit.is_empty() {
            let entries: Vec<AuditEntry> = payload
                .audit
                .iter()
                .map(|a| AuditEntry {
                    at_ms: a.at_ms,
                    account: a.account.clone(),
                    event: a.event.clone(),
                    server: a.server.clone(),
                    line: a.line.as_bytes().to_vec(),
                })
                .collect();
            write_audit_batches(entries, self).await?;
        }
        Ok(Vec::new())
    }

    /// Reads all key-sealed Redis records (`{prefix}:meta`, `{prefix}:servers`,
    /// live recycle-bin payloads) without mutating anything.
    pub(crate) async fn export_rotation_snapshot(&self) -> io::Result<RawRotationSnapshot> {
        let master_key_check = self.read_master_key_check().await?;
        let servers_key = self.key("servers");
        let mut server_pairs: Vec<(String, String)> = self
            .run(|mut conn| {
                let servers_key = servers_key.clone();
                async move { redis::cmd("HGETALL").arg(&servers_key).query_async(&mut conn).await }
            })
            .await?;
        server_pairs.sort_by(|a, b| a.0.cmp(&b.0));

        let mut servers = Vec::with_capacity(server_pairs.len());
        for (id, raw_doc) in server_pairs {
            let server: RedisServer = from_json(&raw_doc)?;
            servers.push((id, server));
        }

        let trash_servers_key = self.key("trash_servers");
        let mut trash_servers: Vec<String> = self
            .run(|mut conn| {
                let trash_servers_key = trash_servers_key.clone();
                async move {
                    redis::cmd("SMEMBERS")
                        .arg(&trash_servers_key)
                        .query_async(&mut conn)
                        .await
                }
            })
            .await?;
        trash_servers.sort();

        let cutoff = cutoff_ms(now_ms());
        let mut live_trash = Vec::new();
        for server_id in trash_servers {
            type TrashRawPairs = (Vec<(String, String)>, Vec<(String, Vec<u8>)>);
            let trash_key = self.scoped_key("trash", &server_id);
            let payload_key = self.scoped_key("trash_payload", &server_id);
            let (mut meta_pairs, payload_pairs): TrashRawPairs = self
                .run(|mut conn| {
                    let trash_key = trash_key.clone();
                    let payload_key = payload_key.clone();
                    async move {
                        redis::pipe()
                            .cmd("HGETALL")
                            .arg(&trash_key)
                            .cmd("HGETALL")
                            .arg(&payload_key)
                            .query_async(&mut conn)
                            .await
                    }
                })
                .await?;
            meta_pairs.sort_by(|a, b| a.0.cmp(&b.0));
            let payloads: HashMap<String, Vec<u8>> = payload_pairs.into_iter().collect();
            for (id, doc) in meta_pairs {
                let meta = from_json::<Meta>(&doc)?;
                if meta.deleted_at_ms > cutoff
                    && let Some(bytes) = payloads.get(&id)
                {
                    live_trash.push((server_id.clone(), meta, bytes.clone()));
                }
            }
        }

        let mut accounts = Vec::new();
        let accounts_key = self.key("accounts");
        let mut account_pairs: Vec<(String, String)> = self
            .run(|mut conn| {
                let accounts_key = accounts_key.clone();
                async move { redis::cmd("HGETALL").arg(&accounts_key).query_async(&mut conn).await }
            })
            .await?;
        account_pairs.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, raw_doc) in account_pairs {
            accounts.push(from_json::<crate::accounts::AccountRecord>(&raw_doc)?);
        }

        Ok(RawRotationSnapshot {
            store_label: format!("redis (prefix: {})", self.prefix),
            master_key_check,
            servers,
            accounts,
            live_trash,
        })
    }

    /// Writes pre-verified rotated server docs, account MFA secrets, live
    /// trash payloads, and `{prefix}:meta` `master_key_check` while preserving
    /// existing trash TTLs.
    pub(crate) async fn apply_rotation(&self, prepared: &PreparedRotation) -> io::Result<()> {
        let servers_key = self.key("servers");
        let accounts_key = self.key("accounts");
        let versions_key = self.key("versions");
        let meta_key = self.key("meta");
        let prefix = self.prefix.clone();

        self.run(|mut conn| {
            let servers_key = servers_key.clone();
            let accounts_key = accounts_key.clone();
            let versions_key = versions_key.clone();
            let meta_key = meta_key.clone();
            let prefix = prefix.clone();
            async move {
                let mut pipe = redis::pipe();
                for srv in &prepared.servers {
                    pipe.cmd("HSET")
                        .arg(&servers_key)
                        .arg(&srv.id)
                        .arg(&srv.json_doc)
                        .ignore();
                }
                if !prepared.servers.is_empty() {
                    pipe.cmd("HINCRBY").arg(&versions_key).arg("servers").arg(1i64).ignore();
                }
                for acct in &prepared.accounts {
                    pipe.cmd("HSET")
                        .arg(&accounts_key)
                        .arg(&acct.record.name)
                        .arg(&acct.json_doc)
                        .ignore();
                }
                if !prepared.accounts.is_empty() {
                    pipe.cmd("HINCRBY")
                        .arg(&versions_key)
                        .arg("accounts")
                        .arg(1i64)
                        .ignore();
                }
                for item in &prepared.trash {
                    let payload_key = format!("{prefix}:trash_payload:{}", item.server_id);
                    pipe.cmd("HSET")
                        .arg(payload_key)
                        .arg(&item.id)
                        .arg(&item.payload)
                        .ignore();
                    if let Some(meta_json) = &item.meta_json_if_upgraded {
                        let trash_key = format!("{prefix}:trash:{}", item.server_id);
                        pipe.cmd("HSET").arg(trash_key).arg(&item.id).arg(meta_json).ignore();
                    }
                }
                pipe.cmd("HSET")
                    .arg(&meta_key)
                    .arg(MASTER_KEY_CHECK)
                    .arg(&prepared.new_master_key_check)
                    .ignore();
                pipe.query_async::<()>(&mut conn).await
            }
        })
        .await
    }
}
