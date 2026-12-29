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

//! Threshold alert evaluation, notifications, and webhook dispatch on [`ZedisServerState`].

use crate::connection::get_server;
use crate::db::get_alert_rules_manager;
use crate::helpers::{dispatch_alert_webhooks, unix_ts_millis};
use crate::states::{
    GlobalEvent, ServerEvent, ZedisGlobalStore, ZedisServerState, get_active_alerts_snapshot, i18n_metrics,
};
use gpui::{App, Context, SharedString};
use rust_i18n::t;
use std::collections::VecDeque;
use zedis_core::alerts::{AlertMetric, AlertSample, AlertWebhookPayload, TriggeredAlert};

pub fn alert_metric_label(cx: &App, metric: AlertMetric) -> SharedString {
    let key = match metric {
        AlertMetric::MemoryPercent => "alert_metric_memory_percent",
        AlertMetric::BlockedClients => "alert_metric_blocked_clients",
        AlertMetric::ConnectedClients => "alert_metric_connected_clients",
        AlertMetric::LatencyMs => "alert_metric_latency_ms",
        AlertMetric::EvictedKeysPerSec => "alert_metric_evicted_keys_per_sec",
        AlertMetric::ReplicationLagMb => "alert_metric_replication_lag_mb",
        AlertMetric::InstantaneousOps => "alert_metric_instantaneous_ops",
        AlertMetric::LinkOffline => "alert_metric_link_offline",
    };
    i18n_metrics(cx, key)
}

impl ZedisServerState {
    /// Whether threshold alerts are enabled for the currently selected server.
    /// Off by default unless opted in via the connection settings or the
    /// Metrics Alerts dialog.
    pub fn alerts_enabled(&self) -> bool {
        let server_flag = get_server(&self.server_id).ok().and_then(|s| s.alerts_enabled);
        get_alert_rules_manager().is_enabled(self.server_id.as_str(), server_flag)
    }

    /// Currently active threshold breaches on the selected server.
    pub fn active_alerts(&self) -> &[TriggeredAlert] {
        self.readings.active_alerts()
    }

    /// Alerts triggered in this session on the selected server (newest first).
    pub fn recent_alerts(&self) -> &VecDeque<TriggeredAlert> {
        self.readings.recent_alerts()
    }

    /// Clear the in-memory list of recently triggered alerts.
    pub fn clear_recent_alerts(&mut self, cx: &mut Context<Self>) {
        self.readings.clear_recent_alerts();
        cx.emit(ServerEvent::ServerRedisInfoUpdated);
        cx.notify();
    }

    pub(in crate::states::server) fn emit_alerts_updated(cx: &mut Context<Self>) {
        cx.defer(|cx| {
            if let Some(store) = cx.try_global::<ZedisGlobalStore>().cloned() {
                store.update(cx, |_, cx| cx.emit(GlobalEvent::AlertsUpdated));
            }
        });
    }

    pub(super) fn sync_active_alerts_snapshot(&self) -> bool {
        get_active_alerts_snapshot().set_server_alerts(self.server_id.as_str(), self.readings.active_alerts().len())
    }

    /// Notify state after the user saves alert settings in the dialog.
    pub fn notify_alert_config_changed(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if !enabled {
            self.readings.reset_alert_evaluator();
            if self.sync_active_alerts_snapshot() {
                Self::emit_alerts_updated(cx);
            }
        }
        cx.emit(ServerEvent::ServerRedisInfoUpdated);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn evaluate_alert_sample_for_test(&mut self, sample: AlertSample, cx: &mut Context<Self>) {
        self.evaluate_alert_sample(sample, sample.link_offline, cx);
    }

    pub(super) fn evaluate_server_alerts(&mut self, has_info: bool, link_offline: bool, cx: &mut Context<Self>) {
        if !self.alerts_enabled() {
            self.readings.reset_alert_evaluator();
            if self.sync_active_alerts_snapshot() {
                Self::emit_alerts_updated(cx);
                cx.emit(ServerEvent::ServerRedisInfoUpdated);
            }
            return;
        }
        let sample = if link_offline {
            AlertSample {
                timestamp_ms: unix_ts_millis(),
                link_offline: true,
                ..Default::default()
            }
        } else if has_info && let Some(info) = self.readings.redis_info() {
            let max_replica_lag_bytes = info
                .replicas
                .iter()
                .map(|r| r.lag_bytes.max(0) as u64)
                .max()
                .unwrap_or(0);
            AlertSample {
                timestamp_ms: info.metrics.timestamp_ms,
                used_memory: info.metrics.used_memory,
                maxmemory: info.meta.maxmemory,
                connected_clients: info.metrics.connected_clients,
                blocked_clients: info.metrics.blocked_clients,
                max_replica_lag_bytes,
                evicted_keys: info.metrics.evicted_keys,
                instantaneous_ops_per_sec: info.metrics.instantaneous_ops_per_sec,
                latency_ms: info.metrics.latency_ms,
                link_offline: false,
            }
        } else {
            return;
        };
        self.evaluate_alert_sample(sample, link_offline, cx);
    }

    fn evaluate_alert_sample(&mut self, sample: AlertSample, link_offline: bool, cx: &mut Context<Self>) {
        let rules = get_alert_rules_manager().rules_for(self.server_id.as_str());
        let fired = self.readings.evaluate_alerts(&rules, sample);
        let snapshot_changed = self.sync_active_alerts_snapshot();
        if snapshot_changed {
            Self::emit_alerts_updated(cx);
            if link_offline || fired.is_empty() {
                cx.emit(ServerEvent::ServerRedisInfoUpdated);
            }
        }
        if fired.is_empty() {
            return;
        }
        let locale = cx
            .try_global::<ZedisGlobalStore>()
            .map(|store| store.read(cx).locale().to_string())
            .unwrap_or_else(|| "en".to_string());
        let server_name = get_server(&self.server_id)
            .ok()
            .map(|s| s.name)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| self.server_id.to_string());
        let title: SharedString = t!("metrics.alert_triggered_title", server = &server_name, locale = &locale)
            .to_string()
            .into();
        let webhook_url = get_alert_rules_manager().webhook_url_for(self.server_id.as_str());
        let mut webhook_payloads = webhook_url
            .as_ref()
            .map(|_| Vec::with_capacity(fired.len()))
            .unwrap_or_default();
        for alert in fired {
            let metric_name = alert_metric_label(cx, alert.metric);
            let body = if alert.metric == AlertMetric::LinkOffline {
                metric_name.to_string()
            } else {
                t!(
                    "metrics.alert_triggered_body",
                    metric = metric_name.as_ref(),
                    observed = alert.metric.format_value(alert.observed),
                    comparator = alert.comparator.symbol(),
                    threshold = alert.metric.format_value(alert.threshold),
                    locale = &locale
                )
                .to_string()
            };
            if webhook_url.is_some() {
                let summary = format!("{server_name}: {body}");
                webhook_payloads.push(AlertWebhookPayload::from_triggered(
                    self.server_id.as_str(),
                    &server_name,
                    &alert,
                    summary,
                ));
            }
            self.emit_warning_notification_with_title(body.into(), title.clone(), cx);
        }
        if let Some(url) = webhook_url {
            dispatch_alert_webhooks(url, webhook_payloads, cx);
        }
    }
}
