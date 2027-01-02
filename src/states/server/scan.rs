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

//! Encapsulated keyspace scan state machine.
//!
//! [`KeyScan`] owns everything a key scan discovers and tracks: the active
//! [`KeyQuerySpec`], discovered keys and cached types/TTLs, root and canonical
//! folder `SCAN` cursors, adaptive batch sizing, and incremental/auto-refresh
//! state. Keeping all fields private and free of GPUI `Context`/async tasks
//! ensures every scan transition and cursor invariant stays locally enforced
//! and unit-testable.

use std::sync::Arc;
use std::time::Duration;

use ahash::{AHashMap, AHashSet};
use gpui::SharedString;
use regex::Regex;
use uuid::Uuid;
use zedis_core::AdaptiveScanCount;

use crate::helpers::{escape_glob, folder_prefixes, format_ttl_chip};
use crate::states::{KeyType, LoadedKeyTtls, LoadedKeys, ModuleTypeId, QueryMode};

mod query;
#[cfg(test)]
mod tests;

pub use query::{FolderScanSnapshot, KeyQuerySpec, KeywordMatch, LoadMoreTarget};
use query::{folder_covers, folder_owns_key};

/// Hard cap on keys fetched per pagination round across cluster masters.
const SCAN_RESULT_MAX_CAP: usize = 100_000;

/// Maximum `SCAN` pages per batch when a filter (prefix, substring, regex, or
/// type) or lazy folder scan narrows results, bounding empty rounds before
/// handing the user a "Load more" cursor.
pub(super) const SCAN_FILTERED_MAX_PAGES: usize = 15;

/// Target fill fraction of `key_scan_count` for a single folder-scan batch.
const SCAN_PREFIX_FILL_PERCENT: usize = 80;

/// Parameters prepared by [`KeyScan::plan_root_page`] for one root `SCAN` page.
#[derive(Clone, Debug)]
pub(super) struct RootPageRequest {
    pub epoch: u64,
    pub cursors: Option<Vec<u64>>,
    pub pattern: String,
    pub type_arg: Option<&'static str>,
    pub name_filter: Option<Arc<Regex>>,
    pub batch_count: u64,
    pub masters: usize,
    pub max_keys: usize,
    pub page_index: usize,
    pub filtered: bool,
    pub scan_arg: String,
}

/// Completed network/server reply fed back into [`KeyScan::apply_root_page`].
#[derive(Clone, Debug)]
pub(super) struct RootPageResult {
    pub cursors: Vec<u64>,
    pub keys: Vec<(String, String, i64)>,
    pub elapsed: Duration,
    pub baseline_rtt: Option<Duration>,
}

/// State transitions emitted by [`KeyScan::apply_root_page`] for
/// `ZedisServerState` to translate into events and follow-up tasks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RootPageOutcome {
    pub finished: bool,
    pub has_more_cursors: bool,
    pub next_page_index: Option<usize>,
    pub matched_exact_key: bool,
    pub single_key: Option<SharedString>,
}

/// Connection-level folder-scan tuning passed from `ZedisServerState` without
/// giving [`KeyScan`] any direct access to preferences or metrics.
#[derive(Clone, Copy, Debug)]
pub(super) struct FolderScanEnv<'a> {
    pub separator: &'a str,
    pub key_scan_count: usize,
    pub slowlog_threshold_us: Option<i64>,
}

/// Parameters prepared for one page of a canonical folder `SCAN`.
#[derive(Clone, Debug)]
pub(super) struct FolderPageRequest {
    pub folder_id: SharedString,
    pub cursors: Option<Vec<u64>>,
    pub pattern: String,
    pub type_arg: Option<&'static str>,
    pub name_filter: Option<Arc<Regex>>,
    pub batch_count: u64,
    pub iteration: usize,
    pub loaded: usize,
    pub epoch: u64,
}

/// Action returned by [`KeyScan::begin_folder_scan`] or
/// [`KeyScan::prepare_refresh_folder`].
#[derive(Clone, Debug)]
pub(super) enum FolderScanAction {
    /// Folder is already completely loaded (including direct child types).
    AlreadyLoaded,
    /// An ancestor folder already completed; resolve only unknown child types.
    ResolveTypesOnly,
    /// Global root scan already completed; resolve unknown child types.
    GlobalCompleteResolveTypes,
    /// Start paging Redis `SCAN` for this canonical folder ID.
    StartScan(FolderPageRequest),
}

/// Completed network/server reply fed back into [`KeyScan::apply_folder_page`].
#[derive(Clone, Debug)]
pub(super) struct FolderPageResult {
    pub cursors: Vec<u64>,
    pub keys: Vec<(String, String, i64)>,
    pub elapsed: Duration,
}

/// State transitions emitted by [`KeyScan::apply_folder_page`].
#[derive(Clone, Debug)]
pub(super) struct FolderPageOutcome {
    pub tree_updated: bool,
    pub next_request: Option<FolderPageRequest>,
    pub finished: bool,
    pub single_key: Option<SharedString>,
}

/// Parameters prepared by [`KeyScan::begin_auto_refresh`].
#[derive(Clone, Debug)]
pub(super) struct AutoRefreshRequest {
    pub epoch: u64,
    pub effective_mode: QueryMode,
    pub keyword: SharedString,
    pub pattern: String,
    pub type_arg: Option<&'static str>,
    pub name_filter: Option<Arc<Regex>>,
    pub count: usize,
}

/// Diff outcome applied by [`KeyScan::apply_auto_refresh`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct AutoRefreshOutcome {
    pub removed: Vec<SharedString>,
    pub has_changes: bool,
}

/// Per-connection scan state machine with strictly private fields.
#[derive(Clone, Debug, Default)]
pub(super) struct KeyScan {
    query: KeyQuerySpec,
    cursors: Option<Vec<u64>>,
    scanning: bool,
    scan_completed: bool,
    scan_times: usize,
    scan_epoch: u64,
    key_tree_id: SharedString,
    loaded_folders: AHashSet<SharedString>,
    refresh_folders: AHashSet<SharedString>,
    scanning_folders: AHashSet<SharedString>,
    complete_before_refresh: AHashSet<SharedString>,
    incomplete_folders: AHashMap<SharedString, Vec<u64>>,
    keys: LoadedKeys,
    listed_keys: Option<usize>,
    scanned_estimate: u64,
    key_ttls: LoadedKeyTtls,
    keys_superseded_by_next_batch: bool,
    adaptive_count: AdaptiveScanCount,
    search_history: Vec<SharedString>,
}

impl KeyScan {
    // --- Queries & read-only projections ------------------------------------

    pub(super) fn query(&self) -> &KeyQuerySpec {
        &self.query
    }

    pub(super) fn key_tree_id(&self) -> &str {
        &self.key_tree_id
    }

    pub(super) fn scanning(&self) -> bool {
        self.scanning
    }

    pub(super) fn scan_completed(&self) -> bool {
        self.scan_completed
    }

    pub(super) fn scanned_estimate(&self) -> u64 {
        self.scanned_estimate
    }

    pub(super) fn keys(&self) -> &LoadedKeys {
        &self.keys
    }

    pub(super) fn key_ttls(&self) -> &LoadedKeyTtls {
        &self.key_ttls
    }

    pub(super) fn listed_count(&self) -> usize {
        self.listed_keys.unwrap_or(self.keys.len())
    }

    pub(super) fn set_listed_keys(&mut self, listed: Option<usize>) -> bool {
        if self.listed_keys == listed {
            return false;
        }
        self.listed_keys = listed;
        true
    }

    pub(super) fn search_history(&self) -> Vec<SharedString> {
        self.search_history.clone()
    }

    pub(super) fn set_search_history(&mut self, history: Vec<SharedString>) {
        self.search_history = history;
    }

    pub(super) fn clear_search_history(&mut self) {
        self.search_history.clear();
    }

    pub(super) fn set_slowlog_threshold_us(&mut self, threshold_us: Option<i64>) {
        self.adaptive_count.set_slowlog_threshold_us(threshold_us);
    }

    /// Snapshot of canonical folder-scan sets for the key tree UI.
    pub(super) fn folder_scan_snapshot(&self, separator: &str) -> FolderScanSnapshot {
        FolderScanSnapshot::new(
            self.scanning_folders.clone(),
            self.incomplete_folders.keys().cloned().collect(),
            self.loaded_folders.clone(),
            separator.to_string(),
            self.scan_completed,
        )
    }

    /// Distinct custom module types currently present in loaded keys.
    pub(super) fn module_types_seen(&self) -> Vec<ModuleTypeId> {
        let mut ids: Vec<ModuleTypeId> = self
            .keys
            .values()
            .filter_map(|t| match t {
                KeyType::Module(id) => Some(*id),
                _ => None,
            })
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// Finds up to 2,000 direct-child keys with `KeyType::Unknown` under root
    /// (`folder_id == None`) or canonical `folder_id`.
    pub(super) fn unknown_keys_at_level(&self, folder_id: Option<&SharedString>, separator: &str) -> Vec<SharedString> {
        let Some(folder) = folder_id.filter(|id| !id.is_empty()) else {
            let count = self.keys.len();
            return self
                .keys
                .iter()
                .filter_map(|(key, value)| {
                    if *value != KeyType::Unknown {
                        return None;
                    }
                    (count < 1000 || separator.is_empty() || !key.contains(separator)).then(|| key.clone())
                })
                .take(2000)
                .collect();
        };

        let prefix = Self::folder_prefix_str(folder.as_ref(), separator);
        let seek = SharedString::from(prefix.clone());
        self.keys
            .range(seek..)
            .take_while(|(key, _)| key.starts_with(prefix.as_str()))
            .filter_map(|(key, value)| {
                if *value != KeyType::Unknown {
                    return None;
                }
                let suffix = key.strip_prefix(prefix.as_str())?;
                (separator.is_empty() || !suffix.contains(separator)).then(|| key.clone())
            })
            .take(2000)
            .collect()
    }

    // --- Query option updates -----------------------------------------------

    pub(super) fn set_query_mode(&mut self, mode: QueryMode) -> bool {
        self.query.set_query_mode(mode)
    }

    pub(super) fn set_regex_mode(&mut self, on: bool) -> bool {
        self.query.set_regex_mode(on)
    }

    pub(super) fn set_type_filter(&mut self, type_filter: Option<KeyType>) -> bool {
        self.query.set_type_filter(type_filter)
    }

    // --- Lifecycle & session resets -----------------------------------------

    /// Resets transient state when switching away from a server or closing it.
    pub(super) fn forget_server(&mut self) {
        self.keys.clear();
        self.listed_keys = None;
        self.scanned_estimate = 0;
        self.key_ttls = LoadedKeyTtls::default();
        self.key_tree_id = SharedString::default();
        self.query.clear_filters();
        self.adaptive_count = AdaptiveScanCount::default();
        self.loaded_folders.clear();
        self.refresh_folders.clear();
        self.scanning_folders.clear();
        self.complete_before_refresh.clear();
        self.incomplete_folders.clear();
        self.cursors = None;
        self.scanning = false;
        self.scan_completed = false;
        self.scan_times = 0;
        self.keys_superseded_by_next_batch = false;
        self.scan_epoch = self.scan_epoch.wrapping_add(1);
    }

    /// Initializes scan state as a server/database connection begins connecting.
    pub(super) fn prepare_connect(&mut self, query_mode: QueryMode, history: Vec<String>) {
        self.query.set_query_mode(query_mode);
        self.search_history = history.into_iter().map(Into::into).collect();
        self.scanning = true;
    }

    /// Marks the connection-startup scan inactive (e.g. when `Exact` mode skips
    /// initial scan or connecting fails before starting a scan).
    pub(super) fn abort_root_scan(&mut self) {
        self.scanning = false;
    }

    /// Resets cursors and folder tracking for a new query (`keep_rows = false`)
    /// or a same-target refresh (`keep_rows = true`), bumping `scan_epoch` to
    /// fence off any in-flight pages from prior queries or filters.
    pub(super) fn reset_for_query(&mut self, keyword: SharedString, keep_rows: bool) -> u64 {
        self.query.set_keyword(keyword);
        self.keys_superseded_by_next_batch = keep_rows;
        self.cursors = None;
        if !keep_rows {
            self.keys.clear();
            self.listed_keys = None;
            self.key_ttls = LoadedKeyTtls::default();
            self.renew_tree_id();
            self.loaded_folders.clear();
            self.refresh_folders.clear();
        } else {
            self.refresh_folders = std::mem::take(&mut self.loaded_folders);
        }
        self.scanned_estimate = 0;
        self.scanning = false;
        self.scan_completed = false;
        self.scan_times = 0;
        self.scan_epoch = self.scan_epoch.wrapping_add(1);
        self.scanning_folders.clear();
        self.complete_before_refresh.clear();
        self.incomplete_folders.clear();
        self.scan_epoch
    }

    /// Starts root scanning for `keyword` using an already-reset (or
    /// refresh-prepared) session without re-bumping `scan_epoch` or dropping
    /// `refresh_folders`.
    pub(super) fn begin_root_scan(&mut self, keyword: SharedString) {
        self.query.set_keyword(keyword);
        self.scanning = true;
    }

    /// Attempts to start the next root pagination batch ("Load more"). Returns
    /// `false` if the scan already completed or another round is in flight.
    pub(super) fn begin_next_batch(&mut self) -> bool {
        if self.scan_completed || self.scanning {
            return false;
        }
        self.scanning = true;
        self.scan_times += 1;
        true
    }

    // --- Root SCAN state machine --------------------------------------------

    /// Builds a [`RootPageRequest`] for one root `SCAN` round at `page_index`.
    pub(super) fn plan_root_page(
        &mut self,
        key_scan_count: usize,
        masters: usize,
        slowlog_threshold_us: Option<i64>,
        page_index: usize,
    ) -> RootPageRequest {
        self.adaptive_count.set_max_count(key_scan_count as u64);
        self.adaptive_count.set_slowlog_threshold_us(slowlog_threshold_us);
        let batch_count = self.adaptive_count.count();
        let masters = masters.max(1);
        let per_page = key_scan_count.saturating_mul(masters).min(SCAN_RESULT_MAX_CAP);
        let max_keys = (self.scan_times + 1) * per_page;
        let offset = self.scanned_len();
        let pattern = self.query.scan_pattern();
        let scan_arg = if pattern == "*" {
            format!("count={batch_count} offset={offset}")
        } else {
            format!("match={pattern} count={batch_count} offset={offset}")
        };
        RootPageRequest {
            epoch: self.scan_epoch,
            cursors: self.cursors.clone(),
            pattern,
            type_arg: self.query.scan_type_arg(),
            name_filter: self.query.compiled_regex().cloned(),
            batch_count,
            masters,
            max_keys,
            page_index,
            filtered: self.query.is_filtered(),
            scan_arg,
        }
    }

    /// Applies one root `SCAN` page reply if `request.epoch` still matches the
    /// active scan session. Returns `None` for stale pages.
    pub(super) fn apply_root_page(
        &mut self,
        request: &RootPageRequest,
        result: Result<RootPageResult, ()>,
    ) -> Option<RootPageOutcome> {
        if self.scan_epoch != request.epoch {
            return None;
        }
        let Ok(page) = result else {
            self.cursors = None;
            self.keys_superseded_by_next_batch = false;
            self.refresh_folders.clear();
            self.scanning = false;
            return Some(RootPageOutcome {
                finished: false,
                has_more_cursors: false,
                next_page_index: None,
                matched_exact_key: false,
                single_key: self.sole_loaded_key(),
            });
        };

        let round_trips = if page.keys.is_empty() { 1 } else { 2 };
        self.adaptive_count
            .record_round_with_rtt(page.elapsed, page.baseline_rtt, round_trips);

        let exact_kw = self.query.keyword_str();
        let matched_exact_key = !exact_kw.is_empty() && page.keys.iter().any(|(k, _, _)| k == exact_kw);

        let done = page.cursors.iter().sum::<u64>() == 0;
        if done {
            self.scan_completed = true;
            self.cursors = None;
        } else {
            self.cursors = Some(page.cursors);
        }

        let converted: Vec<(SharedString, SharedString, i64)> = page
            .keys
            .into_iter()
            .map(|(k, t, ttl)| (SharedString::from(k), SharedString::from(t), ttl))
            .collect();

        let next_page = request.page_index + 1;
        let within_filter_budget = !request.filtered || next_page < SCAN_FILTERED_MAX_PAGES;
        // When `converted` is non-empty, `merge_keys` clears old superseded rows
        // right away so `self.keys.len()` reflects only the new query/refresh.
        // While `converted` is empty, if `keys_superseded_by_next_batch` is still
        // pending, treat current new-batch size as 0 so a large refresh keeps
        // paging through empty filtered pages instead of mistaking old rows for
        // `max_keys`.
        let keep_waiting = if converted.is_empty() {
            let current_new_len = if self.keys_superseded_by_next_batch {
                0
            } else {
                self.keys.len()
            };
            self.cursors.is_some() && within_filter_budget && current_new_len < request.max_keys
        } else {
            self.merge_keys(converted, false, true);
            false
        };

        if !keep_waiting && self.keys_superseded_by_next_batch {
            self.merge_keys(Vec::new(), false, true);
        }

        let new_matched_len = if self.keys_superseded_by_next_batch {
            0
        } else {
            self.keys.len() as u64
        };
        let page_scanned = request.batch_count.saturating_mul(request.masters.max(1) as u64);
        self.scanned_estimate = self.scanned_estimate.saturating_add(page_scanned).max(new_matched_len);

        let more = self.cursors.is_some() && within_filter_budget && self.scanned_len() < request.max_keys;
        if !more {
            self.scanning = false;
        }

        Some(RootPageOutcome {
            finished: done,
            has_more_cursors: self.cursors.is_some(),
            next_page_index: more.then_some(next_page),
            matched_exact_key,
            single_key: if !more { self.sole_loaded_key() } else { None },
        })
    }

    // --- Canonical folder SCAN state machine --------------------------------

    /// Starts (or short-circuits) lazy expansion scanning for canonical
    /// `folder_id` (no trailing separator).
    pub(super) fn begin_folder_scan(&mut self, folder_id: SharedString, env: FolderScanEnv<'_>) -> FolderScanAction {
        if folder_id.is_empty() || self.loaded_folders.contains(&folder_id) {
            return FolderScanAction::AlreadyLoaded;
        }
        if self
            .loaded_folders
            .iter()
            .any(|ancestor| folder_covers(ancestor.as_ref(), folder_id.as_ref(), env.separator))
        {
            self.loaded_folders.insert(folder_id);
            return FolderScanAction::ResolveTypesOnly;
        }
        if self.scan_completed {
            return FolderScanAction::GlobalCompleteResolveTypes;
        }
        self.scanning_folders.insert(folder_id.clone());
        FolderScanAction::StartScan(self.build_folder_page_request(folder_id, None, 0, 0, env))
    }

    /// Resumes an incomplete canonical folder scan from its saved cursors.
    pub(super) fn begin_load_more_folder(
        &mut self,
        folder_id: SharedString,
        env: FolderScanEnv<'_>,
    ) -> Option<FolderPageRequest> {
        let cursors = self.incomplete_folders.remove(&folder_id)?;
        self.scanning_folders.insert(folder_id.clone());
        Some(self.build_folder_page_request(folder_id, Some(cursors), 0, 0, env))
    }

    /// Clears cached keys and cursor progress for canonical `folder_id`, then
    /// starts a fresh Redis scan (preserving `scan_completed` across the
    /// refresh so global completion is restored once all folder refreshes end).
    pub(super) fn prepare_refresh_folder(
        &mut self,
        folder_id: &SharedString,
        env: FolderScanEnv<'_>,
    ) -> FolderScanAction {
        if folder_id.is_empty() {
            return FolderScanAction::AlreadyLoaded;
        }
        self.loaded_folders.retain(|loaded| {
            !folder_covers(folder_id.as_ref(), loaded.as_ref(), env.separator)
                && !folder_covers(loaded.as_ref(), folder_id.as_ref(), env.separator)
        });
        self.incomplete_folders
            .retain(|inc, _| !folder_covers(folder_id.as_ref(), inc.as_ref(), env.separator));
        self.forget_keys_where(|key| folder_owns_key(folder_id.as_ref(), key.as_ref(), env.separator));
        if std::mem::take(&mut self.scan_completed) || !self.complete_before_refresh.is_empty() {
            self.complete_before_refresh.insert(folder_id.clone());
        }
        self.begin_folder_scan(folder_id.clone(), env)
    }

    /// Applies one folder `SCAN` page reply if `request.epoch` still matches the
    /// current scan session.
    pub(super) fn apply_folder_page(
        &mut self,
        request: &FolderPageRequest,
        result: Result<FolderPageResult, ()>,
        env: FolderScanEnv<'_>,
    ) -> Option<FolderPageOutcome> {
        if self.scan_epoch != request.epoch {
            return None;
        }
        let Ok(page) = result else {
            self.scanning_folders.remove(&request.folder_id);
            return Some(FolderPageOutcome {
                tree_updated: true,
                next_request: None,
                finished: true,
                single_key: self.sole_loaded_key(),
            });
        };

        self.adaptive_count.record_round(page.elapsed);
        let done = page.cursors.iter().sum::<u64>() == 0;
        let batch_loaded = request.loaded + page.keys.len();
        let threshold = env.key_scan_count * SCAN_PREFIX_FILL_PERCENT / 100;
        let will_continue = !done && batch_loaded < threshold && request.iteration + 1 < SCAN_FILTERED_MAX_PAGES;

        let tree_updated = if !page.keys.is_empty() || !will_continue {
            let converted: Vec<(SharedString, SharedString, i64)> = page
                .keys
                .into_iter()
                .map(|(k, t, ttl)| (SharedString::from(k), SharedString::from(t), ttl))
                .collect();
            self.merge_keys(converted, false, false);
            true
        } else {
            false
        };

        let mut next_request = None;
        let mut finished = true;
        if done {
            self.loaded_folders.insert(request.folder_id.clone());
            self.incomplete_folders.remove(&request.folder_id);
            if self.complete_before_refresh.remove(&request.folder_id) && self.complete_before_refresh.is_empty() {
                self.scan_completed = true;
            }
        } else if will_continue {
            self.adaptive_count.set_max_count(env.key_scan_count as u64);
            self.adaptive_count.set_slowlog_threshold_us(env.slowlog_threshold_us);
            next_request = Some(FolderPageRequest {
                folder_id: request.folder_id.clone(),
                cursors: Some(page.cursors),
                pattern: request.pattern.clone(),
                type_arg: request.type_arg,
                name_filter: request.name_filter.clone(),
                batch_count: self.adaptive_count.count(),
                iteration: request.iteration + 1,
                loaded: batch_loaded,
                epoch: request.epoch,
            });
            finished = false;
        } else {
            self.incomplete_folders.insert(request.folder_id.clone(), page.cursors);
        }

        if finished {
            self.scanning_folders.remove(&request.folder_id);
        }

        Some(FolderPageOutcome {
            tree_updated,
            next_request,
            finished,
            single_key: if finished { self.sole_loaded_key() } else { None },
        })
    }

    /// Consumes saved folder IDs from before a manual refresh (`⌘R`) and
    /// returns those whose entire ancestor chain remains expanded on screen.
    pub(super) fn take_expanded_refresh_folders(
        &mut self,
        expanded_folders: &AHashSet<SharedString>,
        separator: &str,
        max_depth: usize,
    ) -> Vec<SharedString> {
        let folders = std::mem::take(&mut self.refresh_folders);
        if folders.is_empty() || self.scan_completed {
            return Vec::new();
        }
        let mut to_reload: Vec<SharedString> = folders
            .into_iter()
            .filter(|folder| {
                expanded_folders.contains(folder)
                    && folder_prefixes(folder.as_ref(), separator, max_depth)
                        .iter()
                        .all(|ancestor| expanded_folders.contains(ancestor.as_str()))
            })
            .collect();
        to_reload.sort_unstable();
        to_reload
    }

    // --- Auto-refresh state machine -----------------------------------------

    /// Captures parameters and `scan_epoch` for a background auto-refresh diff.
    pub(super) fn begin_auto_refresh(
        &mut self,
        key_scan_count: usize,
        masters: usize,
        slowlog_threshold_us: Option<i64>,
    ) -> AutoRefreshRequest {
        self.adaptive_count.set_max_count(key_scan_count as u64);
        self.adaptive_count.set_slowlog_threshold_us(slowlog_threshold_us);
        let adaptive_cap = self.adaptive_count.count() as usize;
        let count = (self.keys.len().max(key_scan_count) / masters.max(1)).clamp(1, adaptive_cap.max(1));
        AutoRefreshRequest {
            epoch: self.scan_epoch,
            effective_mode: self.query.effective_mode(),
            keyword: self.query.keyword(),
            pattern: self.query.scan_pattern(),
            type_arg: self.query.scan_type_arg(),
            name_filter: self.query.compiled_regex().cloned(),
            count,
        }
    }

    /// Applies an auto-refresh scan sample when `epoch` matches the active
    /// query session and no manual refresh is pending.
    pub(super) fn apply_auto_refresh(
        &mut self,
        epoch: u64,
        with_ttl: bool,
        complete: bool,
        scanned: Vec<(String, String, i64)>,
        elapsed: Duration,
    ) -> Option<AutoRefreshOutcome> {
        if self.scan_epoch != epoch || self.keys_superseded_by_next_batch {
            return None;
        }
        self.adaptive_count.record_round(elapsed);
        let seen: AHashSet<&str> = scanned.iter().map(|(k, _, _)| k.as_str()).collect();
        let removed: Vec<SharedString> = if complete {
            self.keys
                .keys()
                .filter(|k| !seen.contains(k.as_ref()))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let mut add = Vec::new();
        let mut new_ttls = Vec::new();
        for (key, key_type, ttl) in scanned {
            if !self.keys.contains_key(key.as_str()) {
                add.push((SharedString::from(key), SharedString::from(key_type), ttl));
            } else if with_ttl
                && self
                    .key_ttls
                    .get(key.as_str())
                    .is_none_or(|old| format_ttl_chip(*old) != format_ttl_chip(ttl))
            {
                new_ttls.push((SharedString::from(key), ttl));
            }
        }
        let has_changes = !removed.is_empty() || !add.is_empty() || !new_ttls.is_empty();
        if has_changes {
            for key in &removed {
                self.forget_key(key);
            }
            if !new_ttls.is_empty() {
                self.key_ttls.extend(new_ttls);
            }
            if add.is_empty() {
                self.renew_tree_id();
            } else {
                self.extend(add);
            }
        }
        Some(AutoRefreshOutcome { removed, has_changes })
    }

    // --- Semantic key & TTL mutations ---------------------------------------

    /// Returns the cached type of `key` and ensures an entry exists for it in
    /// the key tree before loading its value.
    pub(super) fn note_key_selected(&mut self, key: &SharedString) -> KeyType {
        let tree_type = self.keys.get(key).copied().unwrap_or(KeyType::Unknown);
        if !self.keys.contains_key(key) {
            self.keys.insert(key.clone(), KeyType::Unknown);
        }
        tree_type
    }

    /// Updates cached type and TTL after loading a key's value.
    ///
    /// Preserves the `keep-expired-keys-in-tree` invariant: when a key returns
    /// expired/missing (`TTL -2`), its row and previously known type stay in the
    /// key tree untouched.
    pub(super) fn note_value_loaded(
        &mut self,
        key: &SharedString,
        key_type: KeyType,
        expired: bool,
        ttl_secs: Option<i64>,
        sync_ttl: bool,
    ) -> bool {
        let mut tree_changed = false;
        if !expired {
            tree_changed = if let Some(existing) = self.keys.get_mut(key) {
                if *existing != key_type {
                    *existing = key_type;
                    true
                } else {
                    false
                }
            } else {
                self.keys.insert(key.clone(), key_type);
                true
            };
        }
        if sync_ttl && let Some(ttl) = ttl_secs {
            tree_changed |= self.sync_tree_ttl(key, ttl, true);
        }
        if tree_changed {
            self.renew_tree_id();
        }
        tree_changed
    }

    /// Applies resolved types for keys whose type was previously `Unknown`.
    pub(super) fn fill_resolved_types(&mut self, resolved: Vec<(SharedString, String)>) -> bool {
        if resolved.is_empty() {
            return false;
        }
        for (key, key_type) in resolved {
            if let Some(existing) = self.keys.get_mut(&key) {
                *existing = KeyType::from(key_type.as_ref());
            }
        }
        self.renew_tree_id();
        true
    }

    /// Inserts or updates a newly created key along with its type and TTL, and
    /// bumps `key_tree_id`.
    pub(super) fn insert_key(&mut self, key: SharedString, key_type: KeyType, ttl_secs: i64) {
        self.keys.insert(key.clone(), key_type);
        self.key_ttls.insert(key, ttl_secs);
        self.renew_tree_id();
    }

    /// Inserts `key` with `key_type` and `ttl_secs` only when it is not already
    /// present in the tree. Returns `true` if inserted.
    pub(super) fn insert_key_if_absent(&mut self, key: SharedString, key_type: KeyType, ttl_secs: i64) -> bool {
        if self.keys.contains_key(&key) {
            return false;
        }
        self.insert_key(key, key_type, ttl_secs);
        true
    }

    /// Moves a renamed key's type and cached TTL from `old` to `new`.
    pub(super) fn rename_key(&mut self, old: &SharedString, new: SharedString) {
        if let Some(kt) = self.keys.get(old).copied() {
            self.keys.insert(new.clone(), kt);
        }
        self.keys.remove(old);
        if let Some(ttl) = self.key_ttls.remove(old) {
            self.key_ttls.insert(new, ttl);
        }
        self.renew_tree_id();
    }

    /// Writes `ttl_secs` into `key_ttls` when TTL chips are enabled and the
    /// rendered chip label would change. Does not renew `key_tree_id`.
    pub(super) fn sync_tree_ttl(&mut self, key: &SharedString, ttl_secs: i64, enabled: bool) -> bool {
        if !enabled {
            return false;
        }
        let changed = self
            .key_ttls
            .get(key)
            .is_none_or(|old| format_ttl_chip(*old) != format_ttl_chip(ttl_secs));
        if !changed {
            return false;
        }
        self.key_ttls.insert(key.clone(), ttl_secs);
        true
    }

    /// Updates `key_ttls` via [`Self::sync_tree_ttl`] and renews `key_tree_id` if
    /// the rendered TTL chip changed.
    pub(super) fn apply_tree_ttl(&mut self, key: &SharedString, ttl_secs: i64, enabled: bool) -> bool {
        if self.sync_tree_ttl(key, ttl_secs, enabled) {
            self.renew_tree_id();
            true
        } else {
            false
        }
    }

    /// Applies a batch of TTL updates (optionally only to keys already carrying
    /// a cached TTL entry) and renews `key_tree_id`.
    pub(super) fn apply_batch_ttls(&mut self, entries: &[(SharedString, i64)], only_existing: bool) {
        for (key, new_ttl) in entries {
            if !only_existing || self.key_ttls.contains_key(key.as_str()) {
                self.key_ttls.insert(key.clone(), *new_ttl);
            }
        }
        self.renew_tree_id();
    }

    /// Merges discovered keys into the loaded set while preserving known types
    /// over `Unknown` and updating cached TTLs.
    pub(super) fn extend(&mut self, keys: Vec<(SharedString, SharedString, i64)>) {
        let keep_waiting = keys.is_empty() && self.cursors.is_some();
        self.merge_keys(keys, keep_waiting, true);
    }

    /// Removes one key and its cached TTL.
    pub(super) fn forget_key(&mut self, key: &SharedString) {
        self.keys.remove(key);
        self.key_ttls.remove(key);
    }

    /// Removes every loaded key (and its cached TTL) matched by `gone`.
    pub(super) fn forget_keys_where(&mut self, gone: impl Fn(&SharedString) -> bool) {
        let doomed: Vec<SharedString> = self.keys.keys().filter(|key| gone(key)).cloned().collect();
        for key in &doomed {
            self.keys.remove(key);
            self.key_ttls.remove(key);
        }
    }

    /// Clears every loaded key and cached TTL after a database flush.
    pub(super) fn clear_all_keys(&mut self) {
        self.keys.clear();
        self.key_ttls = LoadedKeyTtls::default();
        self.renew_tree_id();
    }

    /// Bumps the opaque tree version identifier so observers rebuild rows.
    pub(super) fn renew_tree_id(&mut self) {
        self.key_tree_id = Uuid::now_v7().to_string().into();
    }

    // --- Test helpers (crate-only, preserving field privacy) -----------------

    #[cfg(test)]
    pub(super) fn key_type(&self, key: &SharedString) -> Option<KeyType> {
        self.keys.get(key).copied()
    }

    #[cfg(test)]
    pub(super) fn start_root_scan(&mut self, keyword: SharedString, keep_rows: bool) {
        self.reset_for_query(keyword, keep_rows);
        self.scanning = true;
    }

    #[cfg(test)]
    pub(super) fn set_scan_completed_for_test(&mut self, completed: bool) {
        self.scan_completed = completed;
    }

    #[cfg(test)]
    pub(super) fn set_scanned_estimate_for_test(&mut self, scanned: u64) {
        self.scanned_estimate = scanned;
    }

    #[cfg(test)]
    pub(super) fn set_scanning_for_test(&mut self, scanning: bool) {
        self.scanning = scanning;
    }

    #[cfg(test)]
    pub(super) fn set_cursors_for_test(&mut self, cursors: Option<Vec<u64>>) {
        self.cursors = cursors;
    }

    #[cfg(test)]
    pub(super) fn scan_times_for_test(&self) -> usize {
        self.scan_times
    }

    #[cfg(test)]
    pub(super) fn supersede_pending_for_test(&self) -> bool {
        self.keys_superseded_by_next_batch
    }

    #[cfg(test)]
    pub(super) fn scanned_len_for_test(&self) -> usize {
        self.scanned_len()
    }

    #[cfg(test)]
    pub(super) fn seed_loaded_folders_for_test(&mut self, folders: Vec<SharedString>) {
        self.loaded_folders.extend(folders);
    }

    #[cfg(test)]
    pub(super) fn loaded_folder_count_for_test(&self) -> usize {
        self.loaded_folders.len()
    }

    #[cfg(test)]
    pub(super) fn refresh_folder_count_for_test(&self) -> usize {
        self.refresh_folders.len()
    }

    // --- Internal helpers ---------------------------------------------------

    fn scanned_len(&self) -> usize {
        if self.keys_superseded_by_next_batch {
            0
        } else {
            self.keys.len()
        }
    }

    fn sole_loaded_key(&self) -> Option<SharedString> {
        if self.keys.len() == 1 {
            self.keys.keys().next().cloned()
        } else {
            None
        }
    }

    fn folder_prefix_str(folder_id: &str, separator: &str) -> String {
        if separator.is_empty() || folder_id.is_empty() {
            folder_id.to_string()
        } else {
            format!("{folder_id}{separator}")
        }
    }

    fn folder_scan_pattern(folder_id: &str, separator: &str) -> String {
        let prefix = Self::folder_prefix_str(folder_id, separator);
        format!("{}*", escape_glob(&prefix))
    }

    fn build_folder_page_request(
        &mut self,
        folder_id: SharedString,
        cursors: Option<Vec<u64>>,
        iteration: usize,
        loaded: usize,
        env: FolderScanEnv<'_>,
    ) -> FolderPageRequest {
        self.adaptive_count.set_max_count(env.key_scan_count as u64);
        self.adaptive_count.set_slowlog_threshold_us(env.slowlog_threshold_us);
        FolderPageRequest {
            pattern: Self::folder_scan_pattern(folder_id.as_ref(), env.separator),
            folder_id,
            cursors,
            type_arg: self.query.scan_type_arg(),
            name_filter: self.query.compiled_regex().cloned(),
            batch_count: self.adaptive_count.count(),
            iteration,
            loaded,
            epoch: self.scan_epoch,
        }
    }

    fn merge_keys(
        &mut self,
        keys: Vec<(SharedString, SharedString, i64)>,
        keep_waiting: bool,
        consume_supersede: bool,
    ) {
        let superseded = if !consume_supersede || keep_waiting {
            false
        } else {
            std::mem::take(&mut self.keys_superseded_by_next_batch)
        };
        if superseded {
            self.keys.clear();
            self.key_ttls = LoadedKeyTtls::default();
        }
        let mut insert_count = 0;

        for (key, key_type, ttl_secs) in keys {
            let kt = KeyType::from(key_type.as_ref());
            match self.keys.insert(key.clone(), kt) {
                None => insert_count += 1,
                Some(existing) if existing != KeyType::Unknown && existing != kt => {
                    self.keys.insert(key.clone(), existing);
                }
                Some(_) => {}
            }
            self.key_ttls.insert(key, ttl_secs);
        }

        if insert_count != 0 || superseded {
            self.renew_tree_id();
        }
    }
}
