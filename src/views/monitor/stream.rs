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

//! Live MONITOR feed attachment, batch ingestion, rate guard, own-client
//! tracking, and start/stop/pause lifecycle for [`ZedisMonitor`].

use super::ZedisMonitor;
use super::parser::{MonitorEntry, parse_monitor_line};
use super::summary::{SampleCap, Sampling};
use crate::connection::{Capability, MonitorFeeds, ServerDb, get_server, open_monitor_feeds, zedis_client_addrs};
use crate::error::Error;
use crate::helpers::{channel, pacing};
use crate::states::{
    ConnectionErrorKind, GlobalEvent, NotificationAction, ZedisGlobalStore, escalate_dangerous_body, i18n_common,
    i18n_monitor, i18n_status_bar,
};
use crate::views::{BridgeMonitor, bridge_monitor, confirm_dangerous_command};
use gpui::{SharedString, Window, prelude::*};
use gpui_kit::component::WindowExt;
use gpui_kit::component::dialog::DialogButtonProps;
use rust_i18n::t;
use std::collections::HashSet;
use std::time::Duration;
use tracing::error;
use web_time::Instant;
use zedis_core::tally::MonitorTally;
use zedis_ui::ZedisDialog;

type Result<T, E = Error> = std::result::Result<T, E>;

/// Sliding window for the events/sec badge.
const RATE_WINDOW_SECS: f64 = 5.0;
/// Sustained event rate (over the sliding window) above which MONITOR is
/// stopped automatically. MONITOR's cost is paid on the server's command
/// thread, so a runaway stream is disconnected outright — pausing the UI
/// alone would keep the server formatting every command for us.
pub(super) const AUTO_STOP_EVENTS_PER_SEC: f64 = 5000.0;
/// Safety wall-clock cap for a count-bounded sample on an idle server.
const MAX_SAMPLE_COUNT_WAIT_SECS: u64 = 60;

impl ZedisMonitor {
    /// The latest reading of which clients are ours.
    fn set_own_clients(&mut self, own: HashSet<(String, String)>) {
        self.own_clients = own.into_iter().map(|(node, addr)| (node.into(), addr.into())).collect();
    }

    /// A line from one of Zedis's own connections.
    fn is_own(&self, entry: &MonitorEntry) -> bool {
        self.own_clients.contains(&(entry.node.clone(), entry.client.clone()))
    }

    pub(super) fn events_per_sec(&self) -> f64 {
        let now = Instant::now();
        let window = Duration::from_secs_f64(RATE_WINDOW_SECS);
        let n = self
            .rate_ticks
            .iter()
            .filter(|t| now.duration_since(**t) <= window)
            .count();
        n as f64 / RATE_WINDOW_SECS
    }

    /// Record `n` freshly-ingested entries and answer whether the
    /// sustained rate has crossed the auto-stop threshold. Ticks older
    /// than twice the window are trimmed so the deque stays bounded.
    fn record_rate(&mut self, n: usize) -> bool {
        let now = Instant::now();
        for _ in 0..n {
            self.rate_ticks.push_back(now);
        }
        let window = Duration::from_secs_f64(RATE_WINDOW_SECS * 2.0);
        while self.rate_ticks.front().is_some_and(|t| now.duration_since(*t) > window) {
            self.rate_ticks.pop_front();
        }
        self.events_per_sec() > AUTO_STOP_EVENTS_PER_SEC
    }

    /// Start, but confirm first on a high-risk (production-tagged) server.
    ///
    /// MONITOR is not the free read it looks like: the server formats *every*
    /// command it executes into a string and pushes it to each MONITOR client,
    /// on its single command thread — Redis's own docs measure a >50% throughput
    /// drop from one attached client. On a cluster we attach to every master, so
    /// each node pays it. Cheap servers start straight away; production gets one
    /// sentence explaining the cost before anything is attached.
    pub(super) fn confirm_start(&mut self, sample_cap: Option<SampleCap>, window: &mut Window, cx: &mut Context<Self>) {
        if self.monitoring || !self.server_state.read(cx).can(Capability::Observe) {
            return;
        }
        let server_id = self.server_state.read(cx).server_id().to_string();
        // The bridge's answer first, where it has one: a refusal said here,
        // where the bridge's would only be "failed"; its question stands in
        // for the warning below, with the same weight, and its answer is
        // what lets `MONITOR` start there.
        let bridge = {
            let state = self.server_state.read(cx);
            bridge_monitor(state.strict_readonly(), state.write_gate())
        };
        if bridge == BridgeMonitor::Refused {
            let message = i18n_monitor(cx, "needs_full_account");
            cx.global::<ZedisGlobalStore>().clone().update(cx, |_, cx| {
                cx.emit(GlobalEvent::Notification(NotificationAction::new_warning(message)));
            });
            return;
        }
        if let BridgeMonitor::Ask(kind) = bridge
            && let Ok(server) = get_server(&server_id)
        {
            let db = self.server_state.read(cx).db();
            let entity = cx.entity();
            let answer = server.name.clone();
            confirm_dangerous_command(&server, db, &kind, Some("MONITOR"), window, cx, move |_window, cx| {
                entity.update(cx, |this, cx| this.handle_start(sample_cap, Some(answer.clone()), cx));
            });
            return;
        }
        let high_risk = get_server(&server_id).map(|s| s.is_high_risk_tag()).unwrap_or(false);
        if !high_risk {
            self.handle_start(sample_cap, None, cx);
            return;
        }

        let body = escalate_dangerous_body(cx, &server_id, i18n_monitor(cx, "start_confirm_prompt"));
        let button_props = DialogButtonProps::default()
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_text(i18n_monitor(cx, "start"));
        let entity = cx.entity();
        ZedisDialog::new_alert(i18n_monitor(cx, "start_confirm_title"), body)
            .button_props(button_props)
            .on_ok(move |_, window, cx| {
                entity.update(cx, |this, cx| this.handle_start(sample_cap, None, cx));
                window.close_dialog(cx);
                true
            })
            .open(window, cx);
    }

    /// Attach MONITOR. With `sample_cap`, it is a sample: the table starts
    /// empty, every line is counted, and the stream ends by itself when the
    /// time or command budget is up — then the summary is shown. `confirm` is
    /// the answer to the bridge's question (`bridge_monitor_question`), when it asked.
    fn handle_start(&mut self, sample_cap: Option<SampleCap>, confirm: Option<String>, cx: &mut Context<Self>) {
        // Observe is a read-class capability (allowed on read-only
        // connections); routed through the matrix so a stricter future mode
        // can turn observation off in one place.
        if self.monitoring || !self.server_state.read(cx).can(Capability::Observe) {
            return;
        }
        let server_id = self.server_state.read(cx).server_id().to_string();
        if server_id.is_empty() {
            return;
        }
        let db = self.server_state.read(cx).db();

        self.monitoring = true;
        self.paused = false;
        self.auto_stopped = false;
        self.rate_ticks.clear();
        if let Some(cap) = sample_cap {
            self.handle_clear(cx);
            self.sample = None;
            self.show_summary = false;
            let wait_secs = match cap {
                SampleCap::Seconds(seconds) => seconds,
                SampleCap::Commands(_) => MAX_SAMPLE_COUNT_WAIT_SECS,
            };
            let timer = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(wait_secs)).await;
                let _ = this.update(cx, |this, cx| this.handle_stop(cx));
            });
            self.sampling = Some(Sampling {
                tally: MonitorTally::default(),
                cap,
                started: Instant::now(),
                _timer: timer,
            });
        }
        cx.notify();

        // Our connections come and go — a pooled one expires after five idle
        // minutes and is dialed again on another port — so which clients are
        // ours is read again while the feed runs; dropped with it on Stop.
        let refresh_at = ServerDb::new(server_id.clone(), db);
        let refresh_entity = cx.entity().downgrade();
        let refresh = cx.spawn(async move |_handle, cx| {
            loop {
                cx.background_executor()
                    .timer(pacing::MONITOR_OWN_CLIENTS_REFRESH)
                    .await;
                match refresh_entity.update(cx, |this: &mut ZedisMonitor, _| this.paused) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(_) => break,
                }
                let at = refresh_at.clone();
                let Ok(own) = cx.background_spawn(async move { zedis_client_addrs(&at).await }).await else {
                    continue;
                };
                if refresh_entity
                    .update(cx, |this: &mut ZedisMonitor, _| this.set_own_clients(own))
                    .is_err()
                {
                    break;
                }
            }
        });
        self.monitor_tasks.push(refresh);

        let table_state = self.table_state.clone();
        let entity = cx.entity().downgrade();
        let (tx, rx) = channel::unbounded::<MonitorEntry>();

        let task = cx.spawn(async move |_handle, cx| {
            // One dedicated MONITOR connection per master, opened off the UI
            // thread. Which nodes failed comes back with the feeds, so a
            // failure is surfaced — it used to be opened inside the reader
            // task, where a failed node vanished silently, and on a
            // standalone that meant MONITOR appeared to do nothing at all.
            let at = ServerDb::new(server_id, db);
            let at = match confirm {
                Some(answer) => at.confirmed(answer),
                None => at,
            };
            // Which clients are ours, before the first line: the filter has
            // nothing to go on until this answers. A refusal leaves the set
            // empty and the feed unfiltered.
            let own_at = at.clone();
            let own = cx
                .background_spawn(async move { zedis_client_addrs(&own_at).await })
                .await
                .unwrap_or_default();
            let _ = entity.update(cx, |this: &mut ZedisMonitor, _| this.set_own_clients(own));
            let opened: Result<MonitorFeeds> = cx
                .background_spawn(async move { Ok(open_monitor_feeds(&at).await?) })
                .await;

            let MonitorFeeds { feeds, failures } = match opened {
                Ok(opened) => opened,
                Err(e) => {
                    let kind = e.connection_kind();
                    let _ = entity.update(cx, |this: &mut ZedisMonitor, cx| {
                        this.monitoring = false;
                        if !this.note_feature_error(&e, cx) {
                            this.notify_monitor_failed(kind, cx);
                        }
                        cx.notify();
                    });
                    return;
                }
            };

            let mut fail_kind: Option<ConnectionErrorKind> = None;
            let mut fail_error: Option<Error> = None;
            for (node, e) in failures {
                error!(error = %e, node = %node, "failed to start MONITOR");
                fail_kind.get_or_insert(e.connection_kind());
                fail_error.get_or_insert(Error::Connection { source: e });
            }

            // One background reader per feed, each sending parsed entries
            // into the shared channel.
            let mut bg_tasks = Vec::new();
            for mut feed in feeds {
                let tx = tx.clone();
                let bg = cx.background_spawn(async move {
                    let node_label: SharedString = feed.node().to_string().into();
                    while let Some(line) = feed.next_line().await {
                        if let Some(entry) = parse_monitor_line(&line, node_label.clone())
                            && tx.send(entry).await.is_err()
                        {
                            break;
                        }
                    }
                });
                bg_tasks.push(bg);
            }
            // Drop the original sender so rx completes when all bg senders drop
            drop(tx);

            // Surface any node that couldn't start; stop entirely if none did.
            if let Some(kind) = fail_kind {
                let any_started = !bg_tasks.is_empty();
                let _ = entity.update(cx, |this: &mut ZedisMonitor, cx| {
                    // MONITOR renamed away or ACL-denied: the feature matrix
                    // takes it from here (one notice, then the placeholder).
                    let explained = fail_error
                        .as_ref()
                        .is_some_and(|error| this.note_feature_error(error, cx));
                    if !explained {
                        this.notify_monitor_failed(kind, cx);
                    }
                    if !any_started {
                        this.monitoring = false;
                    }
                    cx.notify();
                });
                if !any_started {
                    return;
                }
            }

            // Read entries from channel in batches to avoid per-message UI refreshes.
            // After the first recv().await wakes us, drain all pending entries
            // via try_recv (up to BATCH_LIMIT) before issuing a single cx.notify().
            const BATCH_LIMIT: usize = 200;
            while let Ok(first) = rx.recv().await {
                let mut batch = Vec::with_capacity(BATCH_LIMIT);
                batch.push(first);
                while batch.len() < BATCH_LIMIT {
                    match rx.try_recv() {
                        Ok(entry) => batch.push(entry),
                        Err(_) => break,
                    }
                }

                let result = entity.update(cx, |this: &mut ZedisMonitor, cx| {
                    // Paused: drain the channel but drop the batch, so the
                    // background streams never back up an unbounded queue.
                    if this.paused {
                        return false;
                    }
                    // The rate guard counts every line the server sent —
                    // ours cost it the same — so it is counted before the
                    // filter; the table, the sample and the export see only
                    // what is left.
                    let n = batch.len();
                    if !this.show_own {
                        batch.retain(|entry| !this.is_own(entry));
                    } else {
                        for entry in &mut batch {
                            entry.is_own = this.is_own(entry);
                        }
                    }
                    let mut sample_reached_cap = false;
                    if let Some(sampling) = this.sampling.as_mut() {
                        let separator = this.server_state.read(cx).key_separator().to_string();
                        let max_cmds = match sampling.cap {
                            SampleCap::Commands(max) => Some(max),
                            SampleCap::Seconds(_) => None,
                        };
                        let mut kept = 0usize;
                        for entry in &batch {
                            if let Some(max) = max_cmds
                                && sampling.tally.total() >= max
                            {
                                sample_reached_cap = true;
                                break;
                            }
                            sampling
                                .tally
                                .add(&entry.client, &entry.command, entry.key.as_deref(), &separator);
                            kept += 1;
                            if let Some(max) = max_cmds
                                && sampling.tally.total() >= max
                            {
                                sample_reached_cap = true;
                                break;
                            }
                        }
                        if sample_reached_cap {
                            batch.truncate(kept);
                        }
                    }
                    // Through the keyword the table already holds (the input
                    // sets it on every change), rather than setting it again
                    // per batch, which re-filtered the whole buffer each time.
                    table_state.update(cx, |state, _| {
                        state
                            .delegate_mut()
                            .push_front_batch(batch.into_iter().map(|entry| entry.cells()));
                    });
                    this.row_count = table_state.read(cx).delegate().visible_len();
                    let auto_stop = this.record_rate(n);
                    if auto_stop && !sample_reached_cap {
                        this.auto_stopped = true;
                        this.notify_auto_stopped(cx);
                    }
                    cx.notify();
                    auto_stop || sample_reached_cap
                });
                match result {
                    // Rate guard tripped — fall through to the shared
                    // cleanup below, which drops every MONITOR connection.
                    Ok(true) => break,
                    Ok(false) => {}
                    Err(_) => break,
                }
            }

            // All streams ended, rate guard tripped, or entity dropped
            let _ = entity.update(cx, |this: &mut ZedisMonitor, cx| {
                this.monitoring = false;
                this.paused = false;
                this.end_sampling();
                cx.notify();
            });

            // Dropping bg_tasks cancels any remaining background monitor streams
            drop(bg_tasks);
        });
        self.monitor_tasks.push(task);
    }

    /// Stop any live `MONITOR` attachment when leaving the panel so Redis
    /// stops formatting commands while hidden, while preserving captured
    /// rows, filters, and finished sample summaries.
    pub(crate) fn pause_on_leave(&mut self, cx: &mut Context<Self>) {
        if self.monitoring {
            self.handle_stop(cx);
        }
    }

    pub(super) fn handle_stop(&mut self, cx: &mut Context<Self>) {
        self.monitor_tasks.clear();
        self.monitoring = false;
        self.paused = false;
        self.end_sampling();
        cx.notify();
    }

    /// Keep the MONITOR connections attached but drop inbound batches.
    /// Note the server still pays the MONITOR cost while paused — the
    /// toggle only freezes the table; Stop is the one that relieves the
    /// server.
    pub(super) fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        if !self.monitoring {
            return;
        }
        self.paused = !self.paused;
        if self.paused {
            self.rate_ticks.clear();
        }
        cx.notify();
    }

    /// Hands a start failure to the server's feature matrix; `true` when it
    /// was a NOPERM / unknown-command reply the matrix now explains (so no
    /// raw toast is needed).
    fn note_feature_error(&self, error: &Error, cx: &mut Context<Self>) -> bool {
        self.server_state
            .update(cx, |state, cx| state.note_command_error(error, cx))
    }

    /// Toast that MONITOR couldn't start on one or more nodes, naming the
    /// reason so a silently-dead monitor doesn't just look like an idle,
    /// empty stream.
    fn notify_monitor_failed(&self, kind: ConnectionErrorKind, cx: &mut Context<Self>) {
        let reason = i18n_status_bar(cx, kind.reason_key());
        let msg: SharedString = format!("{}: {}", i18n_monitor(cx, "monitor_failed"), reason).into();
        cx.global::<ZedisGlobalStore>().clone().update(cx, |_, cx| {
            cx.emit(GlobalEvent::Notification(NotificationAction::new_error(msg)));
        });
    }

    /// Toast that the rate guard cut the stream, naming the threshold so
    /// the sudden stop doesn't read as a crash.
    fn notify_auto_stopped(&self, cx: &mut Context<Self>) {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let msg: SharedString = t!(
            "monitor.auto_stop_notice",
            rate = format!("{AUTO_STOP_EVENTS_PER_SEC:.0}"),
            locale = locale
        )
        .to_string()
        .into();
        cx.global::<ZedisGlobalStore>().clone().update(cx, |_, cx| {
            cx.emit(GlobalEvent::Notification(NotificationAction::new_warning(msg)));
        });
    }
}
