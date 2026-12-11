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

//! Redis ZSET (Sorted Set) data type operations module.
//!
//! This module provides functionality for managing Redis ZSET operations including:
//! - Loading ZSET values with range-based pagination (ZRANGE/ZREVRANGE)
//! - Adding/updating members with scores (ZADD)
//! - Removing members from a ZSET (ZREM)
//! - Filtering ZSET members with pattern matching (ZSCAN)
//! - Support for ascending and descending sort orders
//! - Efficient incremental loading for large ZSETs

use super::element::KvElement;
use super::{
    KeyType, RedisValueData, ServerTask, ZedisServerState,
    value::{RedisValue, RedisValueStatus, RedisZsetValue, SortOrder},
};
use crate::helpers::unix_ts;
use crate::{
    connection::{
        Capability, ScoredMember, ServerDb, zset_add_many, zset_card, zset_count_by_score, zset_mpop, zset_put,
        zset_range, zset_range_by_score, zset_remove, zset_scan,
    },
    error::Error,
    helpers::normalize_score_bound,
    states::{SUCCESS_NOTIFY_THRESHOLD, ServerEvent, ZedisGlobalStore, i18n_zset_editor},
};
use bytes::Bytes;
use gpui::{SharedString, prelude::*};
use rust_i18n::t;
use std::collections::HashSet;
use std::sync::Arc;
use zedis_core::change_log::ChangeEntry;

type Result<T, E = Error> = std::result::Result<T, E>;

/// Retrieves ZSET members using range-based commands (ZRANGE or ZREVRANGE).
///
/// This function is used for non-filtered pagination, loading members by their
/// rank position in the sorted set.
///
/// # Arguments
/// * `at` - Where the key lives
/// * `key` - The ZSET key to query
/// * `sort_order` - Ascending (ZRANGE) or Descending (ZREVRANGE)
/// * `start` - Starting rank index (0-based)
/// * `stop` - Ending rank index (inclusive)
///
/// # Returns
/// A vector of (member, score) tuples in the specified sort order
async fn get_redis_zset_value(
    at: &ServerDb,
    key: &str,
    sort_order: SortOrder,
    start: usize,
    stop: usize,
) -> Result<Vec<(KvElement, f64)>> {
    // ZRANGE / ZREVRANGE … WITHSCORES, by the editor's sort order.
    let raw = zset_range(at, key, sort_order == SortOrder::Desc, start, stop).await?;
    Ok(scored_elements(raw))
}

/// One ZSCAN round over the members matching `pattern`.
async fn search_redis_zset_value(
    at: &ServerDb,
    key: &str,
    cursor: u64,
    pattern: &str,
    count: u64,
) -> Result<(u64, Vec<(KvElement, f64)>)> {
    let (next_cursor, raw) = zset_scan(at, key, cursor, pattern, count).await?;
    Ok((next_cursor, scored_elements(raw)))
}

/// A page of the members whose score is within `min..=max`, in the editor's
/// sort order.
async fn get_redis_zset_by_score(
    at: &ServerDb,
    key: &str,
    sort_order: SortOrder,
    (min, max): (&str, &str),
    offset: usize,
    count: usize,
) -> Result<Vec<(KvElement, f64)>> {
    let descending = matches!(sort_order, SortOrder::Desc);
    let raw = zset_range_by_score(at, key, descending, (min, max), offset, count).await?;
    Ok(scored_elements(raw))
}

/// The bytes stay as answered; the text each shows is decoded from them.
fn scored_elements(raw: Vec<ScoredMember>) -> Vec<(KvElement, f64)> {
    raw.into_iter()
        .map(|(member, score)| (KvElement::from_raw(member), score))
        .collect()
}

/// Performs initial load of a Redis ZSET value.
///
/// Fetches the total cardinality (ZCARD) and loads the first batch of members (up to 100).
/// This is called when a ZSET key is first opened in the editor.
///
/// # Arguments
/// * `at` - Where the key lives
/// * `key` - The ZSET key to load
/// * `sort_order` - Initial sort order (Ascending or Descending)
///
/// # Returns
/// A `RedisValue` containing ZSET metadata and initial member/score pairs
pub(crate) async fn first_load_zset_value(at: &ServerDb, key: &str, sort_order: SortOrder) -> Result<RedisValue> {
    // Get total number of members in the ZSET
    let size = zset_card(at, key).await?;

    // Load first batch (ranks 0-99, i.e., 100 members)
    let values = get_redis_zset_value(at, key, sort_order, 0, 99).await?;
    let done = values.len() >= size;

    Ok(RedisValue {
        key_type: KeyType::Zset,
        data: Some(RedisValueData::Zset(Arc::new(RedisZsetValue {
            size,
            values,
            done,
            sort_order,
            ..Default::default()
        }))),
        expire_at: None,
        ..Default::default()
    })
}

/// The loaded rows after `ZADD member score` (replacing `old`, for an edit):
/// what the server will hold, as far as the rows on screen show it.
///
/// The member leaves the rows first — its old row, and any row already
/// holding the same bytes, since `ZADD` of a member that exists moves it and
/// never adds a second one (a plain insert showed it twice). It comes back
/// in score order only where that position is inside what is loaded: the
/// next page starts at `values.len()`, so a row appended past the loaded
/// ranks pushed the server's own member at that rank out of reach. A score
/// window keeps members inside the window alone, and a keyword view — an
/// unordered `ZSCAN` — is not guessed at.
fn place_zset_member(zset: &mut RedisZsetValue, member: KvElement, score: f64, old: Option<&KvElement>) {
    let all_loaded = zset.done || (zset.size > 0 && zset.values.len() >= zset.size);
    if zset.keyword.is_some() {
        if let Some(old_elem) = old
            && old_elem.raw() == member.raw()
            && score_in_window(score, zset.score_range.as_ref())
            && let Some(entry) = zset.values.iter_mut().find(|(m, _)| m.raw() == member.raw())
        {
            entry.1 = score;
            return;
        }
        zset.values
            .retain(|(m, _)| m.raw() != member.raw() && old.is_none_or(|old| m.raw() != old.raw()));
        return;
    }
    zset.values
        .retain(|(m, _)| m.raw() != member.raw() && old.is_none_or(|old| m.raw() != old.raw()));
    if !score_in_window(score, zset.score_range.as_ref()) {
        return;
    }
    let idx = zset.values.partition_point(|(_, s)| {
        if zset.sort_order == SortOrder::Asc {
            *s < score
        } else {
            *s > score
        }
    });
    if idx < zset.values.len() || all_loaded {
        zset.values.insert(idx, (member, score));
    }
}

/// Whether `score` falls inside a `ZRANGEBYSCORE` window as it is spelled
/// (`-inf`, `+inf`, `(5` exclusive, `5` inclusive); no window holds all.
fn score_in_window(score: f64, window: Option<&(SharedString, SharedString)>) -> bool {
    let Some((min, max)) = window else {
        return true;
    };
    let bound = |text: &str, open_end: f64| -> (bool, f64) {
        let (exclusive, number) = text.strip_prefix('(').map_or((false, text), |rest| (true, rest));
        let value = match number {
            "-inf" => f64::NEG_INFINITY,
            "+inf" | "inf" => f64::INFINITY,
            other => other.parse().unwrap_or(open_end),
        };
        (exclusive, value)
    };
    let (min_excl, min) = bound(min, f64::NEG_INFINITY);
    let (max_excl, max) = bound(max, f64::INFINITY);
    let above = if min_excl { score > min } else { score >= min };
    let below = if max_excl { score < max } else { score <= max };
    above && below
}

impl ZedisServerState {
    /// A generic helper for ZSET operations (Add, Update, Remove).
    /// Handles status updates, UI synchronization, and background task execution.
    fn exec_zset_op<F, Fut, R>(
        &mut self,
        task: ServerTask,
        cx: &mut Context<Self>,
        optimistic_update: impl FnOnce(&mut RedisZsetValue),
        redis_op: F,
        on_success: impl FnOnce(&mut Self, R, &mut Context<Self>) + Send + 'static,
    ) where
        F: FnOnce(String, ServerDb) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<R>> + Send,
        R: Send + 'static,
    {
        // Offline: no optimistic change a dropped task could not take back.
        if self.refuse_while_offline(cx) {
            return;
        }
        // The value generation this write belongs to — see `value_epoch`.
        let epoch = self.open.value_epoch;
        let Some((key, value)) = self.open.try_get_mut_key_value() else {
            return;
        };
        let key_str = key.to_string();
        value.status = RedisValueStatus::Updating;

        // Perform optimistic update on local state
        if let Some(RedisValueData::Zset(zset_data)) = value.data.as_mut() {
            optimistic_update(Arc::make_mut(zset_data));
            cx.emit(ServerEvent::ValueUpdated);
        }
        cx.notify();

        let at = self.at();

        self.spawn(
            task,
            move || async move { redis_op(key_str, at).await },
            move |this, result, cx| {
                // Another value is on screen now (a key switch, a reload):
                // its rows and status are not this write's to touch.
                if this.open.value_epoch != epoch {
                    return;
                }
                if let Some(value) = this.open.value.as_mut() {
                    value.status = RedisValueStatus::Idle;
                }
                match result {
                    Ok(data) => {
                        on_success(this, data, cx);
                        this.refresh_value_header(cx);
                    }
                    Err(e) => {
                        this.emit_error_notification(e.to_string().into(), cx);
                        this.reload_after_failed_write(cx);
                    }
                }
                cx.notify();
            },
            cx,
        );
    }

    /// Adds or updates a member in the Redis ZSET with the specified score.
    ///
    /// Uses ZADD command which updates the score if the member already exists,
    /// or adds it as a new member if it doesn't. The method intelligently updates
    /// the local UI state by either updating existing members or inserting new ones
    /// in the correct sorted position.
    ///
    /// # Arguments
    /// * `new_value` - The member name to add/update
    /// * `score` - The score to assign to the member
    /// * `cx` - GPUI context for spawning async tasks and UI updates
    pub fn add_zset_value(&mut self, new_value: SharedString, score: f64, cx: &mut Context<Self>) {
        self.add_or_update_zset_value(KvElement::from_text(&new_value), score, None, cx);
    }

    /// Adds or updates multiple `(member, score)` pairs in a single `ZADD` command.
    pub fn add_zset_values(&mut self, items: Vec<(SharedString, f64)>, cx: &mut Context<Self>) {
        let items: Vec<(SharedString, f64)> = items.into_iter().filter(|(m, _)| !m.is_empty()).collect();
        if items.is_empty() {
            return;
        }
        if items.len() == 1 {
            self.add_zset_value(items[0].0.clone(), items[0].1, cx);
            return;
        }
        let optimistic_items: Vec<(KvElement, f64)> =
            items.iter().map(|(m, s)| (KvElement::from_text(m), *s)).collect();
        let log_key = self.open.key.clone();
        let log_items: Vec<(String, String)> = items.iter().map(|(m, s)| (m.to_string(), s.to_string())).collect();

        self.exec_zset_op(
            ServerTask::AddZsetValue,
            cx,
            move |zset| {
                for (elem, score) in optimistic_items {
                    place_zset_member(zset, elem, score, None);
                }
            },
            move |key, at| async move {
                let slices: Vec<(f64, &[u8])> = items.iter().map(|(m, s)| (*s, m.as_bytes())).collect();
                Ok(zset_add_many(&at, &key, &slices).await?)
            },
            move |this, count, cx| {
                if let Some(log_key) = log_key {
                    let at = unix_ts();
                    let entries = log_items
                        .into_iter()
                        .map(|(member, score)| ChangeEntry::operation(at, format!("ZADD {score} {member}")))
                        .collect();
                    this.record_changes(log_key, entries);
                }
                if let Some(RedisValueData::Zset(zset_data)) = this.open.value.as_mut().and_then(|v| v.data.as_mut()) {
                    let zset = Arc::make_mut(zset_data);
                    zset.size += count;
                    if zset.size > SUCCESS_NOTIFY_THRESHOLD {
                        this.emit_success_notification(
                            i18n_zset_editor(cx, "add_value_success_tips"),
                            i18n_zset_editor(cx, "add_value_success"),
                            cx,
                        );
                    }
                }
                cx.emit(ServerEvent::ValueAdded);
            },
        );
    }
    /// Updates a member in the Redis ZSET with the specified score.
    ///
    /// Uses ZADD command to update the score of the specified member.
    ///
    /// # Arguments
    /// * `new_value` - The member name to update
    /// * `score` - The score to assign to the member
    /// * `cx` - GPUI context for spawning async tasks and UI updates
    pub fn update_zset_value(&mut self, old_value: KvElement, new_value: Bytes, score: f64, cx: &mut Context<Self>) {
        self.add_or_update_zset_value(KvElement::from_raw(new_value), score, Some(old_value), cx);
    }
    fn add_or_update_zset_value(
        &mut self,
        new_value: KvElement,
        score: f64,
        old_value: Option<KvElement>,
        cx: &mut Context<Self>,
    ) {
        let new_value_clone = new_value.clone();
        let old_value_clone = old_value.clone();
        let is_removed = old_value.is_some();
        // A rename changes the member's bytes; a score change keeps them.
        let same_member = old_value.as_ref().is_some_and(|old| old.raw() == new_value.raw());
        // Scores before the write, from the loaded page: the edited member's
        // (it is in the table), and the target's when it already existed.
        let log_key = self.open.key.clone();
        let (log_old_score, log_existing_score) = {
            let loaded = self.open.value.as_ref().and_then(|v| v.zset_value());
            let score_of = |member: &KvElement| {
                loaded.as_ref().and_then(|z| {
                    z.values
                        .iter()
                        .find(|(m, _)| m.raw() == member.raw())
                        .map(|(_, s)| s.to_string())
                })
            };
            (old_value.as_ref().and_then(&score_of), score_of(&new_value))
        };
        let log_old_member = old_value.as_ref().map(|m| m.text().to_string());
        let log_new_member = new_value.text().to_string();
        let log_new_score = score.to_string();

        self.exec_zset_op(
            ServerTask::AddZsetValue,
            cx,
            move |zset| place_zset_member(zset, new_value_clone, score, old_value_clone.as_ref()),
            move |key, at| async move {
                // A rename drops the old member; the same member just
                // changed its score.
                let replaces = old_value
                    .as_ref()
                    .filter(|_| !same_member)
                    .map(|old| old.raw().as_ref());
                let added = zset_put(&at, &key, new_value.raw(), score, replaces).await?;
                Ok(usize::from(added))
            },
            move |this, count, cx| {
                if let Some(log_key) = log_key {
                    let at = unix_ts();
                    let entries = match log_old_member {
                        // A score change on the same member.
                        Some(_) if same_member => vec![ChangeEntry::element(
                            at,
                            log_new_member,
                            log_old_score.as_deref(),
                            Some(log_new_score.as_str()),
                        )],
                        // A rename: the old member leaves, the new one arrives.
                        Some(old) => vec![
                            ChangeEntry::element(at, old, log_old_score.as_deref(), None),
                            ChangeEntry::element(
                                at,
                                log_new_member,
                                log_existing_score.as_deref(),
                                Some(log_new_score.as_str()),
                            ),
                        ],
                        // A plain add that created the member.
                        None if count == 1 => {
                            vec![ChangeEntry::element(
                                at,
                                log_new_member,
                                None,
                                Some(log_new_score.as_str()),
                            )]
                        }
                        // An overwrite, whose old score is only known when
                        // the member was on a loaded page.
                        None if log_existing_score.is_some() => vec![ChangeEntry::element(
                            at,
                            log_new_member,
                            log_existing_score.as_deref(),
                            Some(log_new_score.as_str()),
                        )],
                        None => vec![ChangeEntry::operation(
                            at,
                            format!("ZADD {log_new_score} {log_new_member}"),
                        )],
                    };
                    this.record_changes(log_key, entries);
                }
                if is_removed
                    && !same_member
                    && count == 0
                    && let Some(RedisValueData::Zset(zset_data)) =
                        this.open.value.as_mut().and_then(|v| v.data.as_mut())
                {
                    let zset = Arc::make_mut(zset_data);
                    zset.size = zset.size.saturating_sub(1);
                }
                if !is_removed
                    && let Some(RedisValueData::Zset(zset_data)) =
                        this.open.value.as_mut().and_then(|v| v.data.as_mut())
                {
                    let zset = Arc::make_mut(zset_data);
                    zset.size += count;
                    if zset.size > SUCCESS_NOTIFY_THRESHOLD {
                        this.emit_success_notification(
                            i18n_zset_editor(cx, "add_value_success_tips"),
                            i18n_zset_editor(cx, "add_value_success"),
                            cx,
                        );
                    }
                }
                cx.emit(ServerEvent::ValueAdded);
            },
        );
    }
    /// Applies a filter to ZSET members by resetting the scan state with a keyword.
    ///
    /// Creates a new ZSET value state with the filter keyword and triggers a scan-based load.
    /// When filtering, the system switches from range-based (ZRANGE) to scan-based (ZSCAN)
    /// pagination to support pattern matching.
    ///
    /// # Arguments
    /// * `keyword` - The search keyword to filter members (empty to clear filter)
    /// * `cx` - GPUI context for UI updates
    pub fn filter_zset_value(&mut self, keyword: SharedString, cx: &mut Context<Self>) {
        // Not behind the busy guard: a filter typed while the previous one
        // is still paging must replace it, not be dropped (the generation
        // below turns the old pages away).
        let Some(value) = self.open.value.as_mut() else {
            return;
        };
        let Some(zset) = value.zset_value() else {
            return;
        };

        // Convert empty string to None for consistency
        let keyword = if keyword.is_empty() { None } else { Some(keyword) };

        // Create new ZSET state with filter keyword, reset cursor to start fresh scan
        let new_zset = RedisZsetValue {
            keyword,
            size: zset.size,
            sort_order: zset.sort_order,
            ..Default::default()
        };
        value.data = Some(RedisValueData::Zset(Arc::new(new_zset)));
        value.status = RedisValueStatus::Idle;
        self.open.next_epoch();

        // Trigger load with the new filter
        self.load_more_zset_value(cx);
    }

    /// Re-walk the sorted set from rank 0 in `order` — `ZRANGE` or
    /// `ZREVRANGE`. Any keyword filter stays; a `ZSCAN` walk is unordered,
    /// so the order shows once the filter is cleared.
    pub fn set_zset_sort_order(&mut self, order: SortOrder, cx: &mut Context<Self>) {
        let Some((_, value)) = self.open.try_get_mut_key_value() else {
            return;
        };
        let Some(zset) = value.zset_value() else {
            return;
        };
        if zset.sort_order == order {
            return;
        }
        let new_zset = RedisZsetValue {
            keyword: zset.keyword.clone(),
            size: zset.size,
            sort_order: order,
            ..Default::default()
        };
        value.data = Some(RedisValueData::Zset(Arc::new(new_zset)));
        self.open.next_epoch();
        self.load_more_zset_value(cx);
    }

    /// Narrows the table to a score window (`ZRANGEBYSCORE`), replacing any
    /// keyword filter. `None` for either end means the open end.
    ///
    /// Both bounds are normalised before they are sent, so a typo cannot
    /// reach the server as "min or max is not a float" *after* the panel has
    /// already thrown away its rows.
    pub fn filter_zset_by_score(&mut self, min: SharedString, max: SharedString, cx: &mut Context<Self>) {
        let Some((key, value)) = self.open.try_get_mut_key_value() else {
            return;
        };
        let Some(zset) = value.zset_value() else {
            return;
        };
        let sort_order = zset.sort_order;
        let min = normalize_score_bound(&min).unwrap_or_else(|| "-inf".to_string());
        let max = normalize_score_bound(&max).unwrap_or_else(|| "+inf".to_string());

        value.data = Some(RedisValueData::Zset(Arc::new(RedisZsetValue {
            keyword: None,
            cursor: 0,
            size: 0,
            values: Vec::new(),
            done: false,
            sort_order,
            score_range: Some((min.clone().into(), max.clone().into())),
        })));
        value.status = RedisValueStatus::Loading;
        cx.emit(ServerEvent::ValueUpdated);
        cx.notify();
        self.open.next_epoch();
        let epoch = self.open.value_epoch;

        let at = self.at();
        self.spawn_with_arg(
            ServerTask::LoadMoreValue,
            key.clone(),
            move || async move {
                let size = zset_count_by_score(&at, &key, &min, &max).await?;
                let values = get_redis_zset_by_score(&at, &key, sort_order, (&min, &max), 0, 100).await?;
                Ok((size, values))
            },
            move |this, result, cx| {
                if this.open.value_epoch != epoch {
                    return;
                }
                if let Some(value) = this.open.value.as_mut() {
                    value.status = RedisValueStatus::Idle;
                }
                if let Ok((size, values)) = result
                    && let Some(RedisValueData::Zset(zset_data)) =
                        this.open.value.as_mut().and_then(|v| v.data.as_mut())
                {
                    let zset = Arc::make_mut(zset_data);
                    zset.done = values.len() >= size;
                    zset.size = size;
                    zset.values = values;
                }
                cx.emit(ServerEvent::ValueUpdated);
                cx.notify();
            },
            cx,
        );
    }

    /// Drops the score window and reloads the sorted set whole.
    pub fn clear_zset_score_filter(&mut self, cx: &mut Context<Self>) {
        let Some((key, value)) = self.open.try_get_mut_key_value() else {
            return;
        };
        if value.zset_value().is_none_or(|zset| zset.score_range.is_none()) {
            return;
        }
        let key = key.clone();
        self.reload_value(key, cx);
    }

    /// The active score window, if the table is narrowed to one.
    pub fn zset_score_range(&self) -> Option<(SharedString, SharedString)> {
        self.value()
            .and_then(|value| value.zset_value())
            .and_then(|zset| zset.score_range.clone())
    }

    /// The order the loaded sorted set is walked in, if one is loaded.
    pub fn zset_sort_order(&self) -> Option<SortOrder> {
        self.value().and_then(|v| v.zset_value()).map(|z| z.sort_order)
    }
    /// Loads the next batch of ZSET members using appropriate pagination strategy.
    ///
    /// Uses two different strategies based on whether filtering is active:
    /// - **No filter**: Range-based pagination (ZRANGE/ZREVRANGE) for efficient rank access
    /// - **With filter**: Cursor-based ZSCAN for pattern matching support
    ///
    /// When filtering, automatically loads more batches until at least 50 items are
    /// collected or scan is complete.
    ///
    /// # Arguments
    /// * `cx` - GPUI context for spawning async tasks and UI updates
    pub fn load_more_zset_value(&mut self, cx: &mut Context<Self>) {
        let Some((key, value)) = self.open.try_get_mut_key_value() else {
            return;
        };

        // Extract current ZSET state
        let Some(zset) = value.zset_value().cloned() else {
            return;
        };
        // Update UI to show loading state
        value.status = RedisValueStatus::Loading;
        cx.notify();

        let current_len = zset.values.len();
        let sort_order = zset.sort_order;
        let keyword = zset.keyword.clone().unwrap_or_default();
        let cursor = zset.cursor;
        let score_range = zset.score_range.clone();

        let at = self.at();

        // Calculate range for pagination (load 100 items)
        let start = current_len;
        let stop = start + 99;

        cx.emit(ServerEvent::ValuePaginationStarted);
        let keyword_clone = keyword.clone();
        let epoch = self.open.value_epoch;

        self.spawn_with_arg(
            ServerTask::LoadMoreValue,
            key.clone(),
            // Async operation: fetch next batch using appropriate strategy
            move || async move {
                if let Some((min, max)) = score_range {
                    // Score window: page by LIMIT offset, since the window is
                    // a range read and has no cursor either.
                    let values = get_redis_zset_by_score(&at, &key, sort_order, (&min, &max), start, 100).await?;
                    Ok((0, values))
                } else if keyword.is_empty() {
                    // No filter: use range-based pagination
                    let values = get_redis_zset_value(&at, &key, sort_order, start, stop).await?;
                    Ok((0, values)) // Cursor is irrelevant for range queries
                } else {
                    // With filter: use scan-based pagination with pattern matching
                    let pattern = format!("*{keyword}*");
                    let result = search_redis_zset_value(&at, &key, cursor, &pattern, 1000).await?;
                    Ok(result)
                }
            },
            // UI callback: merge results and handle auto-loading for filters
            move |this, result, cx| {
                // A page of another value — another key, a reload, an older
                // filter or order — would append its members over this one.
                if this.open.value_epoch != epoch {
                    return;
                }
                let mut should_load_more = false;

                if let Ok((new_cursor, new_values)) = result
                    && let Some(RedisValueData::Zset(zset_data)) =
                        this.open.value.as_mut().and_then(|v| v.data.as_mut())
                {
                    let zset = Arc::make_mut(zset_data);
                    let fetched_empty = new_values.is_empty();

                    // Append new members to existing list
                    if !fetched_empty {
                        zset.values.extend(new_values);
                    }

                    // Handle cursor state for filtered searches
                    if !keyword_clone.is_empty() {
                        zset.cursor = new_cursor;

                        // Mark as done when cursor returns to 0 (scan complete)
                        if new_cursor == 0 {
                            zset.done = true;
                        }

                        // Auto-load more batches when filtering until we have enough results
                        // This provides better UX by showing meaningful results immediately
                        if !zset.done && zset.values.len() < 50 {
                            should_load_more = true;
                        }
                    } else if fetched_empty || zset.values.len() >= zset.size {
                        zset.done = true;
                    }
                }

                // Reset status to idle
                if let Some(value) = this.open.value.as_mut() {
                    value.status = RedisValueStatus::Idle;
                }

                cx.emit(ServerEvent::ValuePaginationFinished);
                cx.notify();

                // Recursively load more if needed
                if should_load_more {
                    this.load_more_zset_value(cx);
                }
            },
            cx,
        );
    }
    /// Removes a member from the Redis ZSET.
    ///
    /// Uses ZREM command to delete the specified member and updates the local UI state
    /// by removing it from the values list.
    ///
    /// # Arguments
    /// * `remove_value` - The member to remove, as loaded
    /// * `cx` - GPUI context for spawning async tasks and UI updates
    pub fn remove_zset_value(&mut self, remove_value: KvElement, cx: &mut Context<Self>) {
        let remove_value_clone = remove_value.clone();
        let log_key = self.open.key.clone();
        let log_old_score = self.open.value.as_ref().and_then(|v| v.zset_value()).and_then(|z| {
            z.values
                .iter()
                .find(|(m, _)| m.raw() == remove_value.raw())
                .map(|(_, s)| s.to_string())
        });
        let log_member = remove_value.text().to_string();
        self.exec_zset_op(
            ServerTask::RemoveZsetValue,
            cx,
            move |zset| {
                zset.size = zset.size.saturating_sub(1);
                zset.values.retain(|(name, _)| name.raw() != remove_value_clone.raw());
            },
            move |key, at| async move {
                zset_remove(&at, &key, &[remove_value.raw().as_ref()]).await?;
                Ok(())
            },
            move |this, _, cx| {
                if let Some(log_key) = log_key {
                    this.record_changes(
                        log_key,
                        vec![ChangeEntry::element(
                            unix_ts(),
                            log_member,
                            log_old_score.as_deref(),
                            None,
                        )],
                    );
                }
                cx.emit(ServerEvent::ValueUpdated);
            },
        );
    }

    /// Removes several members in one `ZREM` — the table's multi-select
    /// delete. One round trip and one optimistic update rather than N of
    /// each.
    pub fn remove_zset_values(&mut self, remove_values: Vec<KvElement>, cx: &mut Context<Self>) {
        if remove_values.is_empty() {
            return;
        }
        let log_key = self.open.key.clone();
        let log_removed: Vec<(String, Option<String>)> = {
            let loaded = self.open.value.as_ref().and_then(|v| v.zset_value());
            remove_values
                .iter()
                .map(|member| {
                    let old = loaded.as_ref().and_then(|z| {
                        z.values
                            .iter()
                            .find(|(m, _)| m.raw() == member.raw())
                            .map(|(_, s)| s.to_string())
                    });
                    (member.text().to_string(), old)
                })
                .collect()
        };
        let gone: HashSet<Bytes> = remove_values.iter().map(|m| m.raw().clone()).collect();
        self.exec_zset_op(
            ServerTask::RemoveZsetValue,
            cx,
            move |zset| {
                let before = zset.values.len();
                zset.values.retain(|(name, _)| !gone.contains(name.raw()));
                zset.size = zset.size.saturating_sub(before - zset.values.len());
            },
            move |key, at| async move {
                let members: Vec<&[u8]> = remove_values.iter().map(|value| value.raw().as_ref()).collect();
                zset_remove(&at, &key, &members).await?;
                Ok(())
            },
            move |this, _, cx| {
                if let Some(log_key) = log_key {
                    let at = unix_ts();
                    let entries = log_removed
                        .into_iter()
                        .map(|(member, old)| ChangeEntry::element(at, member, old.as_deref(), None))
                        .collect();
                    this.record_changes(log_key, entries);
                }
                cx.emit(ServerEvent::ValueUpdated);
            },
        );
    }

    /// Multi-key sorted-set pop (`ZMPOP numkeys key… MIN|MAX COUNT count`, Redis 7.0+).
    pub fn mpop_zset_members(
        &mut self,
        extra_keys: Vec<SharedString>,
        max: bool,
        count: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.can(Capability::MutateContainer) || self.refuse_while_offline(cx) {
            return;
        }
        let Some(primary_key) = self.open.key.clone() else {
            return;
        };
        let mut keys = vec![primary_key.to_string()];
        for extra in extra_keys {
            let trimmed = extra.trim();
            if !trimmed.is_empty() && !keys.iter().any(|k| k == trimmed) {
                keys.push(trimmed.to_string());
            }
        }
        let at = self.at();
        let count = count.max(1);
        let dir_label = if max { "MAX" } else { "MIN" };
        let log_desc = format!("ZMPOP {} {dir_label} COUNT {count}", keys.len());
        self.spawn_with_arg(
            ServerTask::RunKeyOperation,
            primary_key.clone(),
            move || async move {
                let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
                Ok(zset_mpop(&at, &refs, max, count).await?)
            },
            move |this, result, cx| {
                let Ok(popped) = result else {
                    return;
                };
                this.record_changes(primary_key.clone(), vec![ChangeEntry::operation(unix_ts(), log_desc)]);
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                match popped {
                    Some((popped_key, members)) => {
                        let rendered: Vec<String> = members
                            .iter()
                            .map(|(m, s)| format!("{} ({s})", String::from_utf8_lossy(m)))
                            .collect();
                        let msg: SharedString = t!(
                            "key_ops.result_removed",
                            count = rendered.len(),
                            items = format!("[{popped_key}] {}", rendered.join(", ")),
                            locale = locale
                        )
                        .to_string()
                        .into();
                        this.emit_info_notification(msg, cx);
                    }
                    None => {
                        this.emit_info_notification(i18n_zset_editor(cx, "zmpop_empty_toast"), cx);
                    }
                }
                this.reload_value(primary_key, cx);
            },
            cx,
        );
    }
}

#[cfg(test)]
mod placement_tests {
    use super::*;

    fn loaded(members: &[(&str, f64)], done: bool) -> RedisZsetValue {
        let size = if done { members.len() } else { members.len() + 10 };
        RedisZsetValue {
            size,
            values: members.iter().map(|(m, s)| (KvElement::from_text(m), *s)).collect(),
            done,
            ..Default::default()
        }
    }

    fn names(zset: &RedisZsetValue) -> Vec<String> {
        zset.values.iter().map(|(m, _)| m.text().to_string()).collect()
    }

    #[test]
    fn a_member_is_placed_once_and_only_inside_what_is_loaded() {
        // Adding a member that is already loaded moves it; it never doubles.
        let mut zset = loaded(&[("a", 1.0), ("b", 2.0), ("c", 3.0)], false);
        place_zset_member(&mut zset, KvElement::from_text("a"), 2.5, None);
        assert_eq!(names(&zset), ["b", "a", "c"]);

        // A score past the last loaded one, with more on the server: left
        // for the pages to bring, so the next page does not skip a member.
        place_zset_member(&mut zset, KvElement::from_text("z"), 99.0, None);
        assert_eq!(names(&zset), ["b", "a", "c"]);
        // Once everything is loaded, the end is a real position.
        zset.done = true;
        place_zset_member(&mut zset, KvElement::from_text("z"), 99.0, None);
        assert_eq!(names(&zset), ["b", "a", "c", "z"]);

        // A rename takes the old row away.
        place_zset_member(
            &mut zset,
            KvElement::from_text("b2"),
            2.0,
            Some(&KvElement::from_text("b")),
        );
        assert_eq!(names(&zset), ["b2", "a", "c", "z"]);
    }

    #[test]
    fn editing_sole_or_tail_member_of_fully_loaded_zset_keeps_it_visible() {
        // Single-item ZSET: both score update and member rename keep the row visible.
        let mut zset = loaded(&[("only", 1.0)], true);
        place_zset_member(
            &mut zset,
            KvElement::from_text("only"),
            5.0,
            Some(&KvElement::from_text("only")),
        );
        assert_eq!(zset.values.len(), 1);
        assert_eq!(zset.values[0].0.text().as_ref(), "only");
        assert_eq!(zset.values[0].1, 5.0);

        // Even if `done` was false while `values.len() == size`, editing still keeps it.
        zset.done = false;
        place_zset_member(
            &mut zset,
            KvElement::from_text("renamed"),
            9.0,
            Some(&KvElement::from_text("only")),
        );
        assert_eq!(names(&zset), ["renamed"]);
        assert_eq!(zset.values[0].1, 9.0);

        // Multi-item fully loaded ZSET: raising a member to the highest score places it at the tail.
        let mut multi = loaded(&[("a", 1.0), ("b", 2.0), ("c", 3.0)], true);
        place_zset_member(
            &mut multi,
            KvElement::from_text("a"),
            10.0,
            Some(&KvElement::from_text("a")),
        );
        assert_eq!(names(&multi), ["b", "c", "a"]);

        // Renaming `"c"` onto an existing member `"b"` deduplicates without duplicating `"b"`.
        place_zset_member(
            &mut multi,
            KvElement::from_text("b"),
            0.5,
            Some(&KvElement::from_text("c")),
        );
        assert_eq!(names(&multi), ["b", "a"]);
        assert_eq!(multi.values[0].1, 0.5);
    }

    #[test]
    fn score_edit_under_keyword_filter_updates_score_in_place() {
        let mut zset = loaded(&[("alpha", 1.0), ("beta", 2.0)], true);
        zset.keyword = Some("a".into());
        place_zset_member(
            &mut zset,
            KvElement::from_text("alpha"),
            42.0,
            Some(&KvElement::from_text("alpha")),
        );
        assert_eq!(names(&zset), ["alpha", "beta"]);
        assert_eq!(zset.values[0].1, 42.0);
    }

    #[test]
    fn a_score_window_keeps_only_members_inside_it() {
        let mut zset = loaded(&[("a", 10.0), ("b", 20.0)], true);
        zset.score_range = Some(("(5".into(), "20".into()));
        place_zset_member(&mut zset, KvElement::from_text("low"), 5.0, None);
        place_zset_member(&mut zset, KvElement::from_text("high"), 21.0, None);
        place_zset_member(&mut zset, KvElement::from_text("mid"), 15.0, None);
        assert_eq!(names(&zset), ["a", "mid", "b"]);
        assert!(score_in_window(1.0, Some(&("-inf".into(), "+inf".into()))));
    }
}
