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

//! Loaded key values (`RedisValue`), size constants, and re-exports across
//! `value/{data,format,key_type,save}.rs`.

mod data;
mod format;
mod key_type;
mod save;
#[cfg(test)]
mod tests;

pub use super::collection::{PageCursor, PagedCollection};
use crate::connection::HeatMetric;
// `ProbKind`, `StreamRefPolicy`, and `StreamTrim` live with the commands
// they select (`zedis-connection`, ADR 10); re-exported so `states::*` stays
// the path every caller uses.
pub use crate::connection::{ProbKind, StreamRefPolicy, StreamTrim};
pub use data::{
    RedisHashValue, RedisListValue, RedisSetValue, RedisStreamEntry, RedisStreamValue, RedisValueData, RedisZsetValue,
    SortOrder, StreamConsumerDetail, StreamGroupDetail, StreamIdmpInfo, StreamInfoData, StreamPendingEntry,
    StreamSummary,
};
pub use format::{
    DataFormat, DecodedView, RedisBytesValue, ViewMode, ViewerFailure, ViewerKind, WrapperLayer, detect_format,
    session_element_view_as, session_view_as, set_session_element_view_as, set_session_view_as,
};
use gpui::SharedString;
use jiff::{SignedDuration, Timestamp};
pub use key_type::{KeyType, ModuleTypeId, intern_module_type};
pub(crate) use save::{WrapperEncodeContext, encode_and_verify_wrapper, json_merge_diff};
use std::sync::Arc;
pub use zedis_core::MAX_INLINE_VALUE_SIZE;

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

#[cfg(test)]
pub(super) fn init_test_db() {
    use crate::test_support::isolate_config;

    isolate_config();
}
