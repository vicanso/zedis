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

use super::{
    KeyType, RedisValueData, ServerTask, ZedisServerState,
    element::KvElement,
    value::{RedisSetValue, RedisValue, RedisValueStatus},
};
use crate::helpers::unix_ts;
use crate::{
    connection::{ServerDb, set_add, set_add_many, set_card, set_remove, set_replace_member, set_scan},
    error::Error,
    states::{SUCCESS_NOTIFY_THRESHOLD, ServerEvent, i18n_set_editor},
};
use bytes::Bytes;
use gpui::{SharedString, prelude::*};
use std::collections::HashSet;
use std::sync::Arc;
use zedis_core::change_log::ChangeEntry;

type Result<T, E = Error> = std::result::Result<T, E>;

/// Retrieves SET members using Redis SSCAN command for cursor-based pagination.
///
/// # Arguments
/// * `at` - Where the key lives
/// * `key` - The SET key to scan
/// * `keyword` - Optional filter keyword (will be wrapped with wildcards for pattern matching)
/// * `cursor` - Current cursor position (0 to start, returned cursor to continue)
/// * `count` - Hint for number of items to return per iteration
///
/// # Returns
/// A tuple of (next_cursor, values) where next_cursor is 0 when scan is complete
async fn get_redis_set_value(
    at: &ServerDb,
    key: &str,
    keyword: Option<SharedString>,
    cursor: u64,
    count: usize,
) -> Result<(u64, Vec<KvElement>)> {
    // SSCAN with MATCH `*keyword*` (or everything) and COUNT.
    let (next_cursor, raw_values) = set_scan(at, key, keyword.as_deref(), cursor, count).await?;

    // The bytes stay as answered; the text each shows is decoded from them.
    let values = raw_values.into_iter().map(KvElement::from_raw).collect();

    Ok((next_cursor, values))
}

/// Performs initial load of a Redis SET value.
///
/// Fetches the total cardinality (SCARD) and loads the first batch of members (up to 100).
/// This is called when a SET key is first opened in the editor.
///
/// # Arguments
/// * `at` - Where the key lives
/// * `key` - The SET key to load
///
/// # Returns
/// A `RedisValue` containing SET metadata and initial member values
pub(crate) async fn first_load_set_value(at: &ServerDb, key: &str) -> Result<RedisValue> {
    // Get total number of members in the SET
    let size = set_card(at, key).await?;

    // Load first batch of values (up to 100 members)
    let (cursor, values) = get_redis_set_value(at, key, None, 0, 100).await?;

    // If cursor is 0, all values have been loaded in one iteration
    let done = cursor == 0;

    Ok(RedisValue {
        key_type: KeyType::Set,
        data: Some(RedisValueData::Set(Arc::new(RedisSetValue {
            cursor,
            size,
            values,
            done,
            ..Default::default()
        }))),
        ..Default::default()
    })
}

/// Apply an optimistic member edit/rename locally, deduplicating if `new_value`
/// is already present among the loaded rows. Returns `true` when the rename
/// collapsed into an existing loaded member and decremented `set.size`.
fn replace_set_member(set: &mut RedisSetValue, old_value: &KvElement, new_value: KvElement) -> bool {
    if old_value.raw() == new_value.raw() {
        return false;
    }
    let already_present = set.values.iter().any(|v| v.raw() == new_value.raw());
    if let Some(pos) = set.values.iter().position(|v| v.raw() == old_value.raw()) {
        if already_present {
            set.values.remove(pos);
            set.size = set.size.saturating_sub(1);
            return true;
        }
        set.values[pos] = new_value;
    }
    false
}

impl ZedisServerState {
    /// A generic helper for Redis Set operations (Add, Remove, Update).
    /// Handles status switching, optimistic UI updates, and background task execution.
    fn exec_set_op<F, Fut, R>(
        &mut self,
        task: ServerTask,
        cx: &mut Context<Self>,
        optimistic_update: impl FnOnce(&mut RedisSetValue),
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

        // Step 1: Perform local optimistic update
        if let Some(RedisValueData::Set(set_data)) = value.data.as_mut() {
            optimistic_update(Arc::make_mut(set_data));
            cx.emit(ServerEvent::ValueUpdated);
        }
        cx.notify();

        let at = self.at();

        // Step 2: Spawn background task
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
    /// Replaces a member: `SREM` of the member as loaded, `SADD` of its
    /// edited bytes, in one pipeline.
    pub fn update_set_value(&mut self, old_value: KvElement, new_value: Bytes, cx: &mut Context<Self>) {
        let new_value = KvElement::from_raw(new_value);
        let old_value_clone = old_value.clone();
        let new_value_clone = new_value.clone();
        let is_rename = old_value.raw() != new_value.raw();
        let already_loaded = is_rename
            && self
                .open
                .value
                .as_ref()
                .and_then(|v| v.set_value())
                .is_some_and(|s| s.values.iter().any(|v| v.raw() == new_value.raw()));
        let log_key = self.open.key.clone();
        let log_old = old_value.text().to_string();
        let log_new = new_value.text().to_string();

        self.exec_set_op(
            ServerTask::UpdateSetValue,
            cx,
            move |set| {
                let _ = replace_set_member(set, &old_value_clone, new_value_clone);
            },
            move |key, at| async move {
                // SREM + SADD in one pipeline.
                Ok(set_replace_member(&at, &key, old_value.raw(), new_value.raw()).await?)
            },
            move |this, added, cx| {
                if is_rename
                    && !added
                    && !already_loaded
                    && let Some(RedisValueData::Set(set_data)) = this.open.value.as_mut().and_then(|v| v.data.as_mut())
                {
                    let set = Arc::make_mut(set_data);
                    set.size = set.size.saturating_sub(1);
                }
                if let Some(log_key) = log_key {
                    let at = unix_ts();
                    this.record_changes(
                        log_key,
                        vec![
                            ChangeEntry::element(at, log_old, Some(""), None),
                            ChangeEntry::element(at, log_new, None, Some("")),
                        ],
                    );
                }
                cx.emit(ServerEvent::ValueUpdated);
            },
        );
    }
    /// Adds a new member to the Redis SET.
    ///
    /// Uses SADD command which only adds the member if it doesn't already exist.
    /// Updates the UI state and shows appropriate notifications based on the result.
    ///
    /// # Arguments
    /// * `new_value` - The member value to add to the SET
    /// * `cx` - GPUI context for spawning async tasks and UI updates
    pub fn add_set_value(&mut self, new_value: SharedString, cx: &mut Context<Self>) {
        let val_clone = KvElement::from_text(&new_value);
        let log_key = self.open.key.clone();
        let log_member = new_value.to_string();

        self.exec_set_op(
            ServerTask::AddSetValue,
            cx,
            |_| {}, // No optimistic update for add to prevent duplicate UI entries before confirmation
            move |key, at| async move { Ok(set_add(&at, &key, new_value.as_bytes()).await?) },
            move |this, added, cx| {
                // `false`: `SADD` answered 0, the member was already there.
                if added && let Some(log_key) = log_key {
                    this.record_changes(
                        log_key,
                        vec![ChangeEntry::element(unix_ts(), log_member, None, Some(""))],
                    );
                }
                if !added {
                    this.emit_warning_notification(i18n_set_editor(cx, "add_value_exists_tips"), cx);
                } else if let Some(RedisValueData::Set(set_data)) =
                    this.open.value.as_mut().and_then(|v| v.data.as_mut())
                {
                    let set = Arc::make_mut(set_data);
                    set.size += 1;
                    // Only append to UI if scan is complete to maintain consistency
                    if set.done && !set.values.iter().any(|v| v.raw() == val_clone.raw()) {
                        set.values.push(val_clone);
                    }
                    if set.size > SUCCESS_NOTIFY_THRESHOLD {
                        this.emit_success_notification(
                            i18n_set_editor(cx, "add_value_success_tips"),
                            i18n_set_editor(cx, "add_value_success"),
                            cx,
                        );
                    }
                }
                cx.emit(ServerEvent::ValueAdded);
            },
        );
    }

    /// Adds multiple members to the Redis SET in a single `SADD` command.
    pub fn add_set_values(&mut self, new_values: Vec<SharedString>, cx: &mut Context<Self>) {
        let items: Vec<SharedString> = new_values.into_iter().filter(|v| !v.is_empty()).collect();
        if items.is_empty() {
            return;
        }
        if items.len() == 1 {
            self.add_set_value(items[0].clone(), cx);
            return;
        }
        let elements: Vec<KvElement> = items.iter().map(|v| KvElement::from_text(v)).collect();
        let log_key = self.open.key.clone();
        let log_members: Vec<String> = items.iter().map(ToString::to_string).collect();

        self.exec_set_op(
            ServerTask::AddSetValue,
            cx,
            |_| {},
            move |key, at| async move {
                let slices: Vec<&[u8]> = items.iter().map(|v| v.as_bytes()).collect();
                Ok(set_add_many(&at, &key, &slices).await?)
            },
            move |this, added, cx| {
                if added > 0
                    && let Some(log_key) = log_key
                {
                    let at = unix_ts();
                    let entries = log_members
                        .into_iter()
                        .map(|m| ChangeEntry::element(at, m, None, Some("")))
                        .collect();
                    this.record_changes(log_key, entries);
                }
                if added == 0 {
                    this.emit_warning_notification(i18n_set_editor(cx, "add_value_exists_tips"), cx);
                } else if let Some(RedisValueData::Set(set_data)) =
                    this.open.value.as_mut().and_then(|v| v.data.as_mut())
                {
                    let set = Arc::make_mut(set_data);
                    set.size += added;
                    if set.done {
                        for elem in elements {
                            if !set.values.iter().any(|v| v.raw() == elem.raw()) {
                                set.values.push(elem);
                            }
                        }
                    }
                    if set.size > SUCCESS_NOTIFY_THRESHOLD {
                        this.emit_success_notification(
                            i18n_set_editor(cx, "add_value_success_tips"),
                            i18n_set_editor(cx, "add_value_success"),
                            cx,
                        );
                    }
                }
                cx.emit(ServerEvent::ValueAdded);
            },
        );
    }
    /// Applies a filter to SET members by resetting the scan state with a keyword.
    ///
    /// Creates a new SET value state with the filter keyword and triggers a load.
    /// This allows users to search for specific members matching a pattern.
    ///
    /// # Arguments
    /// * `keyword` - The search keyword to filter members (will be wrapped with wildcards)
    /// * `cx` - GPUI context for UI updates
    pub fn filter_set_value(&mut self, keyword: SharedString, cx: &mut Context<Self>) {
        let Some(value) = self.open.value.as_mut() else {
            return;
        };
        let Some(set) = value.set_value() else {
            return;
        };

        // Create new SET state with filter keyword, reset cursor to start fresh scan
        let new_set = RedisSetValue {
            keyword: Some(keyword.clone()),
            size: set.size,
            ..Default::default()
        };
        value.data = Some(RedisValueData::Set(Arc::new(new_set)));
        // A new scan: a page of the previous keyword still in flight is
        // dropped by the generation, so it cannot hold this one back either.
        value.status = RedisValueStatus::Idle;
        self.open.next_epoch();

        // Trigger load with the new filter
        self.load_more_set_value(cx);
    }
    /// Loads the next batch of SET members using cursor-based pagination.
    ///
    /// Uses SSCAN to incrementally load members without blocking on large SETs.
    /// When filtering is active, uses larger batch sizes (1000) and automatically
    /// loads more batches until at least 50 items are collected or scan is complete.
    ///
    /// # Arguments
    /// * `cx` - GPUI context for spawning async tasks and UI updates
    pub fn load_more_set_value(&mut self, cx: &mut Context<Self>) {
        let Some((key, value)) = self.open.try_get_mut_key_value() else {
            return;
        };

        // Extract current cursor and filter keyword from SET state
        let (cursor, keyword) = match value.set_value() {
            Some(set) => (set.cursor, set.keyword.clone()),
            None => return,
        };
        // Update UI to show loading state
        value.status = RedisValueStatus::Loading;
        cx.notify();

        let at = self.at();
        let epoch = self.open.value_epoch;
        cx.emit(ServerEvent::ValuePaginationStarted);

        let keyword_clone = keyword.clone().unwrap_or_default();

        self.spawn_with_arg(
            ServerTask::LoadMoreValue,
            key.clone(),
            // Async operation: fetch next batch using SSCAN
            move || async move {
                // Use larger batch size when filtering to reduce round trips
                let count = if keyword.is_some() { 1000 } else { 100 };

                get_redis_set_value(&at, &key, keyword, cursor, count).await
            },
            // UI callback: merge results and handle auto-loading for filters
            move |this, result, cx| {
                // A page of another value — another key, a reload, an older
                // filter — would append its members and carry its cursor on
                // over this one.
                if this.open.value_epoch != epoch {
                    return;
                }
                let mut should_load_more = false;

                if let Ok((new_cursor, new_values)) = result
                    && let Some(RedisValueData::Set(set_data)) = this.open.value.as_mut().and_then(|v| v.data.as_mut())
                {
                    let set = Arc::make_mut(set_data);
                    set.cursor = new_cursor;

                    // Mark as done when cursor returns to 0 (scan complete)
                    if new_cursor == 0 {
                        set.done = true;
                    }

                    // Append new members to existing list
                    if !new_values.is_empty() {
                        set.values.extend(new_values);
                    }

                    // Auto-load more batches when filtering until we have enough results
                    // This provides better UX by showing meaningful results immediately
                    if !keyword_clone.is_empty() && !set.done && set.values.len() < 50 {
                        should_load_more = true;
                    }
                }

                cx.emit(ServerEvent::ValuePaginationFinished);

                // Reset status to idle
                if let Some(value) = this.open.value.as_mut() {
                    value.status = RedisValueStatus::Idle;
                }
                cx.notify();

                // Recursively load more if needed
                if should_load_more {
                    this.load_more_set_value(cx);
                }
            },
            cx,
        );
    }
    /// Removes a member from the Redis SET.
    ///
    /// Uses SREM command to delete the specified member and updates both the
    /// Redis cardinality and the local UI state.
    ///
    /// # Arguments
    /// * `remove_value` - The member to remove, as loaded
    /// * `cx` - GPUI context for spawning async tasks and UI updates
    pub fn remove_set_value(&mut self, remove_value: KvElement, cx: &mut Context<Self>) {
        let val_clone = remove_value.clone();
        let log_key = self.open.key.clone();
        let log_member = remove_value.text().to_string();

        self.exec_set_op(
            ServerTask::RemoveSetValue,
            cx,
            move |set| {
                set.size = set.size.saturating_sub(1);
                set.values.retain(|v| v.raw() != val_clone.raw());
            },
            move |key, at| async move { Ok(set_remove(&at, &key, &[remove_value.raw().as_ref()]).await?) },
            move |this, removed, cx| {
                if removed > 0
                    && let Some(log_key) = log_key
                {
                    this.record_changes(
                        log_key,
                        vec![ChangeEntry::element(unix_ts(), log_member, Some(""), None)],
                    );
                }
                cx.emit(ServerEvent::ValueUpdated);
            },
        );
    }

    /// Removes several members in one `SREM` — the table's multi-select
    /// delete. One round trip and one optimistic update rather than N of
    /// each, which is the whole point: clearing fifty members used to be
    /// fifty confirmations and fifty commands.
    pub fn remove_set_values(&mut self, remove_values: Vec<KvElement>, cx: &mut Context<Self>) {
        if remove_values.is_empty() {
            return;
        }
        let log_key = self.open.key.clone();
        let log_members: Vec<String> = remove_values.iter().map(|m| m.text().to_string()).collect();
        let gone: HashSet<Bytes> = remove_values.iter().map(|v| v.raw().clone()).collect();
        self.exec_set_op(
            ServerTask::RemoveSetValue,
            cx,
            move |set| {
                let before = set.values.len();
                set.values.retain(|v| !gone.contains(v.raw()));
                set.size = set.size.saturating_sub(before - set.values.len());
            },
            move |key, at| async move {
                let members: Vec<&[u8]> = remove_values.iter().map(|value| value.raw().as_ref()).collect();
                Ok(set_remove(&at, &key, &members).await?)
            },
            move |this, _, cx| {
                if let Some(log_key) = log_key {
                    let at = unix_ts();
                    let entries = log_members
                        .into_iter()
                        .map(|member| ChangeEntry::element(at, member, Some(""), None))
                        .collect();
                    this.record_changes(log_key, entries);
                }
                cx.emit(ServerEvent::ValueUpdated);
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_with(members: &[&str], size: usize) -> RedisSetValue {
        RedisSetValue {
            size,
            values: members.iter().map(|m| KvElement::from_text(m)).collect(),
            done: true,
            ..Default::default()
        }
    }

    fn names(set: &RedisSetValue) -> Vec<String> {
        set.values.iter().map(|m| m.text().to_string()).collect()
    }

    #[test]
    fn rename_set_member_deduplicates_when_colliding_with_existing() {
        let mut set = set_with(&["alpha", "beta"], 2);

        // No-op rename leaves size and members unchanged.
        assert!(!replace_set_member(
            &mut set,
            &KvElement::from_text("alpha"),
            KvElement::from_text("alpha")
        ));
        assert_eq!(names(&set), ["alpha", "beta"]);
        assert_eq!(set.size, 2);

        // Renaming to a brand new member replaces in place.
        assert!(!replace_set_member(
            &mut set,
            &KvElement::from_text("alpha"),
            KvElement::from_text("gamma")
        ));
        assert_eq!(names(&set), ["gamma", "beta"]);
        assert_eq!(set.size, 2);

        // Renaming onto an already-loaded member merges instead of duplicating.
        assert!(replace_set_member(
            &mut set,
            &KvElement::from_text("gamma"),
            KvElement::from_text("beta")
        ));
        assert_eq!(names(&set), ["beta"]);
        assert_eq!(set.size, 1);
    }
}
