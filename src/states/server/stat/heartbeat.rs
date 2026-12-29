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

//! Heartbeat polling, link health transitions, and `DBSIZE` / `INFO` refresh tasks.

use super::cache::METRICS_CACHE;
use super::info::{PersistenceNodeSnapshot, RedisInfo, aggregate_redis_info};
use super::maybe_persist_metrics;
use crate::connection::{
    RedisServer, ServerCommand, ServerDb, SlowLogEntry, dbsize, forget_client, get_server, heartbeat_probe,
    master_infos, slow_logs, slowlog_settings,
};
use crate::helpers::{pacing, unix_ts, unix_ts_millis};
use crate::states::server::Result;
use crate::states::{ConnectionHealth, ServerEvent, ServerTask, ZedisServerState, i18n_status_bar};
use gpui::{Context, SharedString};
use tracing::{debug, error, info, warn};
use web_time::Instant;

impl ZedisServerState {
    /// Fold a heartbeat `PING` outcome into the health ([`Link::note_ping`]),
    /// announcing a transition and only a transition.
    pub(super) fn note_ping_result(&mut self, ok: bool, cx: &mut Context<Self>) {
        let outcome = self.link.note_ping(ok, self.server_id.as_str());
        if outcome.changed {
            cx.emit(ServerEvent::ConnectionHealthChanged);
            if outcome.restored {
                self.on_link_restored(cx);
            }
        }
        if !ok && self.connection_health() == ConnectionHealth::Offline {
            self.evaluate_server_alerts(false, true, cx);
        }
    }

    /// The heartbeat came back after a Reconnecting / Offline stretch: say
    /// so, and refresh what the user is looking at — the value on screen
    /// may be from before the outage (a failover can even have rolled it
    /// back).
    fn on_link_restored(&mut self, cx: &mut Context<Self>) {
        info!(server_id = self.server_id.as_str(), "connection restored");
        // Title + server name, so stacked toasts from several open connections
        // are tellable apart. A name can be missing (server since removed) —
        // then the label rides alone as the message, because a toast with an
        // empty half renders a blank row where that half would be.
        let server_name = get_server(&self.server_id).map(|s| s.name).unwrap_or_default();
        let label = i18n_status_bar(cx, "conn_restored");
        if server_name.is_empty() {
            self.emit_success_notification(label, SharedString::default(), cx);
        } else {
            self.emit_success_notification(server_name.into(), label, cx);
        }
        if let Some(key) = self.open.key.clone()
            && !key.is_empty()
        {
            self.reload_value(key, cx);
        }
    }

    /// Manually drop the live connection and stay `Offline` until the user hits
    /// reconnect — the status-bar health dot's disconnect toggle. Removes the
    /// pooled client and pauses the heartbeat (`manually_offline`), so the link
    /// doesn't silently come back on the next tick.
    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        if self.server_id.is_empty() || self.link.manually_offline {
            return;
        }
        let changed = self.link.go_offline();
        self.readings.reset_alert_evaluator();
        let alerts_changed = self.sync_active_alerts_snapshot();
        self.stop_sentinel_watch();
        forget_client(&self.at());
        if changed {
            cx.emit(ServerEvent::ConnectionHealthChanged);
        }
        if alerts_changed {
            Self::emit_alerts_updated(cx);
            cx.emit(ServerEvent::ServerRedisInfoUpdated);
        }
    }

    /// The app is being looked at again (the window came back to the front,
    /// the page became visible): beat now instead of waiting out what is
    /// left of the relaxed interval.
    pub fn resume_heartbeat(&mut self, cx: &mut Context<Self>) {
        self.link.beat_now();
        self.refresh_redis_info(cx);
    }

    /// After a user-driven add/delete, ask `DBSIZE` now rather than wait out
    /// the heartbeat's minute. A second request while one is in flight is
    /// remembered and sent when the first lands, so add-then-delete does not
    /// apply a stale total.
    pub fn refresh_dbsize_now(&mut self, cx: &mut Context<Self>) {
        if self.server_id.is_empty() || self.link.manually_offline {
            return;
        }
        if !self.readings.request_dbsize_refresh() {
            return;
        }
        let at = self.at();
        self.spawn(
            ServerTask::RefreshDbsize,
            move || async move { Ok(dbsize(&at).await?) },
            move |this, result, cx| {
                match result {
                    Ok(n) => {
                        this.readings.note_dbsize(n);
                        cx.emit(ServerEvent::ServerRedisInfoUpdated);
                    }
                    Err(e) => {
                        debug!(error = %e, "DBSIZE unavailable after a keyspace change; keeping the last key total");
                    }
                }
                if this.readings.finish_dbsize_refresh() {
                    this.refresh_dbsize_now(cx);
                }
                cx.notify();
            },
            cx,
        );
    }

    fn apply_heartbeat_result(
        &mut self,
        server_id: &str,
        db: usize,
        opts: HeartbeatProbeOpts,
        result: Result<HeartbeatSnapshot>,
        cx: &mut Context<Self>,
    ) {
        self.link.heartbeat_in_flight = false;
        // Disconnected by hand while this beat was in flight: ignore stale reply.
        if self.link.manually_offline {
            return;
        }
        match result {
            Ok(snapshot) => {
                let loading = snapshot.info.metrics.loading;
                // Sentinel failover: resolved master demoted to replica underneath us.
                if snapshot.info.meta.role == "slave" && self.nodes_description().server_type == "Sentinel" {
                    warn!(server_id, "sentinel master demoted; re-resolving");
                    forget_client(&ServerDb::new(server_id, db));
                    if self.link.link_notice_due() {
                        self.emit_warning_notification(i18n_status_bar(cx, "conn_master_changed"), cx);
                    }
                }
                if snapshot.has_info {
                    METRICS_CACHE.add_metrics(server_id, snapshot.info.metrics);
                    maybe_persist_metrics(server_id, snapshot.info.metrics, cx);
                }
                if opts.refresh_dbsize {
                    self.readings.note_beat_dbsize(opts.dbsize_stamp, snapshot.dbsize);
                }
                self.readings.set_redis_info(snapshot.info);
                if let Some(slow_logs) = snapshot.slow_logs {
                    self.readings.note_slow_logs(slow_logs, opts.last_slow_logs_checked_at);
                }
                if let Some(threshold_us) = snapshot.probed_slowlog_threshold {
                    self.readings.set_slowlog_threshold(threshold_us);
                    self.scan.set_slowlog_threshold_us(threshold_us);
                }
                self.evaluate_server_alerts(snapshot.has_info, false, cx);
                cx.emit(ServerEvent::ServerRedisInfoUpdated);
                self.note_ping_result(true, cx);
                if !loading {
                    self.retry_failed_load(cx);
                }
            }
            Err(e) => {
                forget_client(&ServerDb::new(server_id, db));
                error!(error = %e, "Ping failed, client connection removed");
                self.note_link_failure(&e);
                self.note_ping_result(false, cx);
            }
        }
    }

    pub fn refresh_redis_info(&mut self, cx: &mut Context<Self>) {
        if self.server_id.is_empty() || !self.link.beat_due(self.facts.nodes().0) {
            return;
        }
        let slow_logs_check_interval = pacing::SLOW_LOG_CHECK_SECS;
        let mut last_slow_logs_checked_at = self.readings.slow_logs_checked_at();
        if last_slow_logs_checked_at == 0 {
            last_slow_logs_checked_at = unix_ts() - slow_logs_check_interval;
        }
        let opts = HeartbeatProbeOpts {
            slow_logs_check_interval,
            last_slow_logs_checked_at,
            refresh_dbsize: unix_ts() - self.readings.dbsize_refreshed_at() >= pacing::DBSIZE_REFRESH_SECS,
            dbsize_stamp: self.readings.dbsize_refreshed_at(),
            probe_slowlog_threshold: !self.readings.slowlog_threshold_probed()
                && self.command_block(ServerCommand::ConfigGet).is_none(),
        };

        let server_id = self.server_id.clone();
        let db = self.db;
        let server_id_clone = server_id.clone();

        self.link.beat_started();
        self.spawn(
            ServerTask::RefreshRedisInfo,
            move || fetch_heartbeat_snapshot(ServerDb::new(server_id.as_str(), db), opts),
            move |this, result, cx| this.apply_heartbeat_result(&server_id_clone, db, opts, result, cx),
            cx,
        );
    }
}

#[derive(Clone, Copy)]
struct HeartbeatProbeOpts {
    slow_logs_check_interval: i64,
    last_slow_logs_checked_at: i64,
    refresh_dbsize: bool,
    dbsize_stamp: i64,
    probe_slowlog_threshold: bool,
}

struct HeartbeatSnapshot {
    info: RedisInfo,
    has_info: bool,
    slow_logs: Option<Vec<SlowLogEntry>>,
    probed_slowlog_threshold: Option<Option<i64>>,
    dbsize: Option<u64>,
}

async fn sample_heartbeat_dbsize(at: &ServerDb, refresh_dbsize: bool) -> Option<u64> {
    if !refresh_dbsize {
        return None;
    }
    match dbsize(at).await {
        Ok(total) => Some(total),
        Err(e) => {
            debug!(error = %e, "DBSIZE unavailable; keeping the last key total");
            None
        }
    }
}

fn build_cluster_persistence_and_zones(
    servers: &[RedisServer],
    infos: &[RedisInfo],
) -> (Vec<PersistenceNodeSnapshot>, Vec<(String, String)>) {
    let persistence_nodes = if servers.len() > 1 {
        servers
            .iter()
            .zip(infos.iter())
            .map(|(srv, node)| PersistenceNodeSnapshot {
                label: format!("{}:{}", srv.host, srv.port).into(),
                rdb_last_save_time: node.metrics.rdb_last_save_time,
                rdb_changes_since_last_save: node.metrics.rdb_changes_since_last_save,
                rdb_bgsave_in_progress: node.metrics.rdb_bgsave_in_progress,
                rdb_last_bgsave_success: node.metrics.rdb_last_bgsave_success,
                aof_enabled: node.metrics.aof_enabled,
                aof_rewrite_in_progress: node.metrics.aof_rewrite_in_progress,
                aof_current_size: node.metrics.aof_current_size,
            })
            .collect()
    } else {
        Vec::new()
    };
    let node_zones = servers
        .iter()
        .zip(infos.iter())
        .filter(|(_, node)| !node.meta.availability_zone.is_empty())
        .map(|(srv, node)| {
            (
                format!("{}:{}", srv.host, srv.port),
                node.meta.availability_zone.clone(),
            )
        })
        .collect();
    (persistence_nodes, node_zones)
}

async fn fetch_heartbeat_snapshot(at: ServerDb, opts: HeartbeatProbeOpts) -> Result<HeartbeatSnapshot> {
    let start = Instant::now();
    let probed_info = heartbeat_probe(&at).await?;
    let latency = start.elapsed();
    let now = unix_ts();
    let slow_logs = if now - opts.last_slow_logs_checked_at >= opts.slow_logs_check_interval {
        let entries = slow_logs(&at).await.unwrap_or_else(|e| {
            debug!(error = %e, "slowlog sample skipped");
            Vec::new()
        });
        Some(entries)
    } else {
        None
    };
    let probed_slowlog_threshold = if opts.probe_slowlog_threshold && slow_logs.is_some() {
        Some(
            slowlog_settings(&at)
                .await
                .ok()
                .and_then(|settings| settings.slower_than_us),
        )
    } else {
        None
    };

    let dbsize = sample_heartbeat_dbsize(&at, opts.refresh_dbsize).await;
    let (servers, list): (Vec<_>, Vec<String>) = master_infos(&at, probed_info).await?.into_iter().unzip();
    let has_info = !list.is_empty();
    let infos: Vec<RedisInfo> = list.iter().map(|info| RedisInfo::parse(info)).collect();
    let (persistence_nodes, node_zones) = build_cluster_persistence_and_zones(&servers, &infos);

    let mut info = aggregate_redis_info(infos);
    info.persistence_nodes = persistence_nodes;
    info.node_zones = node_zones;
    info.metrics.timestamp_ms = unix_ts_millis();
    info.metrics.latency_ms = latency.as_millis() as u64;

    Ok(HeartbeatSnapshot {
        info,
        has_info,
        slow_logs,
        probed_slowlog_threshold,
        dbsize,
    })
}
