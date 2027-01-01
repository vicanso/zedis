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

//! Backend seam for [`crate::backup`] across local directories, PostgreSQL /
//! MySQL (`SqlStore`), and Redis / Valkey (`RedisStore`).

use super::archive::{
    BackendKind, BackupAuditEntry, BackupKeyNote, BackupMetricSample, BackupPageRow, BackupPayload, BackupSetupToken,
    BackupTrashEntry, decode_trash_payloads, validate_server_docs, write_atomic_0600,
};
use crate::accounts::{AccountOp, LocalAccounts, LocalSetup};
use crate::audit::entry_of;
use crate::auth::LocalLogins;
use crate::metrics::{self, LocalMetrics};
use crate::page_data::{LocalKeyNotes, LocalPageRows, LocalScripts, RowError};
use crate::redis_store::RedisStore;
use crate::sql::{SqlStore, redacted};
use crate::store::{AccountStore, LoginStore, SetupStore, local_paths as at, seal_server_doc};
use crate::trash::{self, LocalTrash};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde::Serialize;
use std::fs;
use std::future::Future;
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};
use zedis_connection::{RedisServer, read_servers_file, seal_server_secrets};

/// Storage target supported by `zedis-bridge backup` / `zedis-bridge restore`.
pub(crate) trait BackupTarget {
    fn kind(&self) -> BackendKind;
    fn redacted_location(&self) -> String;
    fn read_master_key_check(&self) -> impl Future<Output = io::Result<Option<String>>>;
    fn ensure_master_key_sealed(&self) -> impl Future<Output = io::Result<()>>;
    fn is_domain_empty(&self) -> impl Future<Output = io::Result<bool>>;
    fn export_backup(&self, include_audit: bool) -> impl Future<Output = io::Result<BackupPayload>>;
    fn restore_backup(&self, payload: &BackupPayload, force: bool) -> impl Future<Output = io::Result<Vec<String>>>;
}

impl BackupTarget for SqlStore {
    fn kind(&self) -> BackendKind {
        BackendKind::Sql
    }

    fn redacted_location(&self) -> String {
        self.dialect().label().to_string()
    }

    async fn read_master_key_check(&self) -> io::Result<Option<String>> {
        SqlStore::read_master_key_check(self).await
    }

    async fn ensure_master_key_sealed(&self) -> io::Result<()> {
        SqlStore::ensure_master_key_sealed(self).await
    }

    async fn is_domain_empty(&self) -> io::Result<bool> {
        SqlStore::is_domain_empty(self).await
    }

    async fn export_backup(&self, include_audit: bool) -> io::Result<BackupPayload> {
        SqlStore::export_backup(self, include_audit).await
    }

    async fn restore_backup(&self, payload: &BackupPayload, force: bool) -> io::Result<Vec<String>> {
        SqlStore::restore_backup(self, payload, force).await
    }
}

impl BackupTarget for RedisStore {
    fn kind(&self) -> BackendKind {
        BackendKind::Redis
    }

    fn redacted_location(&self) -> String {
        format!("redis (prefix: {})", self.prefix())
    }

    async fn read_master_key_check(&self) -> io::Result<Option<String>> {
        RedisStore::read_master_key_check(self).await
    }

    async fn ensure_master_key_sealed(&self) -> io::Result<()> {
        RedisStore::ensure_master_key_sealed(self).await
    }

    async fn is_domain_empty(&self) -> io::Result<bool> {
        RedisStore::is_domain_empty(self).await
    }

    async fn export_backup(&self, include_audit: bool) -> io::Result<BackupPayload> {
        RedisStore::export_backup(self, include_audit).await
    }

    async fn restore_backup(&self, payload: &BackupPayload, force: bool) -> io::Result<Vec<String>> {
        RedisStore::restore_backup(self, payload, force).await
    }
}

/// Local-directory backup/restore adapter operating on `data_dir` without
/// modifying `zedis_connection`'s global server cache.
#[derive(Clone)]
pub(crate) struct LocalBackupStore {
    data_dir: PathBuf,
    audit_path: Option<PathBuf>,
}

#[derive(Serialize)]
struct ServersToml<'a> {
    servers: &'a [RedisServer],
}

impl LocalBackupStore {
    pub(crate) fn new(data_dir: PathBuf, audit_path: Option<PathBuf>) -> Self {
        Self { data_dir, audit_path }
    }

    fn servers_path(&self) -> PathBuf {
        self.data_dir.join(at::SERVERS)
    }

    fn read_local_audit(&self) -> io::Result<Vec<BackupAuditEntry>> {
        let Some(path) = &self.audit_path else {
            return Ok(Vec::new());
        };
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut entries = Vec::new();
        for line in io::BufReader::new(file).split(b'\n') {
            let bytes = line?;
            if let Some(entry) = entry_of(&bytes) {
                entries.push(BackupAuditEntry {
                    at_ms: entry.at_ms,
                    account: entry.account,
                    event: entry.event,
                    server: entry.server,
                    line: String::from_utf8_lossy(&entry.line).into_owned(),
                });
            }
        }
        Ok(entries)
    }

    fn clear_for_restore(&self) -> io::Result<()> {
        for rel in [at::ACCOUNTS, at::LOGINS, at::SERVERS, at::SCRIPTS, at::SETUP_TOKEN] {
            remove_if_exists(&self.data_dir.join(rel))?;
        }
        remove_if_exists(&self.data_dir.join("redis-servers.toml.bak"))?;
        for rel in ["bridge-page-data", at::TRASH, at::METRICS] {
            let dir = self.data_dir.join(rel);
            match fs::remove_dir_all(&dir) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        if let Some(audit_path) = &self.audit_path {
            remove_if_exists(audit_path)?;
        }
        Ok(())
    }
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn write_local_servers(path: &Path, servers: &[(RedisServer, String)]) -> io::Result<()> {
    if servers.is_empty() {
        return Ok(());
    }
    let mut sealed = Vec::with_capacity(servers.len());
    for (server, _) in servers {
        let mut copy = server.clone();
        seal_server_secrets(&mut copy).map_err(|e| io::Error::other(e.to_string()))?;
        sealed.push(copy);
    }
    let toml_text = toml::to_string(&ServersToml { servers: &sealed }).map_err(io::Error::other)?;
    write_atomic_0600(path, toml_text.as_bytes())
}

impl BackupTarget for LocalBackupStore {
    fn kind(&self) -> BackendKind {
        BackendKind::Local
    }

    fn redacted_location(&self) -> String {
        self.data_dir.display().to_string()
    }

    async fn read_master_key_check(&self) -> io::Result<Option<String>> {
        Ok(None)
    }

    async fn ensure_master_key_sealed(&self) -> io::Result<()> {
        Ok(())
    }

    async fn is_domain_empty(&self) -> io::Result<bool> {
        let accounts = LocalAccounts::new(self.data_dir.join(at::ACCOUNTS)).load().await?;
        if !accounts.accounts.is_empty() || !accounts.invites.is_empty() || !accounts.signups.is_empty() {
            return Ok(false);
        }
        if !read_servers_file(&self.servers_path())
            .map_err(|e| io::Error::other(e.to_string()))?
            .is_empty()
        {
            return Ok(false);
        }
        if !LocalScripts::new(self.data_dir.join(at::SCRIPTS)).list()?.is_empty() {
            return Ok(false);
        }
        let rows = LocalPageRows::new(self.data_dir.join(at::PAGE_ROWS));
        for account in rows.accounts() {
            if !rows.read(&account)?.is_empty() {
                return Ok(false);
            }
        }
        if !LocalKeyNotes::new(self.data_dir.join(at::KEY_NOTES))
            .servers()
            .is_empty()
        {
            return Ok(false);
        }
        let trash = LocalTrash::new(self.data_dir.join(at::TRASH));
        if trash.servers().iter().any(|srv| !trash.list(srv).is_empty()) {
            return Ok(false);
        }
        if !LocalMetrics::new(self.data_dir.join(at::METRICS)).servers().is_empty() {
            return Ok(false);
        }
        if LocalSetup::new(self.data_dir.join(at::SETUP_TOKEN)).waiting().await? {
            return Ok(false);
        }
        if !LocalLogins::new(self.data_dir.join(at::LOGINS))
            .load()
            .await?
            .is_empty()
        {
            return Ok(false);
        }
        if !self.read_local_audit()?.is_empty() {
            return Ok(false);
        }
        Ok(true)
    }

    async fn export_backup(&self, include_audit: bool) -> io::Result<BackupPayload> {
        let accounts = LocalAccounts::new(self.data_dir.join(at::ACCOUNTS)).load().await?;
        let raw_servers = read_servers_file(&self.servers_path()).map_err(|e| io::Error::other(e.to_string()))?;
        let servers = raw_servers
            .iter()
            .map(seal_server_doc)
            .collect::<io::Result<Vec<_>>>()?;
        let scripts = LocalScripts::new(self.data_dir.join(at::SCRIPTS)).list()?;

        let page_rows_store = LocalPageRows::new(self.data_dir.join(at::PAGE_ROWS));
        let mut page_rows = Vec::new();
        for account in page_rows_store.accounts() {
            for (table, entries) in page_rows_store.read(&account)? {
                for (key, value) in entries {
                    page_rows.push(BackupPageRow {
                        account: account.clone(),
                        table: table.clone(),
                        key,
                        value,
                    });
                }
            }
        }

        let key_notes_store = LocalKeyNotes::new(self.data_dir.join(at::KEY_NOTES));
        let mut key_notes = Vec::new();
        for server_id in key_notes_store.servers() {
            for (redis_key, note) in key_notes_store.list(&server_id)? {
                key_notes.push(BackupKeyNote {
                    server_id: server_id.clone(),
                    redis_key,
                    note,
                });
            }
        }

        let trash_store = LocalTrash::new(self.data_dir.join(at::TRASH));
        let mut trash = Vec::new();
        for server_id in trash_store.servers() {
            for meta in trash_store.list(&server_id) {
                if let Some((entry_meta, payload_bytes)) = trash_store.get(&server_id, &meta.id) {
                    trash.push(BackupTrashEntry {
                        server_id: server_id.clone(),
                        meta: entry_meta,
                        sealed_payload_b64: BASE64.encode(&payload_bytes),
                    });
                }
            }
        }

        let metrics_store = LocalMetrics::new(self.data_dir.join(at::METRICS));
        let mut metrics = Vec::new();
        for server_id in metrics_store.servers() {
            for (ts_ms, sample) in metrics_store.history(&server_id) {
                metrics.push(BackupMetricSample {
                    server_id: server_id.clone(),
                    ts_ms,
                    sample,
                });
            }
        }

        let setup_token = LocalSetup::new(self.data_dir.join(at::SETUP_TOKEN))
            .shown()
            .await?
            .map(|token| BackupSetupToken::Plaintext { token });

        let audit = if include_audit {
            self.read_local_audit()?
        } else {
            Vec::new()
        };

        Ok(BackupPayload {
            accounts: accounts.accounts,
            invites: accounts.invites,
            signups: accounts.signups,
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

    async fn restore_backup(&self, payload: &BackupPayload, force: bool) -> io::Result<Vec<String>> {
        let decoded_servers = validate_server_docs(&payload.servers)?;
        let decoded_trash = decode_trash_payloads(&payload.trash)?;

        if force {
            self.clear_for_restore()?;
        }
        fs::create_dir_all(&self.data_dir)?;

        let accounts = LocalAccounts::new(self.data_dir.join(at::ACCOUNTS));
        let ops: Vec<AccountOp> = payload
            .accounts
            .iter()
            .cloned()
            .map(AccountOp::PutAccount)
            .chain(payload.invites.iter().cloned().map(AccountOp::PutInvite))
            .chain(payload.signups.iter().cloned().map(AccountOp::PutSignup))
            .collect();
        if !ops.is_empty() {
            let ver = accounts.version().await?;
            if accounts.apply(ver, ops).await?.is_none() {
                return Err(io::Error::other("local accounts changed during restore"));
            }
        }

        write_local_servers(&self.servers_path(), &decoded_servers)?;

        let scripts = LocalScripts::new(self.data_dir.join(at::SCRIPTS));
        for script in &payload.scripts {
            scripts.put(script.clone())?;
        }

        let rows = LocalPageRows::new(self.data_dir.join(at::PAGE_ROWS));
        for row in &payload.page_rows {
            rows.put(
                &row.account,
                row.table.clone(),
                row.key.clone(),
                Some(row.value.clone()),
            )
            .map_err(|e| match e {
                RowError::TooLarge => io::Error::other("account rows exceed size limit"),
                RowError::Store(err) => err,
            })?;
        }

        let notes = LocalKeyNotes::new(self.data_dir.join(at::KEY_NOTES));
        for note in &payload.key_notes {
            notes.put(&note.server_id, note.redis_key.clone(), Some(note.note.clone()))?;
        }

        let trash = LocalTrash::new(self.data_dir.join(at::TRASH));
        let cutoff = trash::cutoff_ms(trash::now_ms());
        for item in decoded_trash {
            trash.write_sealed(
                &item.server_id,
                &item.meta,
                &item.payload,
                cutoff,
                trash::MAX_ENTRIES,
                trash::MAX_BYTES,
            )?;
        }

        let metrics = LocalMetrics::new(self.data_dir.join(at::METRICS));
        let mut sorted_metrics: Vec<&BackupMetricSample> = payload.metrics.iter().collect();
        sorted_metrics.sort_by(|a, b| (&a.server_id, a.ts_ms).cmp(&(&b.server_id, b.ts_ms)));
        for sample in sorted_metrics {
            let minute = sample.ts_ms.div_euclid(metrics::INTERVAL_MS);
            metrics.write_sample_if_new(&sample.server_id, minute, sample.ts_ms, sample.sample.get())?;
        }

        let mut warnings = Vec::new();
        if let Some(token) = &payload.setup_token {
            match token {
                BackupSetupToken::Plaintext { token } => {
                    LocalSetup::new(self.data_dir.join(at::SETUP_TOKEN))
                        .put(token.clone())
                        .await?;
                }
                BackupSetupToken::Hashed { .. } => {
                    warnings.push(
                        "waiting setup token in backup is hashed (from SQL/Redis) and cannot be restored as \
                         plaintext setup-token; run `zedis-bridge setup-token` if administrator recovery is needed"
                            .to_string(),
                    );
                }
            }
        }

        if !payload.audit.is_empty()
            && let Some(audit_path) = &self.audit_path
        {
            let mut bytes = Vec::new();
            for entry in &payload.audit {
                bytes.extend_from_slice(entry.line.as_bytes());
                bytes.push(b'\n');
            }
            write_atomic_0600(audit_path, &bytes)?;
        }

        Ok(warnings)
    }
}

pub(crate) fn display_store(url: Option<&str>, data_dir: &Path) -> String {
    match url {
        Some(url) => redacted(url),
        None => data_dir.display().to_string(),
    }
}
