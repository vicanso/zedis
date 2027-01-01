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

//! Persistence seams and deep domain modules for the HTTP bridge (ADR 17 & 18).
//!
//! Callers in HTTP routes and background housekeeping interact with deep domain
//! modules (`Accounts`, `Logins`, [`Servers`], `TrashBin`, `MetricsHistory`,
//! `PageData`, `BatchedAudit`), which enforce validation, sealing, quota
//! eviction, ordering, and concurrency invariants above slim persistence
//! seams ([`ServerBackend`], [`TrashBackend`], [`MetricsBackend`],
//! [`PageDataBackend`], [`AuditBackend`], [`PeerStore`]).

use crate::accounts::{AccountOp, AccountRecord, Accounts, InviteRecord, LocalAccounts, LocalSetup, SignupRecord};
use crate::auth::{LocalLogins, Login, LoginChange, Logins, Throttle};
use crate::metrics::MetricsHistory;
use crate::page_data::{AccountRows, KeyNote, PageData, RowError, ScriptRecord};
use crate::presence::{Presence, ProcessPresence};
use crate::trash::{self, TrashBin};
use futures::future::BoxFuture;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::Path;
use std::sync::{Arc, LazyLock};

#[cfg(test)]
pub(crate) mod conformance;
pub mod servers;

pub use servers::{ServerBackend, Servers, open_server_doc, seal_server_doc};

/// What a store answers, when it is done.
pub type StoreFuture<T> = BoxFuture<'static, io::Result<T>>;

/// `work`, which touches the disk, on the blocking pool.
pub fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> StoreFuture<T> {
    Box::pin(async move { tokio::task::spawn_blocking(work).await.map_err(io::Error::other) })
}

/// Fallible `work`, which touches the disk, on the blocking pool.
pub fn blocking_io<T: Send + 'static>(work: impl FnOnce() -> io::Result<T> + Send + 'static) -> StoreFuture<T> {
    Box::pin(async move { tokio::task::spawn_blocking(work).await.map_err(io::Error::other)? })
}

/// The accounts at one moment, and the count of changes that names it —
/// what a change is applied against (ADR 18).
#[derive(Clone, Debug, Default)]
pub struct AccountsAt {
    pub version: u64,
    pub accounts: Vec<AccountRecord>,
    pub invites: Vec<InviteRecord>,
    /// The requests for an account waiting for an administrator.
    pub signups: Vec<SignupRecord>,
}

/// The accounts (ADR 17): registered, each with its role, server rules and
/// MCP tokens, the invitations that register the next ones, and the requests
/// for one an administrator has yet to answer.
pub trait AccountStore: Send + Sync {
    /// Every account, invitation and request, and the version they are at.
    fn load(&self) -> StoreFuture<AccountsAt>;
    /// The version alone: whether what a process holds is still current.
    fn version(&self) -> StoreFuture<u64>;
    /// Apply `ops` together, if the accounts are still at version `seen`.
    fn apply(&self, seen: u64, ops: Vec<AccountOp>) -> StoreFuture<Option<u64>>;
}

/// Browser logins: leases, each keyed by the hash of its cookie id and
/// carrying the credential version it was opened under.
pub trait LoginStore: Send + Sync {
    /// Every saved login.
    fn load(&self) -> StoreFuture<HashMap<String, Login>>;
    /// The saved login `key`, for a cookie this process has not seen.
    fn get(&self, key: String) -> StoreFuture<Option<Login>>;
    /// Keep each sign-in, move each use's time forward on the login, and
    /// forget each sign-out.
    fn save(&self, changes: Vec<(String, LoginChange)>) -> StoreFuture<()>;
}

/// Thin persistence backend for sealed recycle-bin entries behind [`TrashBin`].
pub trait TrashBackend: Send + Sync {
    fn put_sealed(
        &self,
        server_id: String,
        meta: trash::Meta,
        sealed_payload: Vec<u8>,
        cutoff_ms: i64,
        max_entries: usize,
        max_bytes: u64,
    ) -> StoreFuture<()>;
    fn list_live(&self, server_id: String, cutoff_ms: i64) -> StoreFuture<Vec<trash::Meta>>;
    fn get_live(&self, server_id: String, id: String, cutoff_ms: i64) -> StoreFuture<Option<(trash::Meta, Vec<u8>)>>;
    fn remove(&self, server_id: String, id: String) -> StoreFuture<Option<trash::Meta>>;
    fn remove_server(&self, server_id: String) -> StoreFuture<()>;
    fn purge_before(&self, cutoff_ms: i64) -> StoreFuture<usize>;
}

/// Thin persistence backend for per-minute metrics samples behind [`MetricsHistory`].
pub trait MetricsBackend: Send + Sync {
    fn put_sample(&self, server_id: String, minute: i64, ts_ms: i64, sample_json: String) -> StoreFuture<bool>;
    fn read_since(&self, server_id: String, from_ms: i64, now_ms: i64) -> StoreFuture<Vec<Box<RawValue>>>;
    fn remove_server(&self, server_id: String) -> StoreFuture<()>;
    fn prune_before_day(&self, oldest_day: i64, cutoff_ms: i64) -> StoreFuture<usize>;
}

/// Combined thin persistence backend for [`PageData`] (account rows, key notes,
/// and saved Lua scripts).
pub trait PageDataBackend: Send + Sync {
    fn rows(&self, account: String) -> StoreFuture<AccountRows>;
    fn put_row(
        &self,
        account: String,
        table: String,
        key: String,
        value: Option<String>,
    ) -> BoxFuture<'static, Result<(), RowError>>;
    fn forget_rows(&self, account: String) -> StoreFuture<()>;

    fn list_notes(&self, server_id: String) -> StoreFuture<BTreeMap<String, KeyNote>>;
    fn put_note(&self, server_id: String, key: String, note: Option<KeyNote>) -> StoreFuture<()>;
    fn remove_server_notes(&self, server_id: String) -> StoreFuture<()>;

    fn list_scripts(&self) -> StoreFuture<Vec<ScriptRecord>>;
    fn put_script(&self, record: ScriptRecord) -> StoreFuture<()>;
    fn remove_script(&self, id: String) -> StoreFuture<Option<ScriptRecord>>;
}

/// One line of the audit, with what it is looked up by.
#[derive(Clone, Debug)]
pub struct AuditEntry {
    /// When, in unix milliseconds — the line's `ts`.
    pub at_ms: i64,
    pub account: String,
    pub event: String,
    /// The server entry the line is about, by id.
    pub server: Option<String>,
    /// The JSON object, without its newline.
    pub line: Vec<u8>,
}

/// What an administrator asks the audit (`GET /v1/admin/audit`, ADR 18):
/// every field narrows, none is every line.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct AuditQuery {
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub account: Option<String>,
    pub event: Option<String>,
    pub server: Option<String>,
    /// Where the previous page stopped: its `next`.
    pub before: Option<String>,
    pub limit: Option<usize>,
}

/// The most lines one page holds, and how many when not asked.
pub const AUDIT_PAGE_MAX: usize = 500;
pub const AUDIT_PAGE_DEFAULT: usize = 100;

impl AuditQuery {
    pub fn limit(&self) -> usize {
        self.limit.unwrap_or(AUDIT_PAGE_DEFAULT).clamp(1, AUDIT_PAGE_MAX)
    }
}

/// A page of the audit, newest first.
pub type AuditPage = zedis_connection::bridge_wire::AuditPageWire<Box<RawValue>>;

/// Thin batch storage backend behind [`crate::audit::BatchedAudit`].
pub trait AuditBackend: Send + Sync {
    fn write_batch(&self, batch: Vec<AuditEntry>) -> StoreFuture<()>;
    fn query(&self, query: AuditQuery) -> StoreFuture<AuditPage>;
    fn prune(&self, before_ms: i64) -> StoreFuture<u64>;
}

/// The audit log (ADR 11): appended to, one JSON line at a time, and read
/// back by an administrator (ADR 18).
pub trait AuditLog: Send + Sync {
    /// Keep `entry`. Never fails the caller.
    fn append(&self, entry: AuditEntry);
    fn query(&self, query: AuditQuery) -> StoreFuture<AuditPage>;
    fn prune(&self, before_ms: i64) -> StoreFuture<u64>;
    /// Number of audit lines dropped after enqueueing or writing failed.
    fn dropped_count(&self) -> u64 {
        0
    }
}

/// The one-time token that seats an administrator (ADR 17), where every
/// process reads it.
pub trait SetupStore: Send + Sync {
    /// Whether a token is waiting.
    fn waiting(&self) -> StoreFuture<bool>;
    /// Whether `token` is the waiting one.
    fn accepts(&self, token: String) -> StoreFuture<bool>;
    /// Keep `token` in place of any waiting one: `zedis-bridge setup-token`.
    fn put(&self, token: String) -> StoreFuture<()>;
    /// Keep `token` unless one is waiting, answering whether it was kept.
    fn put_if_none(&self, token: String) -> StoreFuture<bool>;
    /// The waiting token itself, where the store can say it.
    fn shown(&self) -> StoreFuture<Option<String>>;
    /// The token did its work.
    fn take(&self) -> StoreFuture<()>;
    /// Where it is kept, for the log.
    fn location(&self) -> String;
}

/// Combined multi-process peer state seam (cache versions, shared auth
/// throttle, and shared client presence), absent in single-process local mode.
pub trait PeerStore: Send + Sync {
    fn versions(&self) -> StoreFuture<Versions>;

    fn throttle_failed(&self, process: String, key: String, at_ms: i64) -> StoreFuture<()>;
    fn throttle_succeeded(&self, key: String) -> StoreFuture<()>;
    fn throttle_others(&self, process: String, since_ms: i64) -> StoreFuture<Vec<(String, i64)>>;
    fn throttle_prune(&self, before_ms: i64) -> StoreFuture<u64>;

    fn presence_put(&self, process: String, snapshot: ProcessPresence) -> StoreFuture<()>;
    fn presence_others(&self, process: String, since_secs: u64) -> StoreFuture<Vec<ProcessPresence>>;
    fn presence_prune(&self, before_secs: u64) -> StoreFuture<u64>;
}

/// The count of changes to each set a process keeps in memory, read every
/// [`STORE_POLL`] by every process (ADR 18).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Versions {
    pub servers: u64,
    pub accounts: u64,
    /// Moved by a sign-out or an expired login anywhere.
    pub logins_revoked: u64,
}

/// How often a process reads the [`Versions`]: the longest it may act on an
/// account, a server list or a login another process just changed.
pub const STORE_POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// This process, among the others on a shared store.
pub fn process_id() -> &'static str {
    static PROCESS: LazyLock<String> = LazyLock::new(|| uuid::Uuid::new_v4().simple().to_string());
    &PROCESS
}

/// What a process holds in memory of a store other processes change too.
pub struct Held {
    pub servers: Servers,
    pub accounts: Accounts,
    pub logins: Logins,
    pub throttle: Throttle,
    pub presence: Presence,
}

/// Keep `held` in step with `peers`, every [`STORE_POLL`], for the life
/// of the process.
pub async fn keep_in_step(peers: Arc<dyn PeerStore>, held: Held) {
    let mut seen = peers.versions().await.unwrap_or_default();
    let mut tick = tokio::time::interval(STORE_POLL);
    loop {
        tick.tick().await;
        held.throttle.merge().await;
        held.presence.sync().await;
        let now = match peers.versions().await {
            Ok(now) => now,
            Err(e) => {
                tracing::warn!(error = %e, "the store's versions could not be read");
                continue;
            }
        };
        if now.servers != seen.servers
            && let Err(e) = held.servers.refresh().await
        {
            tracing::warn!(error = %e, "the server list could not be read again");
            continue;
        }
        if now.accounts != held.accounts.version_held()
            && let Err(e) = held.accounts.refresh().await
        {
            tracing::warn!(error = %e, "the accounts could not be read again");
            continue;
        }
        if now.logins_revoked != seen.logins_revoked {
            held.logins.drop_cached().await;
        }
        seen = now;
    }
}

/// The deep domain modules and shared seams a bridge starts with.
pub struct Stores {
    pub accounts: Arc<dyn AccountStore>,
    pub logins: Arc<dyn LoginStore>,
    pub servers: Servers,
    pub trash: TrashBin,
    pub metrics: MetricsHistory,
    pub page_data: PageData,
    pub setup: Arc<dyn SetupStore>,
    /// The audit where the store keeps it, or `None` when file-backed.
    pub audit: Option<Arc<dyn AuditLog>>,
    /// Present only on shared multi-process stores (SQL / Redis).
    pub peers: Option<Arc<dyn PeerStore>>,
}

/// Where the local directory keeps each store, under the configuration
/// directory — what `Stores::local` opens and `import-local` reads.
pub mod local_paths {
    pub const ACCOUNTS: &str = "bridge-accounts.json";
    pub const LOGINS: &str = "bridge-logins.json";
    pub const SERVERS: &str = "redis-servers.toml";
    pub const TRASH: &str = "bridge-trash";
    pub const METRICS: &str = "bridge-metrics";
    pub const PAGE_ROWS: &str = "bridge-page-data/accounts";
    pub const KEY_NOTES: &str = "bridge-page-data/key-notes";
    pub const SCRIPTS: &str = "bridge-scripts.json";
    pub const SETUP_TOKEN: &str = "setup-token";
}

impl Stores {
    /// The local directory's, under `dir` — the configuration directory,
    /// `/data` in the image.
    pub fn local(dir: &Path) -> Self {
        use local_paths as at;
        Self {
            accounts: Arc::new(LocalAccounts::new(dir.join(at::ACCOUNTS))),
            logins: Arc::new(LocalLogins::new(dir.join(at::LOGINS))),
            servers: Servers::local(),
            trash: TrashBin::local(dir.join(at::TRASH)),
            metrics: MetricsHistory::local(dir.join(at::METRICS)),
            page_data: PageData::local(dir),
            setup: Arc::new(LocalSetup::new(dir.join(at::SETUP_TOKEN))),
            audit: None,
            peers: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zedis_connection::{RedisServer, disable_keychain};
    use zedis_core::fs::{get_or_create_config_dir, override_config_dir};

    fn isolate() {
        override_config_dir(std::env::temp_dir().join(format!("zedis-bridge-store-{}", std::process::id())));
        disable_keychain();
    }

    fn entry(id: &str) -> RedisServer {
        RedisServer {
            id: id.to_string(),
            name: id.to_string(),
            host: "127.0.0.1".to_string(),
            port: 6379,
            ..Default::default()
        }
    }

    /// Overlapping changes to the server list all land — in the list the
    /// bridge serves and in the file it starts from next time.
    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn overlapping_edits_all_land_in_the_list_and_the_file() {
        isolate();
        let servers = Servers::local();
        let ids: Vec<String> = (0..64).map(|n| format!("list-edit-{n}")).collect();
        let puts: Vec<_> = ids
            .iter()
            .map(|id| {
                let servers = servers.clone();
                let item = entry(id);
                tokio::spawn(async move { servers.put(item).await })
            })
            .collect();
        for put in puts {
            put.await.expect("task").expect("put");
        }

        let listed = servers.list().await.expect("list");
        let file = std::fs::read_to_string(get_or_create_config_dir().expect("dir").join("redis-servers.toml"))
            .expect("server file");
        for id in &ids {
            assert!(listed.iter().any(|s| &s.id == id), "{id} is missing from the list");
            assert!(
                file.contains(&format!("id = \"{id}\"")),
                "{id} is missing from the file"
            );
        }
    }

    /// A swap changes an entry only while it is the one the caller saw: a
    /// roll-back or a delete never takes away an edit made since.
    #[tokio::test]
    async fn a_swap_leaves_an_entry_someone_changed_alone() {
        isolate();
        let servers = Servers::local();
        let first = entry("swap-target");
        servers.put(first.clone()).await.expect("put");
        let edited = RedisServer {
            name: "edited meanwhile".to_string(),
            ..first.clone()
        };
        servers.put(edited.clone()).await.expect("edit");

        assert!(
            !servers.swap(first.clone(), None).await.expect("swap"),
            "not the entry it saw"
        );
        let still = |list: &[RedisServer]| list.iter().find(|s| s.id == "swap-target").cloned();
        assert_eq!(still(&servers.list().await.expect("list")), Some(edited.clone()));

        assert!(servers.swap(edited, Some(first.clone())).await.expect("swap"));
        assert_eq!(still(&servers.list().await.expect("list")), Some(first.clone()));
        assert!(servers.swap(first, None).await.expect("swap"));
        assert_eq!(still(&servers.list().await.expect("list")), None);
    }
}
