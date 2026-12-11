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
    value::{RedisListValue, RedisValue, RedisValueStatus},
};
use crate::helpers::unix_ts;
use crate::{
    connection::{
        Capability, FromEnd, ServerDb, list_len, list_move, list_mpop, list_push_many, list_range,
        list_set_if_unchanged, remove_list_indexes,
    },
    error::Error,
    states::{ServerEvent, ZedisGlobalStore, i18n_list_editor},
};
use bytes::Bytes;
use gpui::{SharedString, prelude::*};
use rust_i18n::t;
use std::sync::Arc;
use zedis_core::change_log::ChangeEntry;

type Result<T, E = Error> = std::result::Result<T, E>;

/// Fetch a range of elements from a Redis List, bytes kept as answered.
async fn get_redis_list_value(at: &ServerDb, key: &str, start: usize, stop: usize) -> Result<Vec<KvElement>> {
    let value = list_range(at, key, start, stop).await?;
    Ok(value.into_iter().map(KvElement::from_raw).collect())
}

/// Initial load for a List key.
/// Fetches the total length (LLEN) and the first 100 items.
pub(crate) async fn first_load_list_value(at: &ServerDb, key: &str) -> Result<RedisValue> {
    let size = list_len(at, key).await?;
    let values = get_redis_list_value(at, key, 0, 99).await?;
    Ok(RedisValue {
        key_type: KeyType::List,
        data: Some(RedisValueData::List(Arc::new(RedisListValue {
            size,
            values,
            ..Default::default()
        }))),
        expire_at: None,
        ..Default::default()
    })
}

impl ZedisServerState {
    /// A generic helper to execute Redis List operations with optimistic UI updates.
    ///
    /// - `task`: The specific server task type for tracking.
    /// - `optimistic_update`: Logic to modify the local state immediately for better UI responsiveness.
    /// - `redis_op`: The actual async Redis command execution.
    ///
    /// A failure reloads the list from the server (`reload_after_failed_write`)
    /// instead of undoing the optimistic change by hand: a hand-written undo
    /// has to know what the change did, and the one for `RPUSH` popped the
    /// last *loaded* element even when the push had not been shown there —
    /// on a partly loaded list, a real element vanished from the table.
    fn exec_list_op<F, Fut, R>(
        &mut self,
        task: ServerTask,
        cx: &mut Context<Self>,
        optimistic_update: impl FnOnce(&mut RedisListValue),
        redis_op: F,
        // Runs only when the write succeeded — where the change log records,
        // so a failed write never appears in it.
        on_success: impl FnOnce(&mut Self, &mut Context<Self>) + Send + 'static,
    ) where
        F: FnOnce(String, ServerDb) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<R>> + Send,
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

        // Step 1: Set status and perform optimistic UI update
        value.status = RedisValueStatus::Updating;
        if let Some(RedisValueData::List(list_data)) = value.data.as_mut() {
            optimistic_update(Arc::make_mut(list_data));
            cx.emit(ServerEvent::ValueUpdated);
        }
        cx.notify();

        let at = self.at();

        // Step 2: Spawn background task for Redis operation
        self.spawn(
            task,
            move || async move {
                redis_op(key_str, at).await?;
                Ok(())
            },
            move |this, result, cx| {
                // Another value is on screen now (a key switch, a reload):
                // its rows and status are not this write's to touch.
                if this.open.value_epoch != epoch {
                    return;
                }
                if let Some(value) = this.open.value.as_mut() {
                    value.status = RedisValueStatus::Idle;
                }
                // Step 3: what the server holds, not what the optimistic
                // update assumed, after a failure.
                if result.is_ok() {
                    on_success(this, cx);
                    this.refresh_value_header(cx);
                } else {
                    this.reload_after_failed_write(cx);
                }
                cx.notify();
            },
            cx,
        );
    }

    pub fn filter_list_value(&mut self, keyword: SharedString, cx: &mut Context<Self>) {
        let Some((_, value)) = self.open.try_get_mut_key_value() else {
            return;
        };
        let Some(list_value) = value.list_value() else {
            return;
        };
        let new_list_value = RedisListValue {
            keyword: Some(keyword.clone()),
            size: list_value.size,
            values: list_value.values.clone(),
        };
        value.data = Some(RedisValueData::List(Arc::new(new_list_value)));
        cx.emit(ServerEvent::ValueUpdated);
    }
    /// Removes an item at a specific index using a unique marker to ensure atomicity.
    pub fn remove_list_value(&mut self, index: usize, cx: &mut Context<Self>) {
        let log_key = self.open.key.clone();
        let log_old = self
            .open
            .value
            .as_ref()
            .and_then(|v| v.list_value())
            .and_then(|l| l.values.get(index).map(|v| v.text().to_string()));
        // Note: For List removal, rollback requires the original value.
        // In this simplified version, we focus on the shared structure.
        self.exec_list_op(
            ServerTask::RemoveListValue,
            cx,
            |list| {
                list.size = list.size.saturating_sub(1);
                if index < list.values.len() {
                    list.values.remove(index);
                }
            },
            move |key, at| async move {
                // Redis cannot remove by position; `remove_list_indexes` is
                // the marker workaround, in one MULTI.
                remove_list_indexes(&at, &key, &[index]).await?;
                Ok(())
            },
            move |this, _cx| {
                if let Some(log_key) = log_key {
                    this.record_changes(
                        log_key,
                        vec![ChangeEntry::element(
                            unix_ts(),
                            format!("#{index}"),
                            log_old.as_deref(),
                            None,
                        )],
                    );
                }
            },
        );
    }
    /// Removes several positions in one round trip — the table's
    /// multi-select delete. The renumbering that makes repeated index
    /// deletion wrong is handled by [`remove_list_indexes`].
    pub fn remove_list_values(&mut self, indexes: Vec<usize>, cx: &mut Context<Self>) {
        if indexes.is_empty() {
            return;
        }
        let optimistic = indexes.clone();
        let log_key = self.open.key.clone();
        let log_removed: Vec<(usize, Option<String>)> = {
            let loaded = self.open.value.as_ref().and_then(|v| v.list_value());
            indexes
                .iter()
                .map(|i| {
                    (
                        *i,
                        loaded
                            .as_ref()
                            .and_then(|l| l.values.get(*i).map(|v| v.text().to_string())),
                    )
                })
                .collect()
        };
        self.exec_list_op(
            ServerTask::RemoveListValue,
            cx,
            move |list| {
                // Descending, so each removal leaves the lower indexes valid.
                let mut sorted = optimistic;
                sorted.sort_unstable_by(|a, b| b.cmp(a));
                sorted.dedup();
                for index in sorted {
                    if index < list.values.len() {
                        list.values.remove(index);
                        list.size = list.size.saturating_sub(1);
                    }
                }
            },
            move |key, at| async move {
                remove_list_indexes(&at, &key, &indexes).await?;
                Ok(())
            },
            move |this, _cx| {
                if let Some(log_key) = log_key {
                    let at = unix_ts();
                    let entries = log_removed
                        .into_iter()
                        .map(|(index, old)| ChangeEntry::element(at, format!("#{index}"), old.as_deref(), None))
                        .collect();
                    this.record_changes(log_key, entries);
                }
            },
        );
    }

    /// Pushes every value in one `LPUSH` or `RPUSH`, in the order entered.
    ///
    /// `LPUSH` inserts right to left, so the bytes go out reversed and the
    /// block still reads in the entered order at the head.
    pub fn push_list_values(&mut self, new_values: Vec<SharedString>, mode: SharedString, cx: &mut Context<Self>) {
        if new_values.is_empty() {
            return;
        }
        let is_lpush = mode == "1";
        let shown: Vec<KvElement> = new_values.iter().map(|value| KvElement::from_text(value)).collect();
        let count = shown.len();
        let log_key = self.open.key.clone();
        let log_values: Vec<String> = new_values.iter().map(ToString::to_string).collect();
        let wire: Vec<Vec<u8>> = if is_lpush {
            new_values.iter().rev().map(|value| value.as_bytes().to_vec()).collect()
        } else {
            new_values.iter().map(|value| value.as_bytes().to_vec()).collect()
        };

        self.exec_list_op(
            ServerTask::PushListValue,
            cx,
            move |list| {
                list.size += count;
                if is_lpush {
                    for (index, value) in shown.into_iter().enumerate() {
                        list.values.insert(index, value);
                    }
                } else if list.values.len() + count == list.size {
                    list.values.extend(shown);
                }
            },
            move |key, at| async move {
                let refs: Vec<&[u8]> = wire.iter().map(Vec::as_slice).collect();
                list_push_many(&at, &key, &refs, is_lpush).await?;
                Ok(())
            },
            move |this, _cx| {
                if let Some(log_key) = log_key {
                    let target = if is_lpush { "LPUSH" } else { "RPUSH" };
                    let entries = log_values
                        .iter()
                        .map(|value| ChangeEntry::element(unix_ts(), target, None, Some(value.as_str())))
                        .collect();
                    this.record_changes(log_key, entries);
                }
            },
        );
    }
    /// Update a specific item in a Redis List.
    ///
    /// Performs an optimistic lock check: the element at `index` must still
    /// hold `original`'s bytes before `new` is written.
    pub fn update_list_value(&mut self, index: usize, original: KvElement, new: Bytes, cx: &mut Context<Self>) {
        let new = KvElement::from_raw(new);
        let new_val = new.clone();
        let log_key = self.open.key.clone();
        let log_old = original.text().to_string();
        let log_new = new.text().to_string();

        self.exec_list_op(
            ServerTask::UpdateListValue,
            cx,
            move |list| {
                if index < list.values.len() {
                    list.values[index] = new_val;
                }
            },
            move |key, at| async move {
                // Optimistic check: the row is only written while it still
                // holds what the editor loaded.
                if !list_set_if_unchanged(&at, &key, index, original.raw(), new.raw()).await? {
                    return Err(Error::Invalid {
                        message: "Value changed on server".into(),
                    });
                }
                Ok(())
            },
            move |this, _cx| {
                if let Some(log_key) = log_key {
                    this.record_changes(
                        log_key,
                        vec![ChangeEntry::element(
                            unix_ts(),
                            format!("#{index}"),
                            Some(log_old.as_str()),
                            Some(log_new.as_str()),
                        )],
                    );
                }
            },
        );
    }
    /// Load the next page of items for the current List.
    pub fn load_more_list_value(&mut self, cx: &mut Context<Self>) {
        let Some((key, value)) = self.open.try_get_mut_key_value() else {
            return;
        };

        // Check if we have valid list data
        let current_len = match value.list_value() {
            Some(list) => list.values.len(),
            None => return,
        };
        value.status = RedisValueStatus::Loading;
        cx.notify();

        let at = self.at();
        // Calculate pagination
        let start = current_len;
        let stop = start + 99; // Load 100 items
        cx.emit(ServerEvent::ValuePaginationStarted);
        let epoch = self.open.value_epoch;
        self.spawn_with_arg(
            ServerTask::LoadMoreValue,
            key.clone(),
            move || async move {
                // Fetch only the new items
                let new_values = get_redis_list_value(&at, &key, start, stop).await?;
                Ok(new_values)
            },
            move |this, result, cx| {
                // A page of another key's list, or of this one before a
                // reload, would be appended to the rows on screen.
                if this.open.value_epoch != epoch {
                    return;
                }
                if let Ok(new_values) = result
                    && !new_values.is_empty()
                {
                    // Update Local State (UI Thread)
                    // Append new items to the existing list
                    if let Some(RedisValueData::List(list_data)) =
                        this.open.value.as_mut().and_then(|v| v.data.as_mut())
                    {
                        let list = Arc::make_mut(list_data);
                        list.values.extend(new_values);
                    }
                }
                cx.emit(ServerEvent::ValuePaginationFinished);
                if let Some(value) = this.open.value.as_mut() {
                    value.status = RedisValueStatus::Idle;
                }
                cx.notify();
            },
            cx,
        );
    }

    /// Atomically pop one element from the selected list and push it onto
    /// `destination` (`LMOVE source destination LEFT|RIGHT LEFT|RIGHT`).
    pub fn move_list_element(&mut self, destination: SharedString, from: FromEnd, to: FromEnd, cx: &mut Context<Self>) {
        if !self.can(Capability::MutateContainer) || self.refuse_while_offline(cx) {
            return;
        }
        let Some(source) = self.open.key.clone() else {
            return;
        };
        let destination: SharedString = destination.trim().to_string().into();
        if destination.is_empty() {
            return;
        }
        let at = self.at();
        let src_arg = source.to_string();
        let dst_arg = destination.to_string();
        let from_label = match from {
            FromEnd::Head => "LEFT",
            FromEnd::Tail => "RIGHT",
        };
        let to_label = match to {
            FromEnd::Head => "LEFT",
            FromEnd::Tail => "RIGHT",
        };
        let log_desc = format!("LMOVE {dst_arg} {from_label} {to_label}");
        self.spawn_with_arg(
            ServerTask::RunKeyOperation,
            source.clone(),
            move || async move { Ok(list_move(&at, &src_arg, &dst_arg, from, to).await?) },
            move |this, result, cx| {
                let Ok(moved) = result else {
                    return;
                };
                this.record_changes(source.clone(), vec![ChangeEntry::operation(unix_ts(), log_desc)]);
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                match moved {
                    Some(raw) => {
                        let preview = String::from_utf8_lossy(&raw).to_string();
                        let msg: SharedString = t!(
                            "list_editor.moved_toast",
                            dest = destination.as_ref(),
                            value = preview,
                            locale = locale
                        )
                        .to_string()
                        .into();
                        this.emit_info_notification(msg, cx);
                        if !this.scan.keys.contains_key(&destination) {
                            this.scan.keys.insert(destination.clone(), KeyType::List);
                            Arc::make_mut(&mut this.scan.key_ttls).insert(destination, -1);
                            this.scan.renew_tree_id();
                            cx.emit(ServerEvent::KeyTreeUpdated);
                            this.refresh_dbsize_now(cx);
                        }
                    }
                    None => {
                        this.emit_info_notification(i18n_list_editor(cx, "mpop_empty_toast"), cx);
                    }
                }
                this.reload_value(source, cx);
            },
            cx,
        );
    }

    /// Multi-key list pop (`LMPOP numkeys key… LEFT|RIGHT COUNT count`, Redis 7.0+).
    pub fn mpop_list_elements(
        &mut self,
        extra_keys: Vec<SharedString>,
        side: FromEnd,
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
        let side_label = match side {
            FromEnd::Head => "LEFT",
            FromEnd::Tail => "RIGHT",
        };
        let log_desc = format!("LMPOP {} {side_label} COUNT {count}", keys.len());
        self.spawn_with_arg(
            ServerTask::RunKeyOperation,
            primary_key.clone(),
            move || async move {
                let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
                Ok(list_mpop(&at, &refs, side, count).await?)
            },
            move |this, result, cx| {
                let Ok(popped) = result else {
                    return;
                };
                this.record_changes(primary_key.clone(), vec![ChangeEntry::operation(unix_ts(), log_desc)]);
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                match popped {
                    Some((popped_key, items)) => {
                        let rendered: Vec<String> =
                            items.iter().map(|b| String::from_utf8_lossy(b).into_owned()).collect();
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
                        this.emit_info_notification(i18n_list_editor(cx, "mpop_empty_toast"), cx);
                    }
                }
                this.reload_value(primary_key, cx);
            },
            cx,
        );
    }
}
