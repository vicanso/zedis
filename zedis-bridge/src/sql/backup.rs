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

//! Consistent SQL backup export, empty check, clear (`--force`), and restore.

use super::records::{doc, record, sha256_hex};
use super::statements::{self as st};
use super::{MASTER_KEY_CHECK, SqlStore, db, stored};
use crate::accounts::{AccountRecord, InviteRecord, SignupRecord};
use crate::auth::now_secs;
use crate::backup::archive::{
    BackupAuditEntry, BackupKeyNote, BackupMetricSample, BackupPageRow, BackupPayload, BackupSetupToken,
    BackupTrashEntry, decode_trash_payloads, validate_server_docs,
};
use crate::import::write_audit_batches;
use crate::key_rotation::{PreparedRotation, RawRotationSnapshot};
use crate::page_data::{KeyNote, ScriptRecord};
use crate::store::AuditEntry;
use crate::trash::{Meta, cutoff_ms, now_ms};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde_json::value::RawValue;
use sqlx::{Any, Row, Transaction};
use std::io;
use zedis_connection::RedisServer;

impl SqlStore {
    /// Whether the SQL store contains any domain data (ignoring `store_versions`
    /// seeds and `store_meta.master_key_check`).
    pub(crate) async fn is_domain_empty(&self) -> io::Result<bool> {
        if !self.table_exists("accounts").await? {
            return Ok(true);
        }
        let core: i64 = sqlx::query(self.sql(&st::DOMAIN_DATA_COUNT))
            .fetch_one(&self.pool)
            .await
            .map_err(db)?
            .try_get(0)
            .map_err(db)?;
        if core > 0 {
            return Ok(false);
        }
        if self.table_exists("signups").await? {
            let signups: i64 = sqlx::query(self.sql(&st::SIGNUPS_COUNT))
                .fetch_one(&self.pool)
                .await
                .map_err(db)?
                .try_get(0)
                .map_err(db)?;
            if signups > 0 {
                return Ok(false);
            }
        }
        if self.table_exists("audit").await? {
            let audit: i64 = sqlx::query(self.sql(&st::AUDIT_COUNT))
                .fetch_one(&self.pool)
                .await
                .map_err(db)?
                .try_get(0)
                .map_err(db)?;
            if audit > 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Exports all bridge domain records in deterministic order without modifying
    /// the database.
    pub(crate) async fn export_backup(&self, include_audit: bool) -> io::Result<BackupPayload> {
        let mut payload = BackupPayload::default();
        if !self.table_exists("accounts").await? {
            return Ok(payload);
        }

        payload.accounts = self.query_docs::<AccountRecord>(&st::ACCOUNTS).await?;
        payload.invites = self.query_docs::<InviteRecord>(&st::INVITES).await?;
        if self.table_exists("signups").await? {
            payload.signups = self.query_docs::<SignupRecord>(&st::SIGNUPS).await?;
        }
        payload.servers = self.query_strings(&st::SERVERS).await?;
        payload.scripts = self.query_docs::<ScriptRecord>(&st::SCRIPTS).await?;
        payload.page_rows = self.export_page_rows().await?;
        payload.key_notes = self.export_key_notes().await?;
        payload.trash = self.export_live_trash().await?;
        payload.metrics = self.export_metrics().await?;
        payload.setup_token = self.export_setup_token().await?;
        if include_audit && self.table_exists("audit").await? {
            payload.audit = self.export_audit().await?;
        }
        Ok(payload)
    }

    async fn query_docs<T: serde::de::DeserializeOwned>(&self, stmt: &st::Stmt) -> io::Result<Vec<T>> {
        sqlx::query(self.sql(stmt))
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .iter()
            .map(|row| record::<T>(&row.try_get::<String, _>(0).map_err(db)?))
            .collect()
    }

    async fn query_strings(&self, stmt: &st::Stmt) -> io::Result<Vec<String>> {
        sqlx::query(self.sql(stmt))
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .iter()
            .map(|row| row.try_get::<String, _>(0).map_err(db))
            .collect()
    }

    async fn export_page_rows(&self) -> io::Result<Vec<BackupPageRow>> {
        sqlx::query(self.sql(&st::PAGE_ROWS_ALL))
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .iter()
            .map(|row| {
                Ok(BackupPageRow {
                    account: row.try_get(0).map_err(db)?,
                    table: row.try_get(1).map_err(db)?,
                    key: row.try_get(2).map_err(db)?,
                    value: row.try_get(3).map_err(db)?,
                })
            })
            .collect()
    }

    async fn export_key_notes(&self) -> io::Result<Vec<BackupKeyNote>> {
        sqlx::query(self.sql(&st::KEY_NOTES_ALL))
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .iter()
            .map(|row| {
                Ok(BackupKeyNote {
                    server_id: row.try_get(0).map_err(db)?,
                    redis_key: row.try_get(1).map_err(db)?,
                    note: record::<KeyNote>(&row.try_get::<String, _>(2).map_err(db)?)?,
                })
            })
            .collect()
    }

    async fn export_live_trash(&self) -> io::Result<Vec<BackupTrashEntry>> {
        let cutoff = cutoff_ms(now_ms());
        sqlx::query(self.sql(&st::TRASH_LIVE_ALL))
            .bind(cutoff)
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .iter()
            .map(|row| {
                let server_id: String = row.try_get(0).map_err(db)?;
                let meta: Meta = record(&row.try_get::<String, _>(1).map_err(db)?)?;
                let bytes: Vec<u8> = row.try_get(2).map_err(db)?;
                Ok(BackupTrashEntry {
                    server_id,
                    meta,
                    sealed_payload_b64: BASE64.encode(&bytes),
                })
            })
            .collect()
    }

    async fn export_metrics(&self) -> io::Result<Vec<BackupMetricSample>> {
        sqlx::query(self.sql(&st::METRICS_ALL))
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .iter()
            .map(|row| {
                let server_id: String = row.try_get(0).map_err(db)?;
                let ts_ms: i64 = row.try_get(1).map_err(db)?;
                let raw: String = row.try_get(2).map_err(db)?;
                Ok(BackupMetricSample {
                    server_id,
                    ts_ms,
                    sample: RawValue::from_string(raw).map_err(io::Error::other)?,
                })
            })
            .collect()
    }

    async fn export_setup_token(&self) -> io::Result<Option<BackupSetupToken>> {
        let row = sqlx::query(self.sql(&st::SETUP_GET_FULL))
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        row.map(|r| {
            Ok(BackupSetupToken::Hashed {
                token_sha256: r.try_get(0).map_err(db)?,
                created_at_secs: r.try_get(1).map_err(db)?,
            })
        })
        .transpose()
    }

    async fn export_audit(&self) -> io::Result<Vec<BackupAuditEntry>> {
        sqlx::query(self.sql(&st::AUDIT_ALL))
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .iter()
            .map(|row| {
                Ok(BackupAuditEntry {
                    at_ms: row.try_get(0).map_err(db)?,
                    account: row.try_get(1).map_err(db)?,
                    event: row.try_get(2).map_err(db)?,
                    server: row.try_get(3).map_err(db)?,
                    line: row.try_get(4).map_err(db)?,
                })
            })
            .collect()
    }

    async fn clear_for_restore_tx(&self, tx: &mut Transaction<'static, Any>) -> io::Result<()> {
        for stmt in [
            &st::CLEAR_AUDIT,
            &st::CLEAR_KEY_NOTES,
            &st::CLEAR_PAGE_ROWS,
            &st::CLEAR_SCRIPTS,
            &st::CLEAR_METRICS,
            &st::CLEAR_TRASH_PAYLOADS,
            &st::CLEAR_TRASH,
            &st::CLEAR_TRASH_BINS,
            &st::CLEAR_SERVERS,
            &st::CLEAR_THROTTLE,
            &st::CLEAR_LOGINS,
            &st::CLEAR_SETUP_TOKEN,
            &st::CLEAR_SIGNUPS,
            &st::CLEAR_INVITES,
            &st::CLEAR_ACCOUNTS,
            &st::CLEAR_PRESENCE_META,
        ] {
            sqlx::query(self.sql(stmt)).execute(&mut **tx).await.map_err(db)?;
        }
        Ok(())
    }

    /// Restores a validated [`BackupPayload`] into this SQL store, clearing any
    /// existing domain rows when `force` is true.
    pub(crate) async fn restore_backup(&self, payload: &BackupPayload, force: bool) -> io::Result<Vec<String>> {
        let decoded_servers = validate_server_docs(&payload.servers)?;
        let decoded_trash = decode_trash_payloads(&payload.trash)?;

        self.apply_migrations().await?;

        let mut tx = self.pool.begin().await.map_err(db)?;
        if force {
            self.clear_for_restore_tx(&mut tx).await?;
        }
        self.restore_core_tx(&mut tx, payload, &decoded_servers).await?;
        for name in ["servers", "accounts", "logins_revoked"] {
            self.bump(&mut tx, name).await?;
        }
        tx.commit().await.map_err(db)?;

        for item in decoded_trash {
            self.import_trash(&item.server_id, &item.meta, item.payload).await?;
        }
        for sample in &payload.metrics {
            self.import_metric(&sample.server_id, sample.ts_ms, &sample.sample)
                .await?;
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

    async fn restore_core_tx(
        &self,
        tx: &mut Transaction<'static, Any>,
        payload: &BackupPayload,
        servers: &[(RedisServer, String)],
    ) -> io::Result<()> {
        for account in &payload.accounts {
            sqlx::query(self.sql(&st::ACCOUNT_PUT))
                .bind(account.name.clone())
                .bind(doc(account)?)
                .execute(&mut **tx)
                .await
                .map_err(db)?;
        }
        for invite in &payload.invites {
            sqlx::query(self.sql(&st::INVITE_PUT))
                .bind(invite.id.clone())
                .bind(stored(invite.expires_at))
                .bind(doc(invite)?)
                .execute(&mut **tx)
                .await
                .map_err(db)?;
        }
        for signup in &payload.signups {
            sqlx::query(self.sql(&st::SIGNUP_PUT))
                .bind(signup.id.clone())
                .bind(stored(signup.expires_at))
                .bind(doc(signup)?)
                .execute(&mut **tx)
                .await
                .map_err(db)?;
        }
        for (server, sealed_doc) in servers {
            sqlx::query(self.sql(&st::SERVER_PUT))
                .bind(server.id.clone())
                .bind(server.owner.clone())
                .bind(sealed_doc.clone())
                .execute(&mut **tx)
                .await
                .map_err(db)?;
        }
        for script in &payload.scripts {
            sqlx::query(self.sql(&st::SCRIPT_PUT))
                .bind(script.id.clone())
                .bind(script.owner.clone())
                .bind(doc(script)?)
                .execute(&mut **tx)
                .await
                .map_err(db)?;
        }
        for row in &payload.page_rows {
            sqlx::query(self.sql(&st::ROW_PUT))
                .bind(row.account.clone())
                .bind(row.table.clone())
                .bind(row.key.clone())
                .bind(row.value.clone())
                .execute(&mut **tx)
                .await
                .map_err(db)?;
        }
        for note in &payload.key_notes {
            sqlx::query(self.sql(&st::NOTE_PUT))
                .bind(note.server_id.clone())
                .bind(sha256_hex(&note.redis_key))
                .bind(note.redis_key.clone())
                .bind(doc(&note.note)?)
                .execute(&mut **tx)
                .await
                .map_err(db)?;
        }
        if let Some(token) = &payload.setup_token {
            let (hash, created_at_secs) = match token {
                BackupSetupToken::Plaintext { token } => (sha256_hex(token), stored(now_secs())),
                BackupSetupToken::Hashed {
                    token_sha256,
                    created_at_secs,
                } => (token_sha256.clone(), *created_at_secs),
            };
            sqlx::query(self.sql(&st::SETUP_PUT))
                .bind(hash)
                .bind(created_at_secs)
                .execute(&mut **tx)
                .await
                .map_err(db)?;
        }
        Ok(())
    }

    /// Reads all key-sealed SQL records (`master_key_check`, servers, live trash)
    /// without decrypting or modifying anything.
    pub(crate) async fn export_rotation_snapshot(&self, dry_run: bool) -> io::Result<(RawRotationSnapshot, bool)> {
        let has_meta = self.table_exists("store_meta").await?;
        if !has_meta {
            if !dry_run {
                return Err(io::Error::other(
                    "SQL store schema is not initialized; run `zedis-bridge migrate` first",
                ));
            }
            return Ok((
                RawRotationSnapshot {
                    store_label: format!("{} (uninitialized schema)", self.dialect.label()),
                    master_key_check: None,
                    servers: Vec::new(),
                    accounts: Vec::new(),
                    live_trash: Vec::new(),
                },
                false,
            ));
        }

        let master_key_check = self.read_master_key_check().await?;
        let mut servers = Vec::new();
        if self.table_exists("servers").await? {
            let rows = sqlx::query(self.sql(&st::SERVERS_ID_DOC))
                .fetch_all(&self.pool)
                .await
                .map_err(db)?;
            for row in rows {
                let id: String = row.try_get(0).map_err(db)?;
                let raw_doc: String = row.try_get(1).map_err(db)?;
                let server: RedisServer = record(&raw_doc)?;
                servers.push((id, server));
            }
        }

        let mut live_trash = Vec::new();
        if self.table_exists("trash").await? && self.table_exists("trash_payloads").await? {
            let cutoff = cutoff_ms(now_ms());
            let rows = sqlx::query(self.sql(&st::TRASH_LIVE_ALL))
                .bind(cutoff)
                .fetch_all(&self.pool)
                .await
                .map_err(db)?;
            for row in rows {
                let server_id: String = row.try_get(0).map_err(db)?;
                let meta: Meta = record(&row.try_get::<String, _>(1).map_err(db)?)?;
                let payload: Vec<u8> = row.try_get(2).map_err(db)?;
                live_trash.push((server_id, meta, payload));
            }
        }

        let accounts = if self.table_exists("accounts").await? {
            self.query_docs::<AccountRecord>(&st::ACCOUNTS).await?
        } else {
            Vec::new()
        };

        Ok((
            RawRotationSnapshot {
                store_label: self.dialect.label().to_string(),
                master_key_check,
                servers,
                accounts,
                live_trash,
            },
            true,
        ))
    }

    /// Atomically applies pre-verified rotated server docs, account MFA
    /// secrets, live trash payloads, and the new `master_key_check` inside one
    /// SQL transaction.
    pub(crate) async fn apply_rotation(&self, prepared: &PreparedRotation) -> io::Result<()> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        for srv in &prepared.servers {
            sqlx::query(self.sql(&st::SERVER_ROTATE_DOC))
                .bind(srv.json_doc.clone())
                .bind(srv.id.clone())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
        }
        if !prepared.servers.is_empty() {
            self.bump(&mut tx, "servers").await?;
        }
        for acct in &prepared.accounts {
            sqlx::query(self.sql(&st::ACCOUNT_PUT))
                .bind(acct.record.name.clone())
                .bind(acct.json_doc.clone())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
        }
        if !prepared.accounts.is_empty() {
            self.bump(&mut tx, "accounts").await?;
        }
        for item in &prepared.trash {
            sqlx::query(self.sql(&st::TRASH_PAYLOAD_UPDATE))
                .bind(item.payload.clone())
                .bind(item.server_id.clone())
                .bind(item.id.clone())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            if let Some(meta_json) = &item.meta_json_if_upgraded {
                sqlx::query(self.sql(&st::TRASH_META_UPDATE))
                    .bind(meta_json.clone())
                    .bind(item.server_id.clone())
                    .bind(item.id.clone())
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
            }
        }
        sqlx::query(self.sql(&st::META_PUT))
            .bind(MASTER_KEY_CHECK)
            .bind(prepared.new_master_key_check.clone())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)
    }
}
