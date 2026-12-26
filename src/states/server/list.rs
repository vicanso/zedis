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
    collection::{COLLECTION_PAGE_SIZE, PagedCollection, RowFilterPredicate, continue_noop},
    element::KvElement,
    value::{RedisListValue, RedisValue},
};
use crate::helpers::{fast_contains_ignore_case, unix_ts};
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
use std::future::Future;
use std::sync::Arc;
use zedis_core::change_log::ChangeEntry;

type Result<T, E = Error> = std::result::Result<T, E>;

fn list_filter_predicate(keyword: Option<&SharedString>) -> Option<RowFilterPredicate<KvElement>> {
    let keyword = keyword.filter(|kw| !kw.is_empty())?;
    let needle_lower = keyword.to_lowercase();
    Some(Box::new(move |item: &KvElement| {
        fast_contains_ignore_case(item.text().as_str(), &needle_lower)
    }))
}

/// Fetch a range of elements from a Redis List, bytes kept as answered.
async fn get_redis_list_value(at: &ServerDb, key: &str, start: usize, stop: usize) -> Result<Vec<KvElement>> {
    let value = list_range(at, key, start, stop).await?;
    Ok(value.into_iter().map(KvElement::from_raw).collect())
}

/// Initial load for a List key: fetches `LLEN` and the first [`COLLECTION_PAGE_SIZE`] items.
pub(crate) async fn first_load_list_value(at: &ServerDb, key: &str) -> Result<RedisValue> {
    let size = list_len(at, key).await?;
    let values = get_redis_list_value(at, key, 0, COLLECTION_PAGE_SIZE - 1).await?;
    Ok(RedisValue {
        key_type: KeyType::List,
        data: Some(RedisValueData::List(Arc::new(RedisListValue {
            page: PagedCollection::from_range_page(values, size, COLLECTION_PAGE_SIZE, None),
        }))),
        expire_at: None,
        ..Default::default()
    })
}

impl ZedisServerState {
    fn exec_list_op<F, Fut, R>(
        &mut self,
        task: ServerTask,
        cx: &mut Context<Self>,
        optimistic_update: impl FnOnce(&mut RedisListValue),
        redis_op: F,
        on_success: impl FnOnce(&mut Self, &mut Context<Self>) + Send + 'static,
    ) where
        F: FnOnce(String, ServerDb) -> Fut + Send + 'static,
        Fut: Future<Output = Result<R>> + Send + 'static,
        R: Send + 'static,
    {
        self.exec_collection_write(
            task,
            cx,
            |data| {
                if let RedisValueData::List(list_data) = data {
                    optimistic_update(Arc::make_mut(list_data));
                }
            },
            redis_op,
            move |this, _, cx| on_success(this, cx),
        );
    }

    pub fn filter_list_value(&mut self, keyword: SharedString, cx: &mut Context<Self>) -> bool {
        let Some(value) = self.open.value.as_mut() else {
            return false;
        };
        let Some(RedisValueData::List(list_data)) = value.data.as_mut() else {
            return false;
        };
        let list = Arc::make_mut(list_data);
        let kw = (!keyword.is_empty()).then_some(keyword);
        let pred = list_filter_predicate(kw.as_ref());
        list.page.set_client_filter(kw, pred.as_deref());
        cx.emit(ServerEvent::ValueUpdated);
        true
    }

    /// Removes an item at a specific index using a unique marker to ensure atomicity.
    pub fn remove_list_value(&mut self, index: usize, cx: &mut Context<Self>) {
        let log_key = self.open.key.clone();
        let log_old = self
            .open
            .value
            .as_ref()
            .and_then(|v| v.list_value())
            .and_then(|l| l.values().get(index).map(|v| v.text().to_string()));
        self.exec_list_op(
            ServerTask::RemoveListValue,
            cx,
            |list| {
                list.page.sub_size(1);
                let pred = list_filter_predicate(list.keyword());
                list.page.mutate_rows(None, pred.as_deref(), |rows| {
                    if index < rows.len() {
                        rows.remove(index);
                    }
                });
            },
            move |key, at| async move {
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

    /// Removes several positions in one round trip — the table's multi-select delete.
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
                            .and_then(|l| l.values().get(*i).map(|v| v.text().to_string())),
                    )
                })
                .collect()
        };
        self.exec_list_op(
            ServerTask::RemoveListValue,
            cx,
            move |list| {
                let mut sorted = optimistic;
                sorted.sort_unstable_by(|a, b| b.cmp(a));
                sorted.dedup();
                let pred = list_filter_predicate(list.keyword());
                let removed = list.page.mutate_rows(None, pred.as_deref(), |rows| {
                    let mut removed = 0;
                    for index in sorted {
                        if index < rows.len() {
                            rows.remove(index);
                            removed += 1;
                        }
                    }
                    removed
                });
                list.page.sub_size(removed);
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
                let all_loaded = list.page.is_done();
                list.page.add_size(count);
                let new_size = list.page.size();
                let pred = list_filter_predicate(list.keyword());
                list.page.mutate_rows(None, pred.as_deref(), |rows| {
                    if is_lpush {
                        for (index, value) in shown.into_iter().enumerate() {
                            rows.insert(index, value);
                        }
                    } else if all_loaded || rows.len() + count == new_size {
                        rows.extend(shown);
                    }
                });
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

    /// Updates a specific item in a Redis List using optimistic CAS check.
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
                let pred = list_filter_predicate(list.keyword());
                list.page.mutate_rows(None, pred.as_deref(), |rows| {
                    if index < rows.len() {
                        rows[index] = new_val;
                    }
                });
            },
            move |key, at| async move {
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

    /// Loads the next range page for the current List and marks `done` when the
    /// server returns fewer than [`COLLECTION_PAGE_SIZE`] rows.
    pub fn load_more_list_value(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(list) = self.open.value.as_ref().and_then(|v| v.list_value()) else {
            return false;
        };
        let start = list.page.range_offset();
        let stop = start + COLLECTION_PAGE_SIZE - 1;

        self.spawn_collection_page(
            cx,
            move |key, at| async move { get_redis_list_value(&at, &key, start, stop).await },
            |this, new_values, _| {
                if let Some(RedisValueData::List(list_data)) = this.open.value.as_mut().and_then(|v| v.data.as_mut()) {
                    let list = Arc::make_mut(list_data);
                    let pred = list_filter_predicate(list.keyword());
                    list.page
                        .append_range_page(new_values, COLLECTION_PAGE_SIZE, None, pred.as_deref());
                }
                false
            },
            continue_noop,
        )
    }

    /// Atomically pops one element from the selected list and pushes it onto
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
                        if this.scan.insert_key_if_absent(destination, KeyType::List, -1) {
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

#[cfg(test)]
mod tests {
    use super::super::value::RedisValueStatus;
    use super::*;
    use crate::test_support::init_ui;
    use gpui::{AppContext, TestAppContext};

    #[gpui::test]
    fn filter_list_value_updates_while_loading(cx: &mut TestAppContext) {
        init_ui(cx);
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            let list = RedisListValue::from_loaded(
                vec![KvElement::from_text("alpha"), KvElement::from_text("beta")],
                10,
                false,
            );
            state.open.key = Some("list:loading".into());
            state.open.value = Some(RedisValue {
                status: RedisValueStatus::Loading,
                key_type: KeyType::List,
                data: Some(RedisValueData::List(Arc::new(list))),
                ..Default::default()
            });

            assert!(state.filter_list_value("beta".into(), cx));
            let l = state.value().and_then(|v| v.list_value()).expect("list");
            assert_eq!(l.keyword().map(SharedString::as_ref), Some("beta"));
            assert_eq!(l.page.visible_len(), 1);
            assert_eq!(l.page.visible_row(0).map(|e| e.text().as_ref()), Some("beta"));

            assert!(state.filter_list_value(SharedString::default(), cx));
            let l = state.value().and_then(|v| v.list_value()).expect("list");
            assert_eq!(l.keyword(), None);
            assert_eq!(l.page.visible_len(), 2);
        });
    }
}
