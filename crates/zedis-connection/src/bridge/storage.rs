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

//! Server list, recycle bin, and metrics history persistence ports for the bridge.

use super::BridgeError;
use crate::config::RedisServer;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};

/// How the browser persists the server list.
///
/// `redis-servers.toml` belongs to the bridge, which is also the only process
/// allowed to hold the credentials in it (ADR 9) — so saving from a tab is an
/// HTTP request, and this crate cannot make one.
pub trait BridgeServerStore: Send + Sync + 'static {
    /// Persist `servers` and answer with the list as the bridge now holds it.
    fn save(&self, servers: Vec<RedisServer>) -> BoxFuture<'static, Result<Vec<RedisServer>, BridgeError>>;
}

static SERVER_STORE: OnceLock<Arc<dyn BridgeServerStore>> = OnceLock::new();

/// A deleted key in the bridge's recycle bin.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeTrashEntry {
    /// The bridge's id for it; empty on one being put.
    pub id: String,
    pub key: String,
    #[serde(default)]
    pub db: usize,
    #[serde(default)]
    pub pttl_ms: i64,
    #[serde(default)]
    pub deleted_at_ms: i64,
    #[serde(default)]
    pub deleted_by: String,
    /// The `DUMP`: sent with a put, answered by a fetch of one, empty in a
    /// listing.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "super::wire::opt_base64_bytes"
    )]
    pub payload: Vec<u8>,
}

/// What the browser keeps on the bridge because a page keeps nothing past a
/// reload: the recycle bin and the metrics history (ADR 9, amended
/// 2026-10-17). The desktop keeps both in its own database.
pub trait BridgeStorage: Send + Sync + 'static {
    /// Keep a key that is about to be deleted.
    fn trash_put(&self, server_id: String, entry: BridgeTrashEntry) -> BoxFuture<'static, Result<(), BridgeError>>;
    /// The server's bin, newest first, without payloads.
    fn trash_list(&self, server_id: String) -> BoxFuture<'static, Result<Vec<BridgeTrashEntry>, BridgeError>>;
    /// One entry with its payload; `None` once it is gone.
    fn trash_get(
        &self,
        server_id: String,
        id: String,
    ) -> BoxFuture<'static, Result<Option<BridgeTrashEntry>, BridgeError>>;
    fn trash_remove(&self, server_id: String, id: String) -> BoxFuture<'static, Result<(), BridgeError>>;
    /// Keep one metrics sample, as JSON; the bridge keeps one a minute.
    fn metrics_put(
        &self,
        server_id: String,
        ts_ms: i64,
        sample: Vec<u8>,
    ) -> BoxFuture<'static, Result<(), BridgeError>>;
    /// The samples since `from_ms`, oldest first, thinned to `max_points`.
    fn metrics_since(
        &self,
        server_id: String,
        from_ms: i64,
        max_points: usize,
    ) -> BoxFuture<'static, Result<Vec<Vec<u8>>, BridgeError>>;
}

static STORAGE: OnceLock<Arc<dyn BridgeStorage>> = OnceLock::new();

/// Install the bridge storage. The first call wins.
pub fn set_bridge_storage(storage: Arc<dyn BridgeStorage>) {
    if STORAGE.set(storage).is_err() {
        tracing::warn!("the bridge storage was already installed; keeping the first");
    }
}

/// The installed storage, or `None` — on the desktop, always.
pub fn bridge_storage() -> Option<Arc<dyn BridgeStorage>> {
    STORAGE.get().cloned()
}

/// Install the server-list sink. The first call wins.
pub fn set_bridge_server_store(store: Arc<dyn BridgeServerStore>) {
    if SERVER_STORE.set(store).is_err() {
        tracing::warn!("the bridge server store was already installed; keeping the first");
    }
}

/// The installed sink, or `None` before [`set_bridge_server_store`].
pub fn bridge_server_store() -> Option<Arc<dyn BridgeServerStore>> {
    SERVER_STORE.get().cloned()
}
