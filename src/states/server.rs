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

use crate::connection::floors::{self, Floor};
#[cfg(test)]
use crate::connection::invalidate_server_features;
use crate::connection::{
    AccessMode, Capability, CommandStatus, DEFAULT_KEY_SCAN_COUNT, MAX_KEY_SCAN_COUNT, MIN_KEY_SCAN_COUNT, PauseMode,
    RedisClientDescription, SentinelMaster, ServerCommand, ServerDb, ServerFeatures, ServerSummary, SlowLogEntry,
    get_server, get_server_features, is_zedis_client_name, server_summary,
};
use crate::db::get_search_history_manager;
use crate::error::{ConnectionErrorKind, Error};
use crate::helpers::{pacing, unix_ts};
use crate::states::server::event::{ServerEvent, ServerTask};
use crate::states::server::history::{KeyHistories, ValueHistoryEntry};
use crate::states::server::report::ReportFinding;
use crate::states::server::stat::{ClientPause, RedisInfo, client_pause_now, get_metrics_cache};
use crate::states::{
    QueryMode, ServerView, ZedisGlobalStore, ask_for_fresh_page_data, get_session_option, save_session_option,
};
#[cfg(test)]
use crate::states::{i18n_common, i18n_status_bar};
#[cfg(test)]
use ahash::AHashSet;
use bytes::Bytes;
use facts::ServerFacts;
use gpui::prelude::*;
use gpui::{SharedString, Task};
use link::Link;
use open_key::OpenKey;
use parking_lot::RwLock;
use prefs::ConnectionPrefs;
use readings::Readings;
use scan::KeyScan;
pub use scan::{FolderScanSnapshot, KeyQuerySpec, KeywordMatch, LoadMoreTarget};
use std::collections::VecDeque;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tracing::{debug, info};
pub use types::{
    ConnectionHealth, ErrorMessage, InfoSnapshot, LinkProblem, LoadedKeyTtls, LoadedKeys, RedisServerStatus, WriteGate,
};
use types::{MAX_LOAD_RETRIES, heals_with_the_link, link_problem_for, write_gate_for};
use value::{KeyType, RedisValue, RedisValueData};
use web_time::Instant;
use write_lock::WriteLock;
use zedis_core::alerts::{AlertEvaluator, AlertRule, AlertSample, TriggeredAlert};
use zedis_core::change_log::ChangeEntry;
use zedis_core::report::Section;

pub mod alerts;
pub mod cluster;
pub mod collection;
mod connect;
pub mod element;
pub mod event;
mod facts;
pub mod hash;
pub mod history;
pub mod json;
pub mod key;
mod lifecycle;
mod link;
pub mod list;
pub mod module_create;
mod open_key;
pub mod persistence;
mod prefs;
mod readings;
pub mod replication;
pub mod report;
mod scan;
pub mod script_kill;
pub mod sentinel;
pub mod set;
pub mod stat;
pub mod stream;
pub mod string;
mod tasks;
mod types;
mod user_error;
pub mod value;
mod write_lock;
pub mod zset;

type Result<T, E = Error> = std::result::Result<T, E>;

/// One connection's state: which server and database it is, and what is
/// known about it, a group a sub-struct of its own module, each with the
/// methods that read and change only it. What announces a change, spawns a
/// task or reaches across groups stays here, on the state.
#[derive(Debug, Clone, Default)]
pub struct ZedisServerState {
    /// Currently selected server id
    server_id: SharedString,

    /// Currently selected database
    db: usize,

    /// What a connect learned about the server (`facts.rs`).
    facts: ServerFacts,

    /// The link as the heartbeat and the loads have known it (`link.rs`).
    link: Link,

    /// What this connection may do, and the write lock's window (`write_lock.rs`).
    lock: WriteLock,

    /// How this connection's tree and editor are drawn (`prefs.rs`).
    prefs: ConnectionPrefs,

    /// What the heartbeat and `DBSIZE` read (`readings.rs`).
    readings: Readings,

    /// The keys the tree shows, and the scan that loads them (`scan.rs`).
    scan: KeyScan,

    /// The open key, its value and its history (`open_key.rs`).
    open: OpenKey,

    /// What this session's panels found, for a troubleshooting report
    /// (`report.rs`).
    report_findings: Vec<(ReportFinding, Section)>,

    /// `(processed, total)` slots of an in-flight cluster reshard;
    /// `None` when no reshard is running. Drives the Topology progress
    /// bar via [`ServerEvent::ClusterReshardProgress`].
    reshard_progress: Option<(u32, u32)>,

    /// Frozen `INFO` field set captured by the Server Info panel for
    /// before/after comparison. Lives here (not on the view) so it
    /// survives panel navigation — tool views are dropped on route
    /// change — and dies with the session on server switch (`reset`).
    info_snapshot: Option<InfoSnapshot>,

    /// Pending key prefix handed from the key tree's "Watch This Prefix"
    /// folder action to `ZedisKeyspaceNotifications`.
    pending_keyspace_prefix: Option<SharedString>,

    /// Whether the terminal is open
    terminal: bool,

    /// Recent error messages (limited to MAX_ERROR_MESSAGES)
    error_messages: Arc<RwLock<Vec<ErrorMessage>>>,

    /// Active Sentinel failover watcher (Pub/Sub on desktop, paced poll on web).
    sentinel_watch: Option<sentinel::SentinelWatchHandle>,
}

impl ZedisServerState {
    /// Create a new server state instance
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn new_for_test(server_id: impl Into<SharedString>) -> Self {
        Self {
            server_id: server_id.into(),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn bind_failed_server_for_test(&mut self, server_id: impl Into<SharedString>, db: usize) {
        self.server_id = server_id.into();
        self.db = db;
        self.link.server_status = RedisServerStatus::Failed;
    }

    #[cfg(test)]
    pub(crate) fn mark_connected_for_test(
        &mut self,
        server_id: impl Into<SharedString>,
        db: usize,
        cx: &mut Context<Self>,
    ) {
        let server_id = server_id.into();
        self.server_id = server_id.clone();
        self.db = db;
        self.link.manually_offline = false;
        self.link.server_status = RedisServerStatus::Idle;
        self.link.note_ping(true, server_id.as_ref());
        cx.emit(ServerEvent::ConnectionHealthChanged);
        cx.emit(ServerEvent::ServerInfoUpdated);
        cx.notify();
    }

    // ===== Public accessor methods =====

    pub fn is_terminal(&self) -> bool {
        self.terminal
    }

    pub fn toggle_terminal(&mut self, cx: &mut Context<Self>) {
        self.terminal = !self.terminal;
        cx.emit(ServerEvent::TerminalToggled(self.terminal));
    }

    pub fn set_terminal(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.terminal != open || open {
            self.terminal = open;
            cx.emit(ServerEvent::TerminalToggled(open));
        }
    }

    /// Check if the server is currently busy with an operation.
    ///
    /// Only `Loading` counts as busy — `Failed` must render the normal
    /// (empty) editor so the user can re-select and retry, otherwise the
    /// loading skeleton would spin forever after a connection failure.
    pub fn is_busy(&self) -> bool {
        self.link.is_busy()
    }

    /// Get the current key tree ID (changes when keys are reloaded)
    pub fn key_tree_id(&self) -> &str {
        self.scan.key_tree_id()
    }

    /// Get the search history
    pub fn search_history(&self) -> Vec<SharedString> {
        self.scan.search_history()
    }

    pub fn clear_search_history(&mut self, _cx: &mut Context<Self>) {
        self.scan.clear_search_history();
    }

    /// Get whether the server supports ReJSON module
    pub fn supports_rejson(&self) -> bool {
        self.facts.supports_rejson()
    }

    /// Whether the server has the RediSearch module loaded.
    pub fn supports_search(&self) -> bool {
        self.facts.supports_search()
    }

    /// Whether the server has the RedisTimeSeries module loaded.
    pub fn supports_timeseries(&self) -> bool {
        self.facts.supports_timeseries()
    }

    /// Whether the server has the RedisBloom (`bf`) module loaded.
    pub fn supports_bf(&self) -> bool {
        self.facts.supports_bf()
    }

    /// Whether writes are refused by something the user cannot switch: a
    /// read-only ACL user, or a read-only bridge account.
    pub fn strict_readonly(&self) -> bool {
        self.lock.strict_readonly()
    }

    /// Whether writes are permanently refused by a strict read-only ACL user
    /// or read-only bridge account.
    pub fn is_strict_readonly(&self) -> bool {
        self.lock.strict_readonly()
    }

    /// Whether writes are locked solely by an active entry-level `SafeMode`
    /// write-lock (unlockable for a temporary window via `unlock_writes`).
    pub fn is_write_locked(&self) -> bool {
        matches!(self.lock.access_mode(), AccessMode::SafeMode) && self.write_locked()
    }

    /// Translation key in `[common]` explaining why writes are currently blocked.
    pub fn readonly_reason_key(&self) -> &'static str {
        if self.is_write_locked() {
            "disable_when_write_locked"
        } else if self.is_strict_readonly() {
            "strict_readonly_locked"
        } else {
            "disable_in_readonly"
        }
    }

    /// Get whether the server is readonly
    pub fn readonly(&self) -> bool {
        self.lock.readonly()
    }

    /// What a typed write meets here — see [`WriteGate`].
    pub fn write_gate(&self) -> WriteGate {
        // The config is only read where it decides something.
        let mode = self.lock.access_mode();
        let write_locked = matches!(mode, AccessMode::SafeMode) && self.write_locked();
        write_gate_for(mode, write_locked)
    }

    /// Whether `cap` is allowed under the current access mode *and* every
    /// server command it needs is usable here (see [`Capability`] and
    /// [`ServerFeatures`]).
    ///
    /// Prefer this over raw `!self.readonly()` so pure reads (folder
    /// refresh, export, multi-select, local tags) stay available when
    /// the connection is locked.
    pub fn can(&self, cap: Capability) -> bool {
        cap.available(self.readonly(), self.facts.feature_matrix())
    }

    /// Why `cap` is blocked on the server side, if it is — the command the
    /// probe found missing or denied. `None` when only the access mode (or
    /// nothing) stands in the way.
    pub fn blocked_by(&self, cap: Capability) -> Option<(ServerCommand, CommandStatus)> {
        self.facts.blocked_by(cap)
    }

    /// The probed feature matrix for this server (optimistic until probed).
    pub fn features(&self) -> Arc<ServerFeatures> {
        self.facts.features()
    }

    /// The first command `view` cannot function without that this server
    /// lacks — `Some` means the route shows a placeholder, not the panel.
    pub fn panel_block(&self, view: ServerView) -> Option<(ServerCommand, CommandStatus)> {
        self.facts.panel_block(view)
    }

    /// Why `command` is unusable here, if it is.
    pub fn command_block(&self, command: ServerCommand) -> Option<CommandStatus> {
        self.facts.command_block(command)
    }

    #[cfg(test)]
    pub(crate) fn set_topology_for_test(&mut self, nodes: (usize, usize), description: RedisClientDescription) {
        self.facts.set_topology(nodes, description);
    }

    #[cfg(test)]
    pub(crate) fn set_sentinel_masters_for_test(&mut self, masters: Vec<SentinelMaster>) {
        self.facts.set_sentinel_masters(masters);
    }

    #[cfg(test)]
    pub(crate) fn set_access_mode_for_test(&mut self, mode: AccessMode) {
        self.lock.set_access_mode(mode);
    }

    #[cfg(test)]
    pub(crate) fn set_facts_for_test(
        &mut self,
        version: &str,
        supports_search: bool,
        supports_timeseries: bool,
        features: ServerFeatures,
        cx: &mut Context<Self>,
    ) {
        self.facts.note_connect(
            version.to_string().into(),
            16,
            true,
            facts::ModuleFlags {
                rejson: false,
                search: supports_search,
                timeseries: supports_timeseries,
                bf: false,
            },
        );
        self.facts.set_features(Arc::new(features));
        cx.emit(ServerEvent::ServerInfoUpdated);
        cx.emit(ServerEvent::FeaturesProbed);
        cx.notify();
    }

    /// Set the query mode (All/Prefix/Exact)
    pub fn set_query_mode(&mut self, mode: QueryMode, _cx: &mut Context<Self>) {
        self.scan.set_query_mode(mode);
    }
    /// Whether the keyword is a regex, which the scan cannot narrow by.
    pub fn regex_keyword(&self) -> bool {
        self.scan.query().regex_mode()
    }
    pub fn set_regex_keyword(&mut self, on: bool, _cx: &mut Context<Self>) {
        self.scan.set_regex_mode(on);
    }
    /// The active key-type filter, if any.
    pub fn type_filter(&self) -> Option<KeyType> {
        self.scan.query().type_filter()
    }
    /// Set whether to soft wrap the editor
    pub fn set_soft_wrap(&mut self, soft_wrap: bool, cx: &mut Context<Self>) {
        self.prefs.set_soft_wrap(soft_wrap);
        cx.emit(ServerEvent::SoftWrapToggled(self.prefs.soft_wrap()));
    }
    /// Get the current query mode (All/Prefix/Exact)
    pub fn query_mode(&self) -> QueryMode {
        self.scan.query().query_mode()
    }

    /// The effective query mode (regex always overrides `Prefix`/`Exact` to `All`).
    pub fn keyword_query_mode(&self) -> QueryMode {
        self.scan.query().effective_mode()
    }

    /// Active query specification shared with key-tree rendering and filters.
    pub fn query_spec(&self) -> &KeyQuerySpec {
        self.scan.query()
    }

    /// Snapshot of canonical folder-scan progress for key-tree builders.
    pub fn folder_scan_snapshot(&self) -> FolderScanSnapshot {
        self.scan.folder_scan_snapshot(self.key_separator())
    }

    /// The keyword the current key scan was started with (empty = full scan).
    pub fn keyword(&self) -> SharedString {
        self.scan.query().keyword()
    }

    /// Check if the current scan has completed
    pub fn scan_completed(&self) -> bool {
        self.scan.scan_completed()
    }

    /// Estimated number of keyspace entries visited across `SCAN` pages in the
    /// active query (equal to or above matched keys when filtering).
    pub fn scanned_estimate(&self) -> u64 {
        self.scan.scanned_estimate()
    }

    /// Check if a scan is currently in progress
    pub fn scanning(&self) -> bool {
        self.scan.scanning()
    }

    /// Get the total database size (number of keys)
    pub fn dbsize(&self) -> Option<u64> {
        self.readings.dbsize()
    }

    /// How many keys the tree lists: the loaded ones, less what a filter of
    /// the tree's own hides. The first number of the status bar's
    /// "listed / in the database" — with a keyword it always was the keys
    /// that matched, and with a tag or a TTL filter it stayed at everything
    /// loaded, 25/25 beside a tree of one key (#189).
    pub fn listed_count(&self) -> usize {
        self.scan.listed_count()
    }

    /// The tree's report after a build: `listed` keys of the ones loaded
    /// when it started. `None` when it lists them all, so that the count
    /// follows a scan page by page instead of a build behind it.
    pub fn set_listed_keys(&mut self, listed: Option<usize>, cx: &mut Context<Self>) {
        if self.scan.set_listed_keys(listed) {
            cx.emit(ServerEvent::KeysListed);
        }
    }

    /// Get the last measured latency to the server
    pub fn redis_info(&self) -> Option<&RedisInfo> {
        self.readings.redis_info()
    }

    /// The link problem to show in place of the workspace's content, if the
    /// link is why there is none — see [`LinkProblem`].
    pub fn link_problem(&self) -> Option<LinkProblem> {
        if self.server_id.is_empty() {
            return None;
        }
        self.link.problem()
    }

    /// Current live-connection health (online / reconnecting / offline),
    /// updated each heartbeat tick by `note_ping_result`.
    pub fn connection_health(&self) -> ConnectionHealth {
        self.link.connection_health
    }

    /// Why the last heartbeat failed, for the offline tooltip. `Unknown` when
    /// healthy or when the driver didn't give us enough to classify.
    pub fn last_connection_error(&self) -> ConnectionErrorKind {
        self.link.last_connection_error
    }

    /// Get the slow logs
    pub fn slow_logs(&self) -> &Vec<SlowLogEntry> {
        self.readings.slow_logs()
    }
    /// Which version of [`Self::slow_logs`] this is — it changes exactly
    /// when the log does.
    pub fn slow_logs_generation(&self) -> u64 {
        self.readings.slow_logs_generation()
    }
    /// Drop the cached slow-log entries and notify listeners — called
    /// after a `SLOWLOG RESET` so the panel empties immediately instead
    /// of waiting for the next heartbeat refresh.
    pub fn clear_slow_logs(&mut self, cx: &mut Context<Self>) {
        self.readings.clear_slow_logs();
        cx.emit(ServerEvent::ServerRedisInfoUpdated);
    }
    /// Store freshly fetched slow-log entries from a manual panel refresh and
    /// notify listeners immediately.
    pub fn apply_slow_logs(&mut self, entries: Vec<SlowLogEntry>, cx: &mut Context<Self>) {
        let since = self.readings.slow_logs_checked_at();
        self.readings.note_slow_logs(entries, since);
        cx.emit(ServerEvent::ServerRedisInfoUpdated);
        cx.notify();
    }

    /// `(processed, total)` slots of the in-flight reshard, `None` when idle.
    pub fn reshard_progress(&self) -> Option<(u32, u32)> {
        self.reshard_progress
    }

    /// The Server Info panel's frozen `INFO` capture, if one was taken
    /// this session.
    pub fn info_snapshot(&self) -> Option<&InfoSnapshot> {
        self.info_snapshot.as_ref()
    }
    /// Store or discard the Server Info panel's `INFO` capture. No event
    /// is emitted — the panel is the only consumer and repaints itself.
    pub fn set_info_snapshot(&mut self, snapshot: Option<InfoSnapshot>) {
        self.info_snapshot = snapshot;
    }
    /// Update the in-flight reshard progress and broadcast it so the
    /// Topology panel can re-render its progress bar.
    pub fn set_reshard_progress(&mut self, progress: Option<(u32, u32)>, cx: &mut Context<Self>) {
        self.reshard_progress = progress;
        cx.emit(ServerEvent::ClusterReshardProgress);
    }
    /// Get the last slow log count
    pub fn last_slow_log_count(&self) -> usize {
        self.readings.last_slow_log_count()
    }
    /// Returns `(new_count, total_count)` from the latest slow-log sample,
    /// excluding Zedis's own connections unless `include_own` is true.
    pub fn slow_log_counts(&self, include_own: bool) -> (usize, usize) {
        self.readings.slow_log_counts(include_own)
    }

    /// Get cluster node counts (master, replica)
    pub fn nodes(&self) -> (usize, usize) {
        self.facts.nodes()
    }
    /// Get the description of the nodes
    pub fn nodes_description(&self) -> Arc<RedisClientDescription> {
        self.facts.nodes_description()
    }

    /// Get the Redis server version string
    pub fn version(&self) -> &str {
        self.facts.version()
    }

    /// The one version gate: both flavors decided by a [`Floor`] from
    /// `floors.rs` — Valkey's version numbers run ahead of Redis's, so a
    /// bare floor written for Redis is wrong on Valkey.
    pub fn supports(&self, floor: Floor) -> bool {
        self.facts.supports(floor)
    }

    /// Per-field hash TTL (`HEXPIRE / HTTL / HPERSIST`) — Redis 7.4,
    /// Valkey 9.0; see [`floors::HASH_FIELD_TTL`].
    pub fn supports_hash_field_ttl(&self) -> bool {
        self.supports(floors::HASH_FIELD_TTL)
    }

    /// `XACKDEL` / `XDELEX` and the `XTRIM`/`XADD` reference-policy words
    /// — Redis 8.2, never Valkey; see [`floors::STREAM_REF_POLICIES`].
    pub fn supports_stream_ref_policies(&self) -> bool {
        self.supports(floors::STREAM_REF_POLICIES)
    }

    /// `XNACK` — release a pending entry without acking (Redis 8.8, never
    /// Valkey); see [`floors::STREAM_NACK`].
    pub fn supports_stream_nack(&self) -> bool {
        self.supports(floors::STREAM_NACK)
    }

    /// `XGROUP CREATECONSUMER` (Redis 6.2); see
    /// [`floors::STREAM_CREATE_CONSUMER`].
    pub fn supports_stream_create_consumer(&self) -> bool {
        self.supports(floors::STREAM_CREATE_CONSUMER)
    }

    /// The ACL family (`ACL USERS / GETUSER / SETUSER / WHOAMI`) — drives
    /// Tools-menu visibility so older servers don't see a dead entry; see
    /// [`floors::ACL`].
    pub fn supports_acl(&self) -> bool {
        self.supports(floors::ACL)
    }

    /// Functions (`FUNCTION LIST / LOAD / DELETE / FCALL`) — see
    /// [`floors::FUNCTIONS`].
    pub fn supports_functions(&self) -> bool {
        self.supports(floors::FUNCTIONS)
    }

    /// Sharded Pub/Sub (`SSUBSCRIBE` / `SPUBLISH`) — gates the Sharded
    /// toggle in the Pub/Sub panel; see [`floors::SHARDED_PUBSUB`].
    pub fn supports_sharded_pubsub(&self) -> bool {
        self.supports(floors::SHARDED_PUBSUB)
    }

    /// `EXPIRE … NX | XX | GT | LT` — gates the condition radios in the
    /// batch-TTL dialog; see [`floors::EXPIRE_CONDITIONS`].
    pub fn supports_expire_conditions(&self) -> bool {
        self.supports(floors::EXPIRE_CONDITIONS)
    }

    /// `SET … IFDEQ` digest compare-and-set for large strings — Redis 8.4+,
    /// never Valkey; see [`floors::SET_IFDEQ`].
    pub fn supports_set_ifdeq(&self) -> bool {
        self.supports(floors::SET_IFDEQ)
    }

    /// `DELEX key IFDEQ <digest>` conditional delete of an open string key —
    /// Redis 8.4+, never Valkey; see [`floors::DELEX`].
    pub fn supports_delex(&self) -> bool {
        self.supports(floors::DELEX)
    }

    /// Whether `view` is available in this build and supported by the
    /// connected server's probed command set, module flags, topology, and version floor.
    pub fn supports_view(&self, view: ServerView) -> bool {
        view.in_this_build()
            && self.panel_block(view).is_none()
            && match view {
                ServerView::Search => self.supports_search(),
                ServerView::Acl => self.supports_acl(),
                ServerView::Functions => self.supports_functions(),
                ServerView::Topology => self.supports_topology(),
                ServerView::Hotkeys => self.supports(floors::HOTKEYS),
                ServerView::TimeSeriesExplorer => self.supports_timeseries(),
                _ => true,
            }
    }

    /// Queue a key prefix for the Keyspace Notifications view to pick up
    /// when it opens.
    pub fn set_pending_keyspace_prefix(&mut self, prefix: SharedString) {
        self.pending_keyspace_prefix = Some(prefix);
    }

    /// Take the queued keyspace notification prefix, if any.
    pub fn take_pending_keyspace_prefix(&mut self) -> Option<SharedString> {
        self.pending_keyspace_prefix.take()
    }

    /// Whether the Topology panel has something to show: Cluster and
    /// Sentinel get their node views, Standalone its primary / replica pair
    /// (ADR 6) — only a server whose type is not known yet is left out.
    /// Compares the `ServerType` Debug repr surfaced on the description (the
    /// enum itself is crate-private to the connection layer).
    pub fn supports_topology(&self) -> bool {
        matches!(
            self.nodes_description().server_type.as_str(),
            "Cluster" | "Sentinel" | "Standalone"
        )
    }

    /// Whether the server is a Cluster (multi-node topology, as opposed to
    /// Standalone or Sentinel).
    pub fn is_cluster(&self) -> bool {
        self.nodes_description().server_type == "Cluster"
    }

    /// Get the currently selected server id
    pub fn server_id(&self) -> &str {
        &self.server_id
    }
    /// Where this state's operations run: the selected database of the
    /// selected server, as the connection layer takes it (ADR 10).
    /// [`Self::at`] carrying the confirmation a dialog just collected, for
    /// an operation that only runs behind one (`ServerDb::confirmed`).
    pub fn at_confirmed(&self) -> ServerDb {
        let name = get_server(&self.server_id).map(|s| s.name).unwrap_or_default();
        self.at().confirmed(name)
    }

    pub fn at(&self) -> ServerDb {
        ServerDb::new(self.server_id.as_str(), self.db)
    }
    /// Get the currently selected database
    pub fn db(&self) -> usize {
        self.db
    }

    /// Key-tree / prefix separator for the active connection.
    /// Never empty — defaults to `":"`.
    pub fn key_separator(&self) -> &str {
        self.prefs.key_separator()
    }

    /// SCAN page size for the active connection (never below the floor).
    pub fn key_scan_count(&self) -> usize {
        self.prefs.key_scan_count()
    }

    /// Max key-tree nesting depth for the active connection.
    pub fn max_key_tree_depth(&self) -> usize {
        self.prefs.max_key_tree_depth()
    }

    /// Auto-expand threshold for the active connection.
    pub fn auto_expand_threshold(&self) -> usize {
        self.prefs.auto_expand_threshold()
    }

    /// Whether TTL chips are shown in the key tree for this connection.
    pub fn show_key_tree_ttl(&self) -> bool {
        self.prefs.show_key_tree_ttl()
    }

    /// Get the total number of databases
    pub fn databases(&self) -> usize {
        self.facts.databases()
    }

    /// Whether the database count came from config or `CONFIG GET`.
    pub fn databases_known(&self) -> bool {
        self.facts.databases_known()
    }

    /// Get whether to soft wrap the editor
    pub fn soft_wrap(&self) -> bool {
        self.prefs.soft_wrap()
    }

    /// Get the currently selected key name
    pub fn key(&self) -> Option<SharedString> {
        self.open.key.clone()
    }
    /// Cheap `O(1)` persistent snapshot of the per-key TTL map for background
    /// key-tree builds.
    pub fn key_ttls(&self) -> &LoadedKeyTtls {
        self.scan.key_ttls()
    }
    /// The loaded keys. A clone is a pointer copy (see [`LoadedKeys`]),
    /// which is how a background build should take them.
    pub fn keys(&self) -> &LoadedKeys {
        self.scan.keys()
    }

    /// Get the value data for the currently selected key
    pub fn value(&self) -> Option<&RedisValue> {
        self.open.value.as_ref()
    }

    /// Put `value` on screen as if it had been loaded: a view test has no
    /// server to load one from.
    #[cfg(test)]
    pub(crate) fn show_value_for_test(&mut self, value: RedisValue) {
        self.open.value = Some(value);
    }

    /// Seed loaded keys into the scan snapshot so key-tree UI tests can exercise
    /// real tree rebuilds without a live Redis server.
    #[cfg(test)]
    pub(crate) fn seed_keys_for_test(&mut self, keys: &[(&str, &str)], cx: &mut Context<Self>) {
        let rows = keys.iter().map(|(k, ty)| ((*k).into(), (*ty).into(), -1)).collect();
        self.extend_keys(rows);
        cx.emit(ServerEvent::KeyTreeUpdated);
    }

    #[cfg(test)]
    pub(crate) fn set_scan_progress_for_test(
        &mut self,
        dbsize: Option<u64>,
        scan_completed: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(size) = dbsize {
            self.readings.set_dbsize(size);
        }
        self.scan.set_scan_completed_for_test(scan_completed);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn set_scanned_estimate_for_test(&mut self, scanned: u64, cx: &mut Context<Self>) {
        self.scan.set_scanned_estimate_for_test(scanned);
        cx.notify();
    }

    /// Get the in-memory value history for `key` (newest first), if any.
    /// Returns `None` rather than an empty slice so callers can easily
    /// distinguish "never written" from "written and rolled back to 0".
    pub fn value_history_for(&self, key: &SharedString) -> Option<&VecDeque<ValueHistoryEntry>> {
        self.open.histories.value_history_for(key)
    }

    /// Append the bytes about to be overwritten to the history ring buffer.
    /// Called from the SET paths in value.rs right before mutating state.
    /// Empty `bytes` are still recorded — "was empty" is itself meaningful
    /// history to roll back to. A version over
    /// `VALUE_HISTORY_MAX_VERSION_BYTES` is not kept.
    pub(super) fn push_value_history(&mut self, key: SharedString, bytes: Bytes) {
        self.open.histories.push_value(key, bytes, unix_ts());
    }

    /// The session change log for `key` (oldest first), if anything was
    /// recorded.
    pub fn change_log_for(&self, key: &SharedString) -> Option<&VecDeque<ChangeEntry>> {
        self.open.histories.change_log_for(key)
    }

    /// Append `entries` to `key`'s change log. Called from each collection
    /// write's success callback — never before the server confirmed it, so
    /// a refused write never shows up as a change.
    pub(super) fn record_changes(&mut self, key: SharedString, entries: Vec<ChangeEntry>) {
        self.open.histories.record_changes(key, entries, unix_ts());
    }

    /// Drop the history of every key not used for a week
    /// (`HISTORY_IDLE_EXPIRY_SECS`). Driven by the root's periodic cleanup
    /// loop, so an idle Zedis gives the memory back without any write
    /// having to happen first.
    pub fn sweep_expired_histories(&mut self, cx: &mut Context<Self>) {
        // The toolbar gates its diff and change-log entries on these
        // histories, so a sweep that dropped one has to re-render it.
        if self.open.histories.sweep_expired(unix_ts()) {
            cx.notify();
        }
    }

    pub fn set_search_history(&mut self, history: Vec<SharedString>) {
        self.scan.set_search_history(history);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::WRITE_UNLOCK_SECS;
    use crate::test_support::{init_ui, record_events, take_events};
    use gpui::TestAppContext;
    use scan::{FolderScanAction, FolderScanEnv};

    fn batch(keys: &[(&str, &str)]) -> Vec<(SharedString, SharedString, i64)> {
        keys.iter()
            .map(|(k, t)| (SharedString::from(k.to_string()), SharedString::from(t.to_string()), -1))
            .collect()
    }

    fn key_names(state: &ZedisServerState) -> Vec<String> {
        let mut names: Vec<String> = state.keys().keys().map(|k| k.to_string()).collect();
        names.sort();
        names
    }

    /// What the key tree relies on: the loaded keys come out in key order,
    /// and a snapshot a build took is untouched by the pages that land
    /// while it runs.
    #[gpui::test]
    fn a_snapshot_of_the_loaded_keys_is_sorted_and_stays_as_taken(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, _cx| {
            let names = |keys: &LoadedKeys| keys.keys().map(|k| k.to_string()).collect::<Vec<_>>();
            state.extend_keys(batch(&[("b", "string"), ("a", "hash")]));
            let snapshot = state.keys().clone();
            state.extend_keys(batch(&[("c", "set"), ("a0", "list"), ("b", "string")]));
            assert_eq!(names(&snapshot), ["a", "b"]);
            assert_eq!(names(state.keys()), ["a", "a0", "b", "c"]);
            assert_eq!(state.keys().get("a0"), Some(&KeyType::List));
        });
    }

    /// A later page may know a key only as `Unknown` (a type lookup that
    /// failed) or name another type for it: the known type stays. An
    /// `Unknown` is replaced as soon as a page knows better.
    #[gpui::test]
    fn a_known_type_is_kept_and_an_unknown_one_is_filled_in(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, _cx| {
            state.extend_keys(batch(&[("known", "hash"), ("unknown", "")]));
            let id = state.key_tree_id().to_string();
            state.extend_keys(batch(&[("known", ""), ("unknown", "set")]));
            state.extend_keys(batch(&[("known", "string")]));
            assert_eq!(state.keys().get("known"), Some(&KeyType::Hash));
            assert_eq!(state.keys().get("unknown"), Some(&KeyType::Set));
            assert_eq!(state.keys().len(), 2);
            assert_eq!(state.key_tree_id(), id, "no key was added, so the tree is the same");
        });
    }

    /// ⌘R must not blank the tree: the rows stay up for the whole round trip
    /// and the first batch of the re-scan is what replaces them — including
    /// dropping a key that has since been deleted on the server.
    #[gpui::test]
    fn a_refresh_keeps_the_rows_until_the_first_batch_replaces_them(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, _cx| {
            state.extend_keys(batch(&[("a", "string"), ("b", "hash")]));
        });

        state.update(cx, |state, cx| {
            state.begin_refresh_scan(cx);
            assert_eq!(key_names(state), ["a", "b"], "rows stay up while the scan runs");
            assert!(state.scan.supersede_pending_for_test());

            // "b" was deleted on the server since the last scan.
            state.extend_keys(batch(&[("a", "string"), ("c", "list")]));
            assert_eq!(key_names(state), ["a", "c"]);
            assert!(
                !state.scan.supersede_pending_for_test(),
                "spent once; the scan's later pages append"
            );

            state.extend_keys(batch(&[("d", "set")]));
            assert_eq!(key_names(state), ["a", "c", "d"]);
        });
    }

    /// An empty first batch still takes the old rows out — a refresh of a
    /// database someone just flushed has to end up empty, not unchanged.
    #[gpui::test]
    fn a_refresh_that_finds_nothing_empties_the_tree(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            state.extend_keys(batch(&[("a", "string")]));
            let before = state.key_tree_id().to_string();
            state.begin_refresh_scan(cx);
            state.extend_keys(Vec::new());
            assert!(key_names(state).is_empty());
            assert_ne!(state.key_tree_id(), before, "the tree has to rebuild for that");
        });
    }

    /// When a filter narrows a multi-page refresh and an intermediate page
    /// matches zero keys while cursors remain, the old rows stay on screen
    /// until a matching batch arrives (or the scan finishes empty).
    #[gpui::test]
    fn a_refresh_waits_past_an_empty_intermediate_page_before_replacing_rows(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            state.extend_keys(batch(&[("a", "string"), ("b", "hash")]));
            let before = state.key_tree_id().to_string();
            state.begin_refresh_scan(cx);
            assert_eq!(state.scan.scanned_len_for_test(), 0);

            // Page 1 matched 0 keys, but the cursor is not back at 0 yet.
            state.scan.set_cursors_for_test(Some(vec![42]));
            state.extend_keys(Vec::new());
            assert_eq!(key_names(state), ["a", "b"], "rows stay up while paging continues");
            assert!(state.scan.supersede_pending_for_test());
            assert_eq!(state.scan.scanned_len_for_test(), 0);
            assert_eq!(state.key_tree_id(), before);

            // Page 2 brings the first matches and supersedes the old rows.
            state.scan.set_cursors_for_test(None);
            state.extend_keys(batch(&[("c", "list")]));
            assert_eq!(key_names(state), ["c"]);
            assert!(!state.scan.supersede_pending_for_test());
            assert_eq!(state.scan.scanned_len_for_test(), 1);
            assert_ne!(state.key_tree_id(), before);
        });
    }

    /// Lazy-loaded folder prefixes saved by a refresh are re-scanned only
    /// when the folder and all of its ancestors remain expanded on screen.
    #[gpui::test]
    fn a_refresh_reloads_only_lazy_prefixes_whose_folder_chain_stays_open(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            state.scan.seed_loaded_folders_for_test(vec![
                SharedString::from("open:sub"),
                SharedString::from("closed"),
                SharedString::from("collapsed_parent:child"),
            ]);
            state.begin_refresh_scan(cx);
            assert_eq!(state.scan.loaded_folder_count_for_test(), 0);
            assert_eq!(state.scan.refresh_folder_count_for_test(), 3);

            let expanded: AHashSet<SharedString> = [
                SharedString::from("open"),
                SharedString::from("open:sub"),
                SharedString::from("collapsed_parent:child"),
            ]
            .into_iter()
            .collect();
            let separator = state.key_separator().to_string();
            let max_depth = state.max_key_tree_depth();
            let env = FolderScanEnv {
                separator: &separator,
                key_scan_count: state.key_scan_count(),
                slowlog_threshold_us: None,
            };
            let to_reload = state
                .scan
                .take_expanded_refresh_folders(&expanded, &separator, max_depth);
            assert_eq!(to_reload, vec![SharedString::from("open:sub")]);
            for folder in to_reload {
                let action = state.scan.begin_folder_scan(folder, env);
                assert!(matches!(action, FolderScanAction::StartScan(_)));
            }
            let snap = state.folder_scan_snapshot();
            assert!(snap.is_folder_scanning("open:sub"));
            assert!(!snap.is_folder_scanning("closed"));
            assert!(!snap.is_folder_scanning("collapsed_parent:child"));
        });
    }

    /// A new query is not a refresh: its rows answer the old question and go
    /// at once, with nothing left owing to a later batch.
    #[gpui::test]
    fn a_new_query_clears_the_rows_up_front(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            state.extend_keys(batch(&[("a", "string")]));
            state.reset_scan(cx);
            assert!(key_names(state).is_empty());
            assert!(!state.scan.supersede_pending_for_test());
        });
    }

    /// Every query mode that scans has to leave `keyword` saying what the
    /// tree is showing. A prefix search used to leave it empty, and the three
    /// readers of it — the search box mirror, auto-refresh and "load more" —
    /// each took that to mean "no filter".
    #[gpui::test]
    fn a_prefix_query_records_what_the_tree_is_showing(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            for mode in [QueryMode::Prefix, QueryMode::All] {
                state.set_query_mode(mode, cx);
                state.scan.start_root_scan("user:".into(), false);
                assert_eq!(state.keyword(), "user:", "{mode:?}");
                assert!(state.scanning(), "{mode:?} shows the toolbar it is working");
                let req = state.scan.plan_root_page(100, 1, None, 0);
                let expected = match mode {
                    QueryMode::Prefix => "user:*",
                    QueryMode::All => "*user:*",
                    QueryMode::Exact => unreachable!(),
                };
                assert_eq!(req.pattern, expected);
            }
        });
    }
    /// Load more runs one round at a time. A press while a round is in flight
    /// adds nothing — it used to start a second paging chain over the same
    /// cursors — and a press the offline guard refuses leaves `scanning`
    /// The link panel replaces the empty state while the link is why there
    /// is nothing to show — a failed load, a dead heartbeat, a manual
    /// disconnect — and stays up through the retries of a failed connect.
    #[test]
    fn a_down_link_is_a_problem_to_show_and_a_working_one_is_not() {
        use ConnectionHealth as H;
        use RedisServerStatus as S;
        let refused = (ConnectionErrorKind::Network, SharedString::from("Connection refused"));
        let failed = |retrying| {
            Some(LinkProblem::Failed {
                kind: ConnectionErrorKind::Network,
                detail: "Connection refused".into(),
                retrying,
            })
        };
        // Connected, or still on the first connect: nothing to say.
        assert_eq!(link_problem_for(&S::Idle, H::Connected, false, None), None);
        assert_eq!(link_problem_for(&S::Loading, H::Unknown, false, None), None);
        // The connect failed; the heartbeat then keeps failing.
        assert_eq!(
            link_problem_for(&S::Failed, H::Unknown, false, Some(&refused)),
            failed(false)
        );
        assert_eq!(
            link_problem_for(&S::Failed, H::Offline, false, Some(&refused)),
            failed(false)
        );
        // A retry in flight keeps the panel, marked as trying.
        assert_eq!(
            link_problem_for(&S::Loading, H::Unknown, false, Some(&refused)),
            failed(true)
        );
        // A link that dropped after a good load, with no error kept.
        assert_eq!(
            link_problem_for(&S::Idle, H::Reconnecting, false, None),
            Some(LinkProblem::Failed {
                kind: ConnectionErrorKind::Unknown,
                detail: SharedString::default(),
                retrying: false,
            })
        );
        // The user's own disconnect is not a failure.
        assert_eq!(
            link_problem_for(&S::Idle, H::Offline, true, Some(&refused)),
            Some(LinkProblem::Disconnected)
        );
    }

    /// Read-only refuses a typed write, a write-locked entry asks first, and
    /// only a connection that may write lets it through.
    #[test]
    fn a_typed_write_meets_the_connection_s_access_mode() {
        assert_eq!(write_gate_for(AccessMode::ReadWrite, false), WriteGate::Open);
        // Inside an unlock window a locked entry is ReadWrite.
        assert_eq!(write_gate_for(AccessMode::ReadWrite, true), WriteGate::Open);
        assert_eq!(write_gate_for(AccessMode::SafeMode, true), WriteGate::Locked);
        assert_eq!(write_gate_for(AccessMode::SafeMode, false), WriteGate::ReadOnly);
        // No window to open for a user or an account that may not write.
        assert_eq!(write_gate_for(AccessMode::StrictReadOnly, true), WriteGate::ReadOnly);
        assert_eq!(write_gate_for(AccessMode::StrictReadOnly, false), WriteGate::ReadOnly);
    }

    #[gpui::test]
    fn write_locked_is_distinct_from_strict_and_manual_readonly(cx: &mut TestAppContext) {
        use crate::connection::{RedisServer, ScriptedRespCarrier, register_test_server};

        init_ui(cx);
        let locked_server = RedisServer {
            name: "prod-lock-check".into(),
            host: "127.0.0.1".into(),
            port: 6379,
            write_lock: Some(true),
            ..Default::default()
        };
        let carrier = ScriptedRespCarrier::standalone("7.2.4");
        let guard = register_test_server(locked_server, carrier);
        let locked_id = guard.server_id().to_string();

        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select(locked_id.into(), 0, cx));

        // 1) Locked entry in SafeMode: write-locked, NOT strict read-only.
        server_state.update(cx, |state, _| state.set_access_mode_for_test(AccessMode::SafeMode));
        server_state.read_with(cx, |state, _| {
            assert!(state.is_write_locked());
            assert!(!state.is_strict_readonly());
            assert!(state.readonly());
            assert_eq!(state.write_gate(), WriteGate::Locked);
            assert_eq!(state.readonly_reason_key(), "disable_when_write_locked");
        });

        // 2) After unlocking writes: neither write-locked nor strict read-only.
        server_state.update(cx, |state, cx| state.unlock_writes(cx));
        server_state.read_with(cx, |state, _| {
            assert!(!state.is_write_locked());
            assert!(!state.is_strict_readonly());
            assert!(!state.readonly());
            assert_eq!(state.write_gate(), WriteGate::Open);
        });

        // 3) StrictReadOnly on the same write_locked entry: strict read-only wins, not unlockable.
        server_state.update(cx, |state, _| {
            state.set_access_mode_for_test(AccessMode::StrictReadOnly)
        });
        server_state.read_with(cx, |state, _| {
            assert!(!state.is_write_locked());
            assert!(state.is_strict_readonly());
            assert!(state.readonly());
            assert_eq!(state.write_gate(), WriteGate::ReadOnly);
            assert_eq!(state.readonly_reason_key(), "strict_readonly_locked");
        });

        // 4) Non-write_locked server toggled manually: manual readonly only.
        let manual_state = cx.new(|_| ZedisServerState::default());
        manual_state.update(cx, |state, cx| {
            state.select("scratch-manual-ro".into(), 0, cx);
            state.toggle_readonly(cx);
        });
        manual_state.read_with(cx, |state, _| {
            assert!(!state.is_write_locked());
            assert!(!state.is_strict_readonly());
            assert!(state.readonly());
            assert_eq!(state.write_gate(), WriteGate::ReadOnly);
            assert_eq!(state.readonly_reason_key(), "disable_in_readonly");
        });
    }

    /// A load the link failed is owed one retry per failure, only while it is
    /// still the failed load on screen, and not for ever.
    #[gpui::test]
    fn a_load_the_link_failed_is_retried_a_bounded_number_of_times(cx: &mut TestAppContext) {
        use ConnectionErrorKind as K;
        for kind in [
            K::Network,
            K::Timeout,
            K::Loading,
            K::Busy,
            K::ClusterDown,
            K::MasterDown,
            K::Tunnel,
        ] {
            assert!(heals_with_the_link(kind), "{kind:?} passes by itself");
        }
        // Nothing the server coming back would change.
        for kind in [K::Auth, K::Permission, K::Tls, K::ReadOnly, K::Unknown] {
            assert!(!heals_with_the_link(kind), "{kind:?} needs the user");
        }

        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, _| {
            assert!(!state.link.take_load_retry(), "nothing is owed");
            // Owed, but a load has succeeded since: not the failed one any more.
            state.link.load_retry_pending = true;
            state.link.server_status = RedisServerStatus::Idle;
            assert!(!state.link.take_load_retry());

            state.link.server_status = RedisServerStatus::Failed;
            assert!(state.link.take_load_retry());
            assert_eq!(state.link.load_retries, 1);
            assert!(state.link.load_retry_running, "the select that follows is a retry");
            assert!(!state.link.take_load_retry(), "one retry per failure");
        });
    }

    /// down, since no round would come back to lower it and the tree's search
    /// waits on it.
    #[gpui::test]
    fn load_more_starts_one_round_and_none_while_offline(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            state.link.manually_offline = true;
            state.link.last_offline_notice = unix_ts();
            state.scan_next(cx);
            assert!(!state.scanning(), "an offline press starts nothing");
            assert_eq!(state.scan.scan_times_for_test(), 0);

            state.link.manually_offline = false;
            state.scan.set_scanning_for_test(true);
            state.scan_next(cx);
            assert_eq!(
                state.scan.scan_times_for_test(),
                0,
                "a press during a round adds no batch"
            );
        });
    }

    /// A regex keyword is scanned, whichever query mode the box was left in
    /// (#167). The mode used to decide first: Prefix sent the pattern as a
    /// glob (`MATCH ^zedis:fn:session*`) and Exact looked it up as a key
    /// name, and both answered "No keys found" for keys that were there.
    #[gpui::test]
    fn a_regex_keyword_is_scanned_in_every_query_mode(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            let pattern = SharedString::from("^zedis:fn:session");

            state.set_regex_keyword(true, cx);
            for mode in [QueryMode::All, QueryMode::Prefix, QueryMode::Exact] {
                state.set_query_mode(mode, cx);
                assert_eq!(state.keyword_query_mode(), QueryMode::All);
                state.scan.start_root_scan(pattern.clone(), false);
                assert_eq!(state.keyword(), pattern, "{mode:?}: what the tree is showing");
                assert!(
                    !state.folder_scan_snapshot().has_scanning(),
                    "{mode:?}: not sent as a folder scan"
                );
                assert_eq!(state.query_spec().scan_pattern(), "*");
                assert!(state.open.key.is_none(), "{mode:?}: not looked up as a key name");
            }

            // Whole-tree Prefix now runs on the root SCAN track (`MATCH {escaped}*`).
            state.set_regex_keyword(false, cx);
            state.set_query_mode(QueryMode::Prefix, cx);
            state.scan.start_root_scan(pattern.clone(), false);
            assert!(
                !state.folder_scan_snapshot().has_scanning(),
                "whole-tree Prefix uses root SCAN cursors instead of folder scanning"
            );
            assert!(state.scanning());
            assert_eq!(state.query_spec().scan_pattern(), "^zedis:fn:session*");
        });
    }

    #[gpui::test]
    fn offline_guards_leave_scan_state_untouched(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            state.extend_keys(batch(&[("user:1", "string")]));
            state.scan.set_scan_completed_for_test(false);
            state.link.manually_offline = true;
            state.link.last_offline_notice = unix_ts();

            state.handle_filter("other:".into(), false, cx);
            state.set_type_filter(Some(KeyType::Hash), cx);
            state.scan("cart:".into(), cx);
            state.scan_folder("user".into(), cx);
            state.load_more_folder("user".into(), cx);
            state.refresh_folder("user".into(), cx);

            assert!(!state.scanning());
            assert!(!state.folder_scan_snapshot().has_scanning());
            assert_eq!(state.keyword(), "");
            assert_eq!(state.type_filter(), None);
            assert_eq!(key_names(state), ["user:1"]);
        });
    }

    /// The regex toggle belongs to the server it was switched on for: the
    /// key tree starts over with it off on a server switch, and a state that
    /// kept it on scanned the next keyword as a regex under a box that said
    /// substring.
    #[gpui::test]
    fn a_server_switch_turns_the_regex_keyword_off(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            state.set_regex_keyword(true, cx);
            state.reset(cx);
            assert!(!state.regex_keyword());
        });
    }

    /// A task's result belongs to the server and database it was started
    /// against. Once the user has moved on its callback must not run — it
    /// would write the previous target's data into the new one's state —
    /// and its failure is not theirs to be told about either. A success for
    /// the current target proves the link, so the heartbeat stops backing
    /// off.
    #[gpui::test]
    fn a_task_result_is_applied_only_to_the_target_it_was_started_against(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            state.server_id = "one".into();
            let run = state
                .begin_task(ServerTask::DeleteKey, "key".into(), cx)
                .expect("a connected state starts its tasks");

            state.link.heartbeat_retry_at = Some(Instant::now());
            assert!(state.settle_task(&run, None, cx));
            assert!(state.link.heartbeat_retry_at.is_none(), "a reply means the link is up");

            let failure = Error::Invalid {
                message: "gone".to_string(),
            };
            state.db = 1;
            assert!(!state.settle_task(&run, None, cx), "another database");
            state.db = 0;
            state.server_id = "two".into();
            assert!(!state.settle_task(&run, Some(&failure), cx), "another server");
            assert!(
                state.error_messages.read().is_empty(),
                "nor is its failure reported here"
            );
        });
    }

    /// A manually disconnected state starts nothing, and a load that had
    /// already shown its skeleton is marked failed rather than left spinning
    /// with no task to end it.
    #[gpui::test]
    fn no_task_starts_while_the_server_is_offline(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            state.link.manually_offline = true;
            state.link.last_offline_notice = unix_ts();
            state.link.server_status = RedisServerStatus::Loading;
            state.scan.set_scanning_for_test(true);
            assert!(
                state
                    .begin_task(ServerTask::SelectServer, SharedString::default(), cx)
                    .is_none()
            );
            assert_eq!(state.link.server_status, RedisServerStatus::Failed);
            assert!(!state.scanning());
        });
    }

    /// A new query empties the tree and says so — the rows went, then the
    /// tree changed; a refresh keeps its rows and says nothing until its
    /// first batch lands.
    #[gpui::test]
    fn a_new_query_announces_the_emptied_tree_and_a_refresh_does_not(cx: &mut TestAppContext) {
        init_ui(cx);
        let state = cx.new(|_| ZedisServerState::default());
        let log = record_events(cx, &state);
        state.update(cx, |state, cx| {
            state.extend_keys(batch(&[("a", "string")]));
            state.reset_scan(cx);
            assert!(state.keys().is_empty());
        });
        assert_eq!(take_events(&log), ["KeyScanReset", "KeyTreeUpdated"]);
        state.update(cx, |state, cx| {
            state.extend_keys(batch(&[("a", "string")]));
            let id = state.key_tree_id().to_string();
            state.begin_refresh_scan(cx);
            assert_eq!(state.key_tree_id(), id, "the rows stay");
            assert_eq!(state.keys().len(), 1);
        });
        assert!(take_events(&log).is_empty());
    }

    /// The write window (ADR 14), opened from SafeMode for its time and
    /// closed early — after which its timer says nothing — or by that timer,
    /// with a word to the user; toggled by hand; neither where writes are
    /// refused outright. Each change is announced as it happens.
    #[gpui::test]
    fn the_write_window_opens_closes_and_runs_out_in_order(cx: &mut TestAppContext) {
        init_ui(cx);
        let state = cx.new(|_| ZedisServerState::default());
        let log = record_events(cx, &state);
        let window = Duration::from_secs(WRITE_UNLOCK_SECS);

        state.update(cx, |state, cx| {
            state.toggle_readonly(cx);
            assert!(state.readonly() && !state.strict_readonly());
            assert_eq!(
                state.write_gate(),
                WriteGate::ReadOnly,
                "a SafeMode the entry did not lock"
            );
            state.unlock_writes(cx);
            assert!(!state.readonly());
            let left = state.unlock_remaining().expect("the window is open");
            assert!(left <= window && left + Duration::from_secs(1) > window);
        });
        cx.run_until_parked();
        assert_eq!(
            take_events(&log),
            ["ServerInfoUpdated", "TaskStarted(UnlockWrites)", "ServerInfoUpdated"]
        );

        state.update(cx, |state, cx| state.lock_writes(cx));
        cx.run_until_parked();
        assert_eq!(take_events(&log), ["ServerInfoUpdated", "TaskStarted(LockWrites)"]);
        state.read_with(cx, |state, _| {
            assert!(state.readonly());
            assert!(state.unlock_remaining().is_none());
        });
        cx.executor().advance_clock(window);
        cx.run_until_parked();
        state.update(cx, |state, cx| state.lock_writes(cx));
        cx.run_until_parked();
        assert!(
            take_events(&log).is_empty(),
            "a window closed by hand is not closed again by its timer, nor twice"
        );

        state.update(cx, |state, cx| state.unlock_writes(cx));
        cx.run_until_parked();
        take_events(&log);
        cx.executor().advance_clock(window);
        cx.run_until_parked();
        let relocked = cx.update(|cx| i18n_status_bar(cx, "relocked_message").replace("%{server}", ""));
        assert_eq!(
            take_events(&log),
            ["ServerInfoUpdated".to_string(), format!("notice Info: {relocked}")]
        );
        state.read_with(cx, |state, _| {
            assert!(state.readonly() && state.unlock_remaining().is_none())
        });

        state.update(cx, |state, cx| {
            state.toggle_readonly(cx);
            assert!(!state.readonly());
            state.lock.set_access_mode(AccessMode::StrictReadOnly);
            state.unlock_writes(cx);
            assert!(state.unlock_remaining().is_none());
            state.toggle_readonly(cx);
            assert!(state.strict_readonly());
            assert_eq!(state.write_gate(), WriteGate::ReadOnly);
        });
        cx.run_until_parked();
        let events = take_events(&log);
        assert_eq!(events.len(), 3, "{events:?}");
        assert_eq!(events[0], "ServerInfoUpdated");
        let strict_msg = cx.update(|cx| i18n_common(cx, "strict_readonly_locked"));
        assert_eq!(events[1], format!("notice Error: {strict_msg}"), "{events:?}");
        assert!(events[2].starts_with("ErrorOccurred("), "{events:?}");
    }

    /// What a connection's tree and editor go by is settled when it is
    /// selected: here from Settings, the entry not being in the list — the
    /// scan count as chosen, the defaults where nothing was — and the soft
    /// wrap from the session, on by default.
    #[gpui::test]
    fn a_selected_connection_takes_its_tree_settings_from_settings(cx: &mut TestAppContext) {
        init_ui(cx);
        let global = cx.update(|cx| cx.global::<ZedisGlobalStore>().state());
        let state = cx.new(|_| ZedisServerState::default());

        cx.update(|cx| {
            global.update(cx, |settings, _| {
                settings.set_key_scan_count(2_500);
                settings.set_max_key_tree_depth(7);
                settings.set_auto_expand_threshold(40);
                settings.set_show_key_tree_ttl(false);
            })
        });
        state.update(cx, |state, cx| state.select("prefstest-a".into(), 0, cx));
        state.read_with(cx, |state, _| {
            assert_eq!(state.key_separator(), ":");
            assert_eq!(state.key_scan_count(), 2_500);
            assert_eq!(state.max_key_tree_depth(), 7);
            assert_eq!(state.auto_expand_threshold(), 40);
            assert!(!state.show_key_tree_ttl());
            assert!(state.soft_wrap());
        });
        cx.run_until_parked();

        cx.update(|cx| {
            global.update(cx, |settings, _| {
                settings.set_key_scan_count(0);
                settings.set_max_key_tree_depth(0);
                settings.set_auto_expand_threshold(0);
                settings.set_show_key_tree_ttl(true);
            })
        });
        state.update(cx, |state, cx| state.select("prefstest-b".into(), 0, cx));
        state.read_with(cx, |state, _| {
            assert_eq!(state.key_scan_count(), DEFAULT_KEY_SCAN_COUNT);
            assert_eq!(state.max_key_tree_depth(), 5);
            assert_eq!(state.auto_expand_threshold(), 100);
            assert!(state.show_key_tree_ttl());
        });
        cx.run_until_parked();
    }

    /// A forced probe drops what was known and says so before it asks
    /// again; an unforced one asks only while nothing was ever probed; a
    /// state without a server asks nothing.
    #[gpui::test]
    fn a_forced_probe_forgets_the_matrix_before_it_asks(cx: &mut TestAppContext) {
        init_ui(cx);
        let state = cx.new(|_| ZedisServerState::default());
        let log = record_events(cx, &state);

        state.update(cx, |state, cx| state.probe_features(true, cx));
        cx.run_until_parked();
        assert!(take_events(&log).is_empty());

        state.update(cx, |state, cx| {
            state.server_id = "factstest".into();
            state.probe_features(true, cx);
        });
        cx.run_until_parked();
        assert_eq!(take_events(&log), ["FeaturesProbed", "TaskStarted(ProbeFeatures)"]);

        state.update(cx, |state, cx| state.probe_features(false, cx));
        cx.run_until_parked();
        assert_eq!(take_events(&log), ["TaskStarted(ProbeFeatures)"]);

        state.update(cx, |state, cx| {
            let mut probed = ServerFeatures::default();
            probed.probed = true;
            state.facts.set_features(Arc::new(probed));
            state.probe_features(false, cx);
        });
        cx.run_until_parked();
        assert!(take_events(&log).is_empty());
    }

    /// Emptying the slow log is a new generation of it, announced; a pause
    /// this app sent shows until it is lifted.
    #[gpui::test]
    fn a_cleared_slow_log_is_a_new_generation_and_a_pause_shows_until_lifted(cx: &mut TestAppContext) {
        init_ui(cx);
        let state = cx.new(|_| ZedisServerState::default());
        let log = record_events(cx, &state);
        state.update(cx, |state, cx| {
            let entry = SlowLogEntry {
                id: 0,
                timestamp: 1,
                duration: Duration::ZERO,
                amount: 0,
                args: Vec::new(),
                client_addr: None,
                client_name: None,
            };
            state.readings.note_slow_logs(vec![entry; 4], 0);
            assert_eq!(state.last_slow_log_count(), 4);
            let generation = state.slow_logs_generation();
            state.clear_slow_logs(cx);
            assert_eq!(state.slow_logs_generation(), generation + 1);
            assert_eq!(state.last_slow_log_count(), 0);
            assert!(state.slow_logs().is_empty());

            assert!(state.client_pause().is_none());
            state.note_client_pause(PauseMode::Write, 60_000, cx);
            let pause = state.client_pause().expect("the pause this app sent");
            assert_eq!(pause.actions, "write");
            assert!(!pause.from_server);
            state.note_client_unpause(cx);
            assert!(state.client_pause().is_none());
        });
        cx.run_until_parked();
        assert_eq!(take_events(&log), ["ServerRedisInfoUpdated"]);
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod carrier_tests;
