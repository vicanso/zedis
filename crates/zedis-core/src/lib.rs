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

//! GUI-free core logic shared by the Zedis app: pure functions with no gpui
//! dependency, so they compile and test without the UI stack. UI strings stay
//! in the app crate (rust-i18n is per-crate) — modules here return data only.

pub mod alerts;
pub mod benchmark;
pub mod capability;
pub mod change_log;
pub mod codec;
pub mod csv;
pub mod deep_link;
pub mod diff;
pub mod duration;
pub mod env;
pub mod features;
/// Config, cache and download directories.
///
/// Two implementations of one surface: the real one, and `fs_web.rs` for a
/// build with no file system, which answers `NotFound` / `Unsupported` rather
/// than disappearing — gating the module instead would mean gating every call
/// site and every function above it (ADR 9).
#[cfg(not(target_family = "wasm"))]
pub mod fs;
#[cfg(target_family = "wasm")]
#[path = "fs_web.rs"]
pub mod fs;
pub mod fuzzy;
pub mod hex;
pub mod json;
pub mod jsonpath;
pub mod key_segments;
pub mod keysizes;
pub mod monogram;
pub mod rdb;
pub mod replication;
pub mod report;
pub mod scan_pace;
pub mod schema;
pub mod search_params;
pub mod ssh_config;
pub mod string;
pub mod tally;
pub mod ttl;
pub mod ttl_cache;
pub mod validate;

pub use duration::{DurationParseError, format_human_duration, parse_human_duration};
pub use scan_pace::{ADAPTIVE_SCAN_INITIAL_COUNT, ADAPTIVE_SCAN_MIN_COUNT, AdaptiveScanCount};
pub use string::value_digest;

/// Auto-load cap for whole-payload value types (String / RedisJSON) and
/// persisted key timeline snapshots.
pub const MAX_INLINE_VALUE_SIZE: u64 = 5_000_000;

/// Current wall-clock time as Unix seconds (portable across native and wasm).
pub fn now_unix_secs() -> i64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Current wall-clock time as Unix milliseconds (portable across native and wasm).
pub fn now_unix_millis() -> i64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{now_unix_millis, now_unix_secs};

    #[test]
    fn wall_clock_helpers_are_positive_and_consistent() {
        let secs = now_unix_secs();
        let millis = now_unix_millis();
        assert!(secs > 0);
        assert!(millis >= secs * 1_000);
    }
}
