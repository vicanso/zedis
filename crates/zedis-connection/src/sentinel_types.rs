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

//! Target-agnostic Sentinel data models shared across desktop dialing,
//! browser bridge transport, and `zedis-bridge` routes.

use crate::error::Error;
use serde::{Deserialize, Serialize};

/// The tunable options `SENTINEL SET` accepts — the ones the panel edits.
pub const SENTINEL_SET_OPTIONS: [&str; 5] = [
    "quorum",
    "down-after-milliseconds",
    "failover-timeout",
    "parallel-syncs",
    "auth-pass",
];

/// One monitored master as a sentinel describes it (`SENTINEL MASTERS`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentinelMaster {
    pub name: String,
    pub ip: String,
    pub port: u16,
    /// `master`, or with `s_down` / `o_down` / `failover_in_progress` …
    pub flags: String,
    pub quorum: u32,
    pub num_replicas: u32,
    pub num_other_sentinels: u32,
    pub down_after_ms: u64,
    pub failover_timeout_ms: u64,
    pub parallel_syncs: u32,
}

impl SentinelMaster {
    /// Whether the sentinel currently sees this master as down.
    pub fn is_down(&self) -> bool {
        self.flags.split(',').any(|f| f == "s_down" || f == "o_down")
    }
}

/// One replica of a monitored master (`SENTINEL REPLICAS <master>`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentinelReplica {
    pub ip: String,
    pub port: u16,
    /// `slave`, or with `s_down` / `o_down` / `disconnected` …
    pub flags: String,
    pub master_link_status: String,
    pub slave_priority: u32,
    pub slave_repl_offset: u64,
}

impl SentinelReplica {
    /// Whether the sentinel currently sees this replica as down or disconnected.
    pub fn is_down(&self) -> bool {
        self.flags
            .split(',')
            .any(|f| f == "s_down" || f == "o_down" || f == "disconnected")
    }
}

/// One peer sentinel watching a monitored master (`SENTINEL SENTINELS <master>`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentinelPeer {
    pub name: String,
    pub ip: String,
    pub port: u16,
    /// `sentinel`, or with `s_down` / `o_down` / `disconnected` …
    pub flags: String,
    pub down_after_ms: u64,
}

impl SentinelPeer {
    /// Whether the sentinel currently sees this peer sentinel as down or disconnected.
    pub fn is_down(&self) -> bool {
        self.flags
            .split(',')
            .any(|f| f == "s_down" || f == "o_down" || f == "disconnected")
    }
}

/// What one sentinel answered to a broadcast command.
#[derive(Debug)]
pub struct SentinelReply {
    /// `host:port` of the sentinel.
    pub sentinel: String,
    pub result: Result<String, Error>,
}

/// One line for a notification: `3 sentinels: OK` or the failures named.
pub fn summarize_replies(replies: &[SentinelReply]) -> (usize, Vec<String>) {
    let failed: Vec<String> = replies
        .iter()
        .filter_map(|r| r.result.as_ref().err().map(|e| format!("{}: {e}", r.sentinel)))
        .collect();
    (replies.len(), failed)
}
