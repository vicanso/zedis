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

//! `sentinel.rs` for the browser: the same types and public signatures,
//! carried over `/v1/servers/{id}/sentinel/…` by [`BridgeSentinel`].
//!
//! Sentinel administration commands dial the Sentinel seeds and discovered
//! peers rather than the pooled data master, so the bridge executes them
//! directly and returns typed results.

use crate::bridge::{BridgeError, BridgeSentinel, bridge_sentinel};
use crate::config::RedisServer;
use crate::error::Error;
use std::sync::Arc;

pub use crate::sentinel_types::{
    SENTINEL_SET_OPTIONS, SentinelMaster, SentinelPeer, SentinelReplica, SentinelReply, summarize_replies,
};

type Result<T, E = Error> = std::result::Result<T, E>;

fn sentinel_client() -> Result<Arc<dyn BridgeSentinel>> {
    bridge_sentinel().ok_or_else(|| Error::Invalid {
        message: "no bridge sentinel transport".to_string(),
    })
}

fn bridge_error(e: BridgeError) -> Error {
    Error::from(redis::RedisError::from(e))
}

/// The monitored masters, from the first reachable sentinel.
pub async fn sentinel_masters(server: &RedisServer) -> Result<Vec<SentinelMaster>> {
    sentinel_client()?
        .sentinel_masters(server.id.clone())
        .await
        .map_err(bridge_error)
}

/// The replicas of `master_name`, from the first reachable sentinel (`SENTINEL REPLICAS`).
pub async fn sentinel_replicas(server: &RedisServer, master_name: &str) -> Result<Vec<SentinelReplica>> {
    sentinel_client()?
        .sentinel_replicas(server.id.clone(), master_name.to_string())
        .await
        .map_err(bridge_error)
}

/// The peer sentinels watching `master_name`, from the first reachable sentinel (`SENTINEL SENTINELS`).
pub async fn sentinel_sentinels(server: &RedisServer, master_name: &str) -> Result<Vec<SentinelPeer>> {
    sentinel_client()?
        .sentinel_sentinels(server.id.clone(), master_name.to_string())
        .await
        .map_err(bridge_error)
}

/// `SENTINEL FAILOVER name` on one sentinel — the quorum runs it.
pub async fn sentinel_failover(server: &RedisServer, master_name: &str) -> Result<String> {
    sentinel_client()?
        .sentinel_failover(server.id.clone(), master_name.to_string())
        .await
        .map_err(bridge_error)
}

/// `SENTINEL CKQUORUM name` on every sentinel.
pub async fn sentinel_ckquorum(server: &RedisServer, master_name: &str) -> Result<Vec<SentinelReply>> {
    sentinel_client()?
        .sentinel_ckquorum(server.id.clone(), master_name.to_string())
        .await
        .map_err(bridge_error)
}

/// `SENTINEL MONITOR name ip port quorum` on every sentinel.
pub async fn sentinel_monitor(
    server: &RedisServer,
    master_name: &str,
    ip: &str,
    port: u16,
    quorum: u32,
) -> Result<Vec<SentinelReply>> {
    sentinel_client()?
        .sentinel_monitor(server.id.clone(), master_name.to_string(), ip.to_string(), port, quorum)
        .await
        .map_err(bridge_error)
}

/// `SENTINEL SET name option value` on every sentinel.
pub async fn sentinel_set(
    server: &RedisServer,
    master_name: &str,
    options: &[(String, String)],
) -> Result<Vec<SentinelReply>> {
    sentinel_client()?
        .sentinel_set(server.id.clone(), master_name.to_string(), options.to_vec())
        .await
        .map_err(bridge_error)
}

/// `SENTINEL REMOVE name` on every sentinel.
pub async fn sentinel_remove(server: &RedisServer, master_name: &str) -> Result<Vec<SentinelReply>> {
    sentinel_client()?
        .sentinel_remove(server.id.clone(), master_name.to_string())
        .await
        .map_err(bridge_error)
}

/// `SENTINEL RESET pattern` on every sentinel.
pub async fn sentinel_reset(server: &RedisServer, pattern: &str) -> Result<Vec<SentinelReply>> {
    sentinel_client()?
        .sentinel_reset(server.id.clone(), pattern.to_string())
        .await
        .map_err(bridge_error)
}

/// `SENTINEL FLUSHCONFIG` on every sentinel.
pub async fn sentinel_flushconfig(server: &RedisServer) -> Result<Vec<SentinelReply>> {
    sentinel_client()?
        .sentinel_flushconfig(server.id.clone())
        .await
        .map_err(bridge_error)
}
