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

mod mutations;
mod value_load;

use super::{
    ServerEvent, ServerTask, ZedisServerState,
    scan::{FolderPageRequest, FolderPageResult, FolderScanAction, FolderScanEnv, RootPageResult},
    value::{KeyType, RedisValue, RedisValueStatus},
};
#[cfg(test)]
use crate::connection::HeatMetric;
use crate::connection::{Capability, KeySnapshot, ServerCommand, ServerDb, key_types, scan_page, snapshot_key};
use crate::db::{
    TRASH_MAX_BULK_KEYS, TRASH_MAX_PAYLOAD, TRASH_MAX_VALUE_MEMORY, TrashEntry, get_recent_keys_manager,
    recent_keys_scope,
};
use crate::states::{QueryMode, ZedisGlobalStore, trash_store};
use crate::{
    error::Error,
    helpers::{unix_ts, unix_ts_millis},
};
use ahash::AHashSet;
use gpui::{SharedString, prelude::*};
use tracing::{debug, warn};
use web_time::Instant;

/// What a value's `expire_at` reads after `EXPIRE` (`Some` seconds from
/// `now`) or `PERSIST` (`None`): the instant, or the load path's `-1` for no
/// expiry.
fn expire_at_after(ttl_secs: Option<u64>, now: i64) -> i64 {
    match ttl_secs {
        Some(secs) => now.saturating_add(i64::try_from(secs).unwrap_or(i64::MAX)),
        None => -1,
    }
}

/// A key the recycle bin put back: where, and with what expiry.
#[derive(Debug, Clone, PartialEq)]
pub struct RestoredKey {
    pub key: SharedString,
    pub db: usize,
    /// The `PTTL` the key was deleted with, which is what `RESTORE` gave it
    /// back: milliseconds, or not positive for a key that does not expire.
    pub pttl_ms: i64,
}

impl RestoredKey {
    /// The expiry as the tree's TTL chip counts it: whole seconds, rounded
    /// up so a key with half a second left is not drawn as expired, and -1
    /// for none.
    fn ttl_secs(&self) -> i64 {
        if self.pttl_ms > 0 {
            (self.pttl_ms + 999) / 1000
        } else {
            -1
        }
    }
}

/// Best-effort stash of a key into the recycle bin before deletion: its
/// `DUMP` and `PTTL`, kept for 24h by `trash_store` — the local database,
/// or the bridge. Every failure path only warns and falls through to a
/// permanent delete — the bin must never turn a working delete into an
/// error.
/// Oversized payloads (> [`TRASH_MAX_PAYLOAD`]) are skipped: the bin is a
/// safety net for fat-finger deletes, not a big-key backup store.
async fn stash_key_to_trash(at: &ServerDb, key: &str) {
    let Some(snapshot) = capture_trash_snapshot(at, key).await else {
        return;
    };
    save_trash_snapshot(at, key, snapshot).await;
}

pub(super) async fn capture_trash_snapshot(at: &ServerDb, key: &str) -> Option<KeySnapshot> {
    snapshot_key(at, key, TRASH_MAX_VALUE_MEMORY, TRASH_MAX_PAYLOAD).await
}

pub(super) async fn save_trash_snapshot(at: &ServerDb, key: &str, snapshot: KeySnapshot) {
    let entry = TrashEntry {
        key: key.to_string(),
        db: at.db(),
        pttl_ms: snapshot.pttl_ms,
        deleted_at_ms: unix_ts_millis(),
        payload: snapshot.payload,
    };
    if let Err(e) = trash_store::stash(at.server_id(), entry).await {
        warn!(key, error = %e, "trash: stash failed, deleting permanently");
    }
}

/// Whether deleting `count` keys at once puts them in the recycle bin: the
/// bin is on (`soft_delete`, never in the browser) and the selection is not
/// a sweep ([`TRASH_MAX_BULK_KEYS`]). The confirmation and the delete both
/// ask this, so what the dialog says is what the delete does. A delete of a
/// multi-selection used to skip the bin whatever its size, under a one-key
/// delete that promised a restore (#195).
pub fn recycles_deleted_keys(soft_delete: bool, count: usize) -> bool {
    soft_delete && count <= TRASH_MAX_BULK_KEYS
}

/// The keys a delete removed: named one by one (a key, a multi-selection),
/// or everything under a folder's prefix.
enum DeletedKeys {
    Named(AHashSet<SharedString>),
    Prefix(String),
}

impl DeletedKeys {
    fn contains(&self, key: &str) -> bool {
        match self {
            Self::Named(keys) => keys.contains(key),
            Self::Prefix(prefix) => key.starts_with(prefix.as_str()),
        }
    }
}

impl ZedisServerState {
    /// Fills the type of keys that are currently loaded but have an unknown type.
    ///
    /// Typically triggered when expanding a canonical folder in the key tree view.
    fn fill_key_types(&mut self, folder_id: Option<SharedString>, cx: &mut Context<Self>) {
        let keys = self
            .scan
            .unknown_keys_at_level(folder_id.as_ref(), self.key_separator());
        debug!(
            folder = folder_id.as_deref().unwrap_or(""),
            size = keys.len(),
            "fill key types"
        );
        if keys.is_empty() {
            return;
        }
        let at = self.at();
        self.spawn(
            ServerTask::FillKeyTypes,
            move || async move {
                let names: Vec<String> = keys.iter().map(|key| key.to_string()).collect();
                let types = key_types(&at, names).await?;
                Ok(keys.into_iter().zip(types).collect::<Vec<(SharedString, String)>>())
            },
            move |this, result, cx| {
                if let Ok(types) = result
                    && this.scan.fill_resolved_types(types)
                {
                    cx.emit(ServerEvent::KeyTreeUpdated);
                }
                cx.notify();
            },
            cx,
        );
    }

    /// Fetches one page of root `SCAN` (including `QueryMode::All`, whole-tree
    /// `QueryMode::Prefix`, regex keywords, and `SCAN ... TYPE` filters).
    pub(crate) fn scan_keys_page(&mut self, server_id: SharedString, page_index: usize, cx: &mut Context<Self>) {
        if self.server_id != server_id {
            return;
        }
        let at = self.at();
        let masters = self.facts.nodes().0.max(1);
        let request = self.scan.plan_root_page(
            self.key_scan_count(),
            masters,
            self.readings.slowlog_slower_than_us(),
            page_index,
        );
        let with_ttl = self.show_key_tree_ttl();
        let processing_server = server_id;
        let processing_keyword = self.scan.query().keyword();
        let task_request = request.clone();
        self.spawn_with_arg(
            ServerTask::ScanKeys,
            request.scan_arg.clone(),
            move || async move {
                let started = Instant::now();
                let page = scan_page(
                    &at,
                    task_request.cursors,
                    &task_request.pattern,
                    task_request.batch_count,
                    with_ttl,
                    task_request.type_arg,
                    task_request.name_filter.as_deref(),
                )
                .await?;
                Ok((page, started.elapsed()))
            },
            move |this, result, cx| {
                let mapped = result.map(|((cursors, keys), elapsed)| RootPageResult {
                    cursors,
                    keys,
                    elapsed,
                    baseline_rtt: this
                        .redis_info()
                        .map(|info| info.metrics.latency_ms)
                        .filter(|&ms| ms > 0)
                        .map(std::time::Duration::from_millis),
                });
                let Some(outcome) = this.scan.apply_root_page(&request, mapped.map_err(|_| ())) else {
                    return;
                };
                if outcome.finished {
                    cx.emit(ServerEvent::KeyScanFinished);
                }
                if outcome.has_more_cursors {
                    cx.emit(ServerEvent::KeyScanPaged);
                }
                cx.emit(ServerEvent::KeyTreeUpdated);
                if outcome.matched_exact_key {
                    this.select_key(processing_keyword, cx);
                }
                if let Some(next_page) = outcome.next_page_index {
                    this.scan_keys_page(processing_server, next_page, cx);
                    return cx.notify();
                }
                cx.notify();
                if let Some(single_key) = outcome.single_key
                    && Some(&single_key) != this.open.key.as_ref()
                {
                    this.select_key(single_key, cx);
                }
            },
            cx,
        );
    }

    /// Everything a delete that went through leaves behind, however its keys
    /// were named: out of the loaded keys, the edit history and the recent
    /// keys, the tree rebuilt, and the open key closed when it was one of
    /// them — left open, it showed a value that was gone, and a field edited
    /// there wrote the key back (#197). The one-key, multi-selection and
    /// folder deletes each did their own share of this, and each missed a
    /// different part.
    fn forget_deleted_keys(&mut self, deleted: DeletedKeys, cx: &mut Context<Self>) {
        match &deleted {
            DeletedKeys::Named(keys) => keys.iter().for_each(|key| self.scan.forget_key(key)),
            DeletedKeys::Prefix(_) => self.scan.forget_keys_where(|key| deleted.contains(key)),
        }
        self.open.histories.retain_keys(|key| !deleted.contains(key));
        if self.open.key.as_ref().is_some_and(|key| deleted.contains(key)) {
            self.open.close();
        }
        // Force refresh of the key tree view
        self.scan.renew_tree_id();
        self.refresh_dbsize_now(cx);
        // So the recent-keys list does not offer a key that is gone.
        let scope = recent_keys_scope(self.server_id.as_str(), self.db);
        cx.background_spawn(async move {
            let manager = get_recent_keys_manager();
            let Ok(records) = manager.records(&scope) else {
                return;
            };
            for key in records.iter().filter(|key| deleted.contains(key)) {
                let _ = manager.remove_record(&scope, key);
            }
        })
        .detach();
    }

    /// Refreshes the loaded keyspace matching the active [`KeyQuerySpec`].
    ///
    /// Guarded by `scan_epoch` so stale replies are dropped if any filter
    /// (keyword, type filter, regex toggle, or mode) changes mid-flight.
    pub fn handle_auto_refresh(&mut self, cx: &mut Context<Self>) {
        if self.is_background() {
            return;
        }
        let masters = self.facts.nodes().0.max(1);
        let request =
            self.scan
                .begin_auto_refresh(self.key_scan_count(), masters, self.readings.slowlog_slower_than_us());
        if request.effective_mode == QueryMode::Exact {
            self.select_key(request.keyword, cx);
            return;
        }
        let at = self.at();
        let with_ttl = self.show_key_tree_ttl();
        let task_request = request.clone();
        self.spawn_with_arg(
            ServerTask::AutoRefresh,
            request.pattern.clone(),
            move || async move {
                let started = Instant::now();
                let page = scan_page(
                    &at,
                    None,
                    &task_request.pattern,
                    task_request.count as u64,
                    with_ttl,
                    task_request.type_arg,
                    task_request.name_filter.as_deref(),
                )
                .await?;
                Ok((page, started.elapsed()))
            },
            move |this, result, cx| {
                let Ok(((cursors, keys), elapsed)) = result else {
                    return;
                };
                let complete = cursors.iter().sum::<u64>() == 0;
                let Some(outcome) = this
                    .scan
                    .apply_auto_refresh(request.epoch, with_ttl, complete, keys, elapsed)
                else {
                    return;
                };
                if !outcome.removed.is_empty() {
                    for key in &outcome.removed {
                        this.open.histories.forget(key);
                    }
                    this.refresh_dbsize_now(cx);
                }
                if outcome.has_changes {
                    cx.emit(ServerEvent::KeyTreeUpdated);
                    cx.notify();
                }
            },
            cx,
        );
    }

    /// Re-runs the current root query while retaining visible rows until the
    /// refreshed batch lands.
    pub(super) fn rescan_current_query(&mut self, cx: &mut Context<Self>) {
        let keyword = self.keyword();
        self.handle_filter(keyword, true, cx);
    }

    /// Run the key tree's query: the keyword the user typed, under the
    /// current mode — `query_spec().effective_mode()`, which a regex keyword
    /// overrides.
    pub fn handle_filter(&mut self, keyword: SharedString, refresh: bool, cx: &mut Context<Self>) {
        if self.refuse_while_offline(cx) {
            return;
        }
        match self.scan.query().effective_mode() {
            QueryMode::Exact => {
                self.reset_scan_inner(keyword.clone(), false, cx);
                self.select_key(keyword, cx);
            }
            QueryMode::All | QueryMode::Prefix => {
                self.begin_or_reset_scan(refresh, cx);
                self.start_scan(keyword, cx);
            }
        }
    }

    fn begin_or_reset_scan(&mut self, refresh: bool, cx: &mut Context<Self>) {
        if refresh {
            self.begin_refresh_scan(cx);
        } else {
            self.reset_scan(cx);
        }
    }

    /// Set the key-type filter and re-run the current filter so the tree shows
    /// only keys of that type (`None` clears it).
    pub fn set_type_filter(&mut self, type_filter: Option<KeyType>, cx: &mut Context<Self>) {
        if self.refuse_while_offline(cx) {
            return;
        }
        self.scan.set_type_filter(type_filter);
        let keyword = self.keyword();
        self.handle_filter(keyword, false, cx);
    }

    /// Collapse all keys
    pub fn collapse_all_keys(&mut self, cx: &mut Context<Self>) {
        cx.emit(ServerEvent::KeyCollapseAll);
        cx.emit(ServerEvent::KeyTreeUpdated);
    }

    /// Initiates a new scan for keys matching the keyword, dropping whatever
    /// the tree holds first.
    pub fn scan(&mut self, keyword: SharedString, cx: &mut Context<Self>) {
        if self.refuse_while_offline(cx) {
            return;
        }
        self.reset_scan(cx);
        self.start_scan(keyword, cx);
    }

    /// Starts root scanning with `keyword`, keeping whatever rows/refresh state
    /// the caller chose via `begin_or_reset_scan`.
    fn start_scan(&mut self, keyword: SharedString, cx: &mut Context<Self>) {
        self.scan.begin_root_scan(keyword);
        cx.emit(ServerEvent::KeyScanStarted);
        cx.notify();
        self.scan_keys_page(self.server_id.clone(), 0, cx);
    }

    /// Loads the next batch of root keys (pagination).
    pub fn scan_next(&mut self, cx: &mut Context<Self>) {
        if self.refuse_while_offline(cx) {
            return;
        }
        if !self.scan.begin_next_batch() {
            return;
        }
        self.scan_keys_page(self.server_id.clone(), 0, cx);
        cx.notify();
    }

    /// Scans keys inside canonical `folder_id` (no trailing separator),
    /// short-circuiting to type resolution when already loaded.
    pub fn scan_folder(&mut self, folder_id: SharedString, cx: &mut Context<Self>) {
        if self.refuse_while_offline(cx) {
            return;
        }
        let separator = self.prefs.key_separator().to_string();
        let key_scan_count = self.key_scan_count();
        let slowlog_threshold_us = self.readings.slowlog_slower_than_us();
        let action = {
            let env = FolderScanEnv {
                separator: &separator,
                key_scan_count,
                slowlog_threshold_us,
            };
            self.scan.begin_folder_scan(folder_id.clone(), env)
        };
        self.dispatch_folder_scan_action(folder_id, action, cx);
    }

    fn dispatch_folder_scan_action(
        &mut self,
        folder_id: SharedString,
        action: FolderScanAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            FolderScanAction::AlreadyLoaded => {}
            FolderScanAction::ResolveTypesOnly | FolderScanAction::GlobalCompleteResolveTypes => {
                self.fill_key_types(Some(folder_id), cx);
            }
            FolderScanAction::StartScan(request) => {
                cx.emit(ServerEvent::KeyTreeUpdated);
                cx.emit(ServerEvent::KeysListed);
                self.scan_folder_page(self.server_id.clone(), request, cx);
            }
        }
    }

    fn scan_folder_page(&mut self, server_id: SharedString, request: FolderPageRequest, cx: &mut Context<Self>) {
        if self.server_id != server_id {
            return;
        }
        let at = self.at();
        let with_ttl = self.show_key_tree_ttl();
        let task_request = request.clone();
        self.spawn_with_arg(
            ServerTask::ScanPrefix,
            request.folder_id.clone(),
            move || async move {
                let started = Instant::now();
                let (cursors, keys) = scan_page(
                    &at,
                    task_request.cursors,
                    &task_request.pattern,
                    task_request.batch_count,
                    with_ttl,
                    task_request.type_arg,
                    task_request.name_filter.as_deref(),
                )
                .await?;
                Ok((cursors, keys, started.elapsed()))
            },
            move |this, result, cx| {
                let mapped = result.map(|(cursors, keys, elapsed)| FolderPageResult { cursors, keys, elapsed });
                let separator = this.prefs.key_separator().to_string();
                let key_scan_count = this.key_scan_count();
                let slowlog_threshold_us = this.readings.slowlog_slower_than_us();
                let Some(outcome) = ({
                    let env = FolderScanEnv {
                        separator: &separator,
                        key_scan_count,
                        slowlog_threshold_us,
                    };
                    this.scan.apply_folder_page(&request, mapped.map_err(|_| ()), env)
                }) else {
                    return;
                };
                if outcome.tree_updated {
                    cx.emit(ServerEvent::KeyTreeUpdated);
                }
                if let Some(next_request) = outcome.next_request {
                    this.scan_folder_page(server_id, next_request, cx);
                    return;
                }
                if outcome.finished {
                    cx.emit(ServerEvent::KeysListed);
                    cx.emit(ServerEvent::KeyTreeUpdated);
                    if let Some(single_key) = outcome.single_key {
                        this.select_key(single_key, cx);
                    }
                }
            },
            cx,
        );
    }

    /// Resumes an incomplete canonical folder scan from its saved cursors.
    pub fn load_more_folder(&mut self, folder_id: SharedString, cx: &mut Context<Self>) {
        if self.refuse_while_offline(cx) {
            return;
        }
        let separator = self.prefs.key_separator().to_string();
        let key_scan_count = self.key_scan_count();
        let slowlog_threshold_us = self.readings.slowlog_slower_than_us();
        let Some(request) = ({
            let env = FolderScanEnv {
                separator: &separator,
                key_scan_count,
                slowlog_threshold_us,
            };
            self.scan.begin_load_more_folder(folder_id, env)
        }) else {
            return;
        };
        cx.emit(ServerEvent::KeyTreeUpdated);
        cx.emit(ServerEvent::KeysListed);
        self.scan_folder_page(self.server_id.clone(), request, cx);
    }

    /// Force-refreshes keys under canonical `folder_id`, clearing cached keys
    /// under that folder and scanning Redis again.
    pub fn refresh_folder(&mut self, folder_id: SharedString, cx: &mut Context<Self>) {
        if self.refuse_while_offline(cx) {
            return;
        }
        let separator = self.prefs.key_separator().to_string();
        let key_scan_count = self.key_scan_count();
        let slowlog_threshold_us = self.readings.slowlog_slower_than_us();
        let action = {
            let env = FolderScanEnv {
                separator: &separator,
                key_scan_count,
                slowlog_threshold_us,
            };
            self.scan.prepare_refresh_folder(&folder_id, env)
        };
        self.dispatch_folder_scan_action(folder_id, action, cx);
    }

    /// Re-scans previously expanded folders saved across a refresh (`⌘R`)
    /// whose entire ancestor chain remains open.
    pub fn reload_expanded_folders(&mut self, expanded_folders: &AHashSet<SharedString>, cx: &mut Context<Self>) {
        let separator = self.key_separator().to_string();
        let max_depth = self.max_key_tree_depth();
        let folders = self
            .scan
            .take_expanded_refresh_folders(expanded_folders, &separator, max_depth);
        for folder in folders {
            self.scan_folder(folder, cx);
        }
    }
}

#[cfg(test)]
mod bulk_delete_tests {
    use super::{DeletedKeys, TRASH_MAX_BULK_KEYS, recycles_deleted_keys};
    use crate::states::{RedisValue, ZedisServerState};
    use ahash::AHashSet;
    use gpui::{AppContext, SharedString, TestAppContext};

    fn named(keys: &[&str]) -> DeletedKeys {
        DeletedKeys::Named(
            keys.iter()
                .map(|key| SharedString::from(key.to_string()))
                .collect::<AHashSet<_>>(),
        )
    }

    fn open(state: &mut ZedisServerState, key: &str) {
        state.open.key = Some(SharedString::from(key.to_string()));
        state.open.value = Some(RedisValue::default());
    }

    /// A delete closes the open key when it removed it, whichever way the
    /// keys were named — a multi-selection left it open, showing a value that
    /// was gone (#197), and so did a folder — and leaves any other key open.
    #[gpui::test]
    fn a_delete_closes_the_open_key_it_removed(cx: &mut TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            state.seed_keys_for_test(
                &[
                    ("cart:2001", "hash"),
                    ("cart:2002", "hash"),
                    ("user:1", "hash"),
                    ("user:2", "hash"),
                    ("order:1", "hash"),
                ],
                cx,
            );

            open(state, "cart:2002");
            state.forget_deleted_keys(named(&["cart:2001"]), cx);
            assert_eq!(state.open.key.as_deref(), Some("cart:2002"), "not one of them");
            state.forget_deleted_keys(named(&["cart:2001", "cart:2002"]), cx);
            assert!(
                state.open.key.is_none() && state.open.value.is_none(),
                "one of a multi-selection"
            );

            open(state, "user:1");
            state.forget_deleted_keys(DeletedKeys::Prefix("order:".into()), cx);
            assert_eq!(state.open.key.as_deref(), Some("user:1"), "another folder");
            state.forget_deleted_keys(DeletedKeys::Prefix("user:".into()), cx);
            assert!(
                state.open.key.is_none() && state.open.value.is_none(),
                "under the folder"
            );

            let left: Vec<&str> = state.keys().keys().map(|key| key.as_ref()).collect();
            assert!(left.is_empty(), "every deleted key leaves the tree: {left:?}");
        });
    }

    /// A selection deleted together goes to the bin like one key does,
    /// up to a sweep's size, and never with the bin switched off (#195).
    #[test]
    fn a_hand_made_selection_goes_to_the_bin() {
        assert!(recycles_deleted_keys(true, 2));
        assert!(recycles_deleted_keys(true, TRASH_MAX_BULK_KEYS));
        assert!(!recycles_deleted_keys(true, TRASH_MAX_BULK_KEYS + 1));
        assert!(!recycles_deleted_keys(false, 2));
    }
}

#[cfg(test)]
mod auto_refresh_tests {
    use super::*;

    /// The bin lists one server's deleted keys across all its databases.
    /// Only the ones restored into the server and database on screen are
    /// rows of this tree (#173 — until then none of them were).
    /// Pubsub Mode is the editor's panel: reached from a menu while the
    /// terminal covers the editor, it has to take the terminal off, or the
    /// menu item appears to do nothing (#191).
    #[gpui::test]
    fn pubsub_mode_takes_the_terminal_off_the_editor(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            state.toggle_terminal(cx);
            assert!(state.is_terminal());
            state.change_channel_mode(cx);
            assert!(state.is_channel_mode());
            assert!(!state.is_terminal());
        });
    }

    #[gpui::test]
    fn a_restored_key_is_a_row_only_in_the_tree_it_belongs_to(cx: &mut gpui::TestAppContext) {
        let here = RestoredKey {
            key: "here".into(),
            db: 2,
            pttl_ms: 1500,
        };
        let elsewhere = RestoredKey {
            key: "other-db".into(),
            db: 0,
            pttl_ms: -1,
        };
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, _| {
            state.server_id = "one".into();
            state.db = 2;
            let restored = [here.clone(), elsewhere.clone()];
            assert_eq!(state.restored_here("one", &restored), std::slice::from_ref(&here));
            assert!(state.restored_here("two", &restored).is_empty(), "another server's bin");
        });
        // The chip counts whole seconds, rounded up; no expiry is -1.
        assert_eq!(here.ttl_secs(), 2);
        assert_eq!(elsewhere.ttl_secs(), -1);
    }
}

#[cfg(test)]
mod tree_ttl_tests {
    use super::*;
    use crate::states::ZedisAppState;

    fn key(name: &str) -> SharedString {
        SharedString::from(name)
    }

    /// Selecting a key writes the fresh TTL only when chips are on and the
    /// label would change — 600s and 630s both read `10m`.
    /// What the open key's header is given after a batch TTL change: the
    /// instant an `EXPIRE` lands on, and the load path's "no expiry" after a
    /// `PERSIST`.
    #[test]
    fn a_batch_ttl_change_reads_like_a_fresh_load() {
        assert_eq!(expire_at_after(Some(900), 1_000), 1_900);
        assert_eq!(expire_at_after(None, 1_000), -1);
        assert_eq!(expire_at_after(Some(u64::MAX), 1_000), i64::MAX);
    }

    #[test]
    fn sync_tree_ttl_writes_only_when_the_chip_changes() {
        let mut state = ZedisServerState::default();
        let k = key("session");
        assert!(!state.sync_tree_ttl(&k, 30), "chips default off");
        assert!(state.key_ttls().get(&k).is_none());

        let mut settings = ZedisAppState::default();
        settings.set_show_key_tree_ttl(true);
        state.prefs.resolve_tree(None, &settings);
        assert!(state.sync_tree_ttl(&k, 600), "first sample");
        assert_eq!(state.key_ttls().get(&k), Some(&600));
        assert!(!state.sync_tree_ttl(&k, 630), "same 10m chip");
        assert_eq!(state.key_ttls().get(&k), Some(&600), "stale seconds stay");
        assert!(state.sync_tree_ttl(&k, 540), "10m → 9m");
        assert_eq!(state.key_ttls().get(&k), Some(&540));
        assert!(state.sync_tree_ttl(&k, -1), "timed → persist");
        assert_eq!(state.key_ttls().get(&k), Some(&-1));
    }
}

#[cfg(test)]
mod memory_size_tests {
    use super::*;

    #[test]
    fn apply_refreshed_memory_size_only_when_it_changed() {
        let mut value = RedisValue {
            size: 128,
            ..Default::default()
        };
        assert!(!ZedisServerState::apply_refreshed_memory_size(&mut value, 128));
        assert_eq!(value.size, 128);
        assert!(ZedisServerState::apply_refreshed_memory_size(&mut value, 160));
        assert_eq!(value.size, 160);
    }

    /// After a save the key bar takes the encoding and heat asked again, not
    /// only the size: `12` saved as `ABC` went on saying `int`, idle 2m.
    #[test]
    fn a_refreshed_header_replaces_encoding_and_heat() {
        let mut value = RedisValue {
            size: 48,
            encoding: "int".into(),
            heat: HeatMetric::IdleTime(120),
            ..Default::default()
        };
        let unchanged =
            ZedisServerState::apply_refreshed_header(&mut value, Some(48), "int".into(), HeatMetric::IdleTime(120));
        assert!(!unchanged);
        assert!(ZedisServerState::apply_refreshed_header(
            &mut value,
            Some(48),
            "embstr".into(),
            HeatMetric::IdleTime(0)
        ));
        assert_eq!(value.encoding.as_ref(), "embstr");
        assert_eq!(value.heat, HeatMetric::IdleTime(0));
        // A size the server would not give leaves the one shown.
        ZedisServerState::apply_refreshed_header(&mut value, None, "embstr".into(), HeatMetric::IdleTime(0));
        assert_eq!(value.size, 48);
    }
}
