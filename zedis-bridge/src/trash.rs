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

//! The recycle bin of the browser build (ADR 9, amended 2026-10-17).
//!
//! [`TrashBin`] enforces server-ID validation, payload size caps, `master.key`
//! sealing/unsealing, UUIDv7 timestamp stamping, 24h retention cutoffs, and
//! per-server entry/byte quota eviction above any [`TrashBackend`] adapter.

use crate::store::{StoreFuture, TrashBackend, blocking_io};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use zedis_connection::string::{decrypt_bytes, encrypt_bytes};

/// How long a deleted key stays restorable — the desktop's
/// `TRASH_RETENTION_MS`.
pub const RETENTION: Duration = Duration::from_secs(24 * 60 * 60);
/// The largest `DUMP` kept — the desktop's `TRASH_MAX_PAYLOAD`.
pub const MAX_PAYLOAD: usize = 1024 * 1024;
/// The most deleted keys one server's bin holds.
pub const MAX_ENTRIES: usize = 1_000;
/// The most bytes of payload one server's bin holds.
pub const MAX_BYTES: u64 = 128 * 1024 * 1024;

/// What a bin lists about a deleted key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub id: String,
    pub key: String,
    pub db: usize,
    /// What was left of its TTL, in ms; `<= 0` for none.
    pub pttl_ms: i64,
    pub deleted_at_ms: i64,
    /// The account that deleted it.
    pub deleted_by: String,
    /// The value's size, before encryption, as the page shows it.
    pub size: u64,
    /// The payload is encrypted with the master key.
    #[serde(default)]
    pub sealed: bool,
}

/// A plaintext deleted key handed to [`TrashBin::put`]; sealing happens inside
/// the domain module.
pub struct NewTrashItem {
    pub key: String,
    pub db: usize,
    pub pttl_ms: i64,
    pub deleted_by: String,
    pub payload: Vec<u8>,
}

/// Why a key was not kept.
#[derive(Debug)]
pub enum PutError {
    TooLarge,
    Io(io::Error),
}

impl From<io::Error> for PutError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Valid file/key identifier (non-empty, <= 128 ASCII alnum/dash/underscore).
pub(crate) fn plain(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Retention cutoff timestamp for live trash entries (`now_ms - RETENTION`).
pub(crate) fn cutoff_ms(now_ms: i64) -> i64 {
    now_ms - i64::try_from(RETENTION.as_millis()).unwrap_or(i64::MAX)
}

/// Pops oldest entries from `kept_newest_first` until adding `incoming_size`
/// fits within `(max_entries, max_bytes)`, returning evicted IDs.
pub(crate) fn evict_oldest_for_room(
    kept_newest_first: &mut Vec<(String, u64)>,
    incoming_size: u64,
    max_entries: usize,
    max_bytes: u64,
) -> Vec<String> {
    let mut bytes: u64 = kept_newest_first.iter().map(|(_, s)| *s).sum();
    let mut evicted = Vec::new();
    while !kept_newest_first.is_empty()
        && (kept_newest_first.len() + 1 > max_entries || bytes + incoming_size > max_bytes)
    {
        if let Some((oldest_id, oldest_size)) = kept_newest_first.pop() {
            bytes = bytes.saturating_sub(oldest_size);
            evicted.push(oldest_id);
        }
    }
    evicted
}

/// Deep module governing recycle-bin invariants across all [`TrashBackend`]
/// adapters.
#[derive(Clone)]
pub struct TrashBin {
    backend: Arc<dyn TrashBackend>,
    max_entries: usize,
    max_bytes: u64,
}

impl TrashBin {
    pub fn new(backend: Arc<dyn TrashBackend>) -> Self {
        Self {
            backend,
            max_entries: MAX_ENTRIES,
            max_bytes: MAX_BYTES,
        }
    }

    pub fn local(root: PathBuf) -> Self {
        Self::new(Arc::new(LocalTrash::new(root)))
    }

    #[cfg(test)]
    pub(crate) fn with_limits(mut self, max_entries: usize, max_bytes: u64) -> Self {
        self.max_entries = max_entries;
        self.max_bytes = max_bytes;
        self
    }

    /// Validates, seals with `master.key`, enforces quotas, and stores one
    /// deleted key payload.
    pub async fn put(&self, server_id: &str, item: NewTrashItem) -> Result<Meta, PutError> {
        if !plain(server_id) {
            return Err(PutError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a server id",
            )));
        }
        if item.payload.len() > MAX_PAYLOAD {
            return Err(PutError::TooLarge);
        }
        let size = item.payload.len() as u64;
        let sealed_payload = encrypt_bytes(&item.payload).map_err(|e| PutError::Io(io::Error::other(e.to_string())))?;
        let now = now_ms();
        let meta = Meta {
            id: uuid::Uuid::now_v7().simple().to_string(),
            key: item.key,
            db: item.db,
            pttl_ms: item.pttl_ms,
            deleted_at_ms: now,
            deleted_by: item.deleted_by,
            size,
            sealed: true,
        };
        self.backend
            .put_sealed(
                server_id.to_string(),
                meta.clone(),
                sealed_payload,
                cutoff_ms(now),
                self.max_entries,
                self.max_bytes,
            )
            .await?;
        Ok(meta)
    }

    /// Lists live deleted entries for `server_id`, newest first.
    pub async fn list(&self, server_id: &str) -> io::Result<Vec<Meta>> {
        if !plain(server_id) {
            return Ok(Vec::new());
        }
        let mut entries = self
            .backend
            .list_live(server_id.to_string(), cutoff_ms(now_ms()))
            .await?;
        entries.sort_by(|a, b| b.deleted_at_ms.cmp(&a.deleted_at_ms).then_with(|| b.id.cmp(&a.id)));
        Ok(entries)
    }

    /// Fetches one live entry and opens its sealed payload with `master.key`.
    pub async fn get_unsealed(&self, server_id: &str, id: &str) -> io::Result<Option<(Meta, Vec<u8>)>> {
        if !plain(server_id) || !plain(id) {
            return Ok(None);
        }
        let Some((meta, payload)) = self
            .backend
            .get_live(server_id.to_string(), id.to_string(), cutoff_ms(now_ms()))
            .await?
        else {
            return Ok(None);
        };
        let plain_payload = if meta.sealed {
            decrypt_bytes(&payload).map_err(|e| io::Error::other(e.to_string()))?
        } else {
            payload
        };
        Ok(Some((meta, plain_payload)))
    }

    /// Removes one deleted entry and returns its metadata if present.
    pub async fn remove(&self, server_id: &str, id: &str) -> io::Result<Option<Meta>> {
        if !plain(server_id) || !plain(id) {
            return Ok(None);
        }
        self.backend.remove(server_id.to_string(), id.to_string()).await
    }

    /// Removes every entry kept for `server_id`.
    pub async fn remove_server(&self, server_id: &str) -> io::Result<()> {
        if !plain(server_id) {
            return Ok(());
        }
        self.backend.remove_server(server_id.to_string()).await
    }

    /// Purges expired entries across all server bins.
    pub async fn purge_expired(&self) -> io::Result<usize> {
        self.backend.purge_before(cutoff_ms(now_ms())).await
    }

    #[cfg(test)]
    pub(crate) async fn purge_before(&self, cutoff: i64) -> io::Result<usize> {
        self.backend.purge_before(cutoff).await
    }

    /// Test helper inserting an unsealed legacy entry (`sealed = false`).
    #[cfg(test)]
    pub(crate) async fn put_legacy_unsealed_for_test(
        &self,
        server_id: &str,
        key: &str,
        deleted_by: &str,
        payload: Vec<u8>,
    ) -> io::Result<Meta> {
        let now = now_ms();
        let meta = Meta {
            id: uuid::Uuid::now_v7().simple().to_string(),
            key: key.to_string(),
            db: 0,
            pttl_ms: 0,
            deleted_at_ms: now,
            deleted_by: deleted_by.to_string(),
            size: payload.len() as u64,
            sealed: false,
        };
        self.backend
            .put_sealed(
                server_id.to_string(),
                meta.clone(),
                payload,
                cutoff_ms(now),
                self.max_entries,
                self.max_bytes,
            )
            .await?;
        Ok(meta)
    }
}

/// Local filesystem recycle bin under `root/<server_id>/`.
#[derive(Clone)]
pub struct LocalTrash {
    root: Arc<PathBuf>,
}

/// Owner-only: what is in here are values someone deleted.
#[cfg(unix)]
fn private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}
#[cfg(not(unix))]
fn private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

/// Write `bytes` to `path` whole or not at all.
fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

impl LocalTrash {
    pub fn new(root: PathBuf) -> Self {
        Self { root: Arc::new(root) }
    }

    fn server_dir(&self, server_id: &str) -> Option<PathBuf> {
        plain(server_id).then(|| self.root.join(server_id))
    }

    /// Writes a pre-validated, already-sealed (or legacy) entry to disk,
    /// pruning expired/oldest entries under `(max_entries, max_bytes)`.
    pub(crate) fn write_sealed(
        &self,
        server_id: &str,
        meta: &Meta,
        sealed_payload: &[u8],
        cutoff_ms: i64,
        max_entries: usize,
        max_bytes: u64,
    ) -> io::Result<()> {
        let dir = self
            .server_dir(server_id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a server id"))?;
        private_dir(&self.root)?;
        private_dir(&dir)?;

        let mut kept: Vec<(String, u64)> = self
            .list_in(&dir, cutoff_ms)
            .into_iter()
            .map(|m| (m.id, m.size))
            .collect();
        for old_id in evict_oldest_for_room(&mut kept, meta.size, max_entries, max_bytes) {
            remove_files(&dir, &old_id);
        }

        // Payload first: a listing only shows entries that have both halves.
        write_whole(&dir.join(format!("{}.dump", meta.id)), sealed_payload)?;
        let json = serde_json::to_vec(meta).map_err(io::Error::other)?;
        write_whole(&dir.join(format!("{}.json", meta.id)), &json)
    }

    /// Lists live entries in `server_id` (used by `import-local`).
    pub fn list(&self, server_id: &str) -> Vec<Meta> {
        self.list_cutoff(server_id, cutoff_ms(now_ms()))
    }

    fn list_cutoff(&self, server_id: &str, cutoff: i64) -> Vec<Meta> {
        self.server_dir(server_id)
            .map(|dir| self.list_in(&dir, cutoff))
            .unwrap_or_default()
    }

    fn list_in(&self, dir: &Path, cutoff_ms: i64) -> Vec<Meta> {
        let Ok(files) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut metas: Vec<Meta> = files
            .flatten()
            .filter(|f| f.path().extension().is_some_and(|e| e == "json"))
            .filter_map(|f| fs::read(f.path()).ok())
            .filter_map(|bytes| serde_json::from_slice::<Meta>(&bytes).ok())
            .filter(|m| m.deleted_at_ms > cutoff_ms && dir.join(format!("{}.dump", m.id)).exists())
            .collect();
        metas.sort_by(|a, b| b.deleted_at_ms.cmp(&a.deleted_at_ms).then_with(|| b.id.cmp(&a.id)));
        metas
    }

    /// Reads one live entry with raw stored bytes (used by `import-local`).
    pub fn get(&self, server_id: &str, id: &str) -> Option<(Meta, Vec<u8>)> {
        self.get_cutoff(server_id, id, cutoff_ms(now_ms()))
    }

    fn get_cutoff(&self, server_id: &str, id: &str, cutoff: i64) -> Option<(Meta, Vec<u8>)> {
        if !plain(id) {
            return None;
        }
        let dir = self.server_dir(server_id)?;
        let meta: Meta = serde_json::from_slice(&fs::read(dir.join(format!("{id}.json"))).ok()?).ok()?;
        if meta.deleted_at_ms <= cutoff {
            return None;
        }
        let payload = fs::read(dir.join(format!("{id}.dump"))).ok()?;
        Some((meta, payload))
    }

    fn remove_entry(&self, server_id: &str, id: &str) -> Option<Meta> {
        if !plain(id) {
            return None;
        }
        let dir = self.server_dir(server_id)?;
        let meta = fs::read(dir.join(format!("{id}.json")))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Meta>(&bytes).ok());
        remove_files(&dir, id);
        meta
    }

    /// The servers that have a bin here, by id: what `import-local` copies.
    pub fn servers(&self) -> Vec<String> {
        let Ok(dirs) = fs::read_dir(self.root.as_path()) else {
            return Vec::new();
        };
        let mut servers: Vec<String> = dirs
            .flatten()
            .filter(|d| d.path().is_dir())
            .filter_map(|d| d.file_name().into_string().ok())
            .filter(|name| plain(name))
            .collect();
        servers.sort();
        servers
    }

    fn remove_server_dir(&self, server_id: &str) {
        if let Some(dir) = self.server_dir(server_id) {
            let _ = fs::remove_dir_all(dir);
        }
    }

    fn purge_before(&self, cutoff_ms: i64) -> usize {
        let Ok(servers) = fs::read_dir(self.root.as_path()) else {
            return 0;
        };
        let mut gone = 0;
        for server in servers.flatten().filter(|s| s.path().is_dir()) {
            let dir = server.path();
            let Ok(files) = fs::read_dir(&dir) else {
                continue;
            };
            for file in files.flatten() {
                let path = file.path();
                let expired = match path.extension().and_then(|e| e.to_str()) {
                    Some("json") => fs::read(&path)
                        .ok()
                        .and_then(|b| serde_json::from_slice::<Meta>(&b).ok())
                        .is_none_or(|m| m.deleted_at_ms <= cutoff_ms),
                    Some("dump") => !path.with_extension("json").exists() && settled(&file),
                    Some("tmp") => settled(&file),
                    _ => false,
                };
                if expired && fs::remove_file(&path).is_ok() && path.extension().is_some_and(|e| e == "json") {
                    let _ = fs::remove_file(path.with_extension("dump"));
                    gone += 1;
                }
            }
            let _ = fs::remove_dir(&dir);
        }
        gone
    }
}

fn settled(file: &fs::DirEntry) -> bool {
    file.metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age >= Duration::from_secs(60))
}

fn remove_files(dir: &Path, id: &str) {
    let _ = fs::remove_file(dir.join(format!("{id}.json")));
    let _ = fs::remove_file(dir.join(format!("{id}.dump")));
}

impl TrashBackend for LocalTrash {
    fn put_sealed(
        &self,
        server_id: String,
        meta: Meta,
        sealed_payload: Vec<u8>,
        cutoff_ms: i64,
        max_entries: usize,
        max_bytes: u64,
    ) -> StoreFuture<()> {
        let bins = self.clone();
        blocking_io(move || bins.write_sealed(&server_id, &meta, &sealed_payload, cutoff_ms, max_entries, max_bytes))
    }

    fn list_live(&self, server_id: String, cutoff_ms: i64) -> StoreFuture<Vec<Meta>> {
        let bins = self.clone();
        blocking_io(move || Ok(bins.list_cutoff(&server_id, cutoff_ms)))
    }

    fn get_live(&self, server_id: String, id: String, cutoff_ms: i64) -> StoreFuture<Option<(Meta, Vec<u8>)>> {
        let bins = self.clone();
        blocking_io(move || Ok(bins.get_cutoff(&server_id, &id, cutoff_ms)))
    }

    fn remove(&self, server_id: String, id: String) -> StoreFuture<Option<Meta>> {
        let bins = self.clone();
        blocking_io(move || Ok(bins.remove_entry(&server_id, &id)))
    }

    fn remove_server(&self, server_id: String) -> StoreFuture<()> {
        let bins = self.clone();
        blocking_io(move || {
            bins.remove_server_dir(&server_id);
            Ok(())
        })
    }

    fn purge_before(&self, cutoff_ms: i64) -> StoreFuture<usize> {
        let bins = self.clone();
        blocking_io(move || Ok(bins.purge_before(cutoff_ms)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zedis_connection::{disable_keychain, install_crypto_provider};
    use zedis_core::fs::override_config_dir;

    fn bin() -> (TrashBin, PathBuf) {
        override_config_dir(std::env::temp_dir().join(format!("zedis-trash-cfg-{}", std::process::id())));
        install_crypto_provider();
        disable_keychain();
        let root = std::env::temp_dir().join(format!("zedis-trash-test-{}", uuid::Uuid::new_v4().simple()));
        (TrashBin::local(root.clone()), root)
    }

    fn item(key: &str, payload: &[u8]) -> NewTrashItem {
        NewTrashItem {
            key: key.to_string(),
            db: 2,
            pttl_ms: 5_000,
            deleted_by: "alice".to_string(),
            payload: payload.to_vec(),
        }
    }

    #[tokio::test]
    async fn a_deleted_key_is_kept_sealed_listed_and_forgotten() {
        let (bin, root) = bin();
        let meta = bin.put("srv-1", item("../../etc/passwd", b"dump")).await.expect("put");
        assert!(meta.sealed);
        assert_eq!(
            (meta.key.as_str(), meta.db, meta.deleted_by.as_str(), meta.size),
            ("../../etc/passwd", 2, "alice", 4)
        );
        assert_eq!(bin.list("srv-1").await.expect("list"), std::slice::from_ref(&meta));
        assert_eq!(
            bin.get_unsealed("srv-1", &meta.id).await.expect("get"),
            Some((meta.clone(), b"dump".to_vec()))
        );
        assert!(
            bin.list("srv-2").await.expect("list").is_empty(),
            "a bin is the server's"
        );
        assert_eq!(bin.get_unsealed("srv-1", "../srv-2/x").await.expect("get"), None);
        assert!(bin.put("../x", item("k", b"v")).await.is_err(), "not a server id");
        assert_eq!(
            bin.remove("srv-1", &meta.id).await.expect("remove"),
            Some(meta.clone()),
            "says what it removed"
        );
        assert_eq!(
            bin.remove("srv-1", &meta.id).await.expect("remove"),
            None,
            "and nothing the second time"
        );
        assert!(bin.list("srv-1").await.expect("list").is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn the_bin_is_bounded() {
        let (bin, root) = bin();
        assert!(matches!(
            bin.put("srv", item("big", &vec![0; MAX_PAYLOAD + 1])).await,
            Err(PutError::TooLarge)
        ));
        let bin = bin.with_limits(3, 10);
        let first = bin.put("srv", item("a", b"1")).await.expect("put");
        for n in 0..3 {
            bin.put("srv", item(&n.to_string(), b"1")).await.expect("put");
        }
        let listed = bin.list("srv").await.expect("list");
        assert_eq!(listed.len(), 3, "by count");
        assert!(listed.iter().all(|m| m.id != first.id), "the oldest made room");
        bin.put("srv", item("big", b"123456789")).await.expect("put");
        assert_eq!(
            bin.list("srv")
                .await
                .expect("list")
                .iter()
                .map(|m| m.key.as_str())
                .collect::<Vec<_>>(),
            ["big", "2"],
            "by bytes: nine and the newest one make the ten"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn a_day_old_entry_is_purged() {
        let (bin, root) = bin();
        let meta = bin.put("srv", item("k", b"v")).await.expect("put");
        assert_eq!(
            bin.purge_before(meta.deleted_at_ms - 1).await.expect("purge"),
            0,
            "not yet"
        );
        assert_eq!(bin.purge_before(meta.deleted_at_ms).await.expect("purge"), 1);
        assert!(bin.list("srv").await.expect("list").is_empty());
        assert!(!root.join("srv").exists(), "the emptied bin went with it");
        let _ = fs::remove_dir_all(root);
    }
}
