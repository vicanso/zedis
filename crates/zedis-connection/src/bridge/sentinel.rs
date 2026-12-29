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

//! Bridge seam (`BridgeSentinel`) for `SENTINEL …` administration commands.
//!
//! Sentinel commands never travel on the pooled data-master connection over
//! `/v1/exec` — the data master does not know `SENTINEL`. Instead the bridge
//! dials the entry's Sentinel seeds and discovered peers directly
//! (`/v1/servers/{id}/sentinel/…`).

use super::BridgeError;
use super::wire::SentinelInfoWireResponse;
use crate::sentinel_types::{SentinelMaster, SentinelPeer, SentinelReplica, SentinelReply};
use futures::future::BoxFuture;
use std::sync::{Arc, OnceLock};

/// Bridge-backed Sentinel read and administration operations.
pub trait BridgeSentinel: Send + Sync + 'static {
    /// Snapshot of monitored masters and the active master's replicas (`GET /v1/servers/{id}/sentinel/info`).
    fn sentinel_info(&self, server_id: String) -> BoxFuture<'static, Result<SentinelInfoWireResponse, BridgeError>>;

    /// `SENTINEL MASTERS` from the first reachable sentinel (`GET /v1/servers/{id}/sentinel/masters`).
    fn sentinel_masters(&self, server_id: String) -> BoxFuture<'static, Result<Vec<SentinelMaster>, BridgeError>>;

    /// `SENTINEL REPLICAS <master>` (`POST /v1/servers/{id}/sentinel/replicas`).
    fn sentinel_replicas(
        &self,
        server_id: String,
        master_name: String,
    ) -> BoxFuture<'static, Result<Vec<SentinelReplica>, BridgeError>>;

    /// `SENTINEL SENTINELS <master>` (`POST /v1/servers/{id}/sentinel/sentinels`).
    fn sentinel_sentinels(
        &self,
        server_id: String,
        master_name: String,
    ) -> BoxFuture<'static, Result<Vec<SentinelPeer>, BridgeError>>;

    /// `SENTINEL CKQUORUM <master>` across the quorum (`POST /v1/servers/{id}/sentinel/ckquorum`).
    fn sentinel_ckquorum(
        &self,
        server_id: String,
        master_name: String,
    ) -> BoxFuture<'static, Result<Vec<SentinelReply>, BridgeError>>;

    /// `SENTINEL FAILOVER <master>` (`POST /v1/servers/{id}/sentinel/failover`).
    fn sentinel_failover(
        &self,
        server_id: String,
        master_name: String,
    ) -> BoxFuture<'static, Result<String, BridgeError>>;

    /// `SENTINEL MONITOR <name> <ip> <port> <quorum>` (`POST /v1/servers/{id}/sentinel/monitor`).
    fn sentinel_monitor(
        &self,
        server_id: String,
        master_name: String,
        ip: String,
        port: u16,
        quorum: u32,
    ) -> BoxFuture<'static, Result<Vec<SentinelReply>, BridgeError>>;

    /// `SENTINEL SET <master> <option> <value> …` (`POST /v1/servers/{id}/sentinel/set`).
    fn sentinel_set(
        &self,
        server_id: String,
        master_name: String,
        options: Vec<(String, String)>,
    ) -> BoxFuture<'static, Result<Vec<SentinelReply>, BridgeError>>;

    /// `SENTINEL REMOVE <master>` (`POST /v1/servers/{id}/sentinel/remove`).
    fn sentinel_remove(
        &self,
        server_id: String,
        master_name: String,
    ) -> BoxFuture<'static, Result<Vec<SentinelReply>, BridgeError>>;

    /// `SENTINEL RESET <pattern>` (`POST /v1/servers/{id}/sentinel/reset`).
    fn sentinel_reset(
        &self,
        server_id: String,
        pattern: String,
    ) -> BoxFuture<'static, Result<Vec<SentinelReply>, BridgeError>>;

    /// `SENTINEL FLUSHCONFIG` (`POST /v1/servers/{id}/sentinel/flushconfig`).
    fn sentinel_flushconfig(&self, server_id: String) -> BoxFuture<'static, Result<Vec<SentinelReply>, BridgeError>>;
}

static SENTINEL: OnceLock<Arc<dyn BridgeSentinel>> = OnceLock::new();

pub fn set_bridge_sentinel(sentinel: Arc<dyn BridgeSentinel>) {
    if SENTINEL.set(sentinel).is_err() {
        tracing::warn!("the bridge sentinel transport was already installed; keeping the first");
    }
}

pub fn bridge_sentinel() -> Option<Arc<dyn BridgeSentinel>> {
    SENTINEL.get().cloned()
}
