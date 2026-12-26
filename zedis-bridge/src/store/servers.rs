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

//! Deep `Server entry` module above a thin raw backend seam.
//!
//! Centralizes secret sealing (`master.key`), `zedis_connection` cache
//! synchronization, in-place entry updates (without reordering), and optimistic
//! CAS swap semantics across Local, SQL, and Redis backends.

use super::StoreFuture;
use std::io;
use std::sync::{Arc, LazyLock};
#[cfg(test)]
use std::sync::{Mutex, PoisonError};
use zedis_connection::{
    RedisServer, get_servers, open_server_secrets, save_servers, seal_server_secrets, set_servers_cache,
};

/// Serialize local file mutations and cache refreshes across the process.
static CACHE_EDIT: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);

/// Seals all configured secrets in `server` and serializes it as JSON for
/// backend persistence.
pub fn seal_server_doc(server: &RedisServer) -> io::Result<String> {
    let mut copy = server.clone();
    seal_server_secrets(&mut copy).map_err(|e| io::Error::other(e.to_string()))?;
    serde_json::to_string(&copy).map_err(io::Error::other)
}

/// Deserializes a stored server JSON document and decrypts all sealed secrets.
pub fn open_server_doc(doc: &str) -> io::Result<RedisServer> {
    let mut server: RedisServer = serde_json::from_str(doc).map_err(io::Error::other)?;
    open_server_secrets(&mut server);
    Ok(server)
}

/// Thin persistence seam for saved [`RedisServer`] entries.
pub trait ServerBackend: Send + Sync {
    /// Local TOML mode manages `zedis_connection`'s file and cache directly
    /// via `save_servers`.
    fn uses_local_file(&self) -> bool {
        false
    }

    fn load_all(&self) -> StoreFuture<Vec<RedisServer>>;
    fn put_entry(&self, server: RedisServer) -> StoreFuture<()>;
    fn swap_entry(&self, expected: RedisServer, replacement: Option<RedisServer>) -> StoreFuture<bool>;
}

/// Local-directory backend backed by `redis-servers.toml`.
pub struct LocalServerBackend;

impl LocalServerBackend {
    async fn edit(change: impl FnOnce(&mut Vec<RedisServer>) -> bool) -> io::Result<bool> {
        let mut servers = get_servers().map_err(|e| io::Error::other(e.to_string()))?;
        if !change(&mut servers) {
            return Ok(false);
        }
        save_servers(servers)
            .await
            .map_err(|e| io::Error::other(e.to_string()))?;
        Ok(true)
    }
}

impl ServerBackend for LocalServerBackend {
    fn uses_local_file(&self) -> bool {
        true
    }

    fn load_all(&self) -> StoreFuture<Vec<RedisServer>> {
        Box::pin(async { get_servers().map_err(|e| io::Error::other(e.to_string())) })
    }

    fn put_entry(&self, server: RedisServer) -> StoreFuture<()> {
        Box::pin(async move {
            Self::edit(move |servers| {
                replace_or_push(servers, server);
                true
            })
            .await
            .map(|_| ())
        })
    }

    fn swap_entry(&self, expected: RedisServer, replacement: Option<RedisServer>) -> StoreFuture<bool> {
        Box::pin(Self::edit(move |servers| {
            let Some(at) = servers.iter().position(|s| s.id == expected.id) else {
                return false;
            };
            if servers[at] != expected {
                return false;
            }
            match replacement {
                Some(replacement) => servers[at] = replacement,
                None => {
                    servers.remove(at);
                }
            }
            true
        }))
    }
}

fn replace_or_push(servers: &mut Vec<RedisServer>, server: RedisServer) {
    match servers.iter_mut().find(|s| s.id == server.id) {
        Some(slot) => *slot = server,
        None => servers.push(server),
    }
}

fn apply_swap_in_list(servers: &mut Vec<RedisServer>, expected_id: &str, replacement: Option<RedisServer>) {
    match replacement {
        Some(next) => replace_or_push(servers, next),
        None => servers.retain(|s| s.id != expected_id),
    }
}

/// Deep module managing saved [`RedisServer`] entries and cache consistency.
#[derive(Clone)]
pub struct Servers {
    backend: Arc<dyn ServerBackend>,
    /// Isolated cache used exclusively by unit tests so parallel test execution
    /// never overwrites `zedis_connection`'s process-global `SERVER_CONFIG_MAP`.
    #[cfg(test)]
    isolated_cache: Option<Arc<Mutex<Vec<RedisServer>>>>,
}

impl Servers {
    pub fn new(backend: Arc<dyn ServerBackend>) -> Self {
        Self {
            backend,
            #[cfg(test)]
            isolated_cache: None,
        }
    }

    pub fn local() -> Self {
        Self::new(Arc::new(LocalServerBackend))
    }

    #[cfg(test)]
    pub(crate) fn new_isolated_for_test(backend: Arc<dyn ServerBackend>) -> Self {
        Self {
            backend,
            isolated_cache: Some(Arc::default()),
        }
    }

    #[cfg(test)]
    pub(crate) fn in_memory_isolated_for_test() -> Self {
        Self::new_isolated_for_test(Arc::new(MemServerBackend::default()))
    }

    fn edit_cached(&self, edit: impl FnOnce(&mut Vec<RedisServer>)) -> io::Result<()> {
        #[cfg(test)]
        if let Some(cache) = &self.isolated_cache {
            let mut servers = cache.lock().unwrap_or_else(PoisonError::into_inner);
            edit(&mut servers);
            return Ok(());
        }
        let mut servers = get_servers().map_err(|e| io::Error::other(e.to_string()))?;
        edit(&mut servers);
        set_servers_cache(servers);
        Ok(())
    }

    fn set_cached(&self, servers: Vec<RedisServer>) -> Vec<RedisServer> {
        #[cfg(test)]
        if let Some(cache) = &self.isolated_cache {
            *cache.lock().unwrap_or_else(PoisonError::into_inner) = servers.clone();
            return servers;
        }
        set_servers_cache(servers.clone());
        servers
    }

    /// Re-reads the list from the backend and refreshes the in-memory cache.
    pub async fn refresh(&self) -> io::Result<()> {
        let _guard = CACHE_EDIT.lock().await;
        let loaded = self.backend.load_all().await?;
        if !self.backend.uses_local_file() {
            self.set_cached(loaded);
        }
        Ok(())
    }

    /// Loads all server entries and synchronizes the in-memory cache.
    pub async fn list(&self) -> io::Result<Vec<RedisServer>> {
        let _guard = CACHE_EDIT.lock().await;
        let loaded = self.backend.load_all().await?;
        if self.backend.uses_local_file() {
            return Ok(loaded);
        }
        self.set_cached(loaded);
        #[cfg(test)]
        if let Some(cache) = &self.isolated_cache {
            return Ok(cache.lock().unwrap_or_else(PoisonError::into_inner).clone());
        }
        get_servers().map_err(|e| io::Error::other(e.to_string()))
    }

    /// Inserts or replaces `server` in-place without disturbing existing order.
    pub async fn put(&self, server: RedisServer) -> io::Result<()> {
        let _guard = CACHE_EDIT.lock().await;
        self.backend.put_entry(server.clone()).await?;
        if !self.backend.uses_local_file() {
            self.edit_cached(|servers| replace_or_push(servers, server))?;
        }
        Ok(())
    }

    /// Atomically replaces or deletes `expected` when the stored entry still matches.
    pub async fn swap(&self, expected: RedisServer, replacement: Option<RedisServer>) -> io::Result<bool> {
        let _guard = CACHE_EDIT.lock().await;
        let swapped = self.backend.swap_entry(expected.clone(), replacement.clone()).await?;
        if swapped && !self.backend.uses_local_file() {
            self.edit_cached(|servers| apply_swap_in_list(servers, &expected.id, replacement))?;
        }
        Ok(swapped)
    }

    /// Returns cached entries when running with an isolated unit-test cache.
    #[cfg(test)]
    pub(crate) fn cached_for_test(&self) -> Vec<RedisServer> {
        if let Some(cache) = &self.isolated_cache {
            return cache.lock().unwrap_or_else(PoisonError::into_inner).clone();
        }
        get_servers().unwrap_or_default()
    }
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct MemServerBackend(Mutex<Vec<(String, String)>>);

#[cfg(test)]
impl MemServerBackend {
    pub(crate) fn raw_docs(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(_, doc)| doc.clone())
            .collect()
    }
}

#[cfg(test)]
impl ServerBackend for MemServerBackend {
    fn load_all(&self) -> StoreFuture<Vec<RedisServer>> {
        let rows = self.raw_docs();
        Box::pin(async move { rows.iter().map(|doc| open_server_doc(doc)).collect() })
    }

    fn put_entry(&self, server: RedisServer) -> StoreFuture<()> {
        let doc = match seal_server_doc(&server) {
            Ok(doc) => doc,
            Err(e) => return Box::pin(async move { Err(e) }),
        };
        let mut rows = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match rows.iter_mut().find(|(id, _)| *id == server.id) {
            Some((_, slot)) => *slot = doc,
            None => rows.push((server.id, doc)),
        }
        Box::pin(async { Ok(()) })
    }

    fn swap_entry(&self, expected: RedisServer, replacement: Option<RedisServer>) -> StoreFuture<bool> {
        let mut rows = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(pos) = rows.iter().position(|(id, _)| *id == expected.id) else {
            return Box::pin(async { Ok(false) });
        };
        let current = match open_server_doc(&rows[pos].1) {
            Ok(cur) => cur,
            Err(e) => return Box::pin(async move { Err(e) }),
        };
        if current != expected {
            return Box::pin(async { Ok(false) });
        }
        match replacement {
            Some(next) => match seal_server_doc(&next) {
                Ok(doc) => rows[pos].1 = doc,
                Err(e) => return Box::pin(async move { Err(e) }),
            },
            None => {
                rows.remove(pos);
            }
        }
        Box::pin(async { Ok(true) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zedis_connection::{disable_keychain, install_crypto_provider};
    use zedis_core::fs::override_config_dir;

    #[tokio::test]
    async fn document_backend_seals_secrets_and_preserves_order_on_edit() {
        override_config_dir(std::env::temp_dir().join(format!("zedis-bridge-servers-{}", std::process::id())));
        install_crypto_provider();
        disable_keychain();

        let backend = Arc::new(MemServerBackend::default());
        let servers = Servers::new_isolated_for_test(backend.clone());

        let first = RedisServer {
            id: "srv-a".to_string(),
            name: "alpha".to_string(),
            host: "127.0.0.1".to_string(),
            port: 6379,
            password: Some("top-secret-pw".to_string()),
            sort_order: Some(10),
            ..Default::default()
        };
        let second = RedisServer {
            id: "srv-b".to_string(),
            name: "beta".to_string(),
            host: "127.0.0.2".to_string(),
            port: 6379,
            sort_order: Some(20),
            ..Default::default()
        };
        servers.put(first.clone()).await.expect("put first");
        servers.put(second.clone()).await.expect("put second");

        // Backend persists sealed ciphertext only.
        for raw in backend.raw_docs() {
            assert!(!raw.contains("top-secret-pw"), "secret leaked in raw doc: {raw}");
        }

        // Editing the first entry replaces it in place without moving it to the end.
        let edited = RedisServer {
            name: "alpha-renamed".to_string(),
            ..first.clone()
        };
        assert!(
            servers
                .swap(first.clone(), Some(edited.clone()))
                .await
                .expect("swap edit"),
            "current entry swaps cleanly"
        );
        assert!(
            !servers.swap(first, None).await.expect("stale swap refused"),
            "stale expected entry must be refused"
        );
        let ids: Vec<String> = servers
            .cached_for_test()
            .into_iter()
            .map(|s| format!("{}:{}", s.id, s.sort_order.unwrap_or_default()))
            .collect();
        assert_eq!(ids, ["srv-a:10", "srv-b:20"]);

        let listed = servers.list().await.expect("list");
        assert_eq!(listed[0].password.as_deref(), Some("top-secret-pw"));
        assert_eq!(listed[0].name, "alpha-renamed");
    }
}
