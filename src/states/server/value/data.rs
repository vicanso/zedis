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

//! Collection and stream value payloads (`RedisValueData` variants and
//! pagination wrappers) plus typed accessors on [`RedisValue`].

use super::super::collection::PagedCollection;
use super::super::element::KvElement;
use super::{RedisBytesValue, RedisValue};
use bytes::Bytes;
use gpui::SharedString;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Redis value data variants for different data types
#[derive(Debug, Clone, PartialEq)]
pub enum RedisValueData {
    Bytes(Arc<RedisBytesValue>),
    List(Arc<RedisListValue>),
    Set(Arc<RedisSetValue>),
    Zset(Arc<RedisZsetValue>),
    Hash(Arc<RedisHashValue>),
    Stream(Arc<RedisStreamValue>),
}

/// Redis Set value structure with pagination support
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RedisSetValue {
    pub page: PagedCollection<KvElement>,
}

impl RedisSetValue {
    pub fn from_loaded(values: Vec<KvElement>, size: usize, done: bool) -> Self {
        Self {
            page: PagedCollection::from_loaded(values, size, done).with_seen_keys(|m| m.raw().clone()),
        }
    }

    pub fn values(&self) -> &[KvElement] {
        self.page.rows()
    }

    pub fn size(&self) -> usize {
        self.page.size()
    }

    pub fn is_done(&self) -> bool {
        self.page.is_done()
    }

    pub fn keyword(&self) -> Option<&SharedString> {
        self.page.keyword()
    }
}

/// Rank order a sorted set is walked in — `ZRANGE` (score ascending) or
/// `ZREVRANGE` (descending).
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum SortOrder {
    #[default]
    Asc,
    Desc,
}

impl SortOrder {
    pub fn toggled(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }
}

/// Redis Sorted Set value structure with pagination and sorting support
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RedisZsetValue {
    pub page: PagedCollection<(KvElement, f64)>,
    pub sort_order: SortOrder,
    /// Active score window as `ZRANGEBYSCORE` spells it (`-inf`, `(5`, …).
    ///
    /// The one query a sorted set is actually *for*: members are ordered by
    /// score, so "everything between 100 and 200" is a range read, while the
    /// keyword filter can only match member names. The two are mutually
    /// exclusive — setting either clears the other — because they page
    /// through different commands and mixing them would need a client-side
    /// intersection over data neither one fully loaded.
    pub score_range: Option<(SharedString, SharedString)>,
    /// Cardinality inside `score_range` (`ZCOUNT`), kept distinct from
    /// `page.size()` (`ZCARD`) so clearing or switching filters restores the
    /// real key cardinality without drift.
    pub window_size: Option<usize>,
}

impl RedisZsetValue {
    pub fn from_loaded(values: Vec<(KvElement, f64)>, size: usize, done: bool) -> Self {
        Self {
            page: PagedCollection::from_loaded(values, size, done).with_seen_keys(|(m, _)| m.raw().clone()),
            ..Default::default()
        }
    }

    pub fn values(&self) -> &[(KvElement, f64)] {
        self.page.rows()
    }

    pub fn size(&self) -> usize {
        self.page.size()
    }

    /// Cardinality to display/page against: the active score window count if
    /// filtered by score, otherwise the key's `ZCARD`.
    pub fn effective_size(&self) -> usize {
        self.window_size.unwrap_or_else(|| self.page.size())
    }

    pub fn is_done(&self) -> bool {
        self.page.is_done()
    }

    pub fn keyword(&self) -> Option<&SharedString> {
        self.page.keyword()
    }
}

/// Redis Hash value structure with pagination support
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RedisHashValue {
    pub page: PagedCollection<(KvElement, KvElement)>,
    /// Per-field TTL in seconds (only populated on Redis 7.4+), keyed by
    /// the field's shown text.
    /// A field absent from this map has no expiry.
    pub field_ttls: HashMap<SharedString, i64>,
    /// When `true`, only fields with an active TTL in `field_ttls` are shown.
    pub expiring_only: bool,
}

impl RedisHashValue {
    pub fn from_loaded(values: Vec<(KvElement, KvElement)>, size: usize, done: bool) -> Self {
        Self {
            page: PagedCollection::from_loaded(values, size, done).with_seen_keys(|(f, _)| f.raw().clone()),
            ..Default::default()
        }
    }

    pub fn with_field_ttls(mut self, field_ttls: HashMap<SharedString, i64>) -> Self {
        self.field_ttls = field_ttls;
        self.refresh_expiring_filter();
        self
    }

    pub fn with_expiring_only(mut self, expiring_only: bool) -> Self {
        self.expiring_only = expiring_only;
        self.refresh_expiring_filter();
        self
    }

    /// Synchronizes `page`'s client-side filter projection with `expiring_only` and `field_ttls`.
    pub fn refresh_expiring_filter(&mut self) {
        if self.expiring_only {
            let ttls = &self.field_ttls;
            let pred = |(field, _): &(KvElement, KvElement)| ttls.contains_key(field.text());
            self.page.reproject_filter(Some(&pred));
        } else {
            self.page.reproject_filter(None);
        }
    }

    pub fn values(&self) -> &[(KvElement, KvElement)] {
        self.page.rows()
    }

    pub fn size(&self) -> usize {
        self.page.size()
    }

    pub fn is_done(&self) -> bool {
        self.page.is_done()
    }

    pub fn keyword(&self) -> Option<&SharedString> {
        self.page.keyword()
    }
}

/// Redis List value structure
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RedisListValue {
    pub page: PagedCollection<KvElement>,
}

impl RedisListValue {
    pub fn from_loaded(values: Vec<KvElement>, size: usize, done: bool) -> Self {
        Self {
            page: PagedCollection::from_loaded(values, size, done),
        }
    }

    pub fn values(&self) -> &[KvElement] {
        self.page.rows()
    }

    pub fn size(&self) -> usize {
        self.page.size()
    }

    pub fn is_done(&self) -> bool {
        self.page.is_done()
    }

    pub fn keyword(&self) -> Option<&SharedString> {
        self.page.keyword()
    }
}

/// Structure: (Message ID, Vec<(Field, Value)>)
pub type RedisStreamEntry = (SharedString, Vec<(SharedString, SharedString)>);
/// A single consumer within a stream group (from XINFO CONSUMERS).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamConsumerDetail {
    pub name: SharedString,
    /// Number of messages pending delivery to this consumer.
    pub pending: usize,
    /// Milliseconds since the consumer last interacted with the server.
    pub idle_ms: i64,
}

/// A pending-message entry (from XPENDING key group - + count).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamPendingEntry {
    pub id: SharedString,
    pub consumer: SharedString,
    /// Milliseconds elapsed since the message was delivered.
    pub idle_ms: i64,
    /// Number of times the message has been delivered.
    pub delivery_count: i64,
}

/// Full details for one consumer group (from XINFO GROUPS + XINFO CONSUMERS + XPENDING).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamGroupDetail {
    pub name: SharedString,
    pub consumers_count: usize,
    pub pending_count: usize,
    pub last_delivered_id: SharedString,
    /// Number of entries not yet delivered to any consumer (0 = no lag);
    /// `None` when the server does not report one (see `StreamGroup::lag`).
    pub lag: Option<i64>,
    pub consumers: Vec<StreamConsumerDetail>,
    pub pending_entries: Vec<StreamPendingEntry>,
    /// Whether `pending_entries` already holds the whole PEL — false when
    /// the last XPENDING page came back full, so more can be loaded.
    pub pending_done: bool,
}

/// Idempotent-producer counters (`XINFO STREAM`, Redis 8.6+ with IDMP in
/// use or configured). Absent from older servers' replies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamIdmpInfo {
    /// Producers currently tracked (`pids-tracked`).
    pub pids_tracked: usize,
    /// Idempotency ids currently tracked (`iids-tracked`).
    pub iids_tracked: usize,
    /// Entries added through IDMP (`iids-added`).
    pub iids_added: usize,
    /// Duplicate publishes suppressed (`iids-duplicates`) — the number
    /// that proves the at-most-once guarantee is doing work.
    pub iids_duplicates: usize,
}

/// Macro-level stream metrics from XINFO STREAM.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamSummary {
    /// Number of consumer groups subscribed to this stream.
    pub groups_count: usize,
    /// ID of the first (oldest) entry in the stream.
    pub first_entry_id: SharedString,
    /// ID of the last (newest) entry in the stream.
    pub last_entry_id: SharedString,
    /// `last-generated-id` — the highest id the stream has ever minted,
    /// which stays put when the newest entry is deleted. This, not
    /// `last_entry_id`, is what `XADD` compares against and what `XSETID`
    /// changes, so the two are kept apart.
    pub last_generated_id: SharedString,
    /// Number of internal radix-tree keys (structural).
    pub radix_tree_keys: usize,
    /// Number of radix-tree nodes — proxy for memory footprint.
    pub radix_tree_nodes: usize,
    /// Idempotent-producer counters — `None` when the server's XINFO
    /// doesn't report them (pre-8.6).
    pub idmp: Option<StreamIdmpInfo>,
}

/// Aggregated stream statistics fetched on demand (XINFO + XPENDING).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamInfoData {
    /// Macro-level stream metrics (XINFO STREAM).
    pub summary: Option<StreamSummary>,
    pub groups: Vec<StreamGroupDetail>,
}

/// Redis Stream value structure with pagination support
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RedisStreamValue {
    pub page: PagedCollection<RedisStreamEntry>,

    /// When `true` entries are loaded newest-first via XREVRANGE; otherwise
    /// oldest-first via XRANGE.
    pub reverse: bool,

    /// Group/consumer/pending statistics loaded on demand via `fetch_stream_info`.
    /// `None` until explicitly fetched.
    pub info: Option<Arc<StreamInfoData>>,
}

impl RedisStreamValue {
    pub fn from_loaded(values: Vec<RedisStreamEntry>, size: usize, done: bool) -> Self {
        Self {
            page: PagedCollection::from_loaded(values, size, done)
                .with_seen_keys(|(id, _)| Bytes::copy_from_slice(id.as_bytes())),
            reverse: false,
            info: None,
        }
    }

    pub fn values(&self) -> &[RedisStreamEntry] {
        self.page.rows()
    }

    pub fn size(&self) -> usize {
        self.page.size()
    }

    pub fn is_done(&self) -> bool {
        self.page.is_done()
    }

    pub fn keyword(&self) -> Option<&SharedString> {
        self.page.keyword()
    }

    pub fn fields(&self) -> Vec<SharedString> {
        let mut seen = HashSet::new();
        self.page
            .rows()
            .iter()
            .flat_map(|(_, fields)| fields.iter().map(|(field, _)| field.clone()))
            .filter(|field| seen.insert(field.clone()))
            .collect()
    }

    pub fn get_entry_id(&self, index: usize) -> Option<SharedString> {
        self.page.rows().get(index).map(|(id, _)| id.clone())
    }

    pub fn get_field_value(&self, index: usize, field: &SharedString) -> Option<SharedString> {
        let (_, fields) = self.page.rows().get(index)?;
        let values: Vec<SharedString> = fields
            .iter()
            .filter(|(f, _)| f == field)
            .map(|(_, value)| value.clone())
            .collect();

        if values.is_empty() {
            return None;
        }

        Some(values.join("; ").into())
    }
}

impl RedisValue {
    /// Returns the list value if the data is a List type
    pub fn list_value(&self) -> Option<&Arc<RedisListValue>> {
        if let Some(RedisValueData::List(data)) = self.data.as_ref() {
            return Some(data);
        }
        None
    }

    /// Returns the set value if the data is a Set type
    pub fn set_value(&self) -> Option<&Arc<RedisSetValue>> {
        if let Some(RedisValueData::Set(data)) = self.data.as_ref() {
            return Some(data);
        }
        None
    }

    /// Returns the sorted set value if the data is a Zset type
    pub fn zset_value(&self) -> Option<&Arc<RedisZsetValue>> {
        if let Some(RedisValueData::Zset(data)) = self.data.as_ref() {
            return Some(data);
        }
        None
    }

    /// Returns the hash value if the data is a Hash type
    pub fn hash_value(&self) -> Option<&Arc<RedisHashValue>> {
        if let Some(RedisValueData::Hash(data)) = self.data.as_ref() {
            return Some(data);
        }
        None
    }

    /// Returns the stream value if the data is a Stream type
    pub fn stream_value(&self) -> Option<&Arc<RedisStreamValue>> {
        if let Some(RedisValueData::Stream(data)) = self.data.as_ref() {
            return Some(data);
        }
        None
    }

    pub fn stream_fields(&self) -> Vec<SharedString> {
        let mut fields = if let Some(stream_value) = self.stream_value() {
            stream_value.fields()
        } else {
            vec![]
        };
        fields.insert(0, "Entry Id".to_string().into());
        fields
    }
}
