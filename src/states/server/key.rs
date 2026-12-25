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
    LoadedKeyTtls, LoadedKeys, ServerEvent, ServerTask, ZedisServerState,
    value::{KeyType, RedisValue, RedisValueStatus},
};
#[cfg(test)]
use crate::connection::HeatMetric;
use crate::connection::{Capability, ServerCommand, ServerDb, key_types, scan_page, snapshot_key};
use crate::db::{
    TRASH_MAX_BULK_KEYS, TRASH_MAX_PAYLOAD, TRASH_MAX_VALUE_MEMORY, TrashEntry, get_recent_keys_manager,
    recent_keys_scope,
};
use crate::states::{QueryMode, ZedisGlobalStore, trash_store};
use crate::{
    error::Error,
    helpers::{escape_glob, folder_prefixes, format_ttl_chip, unix_ts, unix_ts_millis},
};
use ahash::AHashSet;
use gpui::{SharedString, prelude::*};
use regex::Regex;
use std::sync::Arc;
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

/// What one auto-refresh round changes: keys to add, keys to take out, and
/// new TTLs for keys already loaded.
struct AutoRefreshPlan {
    add: Vec<(SharedString, SharedString, i64)>,
    remove: Vec<SharedString>,
    ttls: Vec<(SharedString, i64)>,
}

/// Per-page cursor/position state threaded through the recursive
/// [`ZedisServerState::scan_prefix_page`] loop (grouped so the function
/// stays under clippy's argument-count limit).
struct ScanPrefixPage {
    /// SCAN cursors to resume from; `None` on the first page.
    cursors: Option<Vec<u64>>,
    /// Zero-based page index within this batch (caps at `SCAN_PREFIX_MAX_PAGES`).
    iteration: usize,
    /// Matched keys accumulated so far in this batch.
    loaded: usize,
    /// Scan-session epoch captured at launch. A mismatch on completion means
    /// the tree was reset (re-search / filter change) and the page is stale.
    epoch: u64,
}

/// Best-effort stash of a key into the recycle bin before deletion: its
/// `DUMP` and `PTTL`, kept for 24h by `trash_store` — the local database,
/// or the bridge. Every failure path only warns and falls through to a
/// permanent delete — the bin must never turn a working delete into an
/// error.
/// Oversized payloads (> [`TRASH_MAX_PAYLOAD`]) are skipped: the bin is a
/// safety net for fat-finger deletes, not a big-key backup store.
async fn stash_key_to_trash(at: &ServerDb, key: &str) {
    let Some(snapshot) = snapshot_key(at, key, TRASH_MAX_VALUE_MEMORY, TRASH_MAX_PAYLOAD).await else {
        return;
    };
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

/// Hard ceiling on the per-page target after the per-master multiplier, so a
/// large cluster can't try to pull (and client-side tree-build) an unbounded
/// batch in a single load. "Load more" still fetches keys beyond this.
const SCAN_RESULT_MAX_CAP: usize = 100_000;

/// Max SCAN pages a single prefix-scan batch runs before pausing for a
/// "Load more" click. Keeps a sparse prefix (few matches per page) from
/// scanning the whole keyspace in one go.
const SCAN_PREFIX_MAX_PAGES: usize = 15;

/// A prefix-scan batch stops early once it has matched at least this percent
/// of `key_scan_count` keys — enough to fill the view — instead of running the
/// full page budget.
const SCAN_PREFIX_FILL_PERCENT: usize = 80;

/// Collects up to `2000` direct child keys under `prefix` whose [`KeyType`] is
/// still [`KeyType::Unknown`].
///
/// When `prefix` is non-empty, seeks directly into the sorted [`LoadedKeys`]
/// B-tree via `OrdMap::range` (`O(log N + K_prefix)`) instead of scanning the
/// entire loaded keyspace on the UI thread.
fn unknown_keys_at_level(loaded: &LoadedKeys, prefix: &SharedString, separator: &str) -> Vec<SharedString> {
    if prefix.is_empty() {
        let count = loaded.len();
        return loaded
            .iter()
            .filter_map(|(key, value)| {
                if *value != KeyType::Unknown {
                    return None;
                }
                (count < 1000 || !key.contains(separator)).then(|| key.clone())
            })
            .take(2000)
            .collect();
    }

    let pfx = prefix.as_str();
    loaded
        .range(prefix.clone()..)
        .take_while(|(key, _)| key.starts_with(pfx))
        .filter_map(|(key, value)| {
            if *value != KeyType::Unknown {
                return None;
            }
            let suffix = key.strip_prefix(pfx)?;
            (!suffix.contains(separator)).then(|| key.clone())
        })
        .take(2000)
        .collect()
}

impl ZedisServerState {
    /// Fills the type of keys that are currently loaded but have an unknown type.
    ///
    /// This is typically used when expanding a directory in the key tree view.
    /// It filters keys based on the prefix and ensures we only query keys at the current level.
    fn fill_key_types(&mut self, prefix: Option<SharedString>, cx: &mut Context<Self>) {
        let binding = prefix.unwrap_or_default();
        let keys = unknown_keys_at_level(&self.scan.keys, &binding, self.key_separator());
        debug!(prefix = binding.as_str(), size = keys.len(), "fill key types");
        if keys.is_empty() {
            return;
        }
        let at = self.at();
        // Spawn a background task to fetch types
        self.spawn(
            ServerTask::FillKeyTypes,
            move || async move {
                let names: Vec<String> = keys.iter().map(|key| key.to_string()).collect();
                let types = key_types(&at, names).await?;
                Ok(keys.into_iter().zip(types).collect::<Vec<(SharedString, String)>>())
            },
            move |this, result, cx| {
                if let Ok(types) = result {
                    // Update local state with fetched types
                    for (key, value) in types {
                        if let Some(k) = this.scan.keys.get_mut(&key) {
                            *k = KeyType::from(value.as_str());
                        }
                    }
                    // Trigger UI update by changing the tree ID
                    this.scan.renew_tree_id();
                }
                cx.notify();
            },
            cx,
        );
    }
    /// Internal function to scan keys from Redis.
    ///
    /// It handles pagination via cursors and recursive calls to fetch more data
    /// if the result set is too small.
    pub(crate) fn scan_keys(&mut self, server_id: SharedString, keyword: SharedString, cx: &mut Context<Self>) {
        let at = self.at();
        // Guard clause: ignore if the context has changed (e.g., switched server)
        if self.server_id != server_id || self.scan.keyword != keyword {
            return;
        }
        let cursors = self.scan.cursors.clone();
        let processing_server = server_id.clone();
        let processing_keyword = keyword.clone();
        let key_scan_count = self.key_scan_count();
        self.scan.adaptive_count.set_max_count(key_scan_count as u64);
        self.scan
            .adaptive_count
            .set_slowlog_threshold_us(self.readings.slowlog_slower_than_us());
        let batch_count = self.scan.adaptive_count.count();
        let with_ttl = self.show_key_tree_ttl();
        // First-page load follows the user's "Per Scan" setting: one batch of
        // `key_scan_count` keys per cluster master (each master returns ~that
        // many in a single SCAN round), capped so a large cluster can't pull an
        // unbounded batch at once. `scan_times` grows the target by one batch
        // on each "load more". Standalone => masters = 1.
        let masters = self.facts.nodes().0.max(1);
        let per_page = key_scan_count.saturating_mul(masters).min(SCAN_RESULT_MAX_CAP);
        let max = (self.scan.scan_times + 1) * per_page;
        // Describe this scan round in the task log: per-round COUNT and how many
        // keys are already loaded (the effective offset into the overall scan),
        // plus the match pattern when a keyword filter is active.
        let offset = self.scan.scanned_len();
        // A regex keyword has no glob to send: the scan asks for every name
        // and `name_filter` narrows each page as it arrives.
        let name_filter = self.name_filter();
        let keyword = if self.regex_keyword() {
            SharedString::default()
        } else {
            keyword
        };
        let scan_arg = if keyword.is_empty() {
            format!("count={batch_count} offset={offset}")
        } else {
            format!("match=*{keyword}* count={batch_count} offset={offset}")
        };
        let type_arg = self.scan.type_filter.and_then(|t| t.scan_type_name());
        // The scan session this page belongs to: a type filter, a refresh or
        // a new search starts another (`reset_scan` bumps it) without
        // necessarily changing the keyword.
        let epoch = self.scan.scan_epoch;
        self.spawn_with_arg(
            ServerTask::ScanKeys,
            scan_arg,
            move || async move {
                let pattern = Self::keyword_scan_pattern(&keyword, false, false);
                let started = Instant::now();
                let page = scan_page(
                    &at,
                    cursors,
                    &pattern,
                    batch_count,
                    with_ttl,
                    type_arg,
                    name_filter.as_ref(),
                )
                .await?;
                Ok((page, started.elapsed()))
            },
            move |this, result, cx| {
                // Abandon a page from another scan session — a stale page
                // would inject the previous query's keys into the current
                // tree, write its cursors over the new scan's (so the old
                // chain's end marked the new scan complete) and carry on
                // paging beside it. The keyword alone misses a type filter
                // or a refresh, which keep it; the epoch does not.
                // (Server/db switches are already filtered out by
                // spawn_with_arg's stale guard.)
                if this.scan.keyword != processing_keyword || this.scan.scan_epoch != epoch {
                    return;
                }
                let mut should_select_processing_key = false;
                let mut finished = false;
                match result {
                    Ok(((cursors, keys), elapsed)) => {
                        let baseline_rtt = this
                            .redis_info()
                            .map(|info| info.metrics.latency_ms)
                            .filter(|&ms| ms > 0)
                            .map(std::time::Duration::from_millis);
                        // Each non-empty scan page makes 2 round-trips (`SCAN` + `TYPE`/`TTL` pipeline).
                        let round_trips = if keys.is_empty() { 1 } else { 2 };
                        this.scan
                            .adaptive_count
                            .record_round_with_rtt(elapsed, baseline_rtt, round_trips);
                        should_select_processing_key = keys.iter().any(|(k, _, _)| k == &processing_keyword);
                        debug!("cursors: {cursors:?}, keys count: {}", keys.len());
                        // Check if scan is complete (all cursors returned to 0)
                        if cursors.iter().sum::<u64>() == 0 {
                            this.scan.scan_completed = true;
                            finished = true;
                            this.scan.cursors = None;
                        } else {
                            this.scan.cursors = Some(cursors);
                        }
                        this.extend_keys(
                            keys.into_iter()
                                .map(|(k, t, ttl)| (SharedString::from(k), SharedString::from(t), ttl))
                                .collect(),
                        );
                    }
                    Err(_) => {
                        this.scan.cursors = None;
                        // A refresh keeps the rows until its first batch
                        // lands; with no batch coming they stay. Left set,
                        // the flag silenced every auto-refresh and let the
                        // next folder expand replace the tree with that
                        // folder alone.
                        this.scan.keys_superseded_by_next_batch = false;
                        this.scan.refresh_prefixes.clear();
                    }
                };
                // Keep paging until this round's target is loaded or the scan
                // is done. Decided — and `scanning` put back — before the
                // events go out, so whoever redraws on them (the status bar's
                // Load more, the tree's loading pill) sees the round's end in
                // the same frame; and `KeyScanFinished` goes out after the
                // last page is merged, so its handlers read the final key set.
                let more = this.scan.cursors.is_some() && this.scan.scanned_len() < max;
                if !more {
                    this.scan.scanning = false;
                }
                if finished {
                    cx.emit(ServerEvent::KeyScanFinished);
                }
                if this.scan.cursors.is_some() {
                    cx.emit(ServerEvent::KeyScanPaged);
                }
                cx.emit(ServerEvent::KeyTreeUpdated);
                if should_select_processing_key {
                    this.select_key(processing_keyword.clone(), cx);
                }
                if more {
                    this.scan_keys(processing_server, processing_keyword, cx);
                    return cx.notify();
                }
                cx.notify();
                if this.scan.keys.len() == 1
                    && let Some(key) = this.scan.keys.keys().next()
                    && *key != this.open.key.clone().unwrap_or_default()
                {
                    this.select_key(key.clone(), cx);
                }
            },
            cx,
        );
    }
    /// The `MATCH` a keyword scans with.
    ///
    /// The keyword is text a key contains (or starts with, in prefix mode):
    /// the tree filters what comes back by plain substring, so the glob is
    /// escaped to mean the same. Unescaped, `cache[v2]` asked the server for
    /// a character class, and `user:*:profile` for a wildcard whose matches
    /// the substring filter then threw away — an empty tree either way. A
    /// regex keyword has no glob: it scans everything and
    /// [`Self::compile_name_filter`] narrows what comes back.
    fn keyword_scan_pattern(keyword: &str, prefix: bool, regex: bool) -> String {
        if keyword.is_empty() || regex {
            return "*".to_string();
        }
        let escaped = escape_glob(keyword);
        if prefix {
            format!("{escaped}*")
        } else {
            format!("*{escaped}*")
        }
    }

    /// The mode a keyword is searched in.
    ///
    /// A regex has one way to the server — scan every name and narrow them
    /// here — whichever of the three modes the box was left in. Sent as a
    /// prefix it is a glob (`MATCH ^user:\d+*`) that matches nothing, and
    /// looked up exactly it is a key name nobody has: the tree said "No keys
    /// found" for keys that were there, under a box that showed the regex
    /// icon and no trace of the mode still deciding (#167).
    fn resolve_query_mode(mode: QueryMode, regex: bool) -> QueryMode {
        if regex { QueryMode::All } else { mode }
    }

    /// [`Self::resolve_query_mode`] for the box as it is now — what the
    /// tree's own wording has to follow, too.
    pub fn keyword_query_mode(&self) -> QueryMode {
        Self::resolve_query_mode(self.scan.query_mode, self.regex_keyword())
    }

    /// The regex a scan narrows the listed names by: the keyword, when the
    /// box is read as one.
    ///
    /// Narrowed as the pages arrive rather than once they are loaded, so
    /// that "enough keys loaded" counts matches. Counting every name the
    /// server listed stopped the scan after one page of the keyspace, and a
    /// match anywhere past it was "No keys found" under a menu item that
    /// says the regex scans everything. A pattern that does not compile
    /// narrows nothing — the tree reports it and keeps showing the keys.
    fn compile_name_filter(keyword: &str, regex: bool) -> Option<Regex> {
        if !regex || keyword.is_empty() {
            return None;
        }
        Regex::new(keyword).ok()
    }

    fn name_filter(&self) -> Option<Regex> {
        Self::compile_name_filter(&self.scan.keyword, self.regex_keyword())
    }

    /// What an auto-refresh round changes in the loaded key set.
    ///
    /// Additions are always safe: a key the server just listed exists.
    /// Removals are only safe when `complete` — the round's cursors all came
    /// back at 0, so the server has listed *everything* matching and a key
    /// absent from the result really is gone. One `SCAN` round is a hint,
    /// not an enumeration: `COUNT` is advisory and `MATCH` filters *after*
    /// the round is drawn, so on any keyspace bigger than a round the result
    /// is a sample. Diffing against a sample deleted live keys from the tree,
    /// and it did so precisely on the large databases where auto-refresh is
    /// most used.
    ///
    /// `ttls` is the loaded TTL map when the tree shows TTLs (`None` when
    /// the round asked for none): a key already loaded gets its new TTL when
    /// its chip would read differently, since the chip does not count down
    /// by itself and otherwise kept the first scan's number for good.
    fn plan_auto_refresh(
        complete: bool,
        scanned: Vec<(String, String, i64)>,
        loaded: &LoadedKeys,
        ttls: Option<&LoadedKeyTtls>,
    ) -> AutoRefreshPlan {
        let seen: AHashSet<&str> = scanned.iter().map(|(k, _, _)| k.as_str()).collect();
        let remove = if complete {
            loaded.keys().filter(|k| !seen.contains(k.as_ref())).cloned().collect()
        } else {
            Vec::new()
        };
        let mut add = Vec::new();
        let mut new_ttls = Vec::new();
        for (key, key_type, ttl) in scanned {
            if !loaded.contains_key(key.as_str()) {
                add.push((SharedString::from(key), SharedString::from(key_type), ttl));
            } else if let Some(ttls) = ttls
                && ttls
                    .get(key.as_str())
                    .is_none_or(|old| format_ttl_chip(*old) != format_ttl_chip(ttl))
            {
                new_ttls.push((SharedString::from(key), ttl));
            }
        }
        AutoRefreshPlan {
            add,
            remove,
            ttls: new_ttls,
        }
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

    pub fn handle_auto_refresh(&mut self, keyword: SharedString, cx: &mut Context<Self>) {
        // Nobody is looking: a background tab, or an app left unattended
        // (`pacing::unattended`). The heartbeat and the sampling panels stop
        // for that already (ADR 5); a key tree refresh is a SCAN plus a TYPE
        // and a TTL per key, on a server that may bill every one of them.
        if self.is_background() {
            return;
        }
        let query_mode = self.keyword_query_mode();
        if query_mode == QueryMode::Exact {
            self.select_key(keyword, cx);
            return;
        }
        // The same MATCH the scan that filled the tree sent. Anything else
        // diffs the tree against another question: a regex keyword spelled
        // as a glob matched nothing, so a round that walked the keyspace
        // emptied the tree; an unescaped prefix put `user1:…` in for
        // `user[1]:` and took the real `user[1]:…` keys out.
        let pattern = Self::keyword_scan_pattern(&keyword, query_mode == QueryMode::Prefix, self.regex_keyword());
        let name_filter = Self::compile_name_filter(&keyword, self.regex_keyword());
        let at = self.at();
        // Refresh roughly the keys currently shown, spread across cluster
        // masters (first_scan sends COUNT=count to *each* master), so
        // auto-refresh keeps the loaded view fresh instead of pulling a fixed
        // 10k-per-master batch — which ignored "Per Scan" and ballooned the
        // tree to 10000×masters on a multi-master cluster. Floored at one
        // "Per Scan" batch so a tiny view still re-scans sensibly, and capped
        // at one per master: a view grown by "Load more" to 500k keys asked
        // each master for `SCAN … COUNT 500000` — one command walking half a
        // million slots on the server's main thread — then a TYPE and a TTL
        // for each key it returned, every interval. Past that size a round
        // is a sample: new keys still appear, and removals wait for a round
        // that covers the keyspace (`plan_auto_refresh`).
        let key_scan_count = self.key_scan_count();
        self.scan.adaptive_count.set_max_count(key_scan_count as u64);
        self.scan
            .adaptive_count
            .set_slowlog_threshold_us(self.readings.slowlog_slower_than_us());
        let adaptive_cap = self.scan.adaptive_count.count() as usize;
        let with_ttl = self.show_key_tree_ttl();
        let masters = self.facts.nodes().0.max(1);
        let count = (self.scan.keys.len().max(key_scan_count) / masters).clamp(1, adaptive_cap.max(1));
        let type_arg = self.scan.type_filter.and_then(|t| t.scan_type_name());
        self.spawn_with_arg(
            ServerTask::AutoRefresh,
            pattern.clone(),
            move || async move {
                let started = Instant::now();
                let page = scan_page(
                    &at,
                    None,
                    &pattern,
                    count as u64,
                    with_ttl,
                    type_arg,
                    name_filter.as_ref(),
                )
                .await?;
                Ok((page, started.elapsed()))
            },
            move |this, result, cx| {
                // This refresh diffs against the live key set and *removes*
                // keys missing from its result. If the active filter changed
                // while it was in flight, its result is for the old pattern —
                // abandon it so it can't delete keys that match the new one.
                // (`keyword` tracks `self.keyword`, set together in
                // handle_filter; server/db switches are handled upstream.)
                if this.scan.keyword != keyword {
                    return;
                }
                // A manual refresh is mid-flight and the rows on screen are
                // the ones it is about to replace wholesale. This result is a
                // *diff* against them, so feeding it through `extend_keys`
                // would spend the supersede on a handful of keys and empty
                // the tree down to them. The re-scan re-reads everything
                // anyway — drop this round.
                if this.scan.keys_superseded_by_next_batch {
                    return;
                }
                if let Ok(((cursors, keys), elapsed)) = result {
                    this.scan.adaptive_count.record_round(elapsed);
                    // Whether this round walked the whole keyspace: every
                    // master's cursor back at 0, the same test `scan_keys`
                    // uses. Only then is "absent from the result" the same
                    // thing as "gone from the server".
                    let complete = cursors.iter().sum::<u64>() == 0;
                    let AutoRefreshPlan {
                        add: keys_to_add,
                        remove: keys_to_remove,
                        ttls: new_ttls,
                    } = Self::plan_auto_refresh(
                        complete,
                        keys,
                        &this.scan.keys,
                        with_ttl.then_some(&this.scan.key_ttls),
                    );

                    let has_changes = !keys_to_remove.is_empty() || !keys_to_add.is_empty() || !new_ttls.is_empty();
                    debug!(
                        keys_to_remove = keys_to_remove.len(),
                        keys_to_add = keys_to_add.len(),
                        new_ttls = new_ttls.len(),
                        has_changes,
                        "auto refresh",
                    );

                    if has_changes {
                        // Remove old keys
                        for key in &keys_to_remove {
                            this.scan.forget_key(key);
                        }
                        if !new_ttls.is_empty() {
                            this.scan.key_ttls.extend(new_ttls);
                        }

                        // Add new keys
                        if keys_to_add.is_empty() {
                            this.scan.renew_tree_id();
                        } else {
                            this.extend_keys(keys_to_add);
                        }
                        // The key tree rebuilds on this event and on nothing
                        // else: no view observes this entity, so `notify`
                        // alone only repaints rows that were already built.
                        // Without it an auto-refresh kept the key set current
                        // and the panel kept showing the previous one, until
                        // something unrelated (a scan page, opening a key)
                        // happened to rebuild — which is to say the feature
                        // did nothing most of the time.
                        cx.emit(ServerEvent::KeyTreeUpdated);
                        cx.notify();
                    }
                }
            },
            cx,
        );
    }
    /// Run the key tree's query: the keyword the user typed, under the
    /// current mode — [`Self::keyword_query_mode`], which a regex keyword
    /// overrides.
    ///
    /// `refresh` says this asks the *same* question the tree is already
    /// showing (⌘R, the ⋯ menu's Reload), so the rows stay up while the scan
    /// runs and the first batch replaces them — see
    /// [`ZedisServerState::begin_refresh_scan`]. An exact lookup is never
    /// refreshed that way: `select_key` inserts its one key directly and
    /// never reaches `extend_keys`, so nothing would ever take the old rows
    /// out.
    pub fn handle_filter(&mut self, keyword: SharedString, refresh: bool, cx: &mut Context<Self>) {
        match self.keyword_query_mode() {
            QueryMode::Prefix => {
                self.begin_or_reset_scan(refresh, cx);
                // Record what the tree is now showing. `scan_prefix` cannot do
                // this itself — a folder expand calls it with a folder's
                // prefix, which is not what the user asked for — so only the
                // whole-tree query sets it. Without it `keyword` stayed empty
                // through a prefix search and three things read that emptiness
                // as "no filter": the `KeyScanStarted` subscriber wiped the
                // search box to match, auto-refresh re-scanned `*` and poured
                // unrelated keys into the tree every interval, and the status
                // bar's Load more scanned unfiltered.
                self.scan.keyword = keyword.clone();
                // Same reason for the tree-wide scanning flag: a folder expand
                // drives the per-prefix spinner, which is the right scope for
                // it, but a whole-tree query has no folder row to spin and the
                // toolbar reads this one. Safe to set here and nowhere else in
                // `scan_prefix`: the reset just above empties `loaded_prefixes`
                // and clears `scan_completed`, so none of that method's early
                // returns can fire and `scan_prefix_page` always runs to a
                // `finished` round that puts it back.
                self.scan.scanning = true;
                self.scan_prefix(keyword, cx);
            }
            QueryMode::Exact => {
                self.reset_scan(cx);
                self.select_key(keyword, cx);
            }
            _ => {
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
        self.scan.type_filter = type_filter;
        let keyword = self.scan.keyword.clone();
        // A different type filter is a different question: the rows on screen
        // are the wrong ones and go at once.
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
        self.reset_scan(cx);
        self.start_scan(keyword, cx);
    }

    /// The scan itself, with the reset already done by the caller (which
    /// chose whether the old rows stay up meanwhile).
    fn start_scan(&mut self, keyword: SharedString, cx: &mut Context<Self>) {
        self.scan.scanning = true;
        self.scan.keyword = keyword.clone();
        cx.emit(ServerEvent::KeyScanStarted);
        cx.notify();
        self.scan_keys(self.server_id.clone(), keyword, cx);
    }
    /// Loads the next batch of keys (pagination).
    pub fn scan_next(&mut self, cx: &mut Context<Self>) {
        // A round already in flight would be a second paging chain over the
        // same cursors, and each press grew the target a batch more.
        if self.scan.scan_completed || self.scan.scanning {
            return;
        }
        // Refused here rather than inside the spawn: nothing would come back
        // to put `scanning` down again, and the tree's search waits on it.
        if self.refuse_while_offline(cx) {
            return;
        }
        self.scan.scanning = true;
        self.scan.scan_times += 1;
        self.scan_keys(self.server_id.clone(), self.scan.keyword.clone(), cx);
        cx.notify();
    }
    /// Scans keys matching a specific prefix.
    ///
    /// Optimized for populating directory-like structures in the key view.
    pub fn scan_prefix(&mut self, prefix: SharedString, cx: &mut Context<Self>) {
        // Avoid reloading if already loaded
        let mut key_type_full_loaded = false;
        let mut key_full_loaded = false;
        for key in self.scan.loaded_prefixes.iter() {
            if prefix.as_str() == key.as_str() {
                key_type_full_loaded = true;
                break;
            }
            if prefix.as_str().starts_with(key.as_str()) {
                key_full_loaded = true;
            }
        }
        if key_type_full_loaded {
            return;
        }
        if key_full_loaded {
            self.scan.loaded_prefixes.insert(prefix.clone());
            self.fill_key_types(Some(prefix), cx);
            return;
        }
        // If global scan is complete, we might just need to resolve types
        if self.scan.scan_completed {
            self.fill_key_types(Some(prefix), cx);
            return;
        }
        cx.emit(ServerEvent::KeyScanStarted);
        // Mark this prefix as in-flight so the matching folder row shows an
        // inline spinner until the (up to 5-round) scan finishes.
        self.scan.scanning_prefixes.insert(prefix.clone());
        let page = ScanPrefixPage {
            cursors: None,
            iteration: 0,
            loaded: 0,
            epoch: self.scan.scan_epoch,
        };
        self.scan_prefix_page(self.server_id.clone(), prefix, page, cx);
    }

    /// Performs a single SCAN page for `scan_prefix`, inserting the matched keys
    /// and emitting `KeyTreeUpdated` before recursing for the next page.
    ///
    /// Running one page per background task (instead of looping up to 5 times
    /// inside a single task and returning everything at once) lets keys stream
    /// into the tree incrementally as each SCAN round returns, rather than
    /// appearing all together when the whole loop finishes.
    ///
    /// `loaded` is the number of matched keys accumulated so far in this batch;
    /// the batch stops once it reaches ~`SCAN_PREFIX_FILL_PERCENT`% of
    /// `key_scan_count` or hits `SCAN_PREFIX_MAX_PAGES` pages.
    fn scan_prefix_page(
        &mut self,
        server_id: SharedString,
        prefix: SharedString,
        page: ScanPrefixPage,
        cx: &mut Context<Self>,
    ) {
        let ScanPrefixPage {
            cursors,
            iteration,
            loaded,
            epoch,
        } = page;
        // Bail if the active server changed while paging.
        if self.server_id != server_id {
            return;
        }
        // "Starts with this text": a `[` or `*` in a folder name, or typed
        // into the prefix box, is a character of the key, not a wildcard.
        let pattern = format!("{}*", escape_glob(&prefix));
        let key_scan_count = self.key_scan_count() as u64;
        self.scan.adaptive_count.set_max_count(key_scan_count);
        self.scan
            .adaptive_count
            .set_slowlog_threshold_us(self.readings.slowlog_slower_than_us());
        let batch_count = self.scan.adaptive_count.count();
        let with_ttl = self.show_key_tree_ttl();
        // Stop this batch once accumulated matches reach ~80% of key_scan_count.
        let threshold = key_scan_count as usize * SCAN_PREFIX_FILL_PERCENT / 100;
        let task_at = self.at();
        let type_arg = self.scan.type_filter.and_then(|t| t.scan_type_name());
        // A folder opened under a regex keyword lists what the tree is
        // showing: the names under it that the regex matches.
        let name_filter = self.name_filter();
        self.spawn_with_arg(
            ServerTask::ScanPrefix,
            prefix.clone(),
            move || async move {
                let started = Instant::now();
                let (new_cursor, keys) = scan_page(
                    &task_at,
                    cursors,
                    &pattern,
                    batch_count,
                    with_ttl,
                    type_arg,
                    name_filter.as_ref(),
                )
                .await?;
                let done = new_cursor.iter().sum::<u64>() == 0;
                Ok((keys, new_cursor, done, started.elapsed()))
            },
            move |this, result, cx| {
                // Stale page from a previous scan session: the user re-ran the
                // search (or changed the type filter) while this folder scan was
                // still streaming. `reset_scan` already cleared the keys,
                // `scanning_prefixes` and `incomplete_prefixes` and bumped the
                // epoch — applying this result would re-inject the old prefix's
                // keys and resurrect its `incomplete_prefixes`/`loaded_prefixes`
                // entry (making the folder's "Load more" flip-flop). Drop it.
                // A keyword check can't catch an empty→empty re-search; the epoch
                // can. (`spawn_with_arg` already guards server/db switches.)
                if this.scan.scan_epoch != epoch {
                    return;
                }
                let mut finished = true;
                if let Ok((keys, new_cursor, done, elapsed)) = result {
                    this.scan.adaptive_count.record_round(elapsed);
                    let batch_loaded = loaded + keys.len();
                    let will_continue = !done && batch_loaded < threshold && iteration + 1 < SCAN_PREFIX_MAX_PAGES;
                    debug!(
                        prefix = prefix.as_str(),
                        count = keys.len(),
                        batch_loaded,
                        threshold,
                        done,
                        iteration,
                        "scan prefix page"
                    );
                    if !keys.is_empty() || !will_continue {
                        this.extend_keys(
                            keys.into_iter()
                                .map(|(k, t, ttl)| (SharedString::from(k), SharedString::from(t), ttl))
                                .collect(),
                        );
                        cx.emit(ServerEvent::KeyTreeUpdated);
                    }
                    if done {
                        this.scan.loaded_prefixes.insert(prefix.clone());
                        this.scan.incomplete_prefixes.remove(&prefix);
                        // A refreshed folder of a fully loaded keyspace is
                        // whole again: so is the keyspace, once no other
                        // refresh is still on its way.
                        if this.scan.complete_before_refresh.remove(&prefix)
                            && this.scan.complete_before_refresh.is_empty()
                        {
                            this.scan.scan_completed = true;
                        }
                    } else if will_continue {
                        // Haven't matched ~80% of key_scan_count yet and still
                        // under the page budget — keep scanning so results keep
                        // streaming in. Clone `prefix` so the original survives
                        // for the spinner cleanup in the `finished` branch below.
                        this.scan_prefix_page(
                            server_id,
                            prefix.clone(),
                            ScanPrefixPage {
                                cursors: Some(new_cursor),
                                iteration: iteration + 1,
                                loaded: batch_loaded,
                                epoch,
                            },
                            cx,
                        );
                        finished = false;
                    } else {
                        // Filled the view (~80% of key_scan_count) or hit the
                        // page budget without finishing — remember the cursor so
                        // the inline "Load more" row can resume the scan here.
                        this.scan.incomplete_prefixes.insert(prefix.clone(), new_cursor);
                    }
                } else {
                    this.scan.keys_superseded_by_next_batch = false;
                    this.scan.refresh_prefixes.clear();
                }
                if finished {
                    // Prefix scan is over (completed, hit the page cap, or
                    // errored) — drop the in-flight marker so the folder
                    // spinner clears on the rebuild emitted just below, and
                    // the tree-wide one a whole-tree prefix query set.
                    this.scan.scanning_prefixes.remove(&prefix);
                    this.scan.scanning = false;
                    cx.emit(ServerEvent::KeyScanFinished);
                    cx.emit(ServerEvent::KeyTreeUpdated);
                    if this.scan.keys.len() == 1
                        && let Some(key) = this.scan.keys.keys().next()
                    {
                        this.select_key(key.clone(), cx);
                    }
                }
            },
            cx,
        );
    }

    /// Resumes a folder scan that previously stopped at the page cap,
    /// continuing from the saved cursor for another batch of pages. Drives
    /// the inline "Load more" row in the key tree. No-op if the prefix has
    /// no saved resume state (already finished or never paused).
    pub fn load_more_prefix(&mut self, prefix: SharedString, cx: &mut Context<Self>) {
        let Some(cursors) = self.scan.incomplete_prefixes.remove(&prefix) else {
            return;
        };
        cx.emit(ServerEvent::KeyScanStarted);
        // Re-mark in-flight (spinner) and resume from the saved cursor with a
        // fresh page budget.
        self.scan.scanning_prefixes.insert(prefix.clone());
        let page = ScanPrefixPage {
            cursors: Some(cursors),
            iteration: 0,
            loaded: 0,
            epoch: self.scan.scan_epoch,
        };
        self.scan_prefix_page(self.server_id.clone(), prefix, page, cx);
    }

    /// Force-refreshes keys under a prefix, bypassing all load caches.
    ///
    /// Unlike `scan_prefix`, this always re-scans from Redis regardless of whether the
    /// prefix was previously loaded or the global scan is complete.  Existing keys under
    /// the prefix are removed first so the result is a clean, up-to-date snapshot.
    pub fn refresh_prefix(&mut self, prefix: SharedString, cx: &mut Context<Self>) {
        // Drop any cached state for this prefix, its sub-prefixes — and the
        // folders it sits in: a loaded parent answered `scan_prefix` from
        // the keys at hand, which the removal below just took this folder's
        // out of, so the refresh came back empty.
        self.scan
            .loaded_prefixes
            .retain(|p| !p.as_str().starts_with(prefix.as_str()) && !prefix.as_str().starts_with(p.as_str()));
        // Drop any saved "load more" resume state for this prefix subtree.
        self.scan
            .incomplete_prefixes
            .retain(|p, _| !p.as_str().starts_with(prefix.as_str()));
        // Remove stale keys so the tree shows only what Redis returns
        self.scan.forget_keys_where(|key| key.starts_with(prefix.as_str()));
        // Clear scan_completed so scan_prefix performs a full Redis re-scan
        // rather than short-circuiting to fill_key_types; the re-scan puts it
        // back when it runs to its end (see `complete_before_refresh`).
        // (A refresh started while another is on its way joins it: the flag
        // was already taken, but the keyspace was whole before either.)
        if std::mem::take(&mut self.scan.scan_completed) || !self.scan.complete_before_refresh.is_empty() {
            self.scan.complete_before_refresh.insert(prefix.clone());
        }
        self.scan_prefix(prefix, cx);
    }

    /// Re-scans lazy-loaded folder prefixes saved before a refresh (`⌘R`),
    /// keeping only folders that are still expanded on screen (along with all
    /// of their ancestor folders) while the keyspace scan is still partial.
    pub fn reload_expanded_prefixes(&mut self, expanded_folders: &AHashSet<SharedString>, cx: &mut Context<Self>) {
        let prefixes = std::mem::take(&mut self.scan.refresh_prefixes);
        if prefixes.is_empty() || self.scan.scan_completed || self.keyword_query_mode() == QueryMode::Prefix {
            return;
        }
        let separator = self.key_separator().to_string();
        let max_depth = self.max_key_tree_depth();
        let mut to_reload: Vec<SharedString> = prefixes
            .into_iter()
            .filter(|prefix| {
                let Some(folder) = prefix.as_str().strip_suffix(separator.as_str()) else {
                    return false;
                };
                expanded_folders.contains(folder)
                    && folder_prefixes(folder, &separator, max_depth)
                        .iter()
                        .all(|ancestor| expanded_folders.contains(ancestor.as_str()))
            })
            .collect();
        to_reload.sort_unstable();
        for prefix in to_reload {
            self.scan_prefix(prefix, cx);
        }
    }
}

#[cfg(test)]
mod bulk_delete_tests {
    use super::{DeletedKeys, TRASH_MAX_BULK_KEYS, recycles_deleted_keys};
    use crate::states::{KeyType, RedisValue, ZedisServerState};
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
            for key in ["cart:2001", "cart:2002", "user:1", "user:2", "order:1"] {
                state.scan.keys.insert(SharedString::from(key), KeyType::Hash);
            }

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

            let left: Vec<&str> = state.scan.keys.keys().map(|key| key.as_ref()).collect();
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

    #[test]
    fn a_keyword_scans_as_the_text_it_is() {
        use crate::states::ZedisServerState as State;
        assert_eq!(State::keyword_scan_pattern("", false, false), "*");
        assert_eq!(State::keyword_scan_pattern("user", false, false), "*user*");
        // Glob characters in a keyword are the key's own characters.
        assert_eq!(State::keyword_scan_pattern("cache[v2]", false, false), r"*cache\[v2\]*");
        assert_eq!(
            State::keyword_scan_pattern("user:*:profile", false, false),
            r"*user:\*:profile*"
        );
        // Prefix mode anchors at the start; a regex keyword scans everything.
        assert_eq!(State::keyword_scan_pattern("user[1]:", true, false), r"user\[1\]:*");
        assert_eq!(State::keyword_scan_pattern("^order:\\d+$", false, true), "*");
    }

    use super::*;

    /// With the regex toggle on there is one way to search, whatever the
    /// box's mode says (#167).
    #[test]
    fn a_regex_keyword_takes_the_place_of_the_query_mode() {
        for mode in [QueryMode::All, QueryMode::Prefix, QueryMode::Exact] {
            assert_eq!(
                ZedisServerState::resolve_query_mode(mode, true),
                QueryMode::All,
                "{mode:?}"
            );
            assert_eq!(ZedisServerState::resolve_query_mode(mode, false), mode);
        }
    }

    /// The pages of a regex scan are narrowed by the keyword itself, so the
    /// scan's "enough loaded" counts matches and not every name listed.
    #[test]
    fn the_name_filter_is_the_keyword_read_as_a_regex() {
        let filter = ZedisServerState::compile_name_filter("^zedis:fn:session", true).expect("it compiles");
        assert!(filter.is_match("zedis:fn:session:1001"));
        assert!(filter.is_match("zedis:fn:session:1003r"));
        assert!(!filter.is_match("other:zedis:fn:session:1001"));
        // A substring keyword is the server's `MATCH`, an empty box is no
        // filter, and a half-typed pattern narrows nothing.
        assert!(ZedisServerState::compile_name_filter("^zedis:fn:session", false).is_none());
        assert!(ZedisServerState::compile_name_filter("", true).is_none());
        assert!(ZedisServerState::compile_name_filter("user:(", true).is_none());
    }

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

    fn loaded(keys: &[&str]) -> LoadedKeys {
        keys.iter()
            .map(|k| (SharedString::from(k.to_string()), KeyType::String))
            .collect()
    }

    fn scanned(keys: &[&str]) -> Vec<(String, String, i64)> {
        keys.iter().map(|k| (k.to_string(), "string".to_string(), -1)).collect()
    }

    fn names(rows: &[(SharedString, SharedString, i64)]) -> Vec<&str> {
        rows.iter().map(|(k, _, _)| k.as_ref()).collect()
    }

    /// The round finished (cursors at 0): a key the server no longer lists
    /// is gone, and a new one arrives.
    #[test]
    fn a_complete_round_removes_what_the_server_no_longer_lists() {
        let plan = ZedisServerState::plan_auto_refresh(true, scanned(&["a", "c"]), &loaded(&["a", "b"]), None);
        assert_eq!(names(&plan.add), ["c"]);
        assert_eq!(plan.remove, vec![SharedString::from("b")]);
    }

    /// The round did *not* finish: its result is a sample, and a key missing
    /// from a sample has not been shown to be missing from the server. This
    /// is the case that used to delete live keys from the tree.
    #[test]
    fn an_incomplete_round_adds_but_never_removes() {
        let plan = ZedisServerState::plan_auto_refresh(false, scanned(&["a", "c"]), &loaded(&["a", "b"]), None);
        assert_eq!(names(&plan.add), ["c"], "what the round did see is still added");
        assert!(plan.remove.is_empty(), "b was simply not in this round's sample");
    }

    #[test]
    fn a_key_in_both_is_neither_added_nor_removed() {
        let plan = ZedisServerState::plan_auto_refresh(true, scanned(&["a"]), &loaded(&["a"]), None);
        assert!(plan.add.is_empty() && plan.remove.is_empty() && plan.ttls.is_empty());
    }

    /// A loaded key's TTL is refreshed when its chip would change, and left
    /// alone when it would not (or when the tree shows no TTLs).
    #[test]
    fn a_loaded_key_gets_its_new_ttl_when_the_chip_would_change() {
        let ttls: LoadedKeyTtls = [("a", 600_i64), ("b", 600), ("c", -1)]
            .into_iter()
            .map(|(k, ttl)| (SharedString::from(k), ttl))
            .collect();
        let round = vec![
            ("a".to_string(), "string".to_string(), 540),
            ("b".to_string(), "string".to_string(), 630),
            ("c".to_string(), "string".to_string(), 30),
        ];
        let plan = ZedisServerState::plan_auto_refresh(true, round.clone(), &loaded(&["a", "b", "c"]), Some(&ttls));
        let mut changed: Vec<(&str, i64)> = plan.ttls.iter().map(|(k, ttl)| (k.as_ref(), *ttl)).collect();
        changed.sort_unstable();
        // 10m → 9m and ∞ → 30s change the chip; 600 s → 630 s reads 10m both
        // times, so `b` is left as it was.
        assert_eq!(changed, vec![("a", 540), ("c", 30)]);
        let hidden = ZedisServerState::plan_auto_refresh(true, round, &loaded(&["a", "b", "c"]), None);
        assert!(hidden.ttls.is_empty());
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
        assert!(state.scan.key_ttls.get(&k).is_none());

        let mut settings = ZedisAppState::default();
        settings.set_show_key_tree_ttl(true);
        state.prefs.resolve_tree(None, &settings);
        assert!(state.sync_tree_ttl(&k, 600), "first sample");
        assert_eq!(state.scan.key_ttls.get(&k), Some(&600));
        assert!(!state.sync_tree_ttl(&k, 630), "same 10m chip");
        assert_eq!(state.scan.key_ttls.get(&k), Some(&600), "stale seconds stay");
        assert!(state.sync_tree_ttl(&k, 540), "10m → 9m");
        assert_eq!(state.scan.key_ttls.get(&k), Some(&540));
        assert!(state.sync_tree_ttl(&k, -1), "timed → persist");
        assert_eq!(state.scan.key_ttls.get(&k), Some(&-1));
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

    #[test]
    fn unknown_keys_at_level_seeks_only_direct_children_in_prefix_range() {
        let mut loaded = LoadedKeys::new();
        loaded.insert("alpha:1".into(), KeyType::Unknown);
        loaded.insert("user:1".into(), KeyType::Unknown);
        loaded.insert("user:2".into(), KeyType::String);
        loaded.insert("user:3".into(), KeyType::Unknown);
        loaded.insert("user:nested:9".into(), KeyType::Unknown);
        loaded.insert("zebra:1".into(), KeyType::Unknown);

        let hits = unknown_keys_at_level(&loaded, &SharedString::from("user:"), ":");
        assert_eq!(hits, vec![SharedString::from("user:1"), SharedString::from("user:3")]);
    }
}
