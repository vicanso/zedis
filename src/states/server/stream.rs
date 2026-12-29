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
    KeyType, RedisValueData, ServerEvent, ServerTask, ZedisServerState,
    collection::{COLLECTION_PAGE_SIZE, PagedCollection, RowFilterPredicate, continue_noop},
    element::decode_element,
    value::{
        RedisStreamEntry, RedisStreamValue, RedisValue, RedisValueStatus, StreamConsumerDetail, StreamGroupDetail,
        StreamIdmpInfo, StreamInfoData, StreamPendingEntry, StreamRefPolicy, StreamSummary, StreamTrim,
    },
};
use crate::helpers::fast_contains_ignore_case;
use crate::states::{ZedisGlobalStore, i18n_stream_editor};
use crate::{
    connection::{
        PENDING_PAGE, ServerDb, StreamDeleteOutcome, StreamEntry, StreamGroup, StreamIdmpOption, StreamInfo,
        StreamPending, consumer_create, consumer_delete, group_create, group_destroy, group_set_id, next_stream_id,
        pending_page, stream_ack, stream_ack_delete, stream_ack_many, stream_add_with_options, stream_autoclaim,
        stream_cfgset, stream_claim, stream_delete, stream_delete_with_policy, stream_info, stream_len, stream_nack,
        stream_page, stream_set_id, stream_trim,
    },
    error::Error,
};
use bytes::Bytes;
use gpui::{SharedString, prelude::*};
use rust_i18n::t;
use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;

type Result<T, E = Error> = std::result::Result<T, E>;

fn stream_entry_key(row: &RedisStreamEntry) -> Bytes {
    Bytes::copy_from_slice(row.0.as_bytes())
}

fn stream_filter_predicate(keyword: Option<&SharedString>) -> Option<RowFilterPredicate<RedisStreamEntry>> {
    let keyword = keyword.filter(|kw| !kw.is_empty())?;
    let needle_lower = keyword.to_lowercase();
    Some(Box::new(move |(entry_id, values): &RedisStreamEntry| {
        if fast_contains_ignore_case(entry_id.as_str(), &needle_lower) {
            return true;
        }
        values
            .iter()
            .any(|(_, val)| fast_contains_ignore_case(val.as_str(), &needle_lower))
    }))
}

/// Converts `zedis-connection`'s stream structs into `SharedString` views (ADR 10).
fn project_info(info: StreamInfo) -> StreamInfoData {
    StreamInfoData {
        summary: info.summary.map(|summary| StreamSummary {
            groups_count: summary.groups_count,
            first_entry_id: summary.first_entry_id.into(),
            last_entry_id: summary.last_entry_id.into(),
            last_generated_id: summary.last_generated_id.into(),
            radix_tree_keys: summary.radix_tree_keys,
            radix_tree_nodes: summary.radix_tree_nodes,
            idmp: summary.idmp.map(|idmp| StreamIdmpInfo {
                pids_tracked: idmp.pids_tracked,
                iids_tracked: idmp.iids_tracked,
                iids_added: idmp.iids_added,
                iids_duplicates: idmp.iids_duplicates,
            }),
        }),
        groups: info.groups.into_iter().map(project_group).collect(),
    }
}

fn project_group(group: StreamGroup) -> StreamGroupDetail {
    StreamGroupDetail {
        name: group.name.into(),
        consumers_count: group.consumers_count,
        pending_count: group.pending_count,
        last_delivered_id: group.last_delivered_id.into(),
        lag: group.lag,
        consumers: group
            .consumers
            .into_iter()
            .map(|consumer| StreamConsumerDetail {
                name: consumer.name.into(),
                pending: consumer.pending,
                idle_ms: consumer.idle_ms,
            })
            .collect(),
        pending_entries: group.pending_entries.into_iter().map(project_pending).collect(),
        pending_done: group.pending_done,
    }
}

fn project_pending(entry: StreamPending) -> StreamPendingEntry {
    StreamPendingEntry {
        id: entry.id.into(),
        consumer: entry.consumer.into(),
        idle_ms: entry.idle_ms,
        delivery_count: entry.delivery_count,
    }
}

/// Projects stream entry field bytes through [`decode_element`].
pub fn project_stream_entries(entries: Vec<StreamEntry>) -> Vec<RedisStreamEntry> {
    entries
        .into_iter()
        .map(|(id, fields)| {
            let fields = fields
                .into_iter()
                .map(|(field, value)| (field.into(), decode_element(&value).1))
                .collect();
            (id.into(), fields)
        })
        .collect()
}

/// `(milliseconds, sequence)`, so `…-2` sorts before `…-10`.
fn stream_id_key(id: &str) -> (u64, u64) {
    let mut parts = id.split('-');
    let ms = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
    let seq = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
    (ms, seq)
}

/// Where `id` belongs among `ids`. Newest-first (`reverse`) puts a higher ID first.
fn stream_insert_index(ids: &[&str], id: &str, reverse: bool) -> usize {
    let key = stream_id_key(id);
    ids.iter()
        .position(|other| {
            let other = stream_id_key(other);
            if reverse { other < key } else { other > key }
        })
        .unwrap_or(ids.len())
}

/// Places an entry newly added via `XADD` into loaded rows respecting `reverse` order.
fn place_new_entry(values: &mut Vec<RedisStreamEntry>, entry: RedisStreamEntry, reverse: bool, done: bool) {
    if reverse {
        values.insert(0, entry);
    } else if done {
        values.push(entry);
    }
}

async fn get_redis_stream_value(
    at: &ServerDb,
    key: &str,
    cursor: Option<&str>,
    count: usize,
    reverse: bool,
) -> Result<(String, Vec<RedisStreamEntry>)> {
    let (cursor, entries) = stream_page(at, key, cursor, count, reverse).await?;
    Ok((cursor, project_stream_entries(entries)))
}

pub(crate) async fn first_load_stream_value(at: &ServerDb, key: &str, reverse: bool) -> Result<RedisValue> {
    let size = stream_len(at, key).await?;
    let (cursor, values) = get_redis_stream_value(at, key, None, COLLECTION_PAGE_SIZE, reverse).await?;

    Ok(RedisValue {
        key_type: KeyType::Stream,
        data: Some(RedisValueData::Stream(Arc::new(RedisStreamValue {
            page: PagedCollection::from_stream_page(values, size, cursor, stream_entry_key),
            reverse,
            info: None,
        }))),
        ..Default::default()
    })
}

impl ZedisServerState {
    fn exec_stream_command<F, Fut, R>(
        &mut self,
        task: ServerTask,
        cx: &mut Context<Self>,
        redis_op: F,
        on_success: impl FnOnce(&mut Self, R, &mut Context<Self>) + Send + 'static,
    ) where
        F: FnOnce(String, ServerDb) -> Fut + Send + 'static,
        Fut: Future<Output = Result<R>> + Send + 'static,
        R: Send + 'static,
    {
        self.exec_collection_command(task, cx, redis_op, on_success);
    }

    fn exec_stream_write<F, Fut, R>(
        &mut self,
        task: ServerTask,
        cx: &mut Context<Self>,
        optimistic_update: impl FnOnce(&mut RedisStreamValue),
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
                if let RedisValueData::Stream(stream_data) = data {
                    optimistic_update(Arc::make_mut(stream_data));
                }
            },
            redis_op,
            on_success,
        );
    }

    /// Fetches `XINFO GROUPS / CONSUMERS / XPENDING` for the active stream key.
    pub fn fetch_stream_info(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.open.key.clone() else { return };
        let at = self.at();
        let guard_key = key.clone();

        self.spawn_with_arg(
            ServerTask::FetchStreamInfo,
            key.clone(),
            move || async move { Ok(project_info(stream_info(&at, key.as_str()).await?)) },
            move |this, result, cx| {
                if this.open.key.as_ref() != Some(&guard_key) {
                    return;
                }
                if let Ok(info) = result {
                    if let Some(RedisValueData::Stream(stream_data)) =
                        this.open.value.as_mut().and_then(|v| v.data.as_mut())
                    {
                        Arc::make_mut(stream_data).info = Some(Arc::new(info));
                    }
                    cx.emit(ServerEvent::ValueUpdated);
                    cx.notify();
                }
            },
            cx,
        );
    }

    /// Clears the current stream entries and reloads under `reverse` order with epoch guard.
    pub fn reload_stream_value(&mut self, reverse: bool, cx: &mut Context<Self>) {
        if self.refuse_while_offline(cx) {
            return;
        }
        let Some(key) = self.open.key.clone() else { return };
        let at = self.at();
        self.open.next_epoch();
        let epoch = self.open.value_epoch;

        if let Some(value) = self.open.value.as_mut() {
            value.status = RedisValueStatus::Loading;
        }
        cx.notify();

        self.spawn_with_arg(
            ServerTask::ReloadValue,
            key.clone(),
            move || async move { first_load_stream_value(&at, key.as_str(), reverse).await },
            move |this, result, cx| {
                if this.open.value_epoch != epoch {
                    return;
                }
                let preserved_info = this
                    .open
                    .value
                    .as_ref()
                    .and_then(|v| v.stream_value())
                    .and_then(|sv| sv.info.clone());
                if let Some(value) = this.open.value.as_mut() {
                    value.status = RedisValueStatus::Idle;
                    if let Ok(mut new_value) = result {
                        if let Some(RedisValueData::Stream(stream_data)) = new_value.data.as_mut() {
                            Arc::make_mut(stream_data).info = preserved_info;
                        }
                        value.data = new_value.data;
                        cx.emit(ServerEvent::ValueLoaded);
                    }
                }
                cx.notify();
            },
            cx,
        );
    }

    /// Inserts `entry` into the loaded stream page in ID order and clears any filter.
    pub fn insert_stream_entry(&mut self, entry: StreamEntry, cx: &mut Context<Self>) {
        let projected = project_stream_entries(vec![entry]);
        let Some(entry) = projected.into_iter().next() else {
            return;
        };
        let Some(value) = self.open.value.as_mut() else {
            return;
        };
        let Some(RedisValueData::Stream(stream_data)) = value.data.as_mut() else {
            return;
        };
        let stream = Arc::make_mut(stream_data);
        stream.page.set_client_filter(None, None);
        if stream.page.contains_key(entry.0.as_bytes()) {
            cx.emit(ServerEvent::ValueUpdated);
            return;
        }
        let reverse = stream.reverse;
        stream.page.mutate_rows(Some(&stream_entry_key), None, |rows| {
            let index = stream_insert_index(
                &rows.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
                entry.0.as_str(),
                reverse,
            );
            rows.insert(index, entry);
        });
        cx.emit(ServerEvent::ValueUpdated);
    }

    /// Applies a client-side keyword filter to stream entries without cloning rows.
    pub fn filter_stream_value(&mut self, keyword: SharedString, cx: &mut Context<Self>) -> bool {
        let Some(value) = self.open.value.as_mut() else {
            return false;
        };
        let Some(RedisValueData::Stream(stream_data)) = value.data.as_mut() else {
            return false;
        };
        let stream = Arc::make_mut(stream_data);
        let kw = (!keyword.is_empty()).then_some(keyword);
        let pred = stream_filter_predicate(kw.as_ref());
        stream.page.set_client_filter(kw, pred.as_deref());
        cx.emit(ServerEvent::ValueUpdated);
        true
    }

    /// Loads the next stream page under `value_epoch` guard and deduplicates entry IDs.
    pub fn load_more_stream_value(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(stream) = self.open.value.as_ref().and_then(|v| v.stream_value()) else {
            return false;
        };
        let cursor = stream.page.stream_cursor().to_string();
        let reverse = stream.reverse;

        self.spawn_collection_page(
            cx,
            move |key, at| async move {
                get_redis_stream_value(&at, key.as_str(), Some(cursor.as_str()), COLLECTION_PAGE_SIZE, reverse).await
            },
            |this, (new_cursor, new_values), _| {
                let Some(RedisValueData::Stream(stream_data)) = this.open.value.as_mut().and_then(|v| v.data.as_mut())
                else {
                    return false;
                };
                let stream = Arc::make_mut(stream_data);
                let pred = stream_filter_predicate(stream.keyword());
                stream
                    .page
                    .append_stream_page(new_values, new_cursor, stream_entry_key, pred.as_deref());
                false
            },
            continue_noop,
        )
    }

    pub fn add_stream_value(
        &mut self,
        entry_id: Option<SharedString>,
        values: Vec<(SharedString, SharedString)>,
        cx: &mut Context<Self>,
    ) {
        self.add_stream_value_with_idmp(entry_id, values, StreamIdmpOption::None, cx);
    }

    /// `XADD` with optional Redis 8.6+ `IDMP` / `IDMPAUTO` idempotency fields.
    pub fn add_stream_value_with_idmp(
        &mut self,
        entry_id: Option<SharedString>,
        values: Vec<(SharedString, SharedString)>,
        idmp: StreamIdmpOption,
        cx: &mut Context<Self>,
    ) {
        let values_clone = values.clone();
        let id = entry_id.unwrap_or("*".into());
        let has_idmp = !matches!(idmp, StreamIdmpOption::None);

        self.exec_stream_command(
            ServerTask::AddStreamEntry,
            cx,
            move |key, at| async move {
                let fields: Vec<(String, String)> = values
                    .into_iter()
                    .map(|(field, value)| (field.to_string(), value.to_string()))
                    .collect();
                let new_id = stream_add_with_options(&at, &key, id.as_str(), &fields, &idmp).await?;
                let new_len = if has_idmp {
                    stream_len(&at, &key).await.ok()
                } else {
                    None
                };
                Ok((new_id, new_len))
            },
            move |this, (id, new_len), cx| {
                let mut duplicate = false;
                if let Some(RedisValueData::Stream(stream_data)) =
                    this.open.value.as_mut().and_then(|v| v.data.as_mut())
                {
                    let stream = Arc::make_mut(stream_data);
                    if let Some(len) = new_len {
                        duplicate = len == stream.size();
                        stream.page.set_size(len);
                    } else {
                        stream.page.add_size(1);
                    }
                    if !duplicate && !stream.page.contains_key(id.as_bytes()) {
                        let reverse = stream.reverse;
                        let done = stream.is_done();
                        let pred = stream_filter_predicate(stream.keyword());
                        stream
                            .page
                            .mutate_rows(Some(&stream_entry_key), pred.as_deref(), |rows| {
                                place_new_entry(rows, (id.clone().into(), values_clone), reverse, done);
                            });
                    }
                }
                if duplicate {
                    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                    let msg: SharedString = t!("stream_editor.idmp_duplicate_suppressed", id = id, locale = locale)
                        .to_string()
                        .into();
                    this.emit_info_notification(msg, cx);
                }
                cx.emit(ServerEvent::ValueUpdated);
            },
        );
    }

    /// `XCFGSET key [IDMP-DURATION d] [IDMP-MAXSIZE m]` (Redis 8.6+).
    pub fn configure_stream_idmp(&mut self, duration_sec: Option<u64>, maxsize: Option<u64>, cx: &mut Context<Self>) {
        self.exec_stream_command(
            ServerTask::RunKeyOperation,
            cx,
            move |key, at| async move {
                stream_cfgset(&at, &key, duration_sec, maxsize).await?;
                Ok(())
            },
            |this, _, cx| {
                this.emit_info_notification(i18n_stream_editor(cx, "idmp_configured"), cx);
                this.fetch_stream_info(cx);
            },
        );
    }

    /// Removes one stream entry with optimistic UI removal (`XDEL`) and rollback on failure.
    pub fn remove_stream_value(&mut self, entry_id: SharedString, cx: &mut Context<Self>) {
        self.remove_stream_value_with_policy(entry_id, None, cx);
    }

    /// Removes one stream entry using `XDELEX` when `policy` is `Some`, or `XDEL` when `None`.
    pub fn remove_stream_value_with_policy(
        &mut self,
        entry_id: SharedString,
        policy: Option<StreamRefPolicy>,
        cx: &mut Context<Self>,
    ) {
        self.remove_stream_values_with_policy(vec![entry_id], policy, cx);
    }

    /// Removes several stream entries in one `XDEL` with optimistic UI removal and rollback on failure.
    pub fn remove_stream_values(&mut self, entry_ids: Vec<SharedString>, cx: &mut Context<Self>) {
        self.remove_stream_values_with_policy(entry_ids, None, cx);
    }

    /// Removes one or more stream entries using `XDELEX` (`policy = Some`) or
    /// `XDEL` (`policy = None`), reloading and notifying if `XDELEX` retains
    /// entries still referenced in consumer-group pending lists.
    pub fn remove_stream_values_with_policy(
        &mut self,
        entry_ids: Vec<SharedString>,
        policy: Option<StreamRefPolicy>,
        cx: &mut Context<Self>,
    ) {
        if entry_ids.is_empty() {
            return;
        }
        let gone: HashSet<SharedString> = entry_ids.iter().cloned().collect();
        self.exec_stream_write(
            ServerTask::RemoveStreamEntry,
            cx,
            move |stream| {
                let pred = stream_filter_predicate(stream.keyword());
                stream
                    .page
                    .mutate_rows(Some(&stream_entry_key), pred.as_deref(), |rows| {
                        rows.retain(|(id, _)| !gone.contains(id));
                    });
            },
            move |key, at| async move {
                match policy {
                    Some(policy) => {
                        let owned: Vec<String> = entry_ids.iter().map(ToString::to_string).collect();
                        let outcomes = stream_delete_with_policy(&at, &key, &owned, policy).await?;
                        let deleted = outcomes.iter().filter(|o| **o == StreamDeleteOutcome::Deleted).count();
                        let retained = outcomes.iter().filter(|o| **o == StreamDeleteOutcome::Retained).count();
                        Ok((deleted, retained, true))
                    }
                    None => {
                        let ids: Vec<&str> = entry_ids.iter().map(|id| id.as_str()).collect();
                        let deleted = stream_delete(&at, &key, &ids).await? as usize;
                        Ok((deleted, 0usize, false))
                    }
                }
            },
            |this, (deleted, retained, used_policy), cx| {
                let (reverse, has_info) = this
                    .open
                    .value
                    .as_ref()
                    .and_then(|v| v.stream_value())
                    .map(|s| (s.reverse, s.info.is_some()))
                    .unwrap_or_default();
                if retained > 0 {
                    let message: SharedString = if retained == 1 {
                        i18n_stream_editor(cx, "delex_retained_one")
                    } else {
                        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                        t!("stream_editor.delex_retained_many", count = retained, locale = locale)
                            .to_string()
                            .into()
                    };
                    this.emit_warning_notification(message, cx);
                    this.reload_stream_value(reverse, cx);
                    if has_info {
                        this.fetch_stream_info(cx);
                    }
                    return;
                }
                if let Some(RedisValueData::Stream(stream_data)) =
                    this.open.value.as_mut().and_then(|v| v.data.as_mut())
                {
                    Arc::make_mut(stream_data).page.sub_size(deleted);
                }
                if used_policy && has_info {
                    this.fetch_stream_info(cx);
                }
                cx.emit(ServerEvent::ValueUpdated);
            },
        );
    }

    /// `XGROUP CREATE key group id`.
    pub fn create_stream_group(&mut self, group: SharedString, start_id: SharedString, cx: &mut Context<Self>) {
        self.exec_stream_command(
            ServerTask::CreateStreamGroup,
            cx,
            move |key, at| async move {
                group_create(&at, &key, group.as_str(), start_id.as_str()).await?;
                Ok(())
            },
            |this, _, cx| this.fetch_stream_info(cx),
        );
    }

    /// `XGROUP SETID key group id`.
    pub fn set_stream_group_id(&mut self, group: SharedString, id: SharedString, cx: &mut Context<Self>) {
        self.exec_stream_command(
            ServerTask::SetStreamGroupId,
            cx,
            move |key, at| async move {
                group_set_id(&at, &key, group.as_str(), id.as_str()).await?;
                Ok(())
            },
            |this, _, cx| this.fetch_stream_info(cx),
        );
    }

    /// Appends live-tail `XREAD` entries ring-trimmed to `cap` with key + epoch safety.
    pub fn append_tail_entries(
        &mut self,
        key: &str,
        entries: Vec<RedisStreamEntry>,
        cap: usize,
        cx: &mut Context<Self>,
    ) {
        if entries.is_empty() {
            return;
        }
        if self.open.key.as_ref().map(|k| k.as_str()) != Some(key) {
            return;
        }
        if let Some(RedisValueData::Stream(stream_data)) = self.open.value.as_mut().and_then(|v| v.data.as_mut()) {
            let stream = Arc::make_mut(stream_data);
            let added = entries.len();
            let reverse = stream.reverse;
            let pred = stream_filter_predicate(stream.keyword());
            stream
                .page
                .mutate_rows(Some(&stream_entry_key), pred.as_deref(), |rows| {
                    if reverse {
                        for entry in entries.into_iter().rev() {
                            rows.insert(0, entry);
                        }
                        rows.truncate(cap);
                    } else {
                        rows.extend(entries);
                        if rows.len() > cap {
                            let overflow = rows.len() - cap;
                            rows.drain(0..overflow);
                        }
                    }
                });
            stream.page.add_size(added);
            cx.emit(ServerEvent::ValueUpdated);
            cx.notify();
        }
    }

    /// `XGROUP DESTROY key group`.
    pub fn destroy_stream_group(&mut self, group: SharedString, cx: &mut Context<Self>) {
        self.exec_stream_command(
            ServerTask::DestroyStreamGroup,
            cx,
            move |key, at| async move {
                group_destroy(&at, &key, group.as_str()).await?;
                Ok(())
            },
            |this, _, cx| this.fetch_stream_info(cx),
        );
    }

    /// `XACK key group id`.
    pub fn ack_stream_entry(&mut self, group: SharedString, entry_id: SharedString, cx: &mut Context<Self>) {
        self.exec_stream_command(
            ServerTask::AckStreamEntry,
            cx,
            move |key, at| async move {
                stream_ack(&at, &key, group.as_str(), entry_id.as_str()).await?;
                Ok(())
            },
            |this, _, cx| this.fetch_stream_info(cx),
        );
    }

    /// `XACK key group id [id …]`.
    pub fn ack_stream_entries(&mut self, group: SharedString, entry_ids: Vec<SharedString>, cx: &mut Context<Self>) {
        if entry_ids.is_empty() {
            return;
        }
        self.exec_stream_command(
            ServerTask::AckStreamEntry,
            cx,
            move |key, at| async move {
                let ids: Vec<&str> = entry_ids.iter().map(|id| id.as_str()).collect();
                Ok(stream_ack_many(&at, &key, group.as_str(), &ids).await?)
            },
            |this, acked, cx| {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                let message: SharedString = t!("stream_editor.ack_many_done", count = acked, locale = locale)
                    .to_string()
                    .into();
                let title: SharedString = t!("stream_editor.pending_entries_title", locale = locale)
                    .to_string()
                    .into();
                this.emit_success_notification(message, title, cx);
                this.fetch_stream_info(cx);
            },
        );
    }

    /// `XACKDEL key group KEEPREF IDS 1 id`.
    pub fn ackdel_stream_entry(&mut self, group: SharedString, entry_id: SharedString, cx: &mut Context<Self>) {
        self.exec_stream_command(
            ServerTask::AckDelStreamEntry,
            cx,
            move |key, at| async move {
                stream_ack_delete(&at, &key, group.as_str(), entry_id.as_str()).await?;
                Ok(())
            },
            |this, _, cx| {
                let reverse = this
                    .open
                    .value
                    .as_ref()
                    .and_then(|v| v.stream_value())
                    .map(|s| s.reverse)
                    .unwrap_or_default();
                this.reload_stream_value(reverse, cx);
                this.fetch_stream_info(cx);
            },
        );
    }

    /// `XNACK key group FAIL IDS 1 id`.
    pub fn nack_stream_entry(&mut self, group: SharedString, entry_id: SharedString, cx: &mut Context<Self>) {
        self.exec_stream_command(
            ServerTask::NackStreamEntry,
            cx,
            move |key, at| async move {
                stream_nack(&at, &key, group.as_str(), entry_id.as_str()).await?;
                Ok(())
            },
            |this, _, cx| this.fetch_stream_info(cx),
        );
    }

    /// `XGROUP CREATECONSUMER key group consumer`.
    pub fn create_stream_consumer(&mut self, group: SharedString, consumer: SharedString, cx: &mut Context<Self>) {
        self.exec_stream_command(
            ServerTask::CreateStreamConsumer,
            cx,
            move |key, at| async move { Ok(consumer_create(&at, &key, group.as_str(), consumer.as_str()).await?) },
            |this, created, cx| {
                if !created {
                    this.emit_warning_notification(i18n_stream_editor(cx, "consumer_exists"), cx);
                }
                this.fetch_stream_info(cx);
            },
        );
    }

    /// `XGROUP DELCONSUMER key group consumer`.
    pub fn delete_stream_consumer(&mut self, group: SharedString, consumer: SharedString, cx: &mut Context<Self>) {
        self.exec_stream_command(
            ServerTask::DeleteStreamConsumer,
            cx,
            move |key, at| async move { Ok(consumer_delete(&at, &key, group.as_str(), consumer.as_str()).await?) },
            |this, pending, cx| {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                let message = t!("stream_editor.consumer_deleted", count = pending, locale = locale);
                this.emit_info_notification(message.to_string().into(), cx);
                this.fetch_stream_info(cx);
            },
        );
    }

    /// `XSETID key id`.
    pub fn set_stream_id(&mut self, id: SharedString, cx: &mut Context<Self>) {
        self.exec_stream_command(
            ServerTask::SetStreamId,
            cx,
            move |key, at| async move {
                stream_set_id(&at, &key, id.as_str()).await?;
                Ok(())
            },
            |this, _, cx| {
                this.fetch_stream_info(cx);
            },
        );
    }

    /// `XCLAIM key group consumer 0 id JUSTID`.
    pub fn claim_stream_entry(
        &mut self,
        group: SharedString,
        consumer: SharedString,
        entry_id: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.exec_stream_command(
            ServerTask::ClaimStreamEntry,
            cx,
            move |key, at| async move {
                stream_claim(&at, &key, group.as_str(), consumer.as_str(), entry_id.as_str()).await?;
                Ok(())
            },
            |this, _, cx| this.fetch_stream_info(cx),
        );
    }

    /// `XAUTOCLAIM key group consumer min-idle 0-0 COUNT n JUSTID`.
    pub fn autoclaim_stream_entries(
        &mut self,
        group: SharedString,
        consumer: SharedString,
        min_idle_ms: u64,
        count: usize,
        cx: &mut Context<Self>,
    ) {
        self.exec_stream_command(
            ServerTask::AutoclaimStreamEntries,
            cx,
            move |key, at| async move {
                Ok(stream_autoclaim(&at, &key, group.as_str(), consumer.as_str(), min_idle_ms, count).await?)
            },
            |this, claimed, cx| {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                let message: SharedString = t!("stream_editor.autoclaim_done", count = claimed, locale = locale)
                    .to_string()
                    .into();
                let title: SharedString = t!("stream_editor.autoclaim_title", locale = locale).to_string().into();
                this.emit_success_notification(message, title, cx);
                this.fetch_stream_info(cx);
            },
        );
    }

    /// `XTRIM key MAXLEN n / MINID id`.
    pub fn trim_stream(&mut self, trim: StreamTrim, policy: Option<StreamRefPolicy>, cx: &mut Context<Self>) {
        self.exec_stream_command(
            ServerTask::TrimStream,
            cx,
            move |key, at| async move { Ok(stream_trim(&at, &key, &trim, policy).await?) },
            |this, removed, cx| {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                let message: SharedString = t!("stream_editor.trim_done", count = removed, locale = locale)
                    .to_string()
                    .into();
                let title: SharedString = t!("stream_editor.trim_title", locale = locale).to_string().into();
                this.emit_success_notification(message, title, cx);
                let reverse = this
                    .open
                    .value
                    .as_ref()
                    .and_then(|v| v.stream_value())
                    .map(|s| s.reverse)
                    .unwrap_or_default();
                this.reload_stream_value(reverse, cx);
                this.fetch_stream_info(cx);
            },
        );
    }

    /// Next `XPENDING` page for `group`, appended after the last loaded entry.
    pub fn load_more_stream_pending(&mut self, group: SharedString, cx: &mut Context<Self>) {
        let start = self
            .open
            .value
            .as_ref()
            .and_then(|v| v.stream_value())
            .and_then(|s| s.info.as_ref())
            .and_then(|info| info.groups.iter().find(|g| g.name == group))
            .and_then(|g| g.pending_entries.last())
            .and_then(|entry| next_stream_id(entry.id.as_ref()))
            .unwrap_or_else(|| "-".to_string());
        let group_for_merge = group.clone();
        self.exec_stream_command(
            ServerTask::LoadStreamPending,
            cx,
            move |key, at| async move {
                let entries = pending_page(&at, &key, group.as_ref(), &start).await?;
                Ok(entries.into_iter().map(project_pending).collect::<Vec<_>>())
            },
            move |this, entries: Vec<StreamPendingEntry>, cx| {
                if let Some(RedisValueData::Stream(stream_data)) =
                    this.open.value.as_mut().and_then(|v| v.data.as_mut())
                {
                    let stream = Arc::make_mut(stream_data);
                    if let Some(info) = stream.info.as_mut() {
                        let info = Arc::make_mut(info);
                        if let Some(g) = info.groups.iter_mut().find(|g| g.name == group_for_merge) {
                            g.pending_done = entries.len() < PENDING_PAGE;
                            g.pending_entries.extend(entries);
                        }
                    }
                }
                cx.emit(ServerEvent::ValueUpdated);
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_entry_goes_where_the_order_puts_it() {
        let entry = |id: &str| -> RedisStreamEntry { (id.into(), vec![("n".into(), "1".into())]) };
        let ids = |values: &[RedisStreamEntry]| values.iter().map(|(id, _)| id.to_string()).collect::<Vec<_>>();

        let mut newest_first = vec![entry("3-0"), entry("2-0")];
        place_new_entry(&mut newest_first, entry("4-0"), true, false);
        assert_eq!(ids(&newest_first), ["4-0", "3-0", "2-0"]);

        let mut oldest_first = vec![entry("2-0"), entry("3-0")];
        place_new_entry(&mut oldest_first, entry("4-0"), false, true);
        assert_eq!(ids(&oldest_first), ["2-0", "3-0", "4-0"]);

        let mut more_to_load = vec![entry("2-0"), entry("3-0")];
        place_new_entry(&mut more_to_load, entry("9-0"), false, false);
        assert_eq!(ids(&more_to_load), ["2-0", "3-0"]);
    }

    #[test]
    fn a_stream_value_is_decoded_for_its_cell() {
        let mut msgpack = vec![0x83, 0xa3];
        msgpack.extend_from_slice(b"sku");
        msgpack.push(0xa5);
        msgpack.extend_from_slice(b"SKU-1");
        msgpack.push(0xa3);
        msgpack.extend_from_slice(b"qty");
        msgpack.push(0x02);
        msgpack.push(0xa5);
        msgpack.extend_from_slice(b"price");
        msgpack.push(0xcb);
        msgpack.extend_from_slice(&1.5f64.to_be_bytes());
        let entries = vec![(
            "1-0".to_string(),
            vec![
                ("event".to_string(), b"login".to_vec()),
                ("raw".to_string(), msgpack),
                ("blob".to_string(), vec![0xff, 0xfe, 0x00]),
            ],
        )];
        let projected = project_stream_entries(entries);
        let fields = &projected[0].1;
        assert_eq!(projected[0].0.as_ref(), "1-0");
        assert_eq!(fields[0].1.as_ref(), "login");
        assert!(
            fields[1].1.contains("SKU-1") && !fields[1].1.contains('\u{fffd}'),
            "{}",
            fields[1].1
        );
        assert!(!fields[2].1.contains('\u{fffd}'), "{}", fields[2].1);
    }

    #[test]
    fn a_jumped_id_lands_between_its_neighbours() {
        let newest_first = ["1794281358071-29", "1794281358071-20", "1794281358071-2"];
        assert_eq!(stream_insert_index(&newest_first, "1794281358071-15", true), 2);
        let oldest_first = ["1794281358071-2", "1794281358071-20", "1794281358071-29"];
        assert_eq!(stream_insert_index(&oldest_first, "1794281358071-15", false), 1);
        assert_eq!(stream_insert_index(&oldest_first, "1794281358071-30", false), 3);
    }

    #[test]
    fn exact_page_stream_marks_done_and_appends_new_entry_oldest_first() {
        let page = PagedCollection::from_stream_page(
            vec![("100-0".into(), vec![("k".into(), "v".into())])],
            100,
            "100-0".to_string(),
            stream_entry_key,
        );
        assert!(!page.is_done());

        let mut exact = PagedCollection::from_stream_page(
            vec![("100-0".into(), vec![("k".into(), "v".into())])],
            1,
            "100-0".to_string(),
            stream_entry_key,
        );
        assert!(exact.is_done());
        let done = exact.is_done();
        exact.mutate_rows(Some(&stream_entry_key), None, |rows| {
            place_new_entry(rows, ("101-0".into(), vec![("k".into(), "new".into())]), false, done);
        });
        assert_eq!(exact.loaded_len(), 2);
        assert_eq!(exact.rows()[1].0.as_ref(), "101-0");
    }

    #[gpui::test]
    fn filter_stream_value_updates_while_loading(cx: &mut gpui::TestAppContext) {
        use crate::test_support::init_ui;
        init_ui(cx);

        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            let mut stream = RedisStreamValue::from_loaded(
                vec![
                    ("1-0".into(), vec![("msg".into(), "alpha".into())]),
                    ("2-0".into(), vec![("msg".into(), "beta".into())]),
                ],
                10,
                false,
            );
            stream.page.set_client_filter(None, None);
            state.open.key = Some("stream:loading".into());
            state.open.value = Some(RedisValue {
                status: RedisValueStatus::Loading,
                key_type: KeyType::Stream,
                data: Some(RedisValueData::Stream(Arc::new(stream))),
                ..Default::default()
            });

            assert!(state.filter_stream_value("alpha".into(), cx));
            let s = state.value().and_then(|v| v.stream_value()).expect("stream");
            assert_eq!(s.keyword().map(SharedString::as_ref), Some("alpha"));
            assert_eq!(s.page.visible_len(), 1);
            assert_eq!(s.page.visible_row(0).map(|(id, _)| id.as_ref()), Some("1-0"));

            assert!(state.filter_stream_value(SharedString::default(), cx));
            let s = state.value().and_then(|v| v.stream_value()).expect("stream");
            assert_eq!(s.keyword(), None);
            assert_eq!(s.page.visible_len(), 2);
        });
    }
}
