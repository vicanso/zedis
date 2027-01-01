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

//! Local-directory filesystem adapters for [`PageData`]: per-account rows,
//! per-server key notes, and saved scripts.

use super::{AccountRows, KeyNote, MAX_ACCOUNT_BYTES, RowError, ScriptRecord};
use crate::auth::hex;
use crate::store::{PageDataBackend, StoreFuture, blocking, blocking_io, local_paths as at};
use futures::future::BoxFuture;
use serde::Serialize;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use zedis_core::fs::write_file_atomic;

#[cfg(unix)]
fn private_dir(dir: &FsPath) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}
#[cfg(not(unix))]
fn private_dir(dir: &FsPath) -> io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(unix)]
fn restrict(path: &FsPath) {
    use std::os::unix::fs::PermissionsExt;
    if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
        tracing::warn!(error = %e, path = %path.display(), "could not restrict a file to its owner");
    }
}
#[cfg(not(unix))]
fn restrict(_path: &FsPath) {}

fn unhex(hex: &str) -> Option<String> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}

fn list_hex_stems(dir: &FsPath) -> Vec<String> {
    let Ok(files) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = files
        .flatten()
        .filter_map(|f| f.file_name().into_string().ok())
        .filter_map(|name| name.strip_suffix(".json").and_then(unhex))
        .collect();
    names.sort();
    names
}

fn read_json<T: Default + serde::de::DeserializeOwned>(path: &FsPath) -> io::Result<T> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    }
}

fn write_json<T: Serialize>(dir: &FsPath, path: &FsPath, value: &T) -> io::Result<()> {
    private_dir(dir)?;
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    write_file_atomic(path, &bytes)?;
    restrict(path);
    Ok(())
}

/// A file per account under `bridge-page-data/accounts/`, named by the hex
/// of the account's name.
#[derive(Clone)]
pub struct LocalPageRows {
    dir: Arc<PathBuf>,
    lock: Arc<Mutex<()>>,
}

impl LocalPageRows {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir: Arc::new(dir),
            lock: Arc::default(),
        }
    }

    fn path(&self, account: &str) -> PathBuf {
        self.dir.join(format!("{}.json", hex(account.as_bytes())))
    }

    pub fn read(&self, account: &str) -> io::Result<AccountRows> {
        read_json(&self.path(account))
    }

    /// Every account that has rows stored here (used by `backup`).
    pub fn accounts(&self) -> Vec<String> {
        list_hex_stems(self.dir.as_path())
    }

    pub fn put(&self, account: &str, table: String, key: String, value: Option<String>) -> Result<(), RowError> {
        let _held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut rows = self.read(account)?;
        match value {
            Some(value) => {
                rows.entry(table).or_default().insert(key, value);
            }
            None => {
                if let Some(table_rows) = rows.get_mut(&table) {
                    table_rows.remove(&key);
                    if table_rows.is_empty() {
                        rows.remove(&table);
                    }
                }
            }
        }
        let total: usize = rows
            .values()
            .flat_map(|table| table.iter())
            .map(|(key, value)| key.len() + value.len())
            .sum();
        if total > MAX_ACCOUNT_BYTES {
            return Err(RowError::TooLarge);
        }
        write_json(&self.dir, &self.path(account), &rows)?;
        Ok(())
    }

    pub(crate) fn forget(&self, account: &str) -> io::Result<()> {
        let _held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        match std::fs::remove_file(self.path(account)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// A file per server under `bridge-page-data/key-notes/`, named by the hex
/// of its id.
#[derive(Clone)]
pub struct LocalKeyNotes {
    dir: Arc<PathBuf>,
    lock: Arc<Mutex<()>>,
}

impl LocalKeyNotes {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir: Arc::new(dir),
            lock: Arc::default(),
        }
    }

    fn path(&self, server_id: &str) -> PathBuf {
        self.dir.join(format!("{}.json", hex(server_id.as_bytes())))
    }

    /// The servers that have notes here, by id (used by `import-local` and `backup`).
    pub fn servers(&self) -> Vec<String> {
        list_hex_stems(self.dir.as_path())
    }

    pub fn list(&self, server_id: &str) -> io::Result<BTreeMap<String, KeyNote>> {
        read_json(&self.path(server_id))
    }

    pub fn put(&self, server_id: &str, key: String, note: Option<KeyNote>) -> io::Result<()> {
        let _held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut notes = self.list(server_id)?;
        match note {
            Some(note) => {
                notes.insert(key, note);
            }
            None => {
                notes.remove(&key);
            }
        }
        let path = self.path(server_id);
        if notes.is_empty() {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        write_json(&self.dir, &path, &notes)
    }

    fn remove_server(&self, server_id: &str) -> io::Result<()> {
        let _held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        match std::fs::remove_file(self.path(server_id)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// `bridge-scripts.json`: every saved script, read and written whole, one
/// change at a time.
#[derive(Clone)]
pub struct LocalScripts {
    path: Arc<PathBuf>,
    lock: Arc<Mutex<()>>,
}

impl LocalScripts {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path: Arc::new(path),
            lock: Arc::default(),
        }
    }

    pub fn list(&self) -> io::Result<Vec<ScriptRecord>> {
        read_json(&self.path)
    }

    fn edit<T>(&self, change: impl FnOnce(&mut Vec<ScriptRecord>) -> T) -> io::Result<T> {
        let _held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut scripts = self.list()?;
        let answer = change(&mut scripts);
        let dir = self.path.parent().map(FsPath::to_path_buf).unwrap_or_default();
        write_json(&dir, &self.path, &scripts)?;
        Ok(answer)
    }

    pub fn put(&self, record: ScriptRecord) -> io::Result<()> {
        self.edit(|scripts| match scripts.iter_mut().find(|s| s.id == record.id) {
            Some(slot) => *slot = record,
            None => scripts.push(record),
        })
    }

    fn remove(&self, id: &str) -> io::Result<Option<ScriptRecord>> {
        self.edit(|scripts| {
            let at = scripts.iter().position(|s| s.id == id)?;
            Some(scripts.remove(at))
        })
    }
}

/// Combined local-directory [`PageDataBackend`] implementation.
#[derive(Clone)]
pub struct LocalPageData {
    pub rows: LocalPageRows,
    pub notes: LocalKeyNotes,
    pub scripts: LocalScripts,
}

impl LocalPageData {
    pub fn from_data_dir(dir: &FsPath) -> Self {
        Self {
            rows: LocalPageRows::new(dir.join(at::PAGE_ROWS)),
            notes: LocalKeyNotes::new(dir.join(at::KEY_NOTES)),
            scripts: LocalScripts::new(dir.join(at::SCRIPTS)),
        }
    }
}

impl PageDataBackend for LocalPageData {
    fn rows(&self, account: String) -> StoreFuture<AccountRows> {
        let store = self.rows.clone();
        blocking_io(move || store.read(&account))
    }

    fn put_row(
        &self,
        account: String,
        table: String,
        key: String,
        value: Option<String>,
    ) -> BoxFuture<'static, Result<(), RowError>> {
        let store = self.rows.clone();
        let put = blocking(move || store.put(&account, table, key, value));
        Box::pin(async move { put.await? })
    }

    fn forget_rows(&self, account: String) -> StoreFuture<()> {
        let store = self.rows.clone();
        blocking_io(move || store.forget(&account))
    }

    fn list_notes(&self, server_id: String) -> StoreFuture<BTreeMap<String, KeyNote>> {
        let store = self.notes.clone();
        blocking_io(move || store.list(&server_id))
    }

    fn put_note(&self, server_id: String, key: String, note: Option<KeyNote>) -> StoreFuture<()> {
        let store = self.notes.clone();
        blocking_io(move || store.put(&server_id, key, note))
    }

    fn remove_server_notes(&self, server_id: String) -> StoreFuture<()> {
        let store = self.notes.clone();
        blocking_io(move || store.remove_server(&server_id))
    }

    fn list_scripts(&self) -> StoreFuture<Vec<ScriptRecord>> {
        let store = self.scripts.clone();
        blocking_io(move || store.list())
    }

    fn put_script(&self, record: ScriptRecord) -> StoreFuture<()> {
        let store = self.scripts.clone();
        blocking_io(move || store.put(record))
    }

    fn remove_script(&self, id: String) -> StoreFuture<Option<ScriptRecord>> {
        let store = self.scripts.clone();
        blocking_io(move || store.remove(&id))
    }
}
