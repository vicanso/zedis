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

//! Unified paged collection state and lifecycle helpers for Hash, List, Set,
//! ZSet, and Stream values.
//!
//! Two layers live here:
//! - [`PagedCollection<R>`]: pure in-process container owning loaded rows,
//!   authoritative server cardinality, pagination cursor (`Scan`, `Range`, or
//!   `StreamId`), termination (`done`), raw-key deduplication for `SCAN`/stream
//!   pages, and cached client-side filter row indices.
//! - `ZedisServerState` collection lifecycle helpers (`exec_collection_write`,
//!   `exec_collection_command`, `spawn_collection_page`): enforcing offline
//!   refusal, `value_epoch` generation checks, single error notification via
//!   `settle_task`, failed-write reload rollback, and header refresh.

use super::{RedisValueData, ServerEvent, ServerTask, ZedisServerState, value::RedisValueStatus};
use crate::connection::ServerDb;
use crate::error::Error;
use ahash::AHashSet;
use bytes::Bytes;
use gpui::{SharedString, prelude::*};
use std::future::Future;

#[cfg(test)]
mod tests;

type Result<T, E = Error> = std::result::Result<T, E>;

/// Client-side row filter predicate used to reproject [`PagedCollection`] rows.
pub type RowFilterPredicate<R> = Box<dyn Fn(&R) -> bool>;

/// Default page size for initial loads and pagination across paged collections.
pub const COLLECTION_PAGE_SIZE: usize = 100;
/// Larger SCAN COUNT hint used while server-side keyword/expiring filter is active.
pub const COLLECTION_FILTER_SCAN_COUNT: usize = 1000;
/// Minimum visible rows auto-continued across pages when filtering or tailing cursor scans.
pub const AUTO_CONTINUE_MIN_ROWS: usize = 50;

/// Pagination state carried by a [`PagedCollection`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageCursor {
    /// Redis `SCAN` family (`HSCAN`, `SSCAN`, `ZSCAN`) cursor; `0` means complete.
    Scan(u64),
    /// Range/offset pagination (`LRANGE`, `ZRANGE`, `ZRANGEBYSCORE`); stores the
    /// next 0-based raw server offset to request.
    Range(usize),
    /// Redis Stream entry ID cursor for `XRANGE` / `XREVRANGE`; empty string when complete.
    StreamId(String),
}

impl Default for PageCursor {
    fn default() -> Self {
        Self::Scan(0)
    }
}

/// Pure in-process container backing all five Redis paged collection types.
#[derive(Debug, Clone)]
pub struct PagedCollection<R> {
    rows: Vec<R>,
    size: usize,
    cursor: PageCursor,
    done: bool,
    keyword: Option<SharedString>,
    seen_keys: AHashSet<Bytes>,
    visible_indexes: Option<Vec<usize>>,
}

impl<R> Default for PagedCollection<R> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            size: 0,
            cursor: PageCursor::default(),
            done: false,
            keyword: None,
            seen_keys: AHashSet::new(),
            visible_indexes: None,
        }
    }
}

impl<R: PartialEq> PartialEq for PagedCollection<R> {
    fn eq(&self, other: &Self) -> bool {
        self.size == other.size
            && self.cursor == other.cursor
            && self.done == other.done
            && self.keyword == other.keyword
            && self.visible_indexes == other.visible_indexes
            && self.rows == other.rows
    }
}

fn normalize_keyword(keyword: Option<SharedString>) -> Option<SharedString> {
    keyword.filter(|kw| !kw.is_empty())
}

impl<R> PagedCollection<R> {
    /// Constructs a scan-backed collection from an initial `SCAN` reply page.
    pub fn from_scan_page(
        rows: Vec<R>,
        size: usize,
        next_cursor: u64,
        keyword: Option<SharedString>,
        key_of: impl Fn(&R) -> Bytes,
    ) -> Self {
        let mut collection = Self {
            rows: Vec::with_capacity(rows.len()),
            size,
            cursor: PageCursor::Scan(next_cursor),
            done: next_cursor == 0,
            keyword: normalize_keyword(keyword),
            seen_keys: AHashSet::with_capacity(rows.len()),
            visible_indexes: None,
        };
        collection.push_rows_dedup(rows, Some(&key_of), None);
        collection
    }

    /// Constructs a range-backed collection (`LRANGE`, `ZRANGE`, `ZRANGEBYSCORE`).
    ///
    /// Pass `key_of = Some(...)` for collections with unique members (`ZSet`)
    /// or `None` when duplicates are valid (`List`). Marks `done` immediately
    /// when a short page (`fetched < page_limit`) or full cardinality is reached.
    pub fn from_range_page(rows: Vec<R>, size: usize, page_limit: usize, key_of: Option<&dyn Fn(&R) -> Bytes>) -> Self {
        let fetched = rows.len();
        let mut collection = Self {
            rows: Vec::with_capacity(rows.len()),
            size,
            cursor: PageCursor::Range(fetched),
            done: false,
            keyword: None,
            seen_keys: if key_of.is_some() {
                AHashSet::with_capacity(rows.len())
            } else {
                AHashSet::new()
            },
            visible_indexes: None,
        };
        collection.push_rows_dedup(rows, key_of, None);
        if fetched < page_limit || collection.rows.len() >= size {
            collection.done = true;
        }
        collection
    }

    /// Constructs a stream collection from an initial `XRANGE`/`XREVRANGE` page.
    pub fn from_stream_page(rows: Vec<R>, size: usize, next_cursor: String, key_of: impl Fn(&R) -> Bytes) -> Self {
        let mut collection = Self {
            rows: Vec::with_capacity(rows.len()),
            size,
            cursor: PageCursor::StreamId(next_cursor.clone()),
            done: false,
            keyword: None,
            seen_keys: AHashSet::with_capacity(rows.len()),
            visible_indexes: None,
        };
        collection.push_rows_dedup(rows, Some(&key_of), None);
        if next_cursor.is_empty() || collection.rows.len() >= size {
            collection.done = true;
        }
        collection
    }

    /// Constructs a collection from pre-loaded rows (snapshots and tests).
    pub fn from_loaded(rows: Vec<R>, size: usize, done: bool) -> Self {
        Self {
            rows,
            size,
            cursor: PageCursor::default(),
            done,
            keyword: None,
            seen_keys: AHashSet::new(),
            visible_indexes: None,
        }
    }

    /// Populates the internal deduplication index from existing rows.
    pub fn with_seen_keys(mut self, key_of: impl Fn(&R) -> Bytes) -> Self {
        self.rebuild_seen_keys(&key_of);
        self
    }

    /// Builds an empty collection ready to begin a fresh scan query.
    pub fn reset_for_scan(size: usize, keyword: Option<SharedString>) -> Self {
        Self {
            size,
            keyword: normalize_keyword(keyword),
            cursor: PageCursor::Scan(0),
            done: false,
            ..Self::default()
        }
    }

    /// Builds an empty collection ready for range/score-window pagination.
    pub fn reset_for_range(size: usize) -> Self {
        Self {
            size,
            cursor: PageCursor::Range(0),
            done: false,
            ..Self::default()
        }
    }

    pub fn rows(&self) -> &[R] {
        &self.rows
    }

    pub fn loaded_len(&self) -> usize {
        self.rows.len()
    }

    pub fn visible_len(&self) -> usize {
        self.visible_indexes.as_ref().map_or(self.rows.len(), Vec::len)
    }

    /// Maps a visible table row index into the underlying index in [`Self::rows`].
    pub fn real_index(&self, visible_ix: usize) -> Option<usize> {
        match &self.visible_indexes {
            Some(indexes) => indexes.get(visible_ix).copied(),
            None => (visible_ix < self.rows.len()).then_some(visible_ix),
        }
    }

    pub fn visible_row(&self, visible_ix: usize) -> Option<&R> {
        self.real_index(visible_ix).and_then(|ix| self.rows.get(ix))
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn set_size(&mut self, size: usize) {
        self.size = size;
    }

    pub fn add_size(&mut self, delta: usize) {
        self.size = self.size.saturating_add(delta);
    }

    pub fn sub_size(&mut self, delta: usize) {
        self.size = self.size.saturating_sub(delta);
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn keyword(&self) -> Option<&SharedString> {
        self.keyword.as_ref()
    }

    pub fn scan_cursor(&self) -> u64 {
        match self.cursor {
            PageCursor::Scan(c) => c,
            _ => 0,
        }
    }

    pub fn range_offset(&self) -> usize {
        match self.cursor {
            PageCursor::Range(offset) => offset,
            _ => self.rows.len(),
        }
    }

    pub fn stream_cursor(&self) -> &str {
        match &self.cursor {
            PageCursor::StreamId(id) => id.as_str(),
            _ => "",
        }
    }

    pub fn is_client_filtered(&self) -> bool {
        self.visible_indexes.is_some()
    }

    pub fn contains_key(&self, key: &[u8]) -> bool {
        self.seen_keys.contains(key)
    }

    /// Whether another background page should be fetched automatically to
    /// reach [`AUTO_CONTINUE_MIN_ROWS`] visible rows.
    pub fn needs_auto_continue(&self, auto_fill: bool) -> bool {
        auto_fill && !self.done && self.visible_len() < AUTO_CONTINUE_MIN_ROWS
    }

    /// Appends a `SCAN` page, skipping keys already present in `seen_keys`.
    pub fn append_scan_page(
        &mut self,
        new_rows: Vec<R>,
        next_cursor: u64,
        key_of: impl Fn(&R) -> Bytes,
        filter_pred: Option<&dyn Fn(&R) -> bool>,
    ) {
        self.push_rows_dedup(new_rows, Some(&key_of), filter_pred);
        self.cursor = PageCursor::Scan(next_cursor);
        if next_cursor == 0 {
            self.done = true;
        }
    }

    /// Appends a range/score-window page, advancing the raw server offset and
    /// terminating when fewer rows than `page_limit` arrive.
    pub fn append_range_page(
        &mut self,
        new_rows: Vec<R>,
        page_limit: usize,
        key_of: Option<&dyn Fn(&R) -> Bytes>,
        filter_pred: Option<&dyn Fn(&R) -> bool>,
    ) {
        let fetched = new_rows.len();
        let next_offset = match self.cursor {
            PageCursor::Range(offset) => offset.saturating_add(fetched),
            _ => self.rows.len().saturating_add(fetched),
        };
        self.push_rows_dedup(new_rows, key_of, filter_pred);
        self.cursor = PageCursor::Range(next_offset);
        if fetched < page_limit {
            self.done = true;
        }
    }

    /// Appends a stream page, skipping duplicate entry IDs and stopping when
    /// `next_cursor` is empty or loaded rows reach server `XLEN`.
    pub fn append_stream_page(
        &mut self,
        new_rows: Vec<R>,
        next_cursor: String,
        key_of: impl Fn(&R) -> Bytes,
        filter_pred: Option<&dyn Fn(&R) -> bool>,
    ) {
        self.push_rows_dedup(new_rows, Some(&key_of), filter_pred);
        if next_cursor.is_empty() || self.rows.len() >= self.size {
            self.done = true;
        }
        self.cursor = PageCursor::StreamId(next_cursor);
    }

    /// Updates client-side keyword filter and recomputes cached visible row indices.
    pub fn set_client_filter(&mut self, keyword: Option<SharedString>, filter_pred: Option<&dyn Fn(&R) -> bool>) {
        self.keyword = normalize_keyword(keyword);
        self.reproject_filter(filter_pred);
    }

    /// Recomputes `visible_indexes` from `filter_pred` (`None` clears client projection).
    pub fn reproject_filter(&mut self, filter_pred: Option<&dyn Fn(&R) -> bool>) {
        self.visible_indexes = filter_pred.map(|pred| {
            self.rows
                .iter()
                .enumerate()
                .filter(|(_, row)| pred(row))
                .map(|(ix, _)| ix)
                .collect()
        });
    }

    /// Mutates rows in place, keeping `seen_keys`, range offset, and client
    /// filter indices synchronized.
    pub fn mutate_rows<T>(
        &mut self,
        key_of: Option<&dyn Fn(&R) -> Bytes>,
        filter_pred: Option<&dyn Fn(&R) -> bool>,
        mutate: impl FnOnce(&mut Vec<R>) -> T,
    ) -> T {
        let before = self.rows.len();
        let out = mutate(&mut self.rows);
        let after = self.rows.len();
        if let PageCursor::Range(offset) = &mut self.cursor {
            if after >= before {
                *offset = offset.saturating_add(after - before);
            } else {
                *offset = offset.saturating_sub(before - after);
            }
        }
        if let Some(key_of) = key_of {
            self.rebuild_seen_keys(key_of);
        }
        self.reproject_filter(filter_pred);
        out
    }

    fn rebuild_seen_keys(&mut self, key_of: &dyn Fn(&R) -> Bytes) {
        self.seen_keys.clear();
        self.seen_keys.reserve(self.rows.len());
        for row in &self.rows {
            self.seen_keys.insert(key_of(row));
        }
    }

    fn push_rows_dedup(
        &mut self,
        new_rows: Vec<R>,
        key_of: Option<&dyn Fn(&R) -> Bytes>,
        filter_pred: Option<&dyn Fn(&R) -> bool>,
    ) {
        if filter_pred.is_some() && self.visible_indexes.is_none() {
            self.reproject_filter(filter_pred);
        }
        self.rows.reserve(new_rows.len());
        for row in new_rows {
            if let Some(key_of) = key_of
                && !self.seen_keys.insert(key_of(&row))
            {
                continue;
            }
            let row_ix = self.rows.len();
            let matches_filter = filter_pred.is_some_and(|pred| pred(&row));
            self.rows.push(row);
            if matches_filter && let Some(indexes) = self.visible_indexes.as_mut() {
                indexes.push(row_ix);
            }
        }
    }
}

pub(super) fn continue_noop(_: &mut ZedisServerState, _: &mut Context<ZedisServerState>) {}

impl ZedisServerState {
    /// Optimistically mutates the open collection, sends the write to Redis
    /// guarded by `value_epoch`, refreshes the key header on success, and reloads
    /// the key from the server if the write fails.
    ///
    /// Error reporting runs once through `spawn_with_arg` (`settle_task`), so
    /// callers never issue duplicate `emit_error_notification` calls.
    pub(super) fn exec_collection_write<F, Fut, R>(
        &mut self,
        task: ServerTask,
        cx: &mut Context<Self>,
        optimistic_update: impl FnOnce(&mut RedisValueData),
        redis_op: F,
        on_success: impl FnOnce(&mut Self, R, &mut Context<Self>) + Send + 'static,
    ) where
        F: FnOnce(String, ServerDb) -> Fut + Send + 'static,
        Fut: Future<Output = Result<R>> + Send + 'static,
        R: Send + 'static,
    {
        if self.refuse_while_offline(cx) {
            return;
        }
        let epoch = self.open.value_epoch;
        let Some((key, value)) = self.open.try_get_mut_key_value() else {
            return;
        };
        let key_arg = key.clone();
        let key_str = key.to_string();
        value.status = RedisValueStatus::Updating;

        if let Some(data) = value.data.as_mut() {
            optimistic_update(data);
            cx.emit(ServerEvent::ValueUpdated);
        }
        cx.notify();

        let at = self.at();
        self.spawn_with_arg(
            task,
            key_arg,
            move || async move { redis_op(key_str, at).await },
            move |this, result, cx| {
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
                    Err(_) => {
                        this.reload_after_failed_write(cx);
                    }
                }
                cx.notify();
            },
            cx,
        );
    }

    /// Executes a non-optimistic command scoped to the active collection (e.g.
    /// stream group/consumer/ACK operations or `XADD`) under `value_epoch`
    /// protection without wiping loaded rows on error.
    pub(super) fn exec_collection_command<F, Fut, R>(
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
        if self.refuse_while_offline(cx) {
            return;
        }
        let epoch = self.open.value_epoch;
        let Some((key, value)) = self.open.try_get_mut_key_value() else {
            return;
        };
        let key_arg = key.clone();
        let key_str = key.to_string();
        value.status = RedisValueStatus::Updating;
        cx.notify();

        let at = self.at();
        self.spawn_with_arg(
            task,
            key_arg,
            move || async move { redis_op(key_str, at).await },
            move |this, result, cx| {
                if this.open.value_epoch != epoch {
                    return;
                }
                if let Some(value) = this.open.value.as_mut() {
                    value.status = RedisValueStatus::Idle;
                }
                if let Ok(data) = result {
                    on_success(this, data, cx);
                    this.refresh_value_header(cx);
                }
                cx.notify();
            },
            cx,
        );
    }

    /// Fetches the next collection page under `value_epoch` protection and runs
    /// `apply_page`, optionally triggering `continue_load` when more rows are needed.
    /// Returns `true` when a background page task was spawned.
    pub(super) fn spawn_collection_page<F, Fut, P>(
        &mut self,
        cx: &mut Context<Self>,
        fetch_page: F,
        apply_page: impl FnOnce(&mut Self, P, &mut Context<Self>) -> bool + Send + 'static,
        continue_load: fn(&mut Self, &mut Context<Self>),
    ) -> bool
    where
        F: FnOnce(String, ServerDb) -> Fut + Send + 'static,
        Fut: Future<Output = Result<P>> + Send + 'static,
        P: Send + 'static,
    {
        if self.refuse_while_offline(cx) {
            return false;
        }
        let epoch = self.open.value_epoch;
        let Some((key, value)) = self.open.try_get_mut_key_value() else {
            return false;
        };
        let key_arg = key.clone();
        let key_str = key.to_string();
        value.status = RedisValueStatus::Loading;
        cx.notify();

        let at = self.at();
        cx.emit(ServerEvent::ValuePaginationStarted);

        self.spawn_with_arg(
            ServerTask::LoadMoreValue,
            key_arg,
            move || async move { fetch_page(key_str, at).await },
            move |this, result, cx| {
                if this.open.value_epoch != epoch {
                    return;
                }
                let should_load_more = match result {
                    Ok(page) => apply_page(this, page, cx),
                    Err(_) => false,
                };
                cx.emit(ServerEvent::ValuePaginationFinished);
                if let Some(value) = this.open.value.as_mut() {
                    value.status = RedisValueStatus::Idle;
                }
                cx.notify();
                if should_load_more {
                    continue_load(this, cx);
                }
            },
            cx,
        );
        true
    }
}
