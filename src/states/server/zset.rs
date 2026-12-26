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
//! Manages range pagination (`ZRANGE`/`ZREVRANGE`), score-window pagination
//! (`ZRANGEBYSCORE`), keyword pattern scanning (`ZSCAN`), optimistic edits,
//! and consistent separation of key `ZCARD` vs active score-window `ZCOUNT`.

use super::element::KvElement;
use super::{
    KeyType, RedisValueData, ServerTask, ZedisServerState,
    collection::{COLLECTION_FILTER_SCAN_COUNT, COLLECTION_PAGE_SIZE, PagedCollection},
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
use std::future::Future;
use std::sync::Arc;
use zedis_core::change_log::ChangeEntry;

type Result<T, E = Error> = std::result::Result<T, E>;

fn zset_member_key(row: &(KvElement, f64)) -> Bytes {
    row.0.raw().clone()
}

/// Retrieves ZSET members using range-based commands (ZRANGE or ZREVRANGE).
async fn get_redis_zset_value(
    at: &ServerDb,
    key: &str,
    sort_order: SortOrder,
    start: usize,
    stop: usize,
) -> Result<Vec<(KvElement, f64)>> {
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

/// A page of the members whose score is within `min..=max`, in the editor's sort order.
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

fn scored_elements(raw: Vec<ScoredMember>) -> Vec<(KvElement, f64)> {
    raw.into_iter()
        .map(|(member, score)| (KvElement::from_raw(member), score))
        .collect()
}

/// Initial load of a Redis ZSET value (`ZCARD` + first rank page).
pub(crate) async fn first_load_zset_value(at: &ServerDb, key: &str, sort_order: SortOrder) -> Result<RedisValue> {
    let size = zset_card(at, key).await?;
    let values = get_redis_zset_value(at, key, sort_order, 0, COLLECTION_PAGE_SIZE - 1).await?;

    Ok(RedisValue {
        key_type: KeyType::Zset,
        data: Some(RedisValueData::Zset(Arc::new(RedisZsetValue {
            page: PagedCollection::from_range_page(values, size, COLLECTION_PAGE_SIZE, Some(&zset_member_key)),
            sort_order,
            score_range: None,
            window_size: None,
        }))),
        expire_at: None,
        ..Default::default()
    })
}

/// Places or moves `(member, score)` (replacing `old` on edit/rename) inside
/// the loaded rows while honoring active keyword and score-window bounds.
fn place_zset_member(zset: &mut RedisZsetValue, member: KvElement, score: f64, old: Option<&KvElement>) {
    let all_loaded = zset.is_done() || (zset.effective_size() > 0 && zset.values().len() >= zset.effective_size());
    let sort_order = zset.sort_order;
    let in_window = score_in_window(score, zset.score_range.as_ref());

    if zset.keyword().is_some() {
        zset.page.mutate_rows(Some(&zset_member_key), None, |rows| {
            if let Some(old_elem) = old
                && old_elem.raw() == member.raw()
                && in_window
                && let Some(entry) = rows.iter_mut().find(|(m, _)| m.raw() == member.raw())
            {
                entry.1 = score;
                return;
            }
            rows.retain(|(m, _)| m.raw() != member.raw() && old.is_none_or(|old| m.raw() != old.raw()));
        });
        return;
    }

    zset.page.mutate_rows(Some(&zset_member_key), None, |rows| {
        rows.retain(|(m, _)| m.raw() != member.raw() && old.is_none_or(|old| m.raw() != old.raw()));
        if !in_window {
            return;
        }
        let idx = rows.partition_point(|(_, s)| {
            if sort_order == SortOrder::Asc {
                *s < score
            } else {
                *s > score
            }
        });
        if idx < rows.len() || all_loaded {
            rows.insert(idx, (member, score));
        }
    });
}

/// Whether `score` falls inside a `ZRANGEBYSCORE` window (`-inf`, `+inf`, `(5`, …).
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

/// Reconciles `page.size()` (`ZCARD`) and optional `window_size` (`ZCOUNT`) after a `ZADD`.
fn apply_zset_put_sizes(
    zset: &mut RedisZsetValue,
    created: usize,
    is_edit: bool,
    same_member: bool,
    new_was_in_loaded: bool,
    new_score: f64,
) {
    if is_edit && !same_member && created == 0 {
        zset.page.sub_size(1);
    } else if !is_edit {
        zset.page.add_size(created);
    }

    let in_window = score_in_window(new_score, zset.score_range.as_ref());
    if let Some(window_size) = &mut zset.window_size {
        if same_member {
            if !in_window {
                *window_size = window_size.saturating_sub(1);
            }
        } else if is_edit {
            // Edited old row was inside the loaded score window; new row stays iff
            // its score lands in window and it wasn't already occupying a window slot.
            let delta = i64::from(in_window && !new_was_in_loaded) - 1;
            if delta < 0 {
                *window_size = window_size.saturating_sub(delta.unsigned_abs() as usize);
            }
        } else if in_window && !new_was_in_loaded {
            *window_size += 1;
        } else if !in_window && new_was_in_loaded {
            *window_size = window_size.saturating_sub(1);
        }
    }
}

fn continue_load_more_zset(state: &mut ZedisServerState, cx: &mut Context<ZedisServerState>) {
    let _ = state.load_more_zset_value(cx);
}

impl ZedisServerState {
    fn exec_zset_op<F, Fut, R>(
        &mut self,
        task: ServerTask,
        cx: &mut Context<Self>,
        optimistic_update: impl FnOnce(&mut RedisZsetValue),
        redis_op: F,
        on_success: impl FnOnce(&mut Self, R, &mut Context<Self>) + Send + 'static,
    ) where
        F: FnOnce(String, ServerDb) -> Fut + Send + 'static,
        Fut: Future<Output = Result<R>> + Send + 'static,
        R: Send + 'static,
    {
        self.exec_collection_write(
            task,
            cx,
            |data| {
                if let RedisValueData::Zset(zset_data) = data {
                    optimistic_update(Arc::make_mut(zset_data));
                }
            },
            redis_op,
            on_success,
        );
    }

    /// Adds or updates a member in the Redis ZSET with the specified score.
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
        let batch_items = optimistic_items.clone();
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
                    zset.page.add_size(count);
                    if let Some(window_size) = &mut zset.window_size {
                        let added_in_window = batch_items
                            .iter()
                            .filter(|(_, s)| score_in_window(*s, zset.score_range.as_ref()))
                            .count();
                        *window_size += added_in_window.min(count);
                    }
                    if zset.effective_size() > SUCCESS_NOTIFY_THRESHOLD {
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
        let is_edit = old_value.is_some();
        let same_member = old_value.as_ref().is_some_and(|old| old.raw() == new_value.raw());
        let log_key = self.open.key.clone();
        let loaded = self.open.value.as_ref().and_then(|v| v.zset_value());
        let new_was_in_loaded = loaded.is_some_and(|z| z.page.contains_key(new_value.raw()));
        let (log_old_score, log_existing_score) = {
            let score_of = |member: &KvElement| {
                loaded.as_ref().and_then(|z| {
                    z.values()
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
                        Some(_) if same_member => vec![ChangeEntry::element(
                            at,
                            log_new_member,
                            log_old_score.as_deref(),
                            Some(log_new_score.as_str()),
                        )],
                        Some(old) => vec![
                            ChangeEntry::element(at, old, log_old_score.as_deref(), None),
                            ChangeEntry::element(
                                at,
                                log_new_member,
                                log_existing_score.as_deref(),
                                Some(log_new_score.as_str()),
                            ),
                        ],
                        None if count == 1 => {
                            vec![ChangeEntry::element(
                                at,
                                log_new_member,
                                None,
                                Some(log_new_score.as_str()),
                            )]
                        }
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
                if let Some(RedisValueData::Zset(zset_data)) = this.open.value.as_mut().and_then(|v| v.data.as_mut()) {
                    let zset = Arc::make_mut(zset_data);
                    apply_zset_put_sizes(zset, count, is_edit, same_member, new_was_in_loaded, score);
                    if !is_edit && zset.effective_size() > SUCCESS_NOTIFY_THRESHOLD {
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

    /// Applies a keyword filter to ZSET members by switching to `ZSCAN`, preserving true `ZCARD`.
    pub fn filter_zset_value(&mut self, keyword: SharedString, cx: &mut Context<Self>) -> bool {
        if self.refuse_while_offline(cx) {
            return false;
        }
        let Some(value) = self.open.value.as_mut() else {
            return false;
        };
        let Some(zset) = value.zset_value() else {
            return false;
        };

        let page = if keyword.is_empty() {
            PagedCollection::reset_for_range(zset.size())
        } else {
            PagedCollection::reset_for_scan(zset.size(), Some(keyword))
        };
        let new_zset = RedisZsetValue {
            page,
            sort_order: zset.sort_order,
            score_range: None,
            window_size: None,
        };
        value.data = Some(RedisValueData::Zset(Arc::new(new_zset)));
        value.status = RedisValueStatus::Idle;
        self.open.next_epoch();
        self.load_more_zset_value(cx)
    }

    /// Re-walks the sorted set in `order` (`ZRANGE` / `ZREVRANGE`), keeping any active filter or window.
    pub fn set_zset_sort_order(&mut self, order: SortOrder, cx: &mut Context<Self>) {
        if self.refuse_while_offline(cx) {
            return;
        }
        let Some((_, value)) = self.open.try_get_mut_key_value() else {
            return;
        };
        let Some(zset) = value.zset_value() else {
            return;
        };
        if zset.sort_order == order {
            return;
        }
        let page = if let Some(keyword) = zset.keyword().cloned() {
            PagedCollection::reset_for_scan(zset.size(), Some(keyword))
        } else {
            PagedCollection::reset_for_range(zset.size())
        };
        let new_zset = RedisZsetValue {
            page,
            sort_order: order,
            score_range: zset.score_range.clone(),
            window_size: zset.window_size,
        };
        value.data = Some(RedisValueData::Zset(Arc::new(new_zset)));
        self.open.next_epoch();
        let _ = self.load_more_zset_value(cx);
    }

    /// Narrows the table to a score window (`ZRANGEBYSCORE`), preserving `ZCARD`
    /// while storing the window count separately in `window_size`.
    pub fn filter_zset_by_score(&mut self, min: SharedString, max: SharedString, cx: &mut Context<Self>) {
        if self.refuse_while_offline(cx) {
            return;
        }
        let Some((key, value)) = self.open.try_get_mut_key_value() else {
            return;
        };
        let Some(zset) = value.zset_value() else {
            return;
        };
        let sort_order = zset.sort_order;
        let total_size = zset.size();
        let min = normalize_score_bound(&min).unwrap_or_else(|| "-inf".to_string());
        let max = normalize_score_bound(&max).unwrap_or_else(|| "+inf".to_string());

        value.data = Some(RedisValueData::Zset(Arc::new(RedisZsetValue {
            page: PagedCollection::reset_for_range(total_size),
            sort_order,
            score_range: Some((min.clone().into(), max.clone().into())),
            window_size: Some(0),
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
                let window_count = zset_count_by_score(&at, &key, &min, &max).await?;
                let values =
                    get_redis_zset_by_score(&at, &key, sort_order, (&min, &max), 0, COLLECTION_PAGE_SIZE).await?;
                Ok((window_count, values))
            },
            move |this, result, cx| {
                if this.open.value_epoch != epoch {
                    return;
                }
                if let Some(value) = this.open.value.as_mut() {
                    value.status = RedisValueStatus::Idle;
                }
                if let Ok((window_count, values)) = result
                    && let Some(RedisValueData::Zset(zset_data)) =
                        this.open.value.as_mut().and_then(|v| v.data.as_mut())
                {
                    let zset = Arc::make_mut(zset_data);
                    zset.window_size = Some(window_count);
                    zset.page
                        .append_range_page(values, COLLECTION_PAGE_SIZE, Some(&zset_member_key), None);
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

    /// Loads the next batch of ZSET members using rank range, score range, or `ZSCAN`.
    pub fn load_more_zset_value(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(zset) = self.open.value.as_ref().and_then(|v| v.zset_value()) else {
            return false;
        };
        let start = zset.page.range_offset();
        let stop = start + COLLECTION_PAGE_SIZE - 1;
        let sort_order = zset.sort_order;
        let keyword = zset.keyword().cloned().unwrap_or_default();
        let cursor = zset.page.scan_cursor();
        let score_range = zset.score_range.clone();

        self.spawn_collection_page(
            cx,
            move |key, at| async move {
                if let Some((min, max)) = score_range {
                    let values =
                        get_redis_zset_by_score(&at, &key, sort_order, (&min, &max), start, COLLECTION_PAGE_SIZE)
                            .await?;
                    Ok((0, values))
                } else if keyword.is_empty() {
                    let values = get_redis_zset_value(&at, &key, sort_order, start, stop).await?;
                    Ok((0, values))
                } else {
                    let pattern = format!("*{keyword}*");
                    search_redis_zset_value(&at, &key, cursor, &pattern, COLLECTION_FILTER_SCAN_COUNT as u64).await
                }
            },
            |this, (new_cursor, new_values), _| {
                let Some(RedisValueData::Zset(zset_data)) = this.open.value.as_mut().and_then(|v| v.data.as_mut())
                else {
                    return false;
                };
                let zset = Arc::make_mut(zset_data);
                if zset.keyword().is_some() {
                    zset.page
                        .append_scan_page(new_values, new_cursor, zset_member_key, None);
                    return zset.page.needs_auto_continue(true);
                }
                zset.page
                    .append_range_page(new_values, COLLECTION_PAGE_SIZE, Some(&zset_member_key), None);
                false
            },
            continue_load_more_zset,
        )
    }

    /// Removes a single member from the Redis ZSET.
    pub fn remove_zset_value(&mut self, remove_value: KvElement, cx: &mut Context<Self>) {
        let remove_value_clone = remove_value.clone();
        let log_key = self.open.key.clone();
        let log_old_score = self.open.value.as_ref().and_then(|v| v.zset_value()).and_then(|z| {
            z.values()
                .iter()
                .find(|(m, _)| m.raw() == remove_value.raw())
                .map(|(_, s)| s.to_string())
        });
        let log_member = remove_value.text().to_string();
        self.exec_zset_op(
            ServerTask::RemoveZsetValue,
            cx,
            move |zset| {
                zset.page.sub_size(1);
                let score_range = zset.score_range.clone();
                let removed_in_window = zset.page.mutate_rows(Some(&zset_member_key), None, |rows| {
                    let mut in_win = 0;
                    rows.retain(|(name, score)| {
                        let drop_row = name.raw() == remove_value_clone.raw();
                        if drop_row && score_in_window(*score, score_range.as_ref()) {
                            in_win += 1;
                        }
                        !drop_row
                    });
                    in_win
                });
                if let Some(window_size) = &mut zset.window_size {
                    *window_size = window_size.saturating_sub(removed_in_window);
                }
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

    /// Removes several members in one `ZREM` — the table's multi-select delete.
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
                        z.values()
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
                let score_range = zset.score_range.clone();
                let (removed, in_win) = zset.page.mutate_rows(Some(&zset_member_key), None, |rows| {
                    let before = rows.len();
                    let mut in_win = 0;
                    rows.retain(|(name, score)| {
                        let drop_row = gone.contains(name.raw());
                        if drop_row && score_in_window(*score, score_range.as_ref()) {
                            in_win += 1;
                        }
                        !drop_row
                    });
                    (before - rows.len(), in_win)
                });
                zset.page.sub_size(removed);
                if let Some(window_size) = &mut zset.window_size {
                    *window_size = window_size.saturating_sub(in_win);
                }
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
        RedisZsetValue::from_loaded(
            members.iter().map(|(m, s)| (KvElement::from_text(m), *s)).collect(),
            size,
            done,
        )
    }

    fn names(zset: &RedisZsetValue) -> Vec<String> {
        zset.values().iter().map(|(m, _)| m.text().to_string()).collect()
    }

    #[test]
    fn a_member_is_placed_once_and_only_inside_what_is_loaded() {
        let mut zset = loaded(&[("a", 1.0), ("b", 2.0), ("c", 3.0)], false);
        place_zset_member(&mut zset, KvElement::from_text("a"), 2.5, None);
        assert_eq!(names(&zset), ["b", "a", "c"]);

        place_zset_member(&mut zset, KvElement::from_text("z"), 99.0, None);
        assert_eq!(names(&zset), ["b", "a", "c"]);

        zset.page =
            PagedCollection::from_loaded(zset.values().to_vec(), zset.size(), true).with_seen_keys(zset_member_key);
        place_zset_member(&mut zset, KvElement::from_text("z"), 99.0, None);
        assert_eq!(names(&zset), ["b", "a", "c", "z"]);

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
        let mut zset = loaded(&[("only", 1.0)], true);
        place_zset_member(
            &mut zset,
            KvElement::from_text("only"),
            5.0,
            Some(&KvElement::from_text("only")),
        );
        assert_eq!(zset.values().len(), 1);
        assert_eq!(zset.values()[0].0.text().as_ref(), "only");
        assert_eq!(zset.values()[0].1, 5.0);

        zset.page = PagedCollection::from_loaded(zset.values().to_vec(), 1, false).with_seen_keys(zset_member_key);
        place_zset_member(
            &mut zset,
            KvElement::from_text("renamed"),
            9.0,
            Some(&KvElement::from_text("only")),
        );
        assert_eq!(names(&zset), ["renamed"]);
        assert_eq!(zset.values()[0].1, 9.0);

        let mut multi = loaded(&[("a", 1.0), ("b", 2.0), ("c", 3.0)], true);
        place_zset_member(
            &mut multi,
            KvElement::from_text("a"),
            10.0,
            Some(&KvElement::from_text("a")),
        );
        assert_eq!(names(&multi), ["b", "c", "a"]);

        place_zset_member(
            &mut multi,
            KvElement::from_text("b"),
            0.5,
            Some(&KvElement::from_text("c")),
        );
        assert_eq!(names(&multi), ["b", "a"]);
        assert_eq!(multi.values()[0].1, 0.5);
    }

    #[test]
    fn score_edit_under_keyword_filter_updates_score_in_place() {
        let mut zset = loaded(&[("alpha", 1.0), ("beta", 2.0)], true);
        zset.page = PagedCollection::reset_for_scan(2, Some("a".into()));
        zset.page.append_scan_page(
            vec![
                (KvElement::from_text("alpha"), 1.0),
                (KvElement::from_text("beta"), 2.0),
            ],
            0,
            zset_member_key,
            None,
        );
        place_zset_member(
            &mut zset,
            KvElement::from_text("alpha"),
            42.0,
            Some(&KvElement::from_text("alpha")),
        );
        assert_eq!(names(&zset), ["alpha", "beta"]);
        assert_eq!(zset.values()[0].1, 42.0);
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

    #[test]
    fn score_window_preserves_total_cardinality_and_tracks_window_mutations() {
        let mut zset = loaded(&[("a", 10.0), ("b", 20.0)], true);
        zset.page.set_size(10); // ZCARD is 10
        zset.score_range = Some(("10".into(), "20".into()));
        zset.window_size = Some(2); // ZCOUNT is 2
        assert_eq!(zset.size(), 10);
        assert_eq!(zset.effective_size(), 2);

        // Adding outside the score window increases ZCARD without inflating window_size.
        apply_zset_put_sizes(&mut zset, 1, false, false, false, 50.0);
        assert_eq!(zset.size(), 11);
        assert_eq!(zset.effective_size(), 2);

        // Moving an existing loaded member's score outside the window keeps ZCARD and shrinks window_size.
        apply_zset_put_sizes(&mut zset, 0, true, true, true, 50.0);
        assert_eq!(zset.size(), 11);
        assert_eq!(zset.effective_size(), 1);
    }

    #[test]
    fn local_zset_member_add_and_eviction_adjust_range_offset() {
        let mut zset = RedisZsetValue {
            page: PagedCollection::from_range_page(
                vec![(KvElement::from_text("a"), 1.0), (KvElement::from_text("b"), 2.0)],
                20,
                2,
                Some(&zset_member_key),
            ),
            ..Default::default()
        };
        assert_eq!(zset.page.range_offset(), 2);

        // Adding a member inside the loaded prefix increments range_offset.
        place_zset_member(&mut zset, KvElement::from_text("mid"), 1.5, None);
        assert_eq!(names(&zset), ["a", "mid", "b"]);
        assert_eq!(zset.page.range_offset(), 3);

        // Adding beyond the loaded range does not enter `rows` and leaves range_offset intact.
        place_zset_member(&mut zset, KvElement::from_text("tail"), 99.0, None);
        assert_eq!(names(&zset), ["a", "mid", "b"]);
        assert_eq!(zset.page.range_offset(), 3);

        // Moving an existing loaded member beyond the loaded range drops it from `rows` and decrements range_offset.
        place_zset_member(
            &mut zset,
            KvElement::from_text("mid"),
            99.0,
            Some(&KvElement::from_text("mid")),
        );
        assert_eq!(names(&zset), ["a", "b"]);
        assert_eq!(zset.page.range_offset(), 2);
    }
}
