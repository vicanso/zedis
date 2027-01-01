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

//! Portable gzip-compressed JSON backup archive format, manifest, SHA-256
//! integrity verification, and atomic `0600` file writer.

use crate::accounts::{AccountRecord, InviteRecord, SignupRecord};
use crate::auth::{hex, same};
use crate::page_data::{KeyNote, ScriptRecord};
use crate::store::open_server_doc;
use crate::trash::{Meta, now_ms};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use uuid::Uuid;
use zedis_connection::RedisServer;

pub const BACKUP_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    Local,
    Sql,
    Redis,
}

impl fmt::Display for BackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local => write!(f, "local"),
            Self::Sql => write!(f, "sql"),
            Self::Redis => write!(f, "redis"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupCounts {
    pub accounts: usize,
    pub invites: usize,
    pub signups: usize,
    pub servers: usize,
    pub scripts: usize,
    pub page_rows: usize,
    pub key_notes: usize,
    pub trash: usize,
    pub metrics: usize,
    pub setup_token: bool,
    pub audit: usize,
}

impl fmt::Display for BackupCounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "  accounts         {}", self.accounts)?;
        writeln!(f, "  invitations      {}", self.invites)?;
        writeln!(f, "  requests         {}", self.signups)?;
        writeln!(f, "  server entries   {}", self.servers)?;
        writeln!(f, "  scripts          {}", self.scripts)?;
        writeln!(f, "  account rows     {}", self.page_rows)?;
        writeln!(f, "  key notes        {}", self.key_notes)?;
        writeln!(f, "  recycle bin      {}", self.trash)?;
        writeln!(f, "  metrics samples  {}", self.metrics)?;
        writeln!(f, "  audit lines      {}", self.audit)?;
        write!(
            f,
            "  setup token      {}",
            if self.setup_token { "waiting" } else { "none" }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    pub format_version: u32,
    pub created_at_ms: i64,
    pub bridge_version: String,
    pub source_backend: BackendKind,
    pub master_key_check: String,
    pub counts: BackupCounts,
    pub payload_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BackupPageRow {
    pub account: String,
    pub table: String,
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupKeyNote {
    pub server_id: String,
    pub redis_key: String,
    pub note: KeyNote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupTrashEntry {
    pub server_id: String,
    pub meta: Meta,
    pub sealed_payload_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupMetricSample {
    pub server_id: String,
    pub ts_ms: i64,
    pub sample: Box<RawValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackupSetupToken {
    Plaintext { token: String },
    Hashed { token_sha256: String, created_at_secs: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupAuditEntry {
    pub at_ms: i64,
    pub account: String,
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    pub line: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupPayload {
    pub accounts: Vec<AccountRecord>,
    pub invites: Vec<InviteRecord>,
    pub signups: Vec<SignupRecord>,
    /// Sealed server JSON documents (`seal_server_doc` / `open_server_doc` shape).
    pub servers: Vec<String>,
    pub scripts: Vec<ScriptRecord>,
    pub page_rows: Vec<BackupPageRow>,
    pub key_notes: Vec<BackupKeyNote>,
    pub trash: Vec<BackupTrashEntry>,
    pub metrics: Vec<BackupMetricSample>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_token: Option<BackupSetupToken>,
    pub audit: Vec<BackupAuditEntry>,
}

#[derive(Deserialize)]
struct ServerIdOnly {
    #[serde(default)]
    id: String,
}

impl BackupPayload {
    /// Sorts collections deterministically before serialization and ensures
    /// metrics are ordered oldest-first per server for local restore.
    pub fn canonicalize(&mut self) {
        self.accounts.sort_by(|a, b| a.name.cmp(&b.name));
        self.invites.sort_by(|a, b| a.id.cmp(&b.id));
        self.signups.sort_by(|a, b| a.id.cmp(&b.id));
        self.servers.sort_by_key(|doc| {
            serde_json::from_str::<ServerIdOnly>(doc)
                .map(|s| s.id)
                .unwrap_or_default()
        });
        self.scripts.sort_by(|a, b| a.id.cmp(&b.id));
        self.page_rows.sort();
        self.key_notes
            .sort_by(|a, b| (&a.server_id, &a.redis_key).cmp(&(&b.server_id, &b.redis_key)));
        self.trash.sort_by(|a, b| {
            (&a.server_id, a.meta.deleted_at_ms, &a.meta.id).cmp(&(&b.server_id, b.meta.deleted_at_ms, &b.meta.id))
        });
        self.metrics
            .sort_by(|a, b| (&a.server_id, a.ts_ms).cmp(&(&b.server_id, b.ts_ms)));
    }

    pub fn counts(&self) -> BackupCounts {
        BackupCounts {
            accounts: self.accounts.len(),
            invites: self.invites.len(),
            signups: self.signups.len(),
            servers: self.servers.len(),
            scripts: self.scripts.len(),
            page_rows: self.page_rows.len(),
            key_notes: self.key_notes.len(),
            trash: self.trash.len(),
            metrics: self.metrics.len(),
            setup_token: self.setup_token.is_some(),
            audit: self.audit.len(),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct BackupArchive {
    pub manifest: BackupManifest,
    pub payload: Box<RawValue>,
}

pub(crate) fn sha256_bytes_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Serializes `payload` deterministically, builds `BackupManifest` with a
/// SHA-256 digest of the raw payload JSON, and returns gzip-compressed bytes.
pub fn seal_archive(
    source_backend: BackendKind,
    master_key_check: String,
    mut payload: BackupPayload,
) -> io::Result<Vec<u8>> {
    payload.canonicalize();
    let counts = payload.counts();
    let payload_json = serde_json::to_string(&payload).map_err(io::Error::other)?;
    let payload_sha256 = sha256_bytes_hex(payload_json.as_bytes());
    let manifest = BackupManifest {
        format_version: BACKUP_FORMAT_VERSION,
        created_at_ms: now_ms(),
        bridge_version: env!("CARGO_PKG_VERSION").to_string(),
        source_backend,
        master_key_check,
        counts,
        payload_sha256,
    };
    let raw_payload = RawValue::from_string(payload_json).map_err(io::Error::other)?;
    let archive = BackupArchive {
        manifest,
        payload: raw_payload,
    };
    let archive_json = serde_json::to_vec(&archive).map_err(io::Error::other)?;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&archive_json)?;
    encoder.finish()
}

/// Decompresses a gzip backup archive, checks format version and SHA-256
/// digest against the serialized payload bytes, and returns manifest + payload.
pub fn open_archive(gzip_bytes: &[u8]) -> io::Result<(BackupManifest, BackupPayload)> {
    let mut decoder = GzDecoder::new(gzip_bytes);
    let mut json_bytes = Vec::new();
    decoder
        .read_to_end(&mut json_bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("corrupt gzip backup archive: {e}")))?;

    let archive: BackupArchive = serde_json::from_slice(&json_bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid backup archive JSON: {e}")))?;

    if archive.manifest.format_version != BACKUP_FORMAT_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "unsupported backup format version {} (expected {BACKUP_FORMAT_VERSION})",
                archive.manifest.format_version
            ),
        ));
    }

    let actual_sha256 = sha256_bytes_hex(archive.payload.get().as_bytes());
    if !same(actual_sha256.as_bytes(), archive.manifest.payload_sha256.as_bytes()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "backup payload SHA-256 mismatch (expected {}, got {actual_sha256})",
                archive.manifest.payload_sha256
            ),
        ));
    }

    let payload: BackupPayload = serde_json::from_str(archive.payload.get())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid backup payload JSON: {e}")))?;
    Ok((archive.manifest, payload))
}

/// Writes `bytes` atomically to `path` via a temp file in the destination
/// directory restricted to `0600` on Unix before renaming into place.
pub fn write_atomic_0600(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent)?;
    let tmp_path = parent.join(format!(".zedis-backup-{}.tmp", Uuid::new_v4().simple()));

    let write_result = write_temp_restricted(&tmp_path, bytes);
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

fn write_temp_restricted(tmp_path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(tmp_path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(tmp_path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub(crate) fn validate_server_docs(docs: &[String]) -> io::Result<Vec<(RedisServer, String)>> {
    docs.iter()
        .map(|raw| Ok((open_server_doc(raw)?, raw.clone())))
        .collect()
}

pub(crate) struct DecodedTrashEntry {
    pub server_id: String,
    pub meta: Meta,
    pub payload: Vec<u8>,
}

pub(crate) fn decode_trash_payloads(entries: &[BackupTrashEntry]) -> io::Result<Vec<DecodedTrashEntry>> {
    entries
        .iter()
        .map(|entry| {
            let payload = BASE64
                .decode(&entry.sealed_payload_b64)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid trash payload: {e}")))?;
            Ok(DecodedTrashEntry {
                server_id: entry.server_id.clone(),
                meta: entry.meta.clone(),
                payload,
            })
        })
        .collect()
}
