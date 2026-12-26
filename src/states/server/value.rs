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

mod format;

pub use format::{
    DataFormat, DecodedView, RedisBytesValue, ViewMode, ViewerFailure, ViewerKind, detect_format,
    session_element_view_as, session_view_as, set_session_element_view_as, set_session_view_as,
};

pub use super::collection::{PageCursor, PagedCollection};
use super::element::KvElement;
use super::string::encode_with_script_viewer;
use super::{Result, ServerEvent, ServerTask, ZedisServerState};
use crate::connection::{HeatMetric, StringWrite, json_merge, json_set, string_set};
use crate::db::ViewAsRuleManager;
use crate::states::ZedisGlobalStore;
use bytes::Bytes;
use gpui::{Hsla, SharedString, prelude::*, rgb};
use jiff::{SignedDuration, Timestamp};
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::RwLock;
pub use zedis_core::MAX_INLINE_VALUE_SIZE;
use zedis_core::codec::DecodeFormat;
use zedis_core::json::keep_stored_layout;

pub(crate) const SUCCESS_NOTIFY_THRESHOLD: usize = 10;

/// How much of a String over [`MAX_INLINE_VALUE_SIZE`] its preview shows
/// ("Preview" on the too-large panel): enough to tell what the value is, and
/// an amount the editor draws without a stall. Decimal, like every size the
/// app prints, so the button reads "256 kB" rather than "262.14 kB".
pub const VALUE_PREVIEW_BYTES: usize = 256_000;
/// The longest text the editor soft-wraps. gpui-kit's editor finds each
/// visual row's break by shaping candidate prefixes of the line (about eight
/// `layout_line` calls a row), for the whole text, on the UI thread, with
/// every shaped prefix kept in the frame's layout cache: measured at about
/// two seconds and 100 MB per megabyte, so a 22 MB string of 300,000 lines
/// froze the window for 48 s and took the process to 2.4 GB. Unwrapped, the
/// same value opens in under two seconds. Half a megabyte is about a second.
pub const SOFT_WRAP_MAX_BYTES: usize = 512_000;

/// Whether a text of `len` bytes is soft-wrapped — see [`SOFT_WRAP_MAX_BYTES`].
pub fn soft_wrap_fits(len: usize) -> bool {
    len <= SOFT_WRAP_MAX_BYTES
}

/// Hard cap on a module-type value fetched with `DUMP`. Unlike the native
/// containers, which page with `HSCAN` / `LRANGE`, DUMP serializes the
/// whole value on the server's main thread with no way to read part of
/// it — above this the value is described, never fetched, and the
/// "load anyway" bypass is not offered.
pub const MAX_MODULE_DUMP_BYTES: u64 = 32 * 1024 * 1024;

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

/// How `XTRIM` decides what to drop, and what happens to the groups' PEL
/// references of what it removed: both are spelled on the wire, so both live
/// in the connection crate (ADR 10).
pub use crate::connection::{StreamRefPolicy, StreamTrim};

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

// `ProbKind` lives with the commands it selects (`zedis_connection::probabilistic`);
// re-exported so `states::ProbKind` stays the path every caller uses.
pub use crate::connection::ProbKind;

/// A key type Zedis has no viewer for, identified by the raw `TYPE` reply
/// (`graphdata`, `TairHash-`, …). The name is interned once per process so
/// [`KeyType`] stays `Copy` for the key-tree snapshot; `name()` reads it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModuleTypeId(u16);

/// Every module type name seen so far; the index is the id. Module type
/// names are a small fixed set per server, so the leak is bounded.
static MODULE_TYPE_NAMES: RwLock<Vec<&'static str>> = RwLock::new(Vec::new());

/// The id for a raw `TYPE` name, registering it on first sight.
pub fn intern_module_type(name: &str) -> ModuleTypeId {
    if let Ok(names) = MODULE_TYPE_NAMES.read()
        && let Some(ix) = names.iter().position(|n| *n == name)
    {
        return ModuleTypeId(ix as u16);
    }
    let mut names = MODULE_TYPE_NAMES
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(ix) = names.iter().position(|n| *n == name) {
        return ModuleTypeId(ix as u16);
    }
    names.push(Box::leak(name.to_string().into_boxed_str()));
    ModuleTypeId((names.len() - 1) as u16)
}

impl ModuleTypeId {
    /// The raw `TYPE` name this id stands for.
    pub fn name(self) -> &'static str {
        MODULE_TYPE_NAMES
            .read()
            .ok()
            .and_then(|names| names.get(self.0 as usize).copied())
            .unwrap_or("")
    }

    /// The id as a number — for an `Action` payload, which must be `Copy`
    /// and serializable.
    pub fn raw(self) -> u16 {
        self.0
    }

    pub fn from_raw(raw: u16) -> Self {
        Self(raw)
    }
}

/// Redis key types: string, list, set, zset, hash, stream, array, and vectorset
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum KeyType {
    #[default]
    Unknown,
    String,
    List,
    Set,
    Zset,
    Hash,
    Stream,
    Array,
    Vectorset,
    Channel,
    Json,
    TimeSeries,
    Probabilistic(ProbKind),
    /// A module type without a viewer — see [`ModuleTypeId`].
    Module(ModuleTypeId),
}
impl KeyType {
    /// Returns the abbreviated string representation of the key type
    pub fn as_str(&self) -> &'static str {
        match self {
            KeyType::String => "STR",
            KeyType::List => "LIST",
            KeyType::Hash => "HASH",
            KeyType::Set => "SET",
            KeyType::Zset => "ZSET",
            KeyType::Stream => "STRM",
            KeyType::Array => "ARR",
            KeyType::Vectorset => "VEC",
            KeyType::Channel => "CHANNEL",
            KeyType::Json => "JSON",
            KeyType::TimeSeries => "TS",
            KeyType::Probabilistic(kind) => kind.prefix(),
            KeyType::Module(id) => id.name(),
            KeyType::Unknown => "",
        }
    }

    /// The short code the type badge shows: the fixed codes for known
    /// types, a trimmed upper-case prefix of the raw name for a module type
    /// (`TairHash-` → `TAIRHA`).
    pub fn badge_code(&self) -> SharedString {
        match self {
            KeyType::Module(id) => id
                .name()
                .trim_matches('-')
                .chars()
                .take(6)
                .collect::<String>()
                .to_uppercase()
                .into(),
            other => other.as_str().into(),
        }
    }

    /// Whether this key type satisfies a type-filter selection of `want`.
    /// Exact match, except a probabilistic filter matches every sketch
    /// kind — the menu offers one "Probabilistic" entry, not five.
    pub fn matches_filter(self, want: KeyType) -> bool {
        matches!((self, want), (KeyType::Probabilistic(_), KeyType::Probabilistic(_))) || self == want
    }

    /// The lowercase Redis `TYPE` name for native types, used with
    /// `SCAN ... TYPE`. `None` for module/derived types (JSON, TimeSeries,
    /// Vector, Probabilistic, Channel) that have no native-type SCAN filter.
    pub fn scan_type_name(self) -> Option<&'static str> {
        match self {
            KeyType::String => Some("string"),
            KeyType::List => Some("list"),
            KeyType::Set => Some("set"),
            KeyType::Zset => Some("zset"),
            KeyType::Hash => Some("hash"),
            KeyType::Stream => Some("stream"),
            KeyType::Array => Some("array"),
            _ => None,
        }
    }

    /// Returns the Redis command used to create a key of this type.
    pub fn create_command(&self) -> &'static str {
        match self {
            KeyType::String => "SET",
            // `RPUSH` keeps the rows in the order they were entered. `LPUSH`
            // would store a multi-element create backwards.
            KeyType::List => "RPUSH",
            KeyType::Set => "SADD",
            KeyType::Zset => "ZADD",
            KeyType::Hash => "HSET",
            KeyType::Stream => "XADD",
            KeyType::Array => "ARINSERT",
            KeyType::Json => "JSON.SET",
            _ => "",
        }
    }

    /// Returns the minimal seed arguments required to create a key of this type.
    pub fn seed_args(&self) -> Vec<&'static str> {
        match self {
            KeyType::String => vec![""],
            KeyType::List => vec!["item"],
            KeyType::Set => vec!["member"],
            KeyType::Zset => vec!["1", "member"],
            KeyType::Hash => vec!["field", "value"],
            KeyType::Stream => vec!["*", "field", "value"],
            KeyType::Array => vec!["item"],
            KeyType::Json => vec!["$", "{}"],
            _ => vec![],
        }
    }

    /// Returns the color associated with this key type for UI display, in the
    /// light or the dark theme.
    ///
    /// Desaturated palette: the type badge repeats down every key-tree row,
    /// so vivid fills stack into a noisy color column that competes with the
    /// key names. Lower saturation keeps types distinguishable by hue while
    /// letting the names lead.
    ///
    /// Two sets, because one could not serve both themes: the values that
    /// read on a dark row were 2.3–3.0:1 on a light one. Each is at least
    /// 4.5:1 on the row it is hardest to read on — the selected row,
    /// `#e2e2e2` in light and `#222222` in dark — and the test below holds
    /// a new or retuned color to that.
    pub fn color(&self, dark: bool) -> Hsla {
        let (light, dark_value) = match self {
            KeyType::String => (0x3c649f, 0x6e8cb9),           // Blue
            KeyType::List => (0x923fa6, 0xae75bd),             // Purple
            KeyType::Hash => (0x805d28, 0xb88f51),             // Orange
            KeyType::Set => (0x296b6b, 0x5aafaf),              // Cyan
            KeyType::Zset => (0xb23838, 0xc77575),             // Red
            KeyType::Stream => (0x386f2a, 0x5b9b4b),           // Green
            KeyType::Array => (0x4b4fb5, 0x8c93e8),            // Indigo
            KeyType::Vectorset => (0x9f3c78, 0xbd75a0),        // Pink
            KeyType::TimeSeries => (0x316981, 0x5a96af),       // Teal
            KeyType::Probabilistic(_) => (0x8b42ae, 0xa879be), // Violet
            _ => (0x735e5e, 0x8a8a8a),                         // Gray
        };
        rgb(if dark { dark_value } else { light }).into()
    }
}

/// Status of a Redis value operation
#[derive(Clone, PartialEq, Default, Debug)]
pub enum RedisValueStatus {
    #[default]
    Idle,
    Loading,
    Updating,
    /// The value load failed; the key stays selected so the editor can
    /// show this message inline (with a retry) instead of silently
    /// deselecting — the string is the error to display.
    Failed(SharedString),
    /// The payload exceeds [`MAX_INLINE_VALUE_SIZE`] and was not fetched;
    /// the editor shows an inline "load anyway" panel instead. Carries
    /// the probed size in bytes.
    TooLarge(u64),
}

/// Redis value with metadata including type, data, expiration, and status
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RedisValue {
    pub(crate) status: RedisValueStatus,
    pub(crate) key_type: KeyType,
    pub(crate) data: Option<RedisValueData>,
    pub(crate) expire_at: Option<i64>,
    pub(crate) size: u64,
    /// `OBJECT ENCODING` — how the server actually stores this value
    /// (`listpack`, `hashtable`, `intset`, `embstr`, …). Empty when the
    /// server has no usable `OBJECT`, which is the normal state on a proxy
    /// or a restricted managed cloud; the header chip is then absent.
    pub(crate) encoding: SharedString,
    /// LFU access counter or LRU idle seconds — whichever this server's
    /// `maxmemory-policy` makes meaningful. The two are mutually exclusive.
    pub(crate) heat: HeatMetric,
    /// Set when `data` is only a [`VALUE_PREVIEW_BYTES`] slice of the string:
    /// the string's whole length in bytes. Such a value is a read-only
    /// preview — saved, it would cut the key down to what was fetched.
    pub(crate) preview_of: Option<u64>,
    /// Starting byte offset of the currently loaded preview chunk.
    pub(crate) preview_offset: u64,
}

impl RedisValue {
    /// Checks if the value is currently being loaded or updated.
    /// A `Failed` load is **not** busy — otherwise the editor would show
    /// a perpetual spinner on a failed load instead of the error state.
    pub fn is_busy(&self) -> bool {
        matches!(self.status, RedisValueStatus::Loading | RedisValueStatus::Updating)
    }

    /// Checks if the value is currently loading
    pub fn is_loading(&self) -> bool {
        matches!(self.status, RedisValueStatus::Loading)
    }

    /// Placeholder while GET is in flight for a newly selected key: the
    /// tree's type, no rows.
    pub fn loading(key_type: KeyType) -> Self {
        Self {
            status: RedisValueStatus::Loading,
            key_type,
            ..Default::default()
        }
    }

    /// What `select_key` parks until GET returns.
    ///
    /// A different key drops the previous payload so the editor cannot paint
    /// it under the new name. The same key keeps its rows (a re-select).
    pub fn for_select(same_key: bool, current: Option<Self>, tree_type: KeyType) -> Self {
        if same_key && let Some(mut value) = current {
            value.status = RedisValueStatus::Loading;
            return value;
        }
        Self::loading(tree_type)
    }

    /// True while a newly selected key has no payload yet. A same-key reload
    /// or pagination keeps its rows and is not this.
    pub fn is_pending_first_load(&self) -> bool {
        self.is_loading() && self.data.is_none()
    }

    /// The probed size of a value that is being loaded past the size gate
    /// ("load anyway"), else `None` — an ordinary load does not know its
    /// size until it lands.
    pub fn large_load_size(&self) -> Option<u64> {
        (self.is_loading() && self.key_type == KeyType::Unknown && self.size > 0).then_some(self.size)
    }

    /// The string's whole length when only a chunk was loaded (a read-only
    /// preview), else `None`.
    pub fn preview_of(&self) -> Option<u64> {
        self.preview_of
    }

    /// Byte offset of the loaded preview chunk (0 for the head or whole value).
    pub fn preview_offset(&self) -> u64 {
        self.preview_offset
    }

    /// The probed size when the load was skipped by the oversized-value
    /// gate, else `None`.
    pub fn too_large_size(&self) -> Option<u64> {
        match self.status {
            RedisValueStatus::TooLarge(size) => Some(size),
            _ => None,
        }
    }

    /// The error message when the last load failed, else `None`.
    pub fn failure_message(&self) -> Option<SharedString> {
        match &self.status {
            RedisValueStatus::Failed(message) => Some(message.clone()),
            _ => None,
        }
    }

    /// Checks if the value is a Redis JSON type
    pub fn is_redis_json(&self) -> bool {
        matches!(self.key_type, KeyType::Json)
    }

    /// Whether this value is a full `KeyType::String` payload (excluding
    /// `KeyType::Json`, `KeyType::Module(_)` `DUMP` views, and partial
    /// `GETRANGE` previews) eligible for `"View as"` selection and rule bindings.
    pub fn supports_view_as_rules(&self) -> bool {
        self.key_type == KeyType::String && self.preview_of.is_none()
    }

    /// Returns the bytes value if the data is a Bytes type
    pub fn bytes_value(&self) -> Option<Arc<RedisBytesValue>> {
        if let Some(RedisValueData::Bytes(value)) = self.data.as_ref() {
            return Some(value.clone());
        }
        None
    }

    /// Returns the size of the value in bytes
    pub fn size(&self) -> u64 {
        self.size
    }

    /// `OBJECT ENCODING`, or `None` when this server would not answer it.
    pub fn encoding(&self) -> Option<SharedString> {
        (!self.encoding.is_empty()).then(|| self.encoding.clone())
    }

    /// The server's heat metric for this key (`None` when unavailable).
    pub fn heat(&self) -> HeatMetric {
        self.heat
    }

    /// Returns the time-to-live duration for this key
    ///
    /// Returns None if no expiration is set.
    /// Special Redis TTL codes:
    /// - -1: No expiration set
    /// - -2: Key does not exist or is expired
    pub fn ttl(&self) -> Option<SignedDuration> {
        let expire_at = self.expire_at?;

        // Handle special Redis TTL codes
        if expire_at < 0 {
            return Some(SignedDuration::from_secs(expire_at));
        }

        // Calculate remaining time
        let now = Timestamp::now().as_second();
        let remaining = expire_at.saturating_sub(now);
        // if the remaining time is less than 0, return expired
        if remaining < 0 {
            return Some(SignedDuration::from_secs(-2));
        }

        Some(SignedDuration::from_secs(remaining))
    }

    /// Remaining TTL in the encoding the key-tree cache uses (`-1` none,
    /// `-2` gone, `>= 0` seconds left). `None` when expiry was never loaded.
    pub fn ttl_secs(&self) -> Option<i64> {
        Some(self.ttl()?.as_secs())
    }

    /// Returns the key type
    pub fn key_type(&self) -> KeyType {
        self.key_type
    }

    /// Checks if the key is expired (TTL = -2)
    pub fn is_expired(&self) -> bool {
        self.expire_at.is_some_and(|expire_at| expire_at == -2)
    }
}

/// Converts a string representation to a KeyType
impl From<&str> for KeyType {
    fn from(value: &str) -> Self {
        match value {
            "list" => KeyType::List,
            "set" => KeyType::Set,
            "zset" => KeyType::Zset,
            "hash" => KeyType::Hash,
            "stream" => KeyType::Stream,
            "array" => KeyType::Array,
            "vectorset" => KeyType::Vectorset,
            "string" => KeyType::String,
            "ReJSON-RL" => KeyType::Json,
            "json" => KeyType::Json,
            "TSDB-TYPE" => KeyType::TimeSeries,
            "MBbloom--" => KeyType::Probabilistic(ProbKind::Bloom),
            "MBbloomCF" => KeyType::Probabilistic(ProbKind::Cuckoo),
            "CMSk-TYPE" => KeyType::Probabilistic(ProbKind::CountMinSketch),
            "TopK-TYPE" => KeyType::Probabilistic(ProbKind::TopK),
            "TDIS-TYPE" => KeyType::Probabilistic(ProbKind::TDigest),
            // `TYPE` answers "none" for a missing key; anything else the
            // server names is a module type Zedis has no viewer for.
            "none" | "" => KeyType::Unknown,
            other => KeyType::Module(intern_module_type(other)),
        }
    }
}

#[cfg(test)]
mod module_type_tests {
    use super::{KeyType, intern_module_type};

    #[test]
    fn unknown_type_names_are_interned_not_dropped() {
        let a = KeyType::from("graphdata");
        let b = KeyType::from("graphdata");
        assert_eq!(a, b, "the same name interns to the same id");
        let KeyType::Module(id) = a else {
            panic!("a module type");
        };
        assert_eq!(id.name(), "graphdata");
        assert_eq!(a.as_str(), "graphdata");
        assert_eq!(a.badge_code().as_ref(), "GRAPHD");
        assert_eq!(KeyType::from("TairHash-").badge_code().as_ref(), "TAIRHA");
        assert_ne!(KeyType::from("TairHash-"), a);
        assert_eq!(intern_module_type("graphdata"), id);
        // Missing keys and known types are untouched.
        assert_eq!(KeyType::from("none"), KeyType::Unknown);
        assert_eq!(KeyType::from("hash"), KeyType::Hash);
    }
}

#[cfg(test)]
mod select_placeholder_tests {
    use super::*;

    fn list_value() -> RedisValue {
        RedisValue {
            status: RedisValueStatus::Idle,
            key_type: KeyType::List,
            data: Some(RedisValueData::List(Arc::new(RedisListValue::default()))),
            size: 12,
            ..Default::default()
        }
    }

    #[test]
    fn switching_keys_drops_the_previous_payload() {
        let next = RedisValue::for_select(false, Some(list_value()), KeyType::Set);
        assert_eq!(next.key_type, KeyType::Set);
        assert!(next.is_pending_first_load());
        assert!(next.data.is_none());
        assert_eq!(next.size, 0);
    }

    #[test]
    fn reselecting_the_same_key_keeps_its_rows() {
        let next = RedisValue::for_select(true, Some(list_value()), KeyType::List);
        assert_eq!(next.key_type, KeyType::List);
        assert!(next.is_busy());
        assert!(next.data.is_some());
        assert!(!next.is_pending_first_load());
    }

    #[test]
    fn first_select_uses_the_tree_type() {
        let next = RedisValue::for_select(false, None, KeyType::Hash);
        assert_eq!(next.key_type, KeyType::Hash);
        assert!(next.is_pending_first_load());
    }

    #[test]
    fn ttl_secs_matches_the_tree_cache_encoding() {
        assert_eq!(RedisValue::default().ttl_secs(), None);
        assert_eq!(
            RedisValue {
                expire_at: Some(-1),
                ..Default::default()
            }
            .ttl_secs(),
            Some(-1)
        );
        assert_eq!(
            RedisValue {
                expire_at: Some(-2),
                ..Default::default()
            }
            .ttl_secs(),
            Some(-2)
        );
        let remaining = RedisValue {
            expire_at: Some(Timestamp::now().as_second() + 90),
            ..Default::default()
        }
        .ttl_secs()
        .expect("a live expiry");
        assert!((89..=90).contains(&remaining), "got {remaining}");
    }
}

/// Compute a RFC 7396 JSON Merge Patch from `old` to `new`.
///
/// - Changed/added fields appear with their new value.
/// - Deleted fields appear as `null`.
/// - Returns `None` when both values are identical (no patch needed).
///
/// Crate-visible so the value-diff view can render the same patch
/// document the Save path sends to Redis as `JSON.MERGE`, giving users
/// a one-to-one preview of what their change will do server-side.
pub(crate) fn json_merge_diff(old: &JsonValue, new: &JsonValue) -> Option<JsonValue> {
    if old == new {
        return None;
    }
    match (old, new) {
        (JsonValue::Object(old_map), JsonValue::Object(new_map)) => {
            let mut patch = serde_json::Map::new();
            // Detect changed and added keys
            for (k, new_v) in new_map {
                if let Some(old_v) = old_map.get(k) {
                    if let Some(sub_patch) = json_merge_diff(old_v, new_v) {
                        patch.insert(k.clone(), sub_patch);
                    }
                } else {
                    // New key
                    patch.insert(k.clone(), new_v.clone());
                }
            }
            // Detect deleted keys
            for k in old_map.keys() {
                if !new_map.contains_key(k) {
                    patch.insert(k.clone(), JsonValue::Null);
                }
            }
            if patch.is_empty() {
                None
            } else {
                Some(JsonValue::Object(patch))
            }
        }
        // For non-object types (arrays, primitives), return the new value directly
        _ => Some(new.clone()),
    }
}

/// What a string save needs back when its write returns — see
/// `finish_string_save`.
struct StringSave {
    /// The value generation the save started on (`value_epoch`).
    epoch: u64,
    key: SharedString,
    /// The bytes the user saved, for the conflict dialog's overwrite.
    draft: Bytes,
    /// What was loaded, restored if the write is refused or fails.
    original_size: u64,
    original_bytes_value: Arc<RedisBytesValue>,
}

impl ZedisServerState {
    /// Updates a new value for a Redis string key
    ///
    /// This method updates the UI immediately with the new value and then
    /// asynchronously persists it to Redis. If the save fails, the original
    /// value is restored.
    ///
    /// On servers with `SET … IFEQ` (Redis 8.4+ / Valkey 8.1+) the write is
    /// a compare-and-set against the bytes that were loaded: a concurrent
    /// writer's change is never silently clobbered. A refused save reloads
    /// the winner's value and emits [`ServerEvent::ValueSaveConflict`] so
    /// the editor can offer an explicit overwrite.
    pub fn update_value(&mut self, key: SharedString, new_value: SharedString, cx: &mut Context<Self>) {
        let at = self.at();
        let epoch = self.open.value_epoch;

        // Inspection phase: pull everything we need out of `self.value`
        // before mutating any state, so we can also call
        // `push_value_history` (which needs &mut self) without
        // overlapping borrows.
        let (format, original_size, original_bytes_value, is_redis_json, ttl) = {
            let Some(value) = self.open.value.as_ref() else { return };
            let Some(bv) = value.bytes_value() else { return };
            let ttl = value.ttl().map(|t| t.as_millis() as i64).unwrap_or_default();
            (bv.format, value.size, bv, value.is_redis_json(), ttl)
        };

        // Snapshot the pre-overwrite bytes for the rollback history.
        // Captured optimistically — if the SET later fails we leave the
        // entry in place (it still reflects what the user saw on
        // screen), and `push_history` collapses identical retries.
        self.push_value_history(key.clone(), original_bytes_value.bytes.clone());

        // For JSON type, compute a merge patch (RFC 7396) between old and new values.
        // Three possible outcomes:
        // - Some(Some(patch)): fields changed, use JSON.MERGE with the diff
        // - Some(None): no changes, skip the write entirely
        // - None: parse failed or non-JSON, fall back to JSON.SET
        let json_merge_patch: Option<Option<String>> = if is_redis_json {
            original_bytes_value.text.as_deref().and_then(|old_text| {
                let old_json = serde_json::from_str::<JsonValue>(old_text).ok()?;
                let new_json = serde_json::from_str::<JsonValue>(new_value.as_ref()).ok()?;
                let patch = json_merge_diff(&old_json, &new_json);
                // A null the user wrote reads as "delete this member" to
                // JSON.MERGE, so a document that keeps one is written whole.
                if patch.as_ref().is_some_and(|p| !merge_patch_is_faithful(p, &new_json)) {
                    return None;
                }
                Some(patch.and_then(|p| serde_json::to_string(&p).ok()))
            })
        } else {
            None
        };

        // A plain string holding JSON is shown indented but keeps the layout
        // it was stored with: one that was on a single line goes back on a
        // single line, so editing one field does not multiply its size.
        // The editor keeps showing the indented text; only the bytes — the
        // next save's compare-and-set baseline — are what the server holds.
        // For bidirectional script viewers (`DataFormat::Script`), run the
        // configured `encode_command` first: if it fails, surface an error
        // notification and abort the save without writing to Redis.
        let (wire_bytes, display_text): (Bytes, SharedString) = if format == DataFormat::Script {
            match encode_with_script_viewer(&self.server_id, key.as_str(), new_value.as_ref()) {
                Ok((encoded, redecoded)) => (Bytes::from(encoded), redecoded.unwrap_or_else(|| new_value.clone())),
                Err(e) => {
                    self.emit_error_notification(e.to_string().into(), cx);
                    return;
                }
            }
        } else if !is_redis_json && format == DataFormat::Json {
            let wire_text: SharedString = match std::str::from_utf8(&original_bytes_value.bytes) {
                Ok(stored) => keep_stored_layout(stored, &new_value).into_owned().into(),
                Err(_) => new_value.clone(),
            };
            (Bytes::from(wire_text.to_string().into_bytes()), new_value.clone())
        } else {
            (Bytes::from(new_value.to_string().into_bytes()), new_value.clone())
        };
        let redecoded_changed = display_text != new_value;

        let Some(value) = self.open.value.as_mut() else { return };
        value.status = RedisValueStatus::Updating;
        value.data = Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
            bytes: wire_bytes.clone(),
            text: Some(display_text),
            format,
            script_editable: original_bytes_value.script_editable,
            ..Default::default()
        })));
        if redecoded_changed {
            cx.emit(ServerEvent::ValueModeViewUpdated);
        }

        cx.notify();
        let cas_baseline = original_bytes_value.bytes.clone();
        let draft = wire_bytes.clone();
        let save = StringSave {
            epoch,
            key: key.clone(),
            draft,
            original_size,
            original_bytes_value: original_bytes_value.clone(),
        };
        self.spawn_with_arg(
            ServerTask::SaveValue,
            key.clone(),
            move || async move {
                if is_redis_json {
                    match json_merge_patch {
                        // Partial update: only send the changed fields.
                        Some(Some(patch)) => json_merge(&at, key.as_str(), patch.as_str()).await?,
                        // No changes, skip the write.
                        Some(None) => {}
                        // Parse failed or the root type changed: full replace.
                        None => json_set(&at, key.as_str(), new_value.as_str()).await?,
                    }
                    return Ok(StringWrite::Saved(None));
                }
                Ok(string_set(&at, key.as_str(), wire_bytes.as_ref(), ttl, Some(cas_baseline.as_ref())).await?)
            },
            move |this, result, cx| {
                this.finish_string_save(result, save, cx);
            },
            cx,
        );
    }

    /// Shared save epilogue for [`Self::update_value`] /
    /// [`Self::update_value_bytes`]: apply the fresh size, roll the display
    /// back on failure, and turn a CAS refusal into a reload plus
    /// [`ServerEvent::ValueSaveConflict`].
    fn finish_string_save(&mut self, result: Result<StringWrite>, save: StringSave, cx: &mut Context<Self>) {
        let StringSave {
            epoch,
            key,
            draft,
            original_size,
            original_bytes_value,
        } = save;
        // Another value is on screen now — the key switched, or this one
        // was reloaded. Restoring "what was loaded" over it would put the
        // old key's bytes into the other key's editor, and make them its
        // compare-and-set baseline. The failure itself was already reported
        // by the task.
        if self.open.value_epoch != epoch {
            return;
        }
        let conflict = matches!(result, Ok(StringWrite::Conflict));
        let mut saved = false;
        if let Some(value) = self.open.value.as_mut() {
            value.status = RedisValueStatus::Idle;
            match result {
                Ok(StringWrite::Saved(result_size)) => {
                    if let Some(size) = result_size {
                        value.size = size;
                    }
                    saved = true;
                }
                // Refused or failed: the optimistic display is wrong either
                // way — recover what was loaded.
                Ok(StringWrite::Conflict) | Err(_) => {
                    value.size = original_size;
                    value.data = Some(RedisValueData::Bytes(original_bytes_value));
                }
            }
            cx.emit(ServerEvent::ValueUpdated);
        }
        // The encoding and heat in the key bar are the old value's until
        // asked again: `12` saved as `ABC` still said `int`.
        if saved {
            self.refresh_value_header(cx);
        }
        if conflict {
            // Truth first: pull the winner's value onto the screen, then
            // let the editor offer an explicit overwrite with the draft.
            self.reload_value(key.clone(), cx);
            cx.emit(ServerEvent::ValueSaveConflict { key, draft });
        }
        cx.notify();
    }

    /// Save arbitrary bytes back to a string key. Unlike `update_value`, this
    /// path doesn't try the JSON merge-patch optimization — it always
    /// performs a full `SET` with the raw byte payload. Used by the bytes
    /// editor's hex write mode where the value isn't guaranteed UTF-8.
    ///
    /// `force` skips the `SET … IFEQ` compare-and-set guard — the
    /// save-conflict dialog's explicit "overwrite anyway" re-dispatch.
    pub fn update_value_bytes(&mut self, key: SharedString, new_bytes: Vec<u8>, force: bool, cx: &mut Context<Self>) {
        let at = self.at();
        let epoch = self.open.value_epoch;

        // See update_value for the borrow-split rationale.
        let (format, original_size, original_bytes_value, ttl) = {
            let Some(value) = self.open.value.as_ref() else { return };
            let Some(bv) = value.bytes_value() else { return };
            let ttl = value.ttl().map(|t| t.as_millis() as i64).unwrap_or_default();
            (bv.format, value.size, bv, ttl)
        };

        self.push_value_history(key.clone(), original_bytes_value.bytes.clone());

        let new_bytes_arc = Bytes::from(new_bytes.clone());

        let Some(value) = self.open.value.as_mut() else { return };
        value.status = RedisValueStatus::Updating;
        value.data = Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
            bytes: new_bytes_arc.clone(),
            // Best-effort UTF-8 decode for in-app preview; non-utf8 bytes
            // fall through and the renderer treats it as binary.
            text: std::str::from_utf8(&new_bytes_arc)
                .ok()
                .map(|s| SharedString::from(s.to_string())),
            format,
            // Saved, the value stays in the viewer it was edited in: a Hex
            // value went back to Auto, and its text, on every save (#215).
            view_mode: original_bytes_value.view_mode.clone(),
            script_editable: original_bytes_value.script_editable,
            ..Default::default()
        })));

        cx.notify();
        let cas_baseline = original_bytes_value.bytes.clone();
        let save = StringSave {
            epoch,
            key: key.clone(),
            draft: new_bytes_arc.clone(),
            original_size,
            original_bytes_value: original_bytes_value.clone(),
        };
        self.spawn_with_arg(
            ServerTask::SaveValue,
            key.clone(),
            move || async move {
                // `force` is the user saving again over a refused CAS: the
                // guard is then deliberately not sent.
                let cas_baseline = (!force).then_some(cas_baseline);
                Ok(string_set(&at, key.as_str(), &new_bytes, ttl, cas_baseline.as_deref()).await?)
            },
            move |this, result, cx| {
                this.finish_string_save(result, save, cx);
            },
            cx,
        );
    }

    pub fn update_bytes_value_view_mode(&mut self, view_mode: SharedString, cx: &mut Context<Self>) {
        let Some(value) = self.open.value.as_mut() else {
            return;
        };
        let view_mode = ViewMode::from_name(view_mode.as_str());
        // Directly modify the data in place
        if let Some(RedisValueData::Bytes(bytes_value)) = &mut value.data {
            let bytes_value = Arc::make_mut(bytes_value);
            bytes_value.view_mode = view_mode;
            cx.emit(ServerEvent::ValueModeViewUpdated);
            cx.notify();
        }
    }

    /// Updates the manual `"View as"` decoder for the active string key and
    /// persists it in the session cache for this tab/server.
    pub fn update_bytes_value_view_as(&mut self, format: DecodeFormat, cx: &mut Context<Self>) {
        if self.value().is_none_or(|v| !v.supports_view_as_rules()) {
            return;
        }
        let server_id = self.server_id().to_string();
        let db = self.db();
        let Some(key) = self.key() else {
            return;
        };
        let state_id = cx.entity_id();
        let rule_format = ViewAsRuleManager::match_format(&server_id, key.as_str());
        let override_opt = if rule_format == Some(format) || (rule_format.is_none() && format == DecodeFormat::Auto) {
            None
        } else {
            Some(format)
        };
        set_session_view_as(cx, state_id, &server_id, db, key.as_str(), override_opt);
        if self.apply_view_as_in_place(&server_id, key.as_str(), override_opt, cx) {
            cx.emit(ServerEvent::ValueModeViewUpdated);
            cx.notify();
        }
    }

    /// Reapplies a session-remembered `"View as"` override (and any persisted rule)
    /// onto a freshly loaded or rule-changed value.
    pub(crate) fn restore_bytes_value_view_as(&mut self, override_opt: Option<DecodeFormat>, cx: &mut Context<Self>) {
        if self.value().is_none_or(|v| !v.supports_view_as_rules()) {
            return;
        }
        let server_id = self.server_id().to_string();
        let Some(key) = self.key() else {
            return;
        };
        if self.apply_view_as_in_place(&server_id, key.as_str(), override_opt, cx) {
            cx.notify();
        }
    }

    fn apply_view_as_in_place(
        &mut self,
        server_id: &str,
        key: &str,
        override_opt: Option<DecodeFormat>,
        cx: &mut Context<Self>,
    ) -> bool {
        let max_truncate_length = cx
            .try_global::<ZedisGlobalStore>()
            .map_or(1000, |store| store.read(cx).max_truncate_length());
        let Some(value) = self.open.value.as_mut() else {
            return false;
        };
        if !value.supports_view_as_rules() {
            return false;
        }
        let Some(RedisValueData::Bytes(bytes_value)) = &mut value.data else {
            return false;
        };
        let bytes_value = Arc::make_mut(bytes_value);
        bytes_value.apply_view_as_override(server_id, key, override_opt, max_truncate_length);
        true
    }
}

/// Whether applying `patch` as an RFC 7396 merge patch produces `new`.
///
/// A merge patch has no way to *write* a null: `null` in it means "remove
/// this member", and a member whose object is created or replaced by the
/// patch loses its null-valued members the same way. So `{"a":1}` edited to
/// `{"a":null}` diffs to `{"a":null}`, which JSON.MERGE turns into `{}`.
/// Every null in the patch's objects must therefore be a member `new` no
/// longer has; arrays are replaced whole and keep their nulls.
fn merge_patch_is_faithful(patch: &JsonValue, new: &JsonValue) -> bool {
    let JsonValue::Object(patch_map) = patch else {
        return true;
    };
    let new_map = new.as_object();
    patch_map.iter().all(
        |(key, patch_value)| match (patch_value, new_map.and_then(|map| map.get(key))) {
            (JsonValue::Null, kept) => kept.is_none(),
            (JsonValue::Object(_), Some(new_value)) => merge_patch_is_faithful(patch_value, new_value),
            (JsonValue::Object(_), None) => false,
            _ => true,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::contrast_ratio;
    use crate::test_support::init_ui;
    use gpui::{AppContext, TestAppContext};

    /// A string saved in the Hex viewer is still in it: the value the save
    /// puts on screen used to start over in Auto (#215).
    #[gpui::test]
    fn saving_a_string_keeps_its_viewer(cx: &mut TestAppContext) {
        init_ui(cx);
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |state, cx| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::String,
                data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                    bytes: Bytes::from_static(b"a"),
                    view_mode: ViewMode::Hex,
                    ..Default::default()
                }))),
                ..Default::default()
            });
            state.update_value_bytes("blob".into(), b"b".to_vec(), false, cx);
            let saved = state.value().and_then(|value| value.bytes_value()).expect("a string");
            assert_eq!(saved.bytes.as_ref(), b"b");
            assert_eq!(saved.view_mode, ViewMode::Hex);
        });
    }

    /// The cap is on what the editor shows: the decoded text where the
    /// value has one, its bytes otherwise.
    #[test]
    fn a_large_text_is_not_soft_wrapped() {
        assert!(soft_wrap_fits(SOFT_WRAP_MAX_BYTES));
        assert!(!soft_wrap_fits(SOFT_WRAP_MAX_BYTES + 1));
        let value = |bytes: usize, text: Option<usize>| RedisBytesValue {
            bytes: Bytes::from(vec![b'x'; bytes]),
            text: text.map(|len| "y".repeat(len).into()),
            ..Default::default()
        };
        assert!(value(10, None).soft_wrap_fits());
        assert!(!value(SOFT_WRAP_MAX_BYTES + 1, None).soft_wrap_fits());
        assert!(!value(10, Some(SOFT_WRAP_MAX_BYTES + 1)).soft_wrap_fits());
        assert!(value(SOFT_WRAP_MAX_BYTES + 1, Some(10)).soft_wrap_fits());
    }

    #[test]
    fn a_type_color_reads_on_the_selected_row_of_its_theme() {
        // The key tree's selected row: the foreground at 10% over the panel.
        let light_row: Hsla = rgb(0xe2e2e2).into();
        let dark_row: Hsla = rgb(0x222222).into();
        let types = [
            KeyType::String,
            KeyType::List,
            KeyType::Set,
            KeyType::Zset,
            KeyType::Hash,
            KeyType::Stream,
            KeyType::Array,
            KeyType::Vectorset,
            KeyType::Channel,
            KeyType::Json,
            KeyType::TimeSeries,
            KeyType::Probabilistic(ProbKind::Bloom),
            KeyType::from("graphdata"),
        ];
        for key_type in types {
            let light = contrast_ratio(key_type.color(false), light_row);
            let dark = contrast_ratio(key_type.color(true), dark_row);
            assert!(light >= 4.5, "{key_type:?} is {light:.2}:1 on the light row");
            assert!(dark >= 4.5, "{key_type:?} is {dark:.2}:1 on the dark row");
        }
    }

    fn merge_writes(old: &str, new: &str) -> Option<bool> {
        let old: JsonValue = serde_json::from_str(old).expect("old json");
        let new: JsonValue = serde_json::from_str(new).expect("new json");
        json_merge_diff(&old, &new).map(|patch| merge_patch_is_faithful(&patch, &new))
    }

    #[test]
    fn a_merge_patch_is_used_only_when_it_writes_the_edited_document() {
        // Ordinary edits and a real deletion are what a merge patch is for.
        assert_eq!(merge_writes(r#"{"a":1,"b":2}"#, r#"{"a":3,"b":2}"#), Some(true));
        assert_eq!(merge_writes(r#"{"a":1,"b":2}"#, r#"{"a":1}"#), Some(true));
        assert_eq!(merge_writes(r#"{"a":1}"#, r#"{"a":[1,null]}"#), Some(true));
        // Setting a member to null, adding a null member, or a new object
        // carrying one would all be deleted by JSON.MERGE instead.
        assert_eq!(merge_writes(r#"{"a":1}"#, r#"{"a":null}"#), Some(false));
        assert_eq!(merge_writes(r#"{"a":1}"#, r#"{"a":1,"c":null}"#), Some(false));
        assert_eq!(merge_writes(r#"{"a":1}"#, r#"{"a":{"x":null}}"#), Some(false));
        assert_eq!(merge_writes(r#"{"o":{"x":1}}"#, r#"{"o":{"x":null}}"#), Some(false));
        // A null that was already there is not part of the patch at all.
        assert_eq!(merge_writes(r#"{"a":null,"b":1}"#, r#"{"a":null,"b":2}"#), Some(true));
    }

    fn fmt(s: &str) -> DataFormat {
        detect_format(s.as_bytes()).0
    }

    #[test]
    fn detects_unix_timestamps() {
        assert_eq!(fmt("1700000000"), DataFormat::Timestamp); // 10-digit seconds
        assert_eq!(fmt("1700000000000"), DataFormat::Timestamp); // 13-digit milliseconds
    }

    #[test]
    fn rejects_non_timestamps() {
        // Wrong digit lengths.
        assert_ne!(fmt("170000000"), DataFormat::Timestamp); // 9
        assert_ne!(fmt("17000000000"), DataFormat::Timestamp); // 11
        // Leading zero reads as a zero-padded id, not an epoch.
        assert_ne!(fmt("0700000000"), DataFormat::Timestamp);
        // Non-digit content.
        assert_ne!(fmt("170000000a"), DataFormat::Timestamp);
        assert_ne!(fmt("hello world"), DataFormat::Timestamp);
    }

    #[gpui::test]
    fn view_as_in_place_ignores_json_partial_preview_and_module_dump_values(cx: &mut TestAppContext) {
        use crate::db::{MatchMode, ViewAsRuleManager};

        init_ui(cx);
        let srv = "srv-value-view-as-gate";
        let rule_id = ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "gate:", DecodeFormat::Float32Le)
            .expect("save rule");

        let mut f32_bytes = Vec::new();
        f32_bytes.extend_from_slice(&3.0_f32.to_le_bytes());
        f32_bytes.extend_from_slice(&4.0_f32.to_le_bytes());
        let bytes = Bytes::from(f32_bytes);

        let state = cx.new(|_| ZedisServerState::new_for_test(srv));
        state.update(cx, |state, cx| {
            state.select_key("gate:item".into(), cx);
        });
        cx.run_until_parked();

        for (label, value) in [
            (
                "json",
                RedisValue {
                    key_type: KeyType::Json,
                    data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                        format: DataFormat::Json,
                        bytes: Bytes::from_static(br#"{"a":1}"#),
                        text: Some(SharedString::from(r#"{"a":1}"#)),
                        ..Default::default()
                    }))),
                    ..Default::default()
                },
            ),
            (
                "preview",
                RedisValue {
                    key_type: KeyType::String,
                    preview_of: Some(1_000_000),
                    data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                        format: DataFormat::Bytes,
                        bytes: bytes.clone(),
                        ..Default::default()
                    }))),
                    ..Default::default()
                },
            ),
            (
                "module",
                RedisValue {
                    key_type: KeyType::from("TairHash"),
                    data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                        format: DataFormat::Bytes,
                        bytes: bytes.clone(),
                        ..Default::default()
                    }))),
                    ..Default::default()
                },
            ),
        ] {
            state.update(cx, |state, cx| {
                state.show_value_for_test(value);
                assert!(
                    !state.value().expect("value present").supports_view_as_rules(),
                    "{label} must not support ViewAs rules"
                );
                state.restore_bytes_value_view_as(Some(DecodeFormat::Base64), cx);
                state.update_bytes_value_view_as(DecodeFormat::Float32Le, cx);
                let after = state
                    .value()
                    .and_then(|v| v.bytes_value())
                    .expect("bytes value remains intact");
                assert_eq!(after.view_as, DecodeFormat::Auto, "{label}: view_as untouched");
                assert_eq!(after.view_as_rule, None, "{label}: view_as_rule untouched");
                assert_eq!(after.view_as_override, None, "{label}: view_as_override untouched");
            });
        }

        // Full String key applies the rule and manual override cleanly.
        state.update(cx, |state, cx| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::String,
                data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                    format: DataFormat::Bytes,
                    bytes: bytes.clone(),
                    ..Default::default()
                }))),
                ..Default::default()
            });
            assert!(state.value().expect("value present").supports_view_as_rules());
            state.restore_bytes_value_view_as(None, cx);
            let after = state.value().and_then(|v| v.bytes_value()).expect("bytes value");
            assert_eq!(after.view_as, DecodeFormat::Float32Le);
            assert_eq!(after.view_as_rule, Some(DecodeFormat::Float32Le));
        });

        let _ = ViewAsRuleManager::delete(&rule_id);
    }
}

#[cfg(test)]
pub(super) fn init_test_db() {
    use crate::test_support::isolate_config;

    isolate_config();
}
