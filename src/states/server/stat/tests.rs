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

use super::cache::{MetricsCache, decimate_samples};
use super::info::{PauseReason, PausedActions, aggregate_redis_info};
use super::*;
use crate::connection::{RedisClientDescription, ReplicationRole};
use crate::states::server::Link;
use crate::states::{ConnectionHealth, LinkProblem, ZedisServerState, i18n_status_bar};
use crate::test_support::{EventLog, init_ui, record_events, take_events};
use gpui::{AppContext, TestAppContext};
use std::collections::HashSet;
use std::time::Duration;
use web_time::Instant;

/// The aggregate starts from the first master's INFO, so the fold has
/// to add the *other* masters to it: a loop over every node counted the
/// first one twice (7 keys in the switcher for a db holding 6). The
/// weighted avg_ttl still reads every node, the first included.
/// Valkey 8.1+ writes the pause into `INFO clients`; a cluster is
/// paused where any master is, the stronger action winning; Redis
/// writes nothing, and then the pause this app sent is what shows.
#[test]
fn a_client_pause_is_the_server_s_word_where_it_has_one_else_this_app_s() {
    let info = RedisInfo::parse(
        "# Clients\r\nconnected_clients:3\r\npaused_reason:client_pause\r\npaused_actions:write\r\npaused_timeout_milliseconds:2991\r\n",
    );
    assert_eq!(info.metrics.paused_actions, PausedActions::Write);
    assert_eq!(info.metrics.paused_timeout_ms, 2991);
    assert_eq!(info.metrics.paused_reason, PauseReason::ClientPause);

    let now = Instant::now();
    let later = now + Duration::from_secs(5);
    let server = client_pause_now(Some(&info.metrics), Some(("all", later)), now).expect("paused");
    assert_eq!(server.actions, "write", "the server's word over the local record");
    assert!(server.from_server);
    assert_eq!(server.remaining, Duration::from_millis(2991));

    let none = RedisInfo::parse("# Clients\r\npaused_actions:none\r\npaused_timeout_milliseconds:0\r\n");
    assert_eq!(
        client_pause_now(Some(&none.metrics), Some(("write", later)), now),
        None,
        "a server that reports no pause is believed over a stale local record"
    );

    let redis = RedisInfo::parse("# Clients\r\nconnected_clients:3\r\n");
    let local = client_pause_now(Some(&redis.metrics), Some(("write", later)), now).expect("local pause");
    assert!(!local.from_server);
    assert_eq!(local.remaining, Duration::from_secs(5));
    assert_eq!(
        client_pause_now(Some(&redis.metrics), Some(("write", now)), now),
        None,
        "run out"
    );
    assert_eq!(client_pause_now(None, None, now), None);

    let mut a = RedisInfo::default();
    a.metrics.paused_actions = PausedActions::None;
    let mut b = RedisInfo::default();
    b.metrics.paused_actions = PausedActions::All;
    b.metrics.paused_timeout_ms = 900;
    let total = aggregate_redis_info(vec![a, b]);
    assert_eq!(total.metrics.paused_actions, PausedActions::All);
    assert_eq!(total.metrics.paused_timeout_ms, 900);
}

#[test]
fn a_cluster_aggregate_counts_the_first_master_once() {
    let node = |keys: u64, clients: u64, expires: u64, avg_ttl: u64| {
        let mut info = RedisInfo::default();
        info.metrics.connected_clients = clients;
        info.metrics.used_memory = keys * 100;
        info.metrics.expired_keys = keys;
        info.metrics.rejected_connections = clients;
        info.keyspace
            .insert("db0".to_string(), RedisKeySpaceStats { keys, expires, avg_ttl });
        info
    };
    let total = aggregate_redis_info(vec![node(1, 1, 1, 1000), node(2, 2, 1, 3000), node(3, 3, 0, 0)]);
    let db0 = total.keyspace.get("db0").expect("db0 present");
    assert_eq!(db0.keys, 6);
    assert_eq!(db0.expires, 2);
    assert_eq!(db0.avg_ttl, 2000, "weighted over both nodes with volatile keys");
    assert_eq!(total.metrics.connected_clients, 6);
    assert_eq!(total.metrics.used_memory, 600);
    assert_eq!(total.metrics.expired_keys, 6, "every master's, not the first one's");
    assert_eq!(total.metrics.rejected_connections, 6);

    let single = aggregate_redis_info(vec![node(4, 1, 0, 0)]);
    assert_eq!(single.keyspace.get("db0").expect("db0").keys, 4);
}

#[test]
fn parses_replicas_and_computes_lag_bytes() {
    let raw = "# Replication\n\
               role:master\n\
               connected_slaves:2\n\
               master_repl_offset:1000\n\
               slave0:ip=10.0.0.4,port=6379,state=online,offset=900,lag=0\n\
               slave1:ip=10.0.0.5,port=6379,state=wait_bgsave,offset=600,lag=2\n";
    let info = RedisInfo::parse(raw);
    assert_eq!(info.replicas.len(), 2);
    // The same section, kept whole for the Topology page.
    assert_eq!(info.replication.role, ReplicationRole::Primary);
    assert_eq!(info.replication.connected_replicas, 2);
    assert_eq!(info.replication.replicas[1].lag_bytes, 400);

    let r0 = &info.replicas[0];
    assert_eq!(r0.addr.as_ref(), "10.0.0.4:6379");
    assert_eq!(r0.state.as_ref(), "online");
    assert_eq!(r0.offset, 900);
    assert_eq!(r0.lag_bytes, 100);
    assert_eq!(r0.lag_seconds, 0);

    let r1 = &info.replicas[1];
    assert_eq!(r1.state.as_ref(), "wait_bgsave");
    assert_eq!(r1.lag_bytes, 400);
    assert_eq!(r1.lag_seconds, 2);
}

#[test]
fn replica_lag_works_when_master_offset_appears_after_slaves() {
    // Some Redis versions/sections emit `master_repl_offset` after the
    // slave_n entries. We have to defer lag_bytes computation until both
    // are seen — the test fails if we compute eagerly inline.
    let raw = "slave0:ip=1.1.1.1,port=6379,state=online,offset=400,lag=1\n\
               master_repl_offset:500\n";
    let info = RedisInfo::parse(raw);
    assert_eq!(info.replicas.len(), 1);
    assert_eq!(info.replicas[0].lag_bytes, 100);
}

#[test]
fn parses_persistence_fields() {
    // Synthetic `INFO persistence` excerpt — covers both the "idle"
    // and "currently saving" shapes so we know `-1` is preserved as
    // the sentinel instead of being clobbered to 0.
    let raw = "# Persistence\n\
               loading:0\n\
               rdb_changes_since_last_save:42\n\
               rdb_bgsave_in_progress:1\n\
               rdb_last_save_time:1748000000\n\
               rdb_last_bgsave_status:ok\n\
               rdb_last_bgsave_time_sec:3\n\
               rdb_current_bgsave_time_sec:1\n\
               aof_enabled:1\n\
               aof_rewrite_in_progress:0\n\
               aof_current_size:131072\n\
               aof_base_size:65536\n\
               aof_last_rewrite_time_sec:-1\n\
               aof_current_rewrite_time_sec:-1\n\
               aof_last_bgrewrite_status:ok\n\
               aof_last_write_status:ok\n";
    let info = RedisInfo::parse(raw);
    assert!(!info.metrics.loading);
    assert_eq!(info.metrics.rdb_changes_since_last_save, 42);
    assert!(info.metrics.rdb_bgsave_in_progress);
    assert_eq!(info.metrics.rdb_last_save_time, 1_748_000_000);
    assert!(info.metrics.rdb_last_bgsave_success);
    assert_eq!(info.metrics.rdb_last_bgsave_time_sec, 3);
    assert_eq!(info.metrics.rdb_current_bgsave_time_sec, 1);
    assert!(info.metrics.aof_enabled);
    assert!(!info.metrics.aof_rewrite_in_progress);
    assert_eq!(info.metrics.aof_current_size, 131_072);
    assert_eq!(info.metrics.aof_base_size, 65_536);
    // Sentinel `-1` must survive the parse — UI uses it to render "never".
    assert_eq!(info.metrics.aof_last_rewrite_time_sec, -1);
    assert_eq!(info.metrics.aof_current_rewrite_time_sec, -1);
    assert!(info.metrics.aof_last_bgrewrite_success);
    assert!(info.metrics.aof_last_write_success);
}

#[test]
fn negative_lag_clamped_to_zero() {
    // During failover the slave offset can briefly exceed master_repl_offset.
    let raw = "master_repl_offset:100\n\
               slave0:ip=1.1.1.1,port=6379,state=online,offset=200,lag=0\n";
    let info = RedisInfo::parse(raw);
    assert_eq!(info.replicas[0].lag_bytes, 0);
}

fn sample(ts: i64) -> RedisMetrics {
    RedisMetrics {
        timestamp_ms: ts,
        ..Default::default()
    }
}

#[test]
fn decimate_keeps_endpoints_and_bounds_length() {
    let samples: Vec<RedisMetrics> = (0..1000).map(|i| sample(i as i64)).collect();
    let picked = decimate_samples(samples, 150);
    assert!(picked.len() <= 150);
    assert_eq!(picked.first().map(|m| m.timestamp_ms), Some(0));
    assert_eq!(picked.last().map(|m| m.timestamp_ms), Some(999));

    // Short inputs pass through untouched.
    let short: Vec<RedisMetrics> = (0..10).map(|i| sample(i as i64)).collect();
    assert_eq!(decimate_samples(short, 150).len(), 10);
    assert!(decimate_samples(vec![], 150).is_empty());
    assert_eq!(
        decimate_samples((0..10).map(|i| sample(i as i64)).collect(), 1).len(),
        1
    );
}

#[test]
fn metrics_serde_roundtrip_and_forward_compat() {
    let metrics = RedisMetrics {
        timestamp_ms: 1_751_700_000_000,
        latency_ms: 3,
        used_memory: 1_048_576,
        instantaneous_ops_per_sec: 42,
        mem_fragmentation_ratio: 1.25,
        aof_enabled: true,
        ..Default::default()
    };
    let bytes = serde_json::to_vec(&metrics).expect("serialize metrics");
    let parsed: RedisMetrics = serde_json::from_slice(&bytes).expect("deserialize metrics");
    assert_eq!(parsed.timestamp_ms, metrics.timestamp_ms);
    assert_eq!(parsed.used_memory, metrics.used_memory);
    assert_eq!(parsed.instantaneous_ops_per_sec, 42);
    assert!(parsed.aof_enabled);

    // Old on-disk samples with missing fields must still parse
    // (serde(default)) so schema growth never wipes history.
    let legacy = r#"{"timestamp_ms":1751700000000,"used_memory":123}"#;
    let parsed: RedisMetrics = serde_json::from_str(legacy).expect("parse legacy sample");
    assert_eq!(parsed.used_memory, 123);
    assert_eq!(parsed.latency_ms, 0);
}

#[test]
fn heartbeat_backoff_doubles_per_miss_and_caps_at_a_minute() {
    let secs: Vec<u64> = (0..8)
        .map(|failures| Link::heartbeat_backoff(failures).as_secs())
        .collect();
    // 0 misses is never asked for, but must not underflow below the interval.
    assert_eq!(secs, vec![2, 2, 4, 8, 16, 32, 60, 60]);
    assert_eq!(Link::heartbeat_backoff(u32::MAX).as_secs(), 60);
}

#[test]
fn a_second_keyspace_change_asks_dbsize_again_after_the_first_lands() {
    let mut state = ZedisServerState::new();
    assert!(state.readings.request_dbsize_refresh());
    assert!(!state.readings.request_dbsize_refresh());
    assert!(state.readings.finish_dbsize_refresh());
    assert!(state.readings.request_dbsize_refresh());
    assert!(!state.readings.finish_dbsize_refresh());
}

/// The heartbeat's outcome moves the health a step at a time and
/// announces only a change: misses are Reconnecting, then Offline at the
/// threshold, each backing the next attempt off; a reply after them is
/// Connected again, and said so. A disconnect by hand is Offline at once,
/// announced once, and the heartbeat sends nothing after it.
#[gpui::test]
fn the_heartbeat_moves_the_health_and_announces_only_a_change(cx: &mut TestAppContext) {
    init_ui(cx);
    let state = cx.new(|_| ZedisServerState::default());
    let log = record_events(cx, &state);
    state.update(cx, |state, cx| {
        state.server_id = "linktest".into();
        state.note_ping_result(true, cx);
        state.note_ping_result(true, cx);
        assert_eq!(state.connection_health(), ConnectionHealth::Connected);
        for miss in 1..=Link::PING_OFFLINE_THRESHOLD {
            state.note_ping_result(false, cx);
            assert!(state.link.heartbeat_retry_at.is_some(), "miss {miss} backs off");
        }
        assert_eq!(state.connection_health(), ConnectionHealth::Offline);
        assert!(state.link_problem().is_some());
        state.note_ping_result(true, cx);
        assert_eq!(state.connection_health(), ConnectionHealth::Connected);
        assert!(state.link.heartbeat_retry_at.is_none());
        assert!(state.link_problem().is_none());
    });
    cx.run_until_parked();
    let restored = cx.update(|cx| i18n_status_bar(cx, "conn_restored"));
    assert_eq!(
        take_events(&log),
        [
            "ConnectionHealthChanged".to_string(),
            "ConnectionHealthChanged".to_string(),
            "ConnectionHealthChanged".to_string(),
            "ConnectionHealthChanged".to_string(),
            format!("notice Success: {restored}"),
        ]
    );

    state.update(cx, |state, cx| {
        state.disconnect(cx);
        state.disconnect(cx);
        assert_eq!(state.connection_health(), ConnectionHealth::Offline);
        assert_eq!(state.link_problem(), Some(LinkProblem::Disconnected));
        state.refresh_redis_info(cx);
        assert!(!state.link.heartbeat_in_flight, "nothing is sent while offline by hand");
    });
    cx.run_until_parked();
    assert_eq!(take_events(&log), ["ConnectionHealthChanged"]);
}

/// A beat goes out only when it is due: one at a time, not while the
/// last miss is still backing off, not more often than a large
/// cluster's stretched interval, and in a background tab not more than
/// once a relaxed interval — until the tab comes back, and sent back to
/// the background it starts a new window.
#[gpui::test]
fn a_beat_goes_out_only_when_it_is_due(cx: &mut TestAppContext) {
    init_ui(cx);
    let state = cx.new(|_| ZedisServerState::default());
    let log = record_events(cx, &state);
    let beats = |log: &EventLog| {
        take_events(log)
            .iter()
            .filter(|event| event.as_str() == "TaskStarted(RefreshRedisInfo)")
            .count()
    };

    state.update(cx, |state, cx| state.refresh_redis_info(cx));
    assert_eq!(beats(&log), 0, "no server, no beat");
    state.update(cx, |state, cx| {
        state.server_id = "beattest".into();
        state.refresh_redis_info(cx);
        state.refresh_redis_info(cx);
    });
    assert_eq!(beats(&log), 1, "one at a time");
    // It fails — there is no such server — and the miss backs off.
    cx.run_until_parked();
    take_events(&log);
    state.update(cx, |state, cx| {
        assert!(state.link.heartbeat_retry_at.is_some());
        state.refresh_redis_info(cx);
    });
    assert_eq!(beats(&log), 0, "not while backing off");

    state.update(cx, |state, cx| {
        state.link.heartbeat_retry_at = None;
        state.facts.set_topology((8, 0), RedisClientDescription::default());
        state.link.last_heartbeat_at = Some(Instant::now());
        state.refresh_redis_info(cx);
    });
    assert_eq!(beats(&log), 0, "inside a large cluster's stretched interval");
    state.update(cx, |state, cx| {
        state.facts.set_topology((1, 0), RedisClientDescription::default());
        state.refresh_redis_info(cx);
    });
    assert_eq!(beats(&log), 1, "a small one's is not stretched");
    cx.run_until_parked();
    take_events(&log);

    state.update(cx, |state, cx| {
        state.link.heartbeat_retry_at = None;
        state.set_background(true);
        state.refresh_redis_info(cx);
    });
    assert_eq!(beats(&log), 1, "the first beat of a background tab");
    cx.run_until_parked();
    take_events(&log);
    state.update(cx, |state, cx| {
        state.link.heartbeat_retry_at = None;
        state.refresh_redis_info(cx);
    });
    assert_eq!(beats(&log), 0, "within the relaxed interval");
    state.update(cx, |state, cx| {
        state.set_background(false);
        state.refresh_redis_info(cx);
    });
    assert_eq!(beats(&log), 1, "a tab that comes back beats at once");
    cx.run_until_parked();
    take_events(&log);
    state.update(cx, |state, cx| {
        state.link.heartbeat_retry_at = None;
        state.set_background(true);
        state.refresh_redis_info(cx);
    });
    assert_eq!(beats(&log), 1, "back in the background, a new window");
    cx.run_until_parked();
}

#[test]
fn retain_servers_drops_closed_entries_and_keeps_active_ones() {
    let cache = MetricsCache::new(16);
    let sample = RedisMetrics {
        timestamp_ms: 1_700_000_000_000,
        ..Default::default()
    };
    cache.add_metrics("open-a", sample);
    cache.add_metrics("closed-b", sample);
    cache.add_metrics("open-c", sample);

    let active = HashSet::from(["open-a".to_string(), "open-c".to_string()]);
    cache.retain_servers(&active);

    assert!(cache.latest_metrics("open-a").is_some());
    assert!(cache.latest_metrics("open-c").is_some());
    assert!(cache.latest_metrics("closed-b").is_none());
}
