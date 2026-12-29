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

//! Parsed `INFO` snapshots, cluster metric aggregation, and client-pause status.

use crate::connection::ReplicationInfo;
use gpui::SharedString;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;
use web_time::Instant;

#[derive(Debug, Default, Clone)]
pub struct RedisKeySpaceStats {
    pub keys: u64,
    pub expires: u64,
    pub avg_ttl: u64,
}

#[derive(Debug, Default, Clone)]
pub struct RedisServerMeta {
    pub redis_version: String,
    pub os: String,
    pub role: String,
    pub maxmemory: u64,
    /// `availability_zone` (Valkey 8.1's `availability-zone` config, in
    /// `INFO server`); empty where unset or on Redis.
    pub availability_zone: String,
}

// Serialized as JSON into the `metrics_history` redb table; `serde(default)`
// keeps old persisted samples readable when new fields are added.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct RedisMetrics {
    pub timestamp_ms: i64,
    pub latency_ms: u64,
    // --- Clients ---
    pub connected_clients: u64,
    pub rejected_connections: u64,
    pub blocked_clients: u64,
    // --- Client pause: Valkey 8.1+ says so in `INFO clients`, Redis says nothing ---
    pub paused_actions: PausedActions,
    pub paused_timeout_ms: u64,
    pub paused_reason: PauseReason,

    // --- Memory ---
    pub used_memory: u64,
    pub used_memory_rss: u64,
    pub mem_fragmentation_ratio: f64,

    // --- Stats ---
    pub total_connections_received: u64,
    pub total_commands_processed: u64,
    pub instantaneous_ops_per_sec: u64,
    pub instantaneous_input_kbps: f64,
    pub instantaneous_output_kbps: f64,
    pub keyspace_hits: u64,
    pub keyspace_misses: u64,
    pub expired_keys: u64,
    pub evicted_keys: u64,

    // --- CPU ---
    pub used_cpu_sys: f64,
    pub used_cpu_user: f64,

    pub rdb_last_bgsave_success: bool,
    pub aof_last_write_success: bool,

    // --- Persistence (RDB) ---
    /// Number of writes accumulated since the last successful RDB save.
    pub rdb_changes_since_last_save: u64,
    /// Unix timestamp (seconds) of the last successful RDB save.
    /// `0` when the server has never persisted to disk in this session.
    pub rdb_last_save_time: i64,
    /// True while a `BGSAVE` fork is running. Used to disable the
    /// "Save snapshot" button so users can't spam parallel forks.
    pub rdb_bgsave_in_progress: bool,
    /// Duration (seconds) of the most recent BGSAVE. `-1` if it has
    /// never run in this session.
    pub rdb_last_bgsave_time_sec: i64,
    /// Elapsed seconds of the currently running BGSAVE, or `-1` when idle.
    pub rdb_current_bgsave_time_sec: i64,

    // --- Persistence (AOF) ---
    /// Whether `appendonly` is enabled. When `false` we hide the
    /// BGREWRITEAOF action entirely (see UI plan).
    pub aof_enabled: bool,
    /// True while an AOF rewrite fork is running.
    pub aof_rewrite_in_progress: bool,
    /// Current AOF file size in bytes.
    pub aof_current_size: u64,
    /// Size of the AOF file at the last rewrite — divisor of the
    /// growth ratio chip rendered in the panel.
    pub aof_base_size: u64,
    /// Duration (seconds) of the last AOF rewrite. `-1` if never.
    pub aof_last_rewrite_time_sec: i64,
    /// Elapsed seconds of the currently running rewrite, or `-1` idle.
    pub aof_current_rewrite_time_sec: i64,
    /// `ok` ⇒ true; anything else ⇒ false. Drives the failure banner.
    pub aof_last_bgrewrite_success: bool,

    /// `loading:1` — Redis is busy loading RDB/AOF from disk at startup
    /// or after a replica resync. Both persistence actions are blocked
    /// in this state because the server is not serving traffic anyway.
    pub loading: bool,
}

/// One replica's live state as reported by a master's `INFO replication`.
/// `lag_bytes` is computed against that master's `master_repl_offset` —
/// negative values can occur very briefly during failover and are clamped to 0
/// at render time.
#[derive(Debug, Default, Clone)]
pub struct ReplicaInfo {
    pub addr: SharedString,
    pub state: SharedString,
    pub offset: i64,
    pub lag_seconds: i64,
    pub lag_bytes: i64,
}

/// One master's RDB/AOF snapshot for the Persistence panel's per-node
/// table (cluster only — standalone leaves this empty and uses
/// aggregated `metrics` alone).
#[derive(Debug, Default, Clone)]
pub struct PersistenceNodeSnapshot {
    /// `host:port` label for the master.
    pub label: SharedString,
    pub rdb_last_save_time: i64,
    pub rdb_changes_since_last_save: u64,
    pub rdb_bgsave_in_progress: bool,
    pub rdb_last_bgsave_success: bool,
    pub aof_enabled: bool,
    pub aof_rewrite_in_progress: bool,
    pub aof_current_size: u64,
}

#[derive(Debug, Default, Clone)]
pub struct RedisInfo {
    pub meta: RedisServerMeta,
    pub metrics: RedisMetrics,
    // --- Keyspace (db0, db1...) ---
    pub keyspace: HashMap<String, RedisKeySpaceStats>,
    /// Per-replica live state from any master we polled. Populated from
    /// `INFO replication` `slave_n` lines; empty when the connection has no
    /// replicas (or when the user is connected to a replica directly).
    pub replicas: Vec<ReplicaInfo>,
    /// Per-master persistence rows. Empty on standalone (the top-level
    /// cards already cover the single node).
    pub persistence_nodes: Vec<PersistenceNodeSnapshot>,
    /// Each master's availability zone, `host:port` → zone, for the nodes
    /// that report one (Valkey 8.1+ with `availability-zone` set). The
    /// topology page labels its master rows with it.
    pub node_zones: Vec<(String, String)>,
    /// The whole `INFO replication` section of the polled node — both
    /// sides of a primary / replica link, for the Topology page's
    /// standalone view. On a cluster / Sentinel entry the aggregate keeps
    /// the first master's, which nothing reads.
    pub replication: ReplicationInfo,
}

fn fold_node_into_aggregate(total: &mut RedisInfo, info: &RedisInfo) {
    // --- Clients (Sum) ---
    total.metrics.connected_clients += info.metrics.connected_clients;
    total.metrics.blocked_clients += info.metrics.blocked_clients;

    // --- Client pause (strongest wins: a cluster is paused where any master is) ---
    if info.metrics.paused_actions.rank() > total.metrics.paused_actions.rank() {
        total.metrics.paused_actions = info.metrics.paused_actions;
        total.metrics.paused_reason = info.metrics.paused_reason;
    }
    total.metrics.paused_timeout_ms = total.metrics.paused_timeout_ms.max(info.metrics.paused_timeout_ms);

    // --- Memory (Sum) & Health (Max) ---
    total.metrics.used_memory += info.metrics.used_memory;
    total.metrics.used_memory_rss += info.metrics.used_memory_rss;
    total.meta.maxmemory += info.meta.maxmemory;
    if info.metrics.mem_fragmentation_ratio > total.metrics.mem_fragmentation_ratio {
        total.metrics.mem_fragmentation_ratio = info.metrics.mem_fragmentation_ratio;
    }

    // --- Stats & CPU (Sum) ---
    total.metrics.total_connections_received += info.metrics.total_connections_received;
    total.metrics.total_commands_processed += info.metrics.total_commands_processed;
    total.metrics.instantaneous_ops_per_sec += info.metrics.instantaneous_ops_per_sec;
    total.metrics.instantaneous_input_kbps += info.metrics.instantaneous_input_kbps;
    total.metrics.instantaneous_output_kbps += info.metrics.instantaneous_output_kbps;
    total.metrics.keyspace_hits += info.metrics.keyspace_hits;
    total.metrics.keyspace_misses += info.metrics.keyspace_misses;
    total.metrics.evicted_keys += info.metrics.evicted_keys;
    total.metrics.expired_keys += info.metrics.expired_keys;
    total.metrics.rejected_connections += info.metrics.rejected_connections;
    total.metrics.used_cpu_sys += info.metrics.used_cpu_sys;
    total.metrics.used_cpu_user += info.metrics.used_cpu_user;

    // --- Persistence ---
    total.metrics.rdb_changes_since_last_save += info.metrics.rdb_changes_since_last_save;
    total.metrics.aof_current_size += info.metrics.aof_current_size;
    total.metrics.aof_base_size += info.metrics.aof_base_size;
    total.metrics.rdb_bgsave_in_progress |= info.metrics.rdb_bgsave_in_progress;
    total.metrics.aof_rewrite_in_progress |= info.metrics.aof_rewrite_in_progress;
    total.metrics.loading |= info.metrics.loading;
    total.metrics.rdb_last_bgsave_success &= info.metrics.rdb_last_bgsave_success;
    total.metrics.aof_last_write_success &= info.metrics.aof_last_write_success;
    total.metrics.aof_last_bgrewrite_success &= info.metrics.aof_last_bgrewrite_success;

    total.metrics.rdb_last_save_time = total.metrics.rdb_last_save_time.min(info.metrics.rdb_last_save_time);
    total.metrics.rdb_current_bgsave_time_sec = total
        .metrics
        .rdb_current_bgsave_time_sec
        .max(info.metrics.rdb_current_bgsave_time_sec);
    total.metrics.aof_current_rewrite_time_sec = total
        .metrics
        .aof_current_rewrite_time_sec
        .max(info.metrics.aof_current_rewrite_time_sec);
    total.metrics.rdb_last_bgsave_time_sec = total
        .metrics
        .rdb_last_bgsave_time_sec
        .max(info.metrics.rdb_last_bgsave_time_sec);
    total.metrics.aof_last_rewrite_time_sec = total
        .metrics
        .aof_last_rewrite_time_sec
        .max(info.metrics.aof_last_rewrite_time_sec);

    // --- Keyspace (Sum) ---
    for (db, stats) in &info.keyspace {
        let entry = total.keyspace.entry(db.clone()).or_default();
        entry.keys += stats.keys;
        entry.expires += stats.expires;
    }
}

/// Aggregates metrics from multiple Redis Cluster nodes into a single global view.
///
/// Strategies:
/// - **Sum**: Capacity (Memory, Keys) and Throughput (QPS, Network)
/// - **Max**: Health indicators where the worst node defines the cluster state (Fragmentation).
/// - **Static**: Version, OS (taken from the first node).
pub fn aggregate_redis_info(infos: Vec<RedisInfo>) -> RedisInfo {
    if infos.is_empty() {
        return RedisInfo::default();
    }

    let mut total = infos[0].clone();
    if infos.len() == 1 {
        return total;
    }

    // Concat replicas from later masters (`infos[0]` is already in `total`).
    for info in infos.iter().skip(1) {
        total.replicas.extend(info.replicas.iter().cloned());
    }

    // Weighted average of avg_ttl per db across every master.
    let mut ttl_accumulator: HashMap<String, (u64, u64)> = HashMap::new();
    for info in &infos {
        for (db, stats) in &info.keyspace {
            if stats.expires > 0 {
                let acc = ttl_accumulator.entry(db.clone()).or_insert((0, 0));
                acc.0 += stats.avg_ttl * stats.expires;
                acc.1 += stats.expires;
            }
        }
    }

    // `total` *is* the first node, so fold only `infos[1..]` onto it.
    for info in infos.iter().skip(1) {
        fold_node_into_aggregate(&mut total, info);
    }

    for (db, stats) in total.keyspace.iter_mut() {
        if let Some((weighted_sum, total_expires)) = ttl_accumulator.get(db)
            && *total_expires > 0
        {
            stats.avg_ttl = weighted_sum / total_expires;
        }
    }

    total
}

/// `paused_actions` from `INFO clients` (Valkey 8.1+). `Unreported` is the
/// field's absence — a Redis — and is what tells the status bar to show
/// this app's own record instead. `Copy`, like the rest of the metrics,
/// which the history keeps by value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PausedActions {
    #[default]
    Unreported,
    None,
    Write,
    All,
}

impl PausedActions {
    fn parse(value: &str) -> Self {
        match value {
            "none" => Self::None,
            "write" => Self::Write,
            "all" => Self::All,
            _ => Self::Unreported,
        }
    }

    /// `none` < `write` < `all`.
    fn rank(self) -> u8 {
        match self {
            Self::Unreported | Self::None => 0,
            Self::Write => 1,
            Self::All => 2,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unreported => "",
            Self::None => "none",
            Self::Write => "write",
            Self::All => "all",
        }
    }
}

/// `paused_reason` from `INFO clients`: who asked for the pause.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PauseReason {
    #[default]
    None,
    ClientPause,
    Failover,
    Shutdown,
    Other,
}

impl PauseReason {
    fn parse(value: &str) -> Self {
        match value {
            "none" | "" => Self::None,
            "client_pause" => Self::ClientPause,
            "failover" => Self::Failover,
            "shutdown" => Self::Shutdown,
            _ => Self::Other,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ClientPause => "client_pause",
            Self::Failover => "failover",
            Self::Shutdown => "shutdown",
            Self::Other => "other",
        }
    }
}

/// Clients paused on the server, as the status bar shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientPause {
    /// `write` or `all`.
    pub actions: String,
    pub remaining: Duration,
    /// The server's reason (`client_pause`, `failover`, …) where it gave one.
    pub reason: Option<String>,
    /// Read from `INFO clients` (Valkey 8.1+) rather than remembered from a
    /// pause this app sent.
    pub from_server: bool,
}

/// What is paused now: the server's word where it has one — Valkey 8.1+
/// reports `paused_actions`, `none` included, so an absent field is the
/// tell — else the pause this app sent (`local`: actions, until) that has
/// not run out. A server that reports pauses is believed over the local
/// record even when they disagree: it is the one holding the clients.
pub fn client_pause_now(
    metrics: Option<&RedisMetrics>,
    local: Option<(&str, Instant)>,
    now: Instant,
) -> Option<ClientPause> {
    if let Some(metrics) = metrics
        && metrics.paused_actions != PausedActions::Unreported
    {
        return (metrics.paused_actions.rank() > 0).then(|| ClientPause {
            actions: metrics.paused_actions.as_str().to_string(),
            remaining: Duration::from_millis(metrics.paused_timeout_ms),
            reason: Some(metrics.paused_reason.as_str().to_string()),
            from_server: true,
        });
    }
    let (actions, until) = local?;
    (until > now).then(|| ClientPause {
        actions: actions.to_string(),
        remaining: until - now,
        reason: None,
        from_server: false,
    })
}

impl RedisInfo {
    pub fn parse(info_str: &str) -> Self {
        let mut info = RedisInfo {
            replication: ReplicationInfo::parse(info_str),
            ..Default::default()
        };
        // `slave_n` lines and `master_repl_offset` may appear in either order
        // within `INFO replication`, so collect them first then compute byte
        // lag once both are known.
        let mut master_repl_offset: i64 = 0;
        let mut pending_replicas: Vec<ReplicaInfo> = Vec::new();

        for line in info_str.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            if key.starts_with("db") && value.contains("keys=") {
                if let Ok(stats) = parse_keyspace_value(value) {
                    info.keyspace.insert(key.to_string(), stats);
                }
                continue;
            }
            if key.starts_with("slave") && key[5..].chars().all(|c| c.is_ascii_digit()) {
                if let Some(replica) = parse_replica_value(value) {
                    pending_replicas.push(replica);
                }
                continue;
            }
            info.apply_info_field(key, value, &mut master_repl_offset);
        }

        for mut replica in pending_replicas.drain(..) {
            replica.lag_bytes = (master_repl_offset - replica.offset).max(0);
            info.replicas.push(replica);
        }

        info
    }

    fn apply_info_field(&mut self, key: &str, value: &str, master_repl_offset: &mut i64) {
        match key {
            "redis_version" => self.meta.redis_version = value.to_string(),
            "availability_zone" => self.meta.availability_zone = value.to_string(),
            "os" => self.meta.os = value.to_string(),
            "role" => self.meta.role = value.to_string(),

            "connected_clients" => self.metrics.connected_clients = parse_u64(value),
            "rejected_connections" => self.metrics.rejected_connections = parse_u64(value),
            "blocked_clients" => self.metrics.blocked_clients = parse_u64(value),
            "paused_actions" => self.metrics.paused_actions = PausedActions::parse(value),
            "paused_timeout_milliseconds" => self.metrics.paused_timeout_ms = parse_u64(value),
            "paused_reason" => self.metrics.paused_reason = PauseReason::parse(value),

            "used_memory" => self.metrics.used_memory = parse_u64(value),
            "used_memory_rss" => self.metrics.used_memory_rss = parse_u64(value),
            "maxmemory" => self.meta.maxmemory = parse_u64(value),
            "mem_fragmentation_ratio" => self.metrics.mem_fragmentation_ratio = parse_f64(value),

            "total_connections_received" => self.metrics.total_connections_received = parse_u64(value),
            "total_commands_processed" => self.metrics.total_commands_processed = parse_u64(value),
            "instantaneous_ops_per_sec" => self.metrics.instantaneous_ops_per_sec = parse_u64(value),
            "instantaneous_input_kbps" => self.metrics.instantaneous_input_kbps = parse_f64(value),
            "instantaneous_output_kbps" => self.metrics.instantaneous_output_kbps = parse_f64(value),
            "keyspace_hits" => self.metrics.keyspace_hits = parse_u64(value),
            "keyspace_misses" => self.metrics.keyspace_misses = parse_u64(value),
            "evicted_keys" => self.metrics.evicted_keys = parse_u64(value),
            "expired_keys" => self.metrics.expired_keys = parse_u64(value),

            "rdb_last_bgsave_status" => self.metrics.rdb_last_bgsave_success = value == "ok",
            "aof_last_write_status" => self.metrics.aof_last_write_success = value == "ok",

            // INFO persistence — RDB
            "rdb_changes_since_last_save" => self.metrics.rdb_changes_since_last_save = parse_u64(value),
            "rdb_last_save_time" => self.metrics.rdb_last_save_time = parse_i64(value),
            "rdb_bgsave_in_progress" => self.metrics.rdb_bgsave_in_progress = value == "1",
            "rdb_last_bgsave_time_sec" => self.metrics.rdb_last_bgsave_time_sec = parse_i64(value),
            "rdb_current_bgsave_time_sec" => self.metrics.rdb_current_bgsave_time_sec = parse_i64(value),

            // INFO persistence — AOF
            "aof_enabled" => self.metrics.aof_enabled = value == "1",
            "aof_rewrite_in_progress" => self.metrics.aof_rewrite_in_progress = value == "1",
            "aof_current_size" => self.metrics.aof_current_size = parse_u64(value),
            "aof_base_size" => self.metrics.aof_base_size = parse_u64(value),
            "aof_last_rewrite_time_sec" => self.metrics.aof_last_rewrite_time_sec = parse_i64(value),
            "aof_current_rewrite_time_sec" => self.metrics.aof_current_rewrite_time_sec = parse_i64(value),
            "aof_last_bgrewrite_status" => self.metrics.aof_last_bgrewrite_success = value == "ok",
            "loading" => self.metrics.loading = value == "1",

            "used_cpu_sys" => self.metrics.used_cpu_sys = parse_f64(value),
            "used_cpu_user" => self.metrics.used_cpu_user = parse_f64(value),

            "master_repl_offset" => *master_repl_offset = parse_i64(value),

            _ => {}
        }
    }
}

fn parse_u64(v: &str) -> u64 {
    v.parse().unwrap_or(0)
}

fn parse_i64(v: &str) -> i64 {
    v.parse().unwrap_or(0)
}

fn parse_f64(v: &str) -> f64 {
    v.parse().unwrap_or(0.0)
}

/// Parse one `slave_n` value of the form `ip=...,port=...,state=...,offset=...,lag=...`.
/// Required: `ip`, `port`. Missing optional fields default to 0/empty.
fn parse_replica_value(v: &str) -> Option<ReplicaInfo> {
    let mut ip = String::new();
    let mut port = String::new();
    let mut state = String::new();
    let mut offset: i64 = 0;
    let mut lag_seconds: i64 = 0;
    for part in v.split(',') {
        if let Some((k, val)) = part.split_once('=') {
            match k {
                "ip" => ip = val.to_string(),
                "port" => port = val.to_string(),
                "state" => state = val.to_string(),
                "offset" => offset = parse_i64(val),
                "lag" => lag_seconds = parse_i64(val),
                _ => {}
            }
        }
    }
    if ip.is_empty() || port.is_empty() {
        return None;
    }
    Some(ReplicaInfo {
        addr: format!("{ip}:{port}").into(),
        state: state.into(),
        offset,
        lag_seconds,
        lag_bytes: 0, // computed by caller against master_repl_offset
    })
}

/// Parse the keyspace value: keys=10,expires=0,avg_ttl=0
fn parse_keyspace_value(v: &str) -> std::result::Result<RedisKeySpaceStats, ()> {
    let mut stats = RedisKeySpaceStats::default();
    for part in v.split(',') {
        if let Some((k, val)) = part.split_once('=') {
            match k {
                "keys" => stats.keys = parse_u64(val),
                "expires" => stats.expires = parse_u64(val),
                "avg_ttl" => stats.avg_ttl = parse_u64(val),
                _ => {}
            }
        }
    }
    Ok(stats)
}
