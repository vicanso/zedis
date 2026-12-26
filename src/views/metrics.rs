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

mod alerts_dialog;
mod command_stats;
mod overview;
mod raw_info;

use crate::connection::{ServerCommand, get_server};
use crate::helpers::saves_files;
use crate::helpers::{build_csv, format_unix_millis_with, pacing};
use crate::states::{
    GlobalEvent, MetricsTab, RedisMetrics, Route, ServerEvent, ServerView, ZedisGlobalStore, ZedisServerState,
    content_area_width, get_metrics_cache, i18n_common, i18n_metrics, i18n_server_info, i18n_server_load,
    load_persisted_metrics,
};
use crate::views::{ServerReport, export_to_file, open_server_report_dialog};
use alerts_dialog::open_server_alerts_dialog;
use command_stats::ZedisServerLoad;
#[cfg(test)]
use gpui::FocusHandle;
use gpui::{App, Entity, Pixels, ScrollHandle, SharedString, Subscription, Task, Window, div, prelude::*, px};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::base::plot::label::{TEXT_SIZE, measure_text_width};
use gpui_kit::component::h_flex;
use gpui_kit::component::{
    Icon, Selectable, Sizable, StyledExt,
    button::{Button, ButtonGroup, ButtonVariants},
    label::Label,
    scroll::{Scrollbar, ScrollbarMode},
    v_flex,
};
#[cfg(test)]
use overview::{memory_axis, net_rate_label};
use raw_info::ZedisServerInfo;
use rust_i18n::t;
use std::sync::Arc;
use zedis_ui::{ZedisSkeletonLoading, panel_header, panel_subbar};

pub(crate) const METRICS_ALERTS_BTN_ID: &str = "metrics-alerts-btn";
const METRICS_TAB_OVERVIEW_ID: &str = "metrics-tab-overview";
const METRICS_TAB_COMMAND_STATS_ID: &str = "metrics-tab-command-stats";
const METRICS_TAB_RAW_INFO_ID: &str = "metrics-tab-raw-info";
const METRICS_TABS: [MetricsTab; 3] = [MetricsTab::Overview, MetricsTab::CommandStats, MetricsTab::RawInfo];

const TIME_FORMAT: &str = "%H:%M:%S";
const BYTES_TO_MB: f64 = 1_000_000.;

/// Chart-ready series, computed once per heartbeat in
/// [`convert_metrics_to_chart_data`] and rendered by borrowing: each
/// `render_*_chart` just bumps these `Arc`s instead of re-flattening and
/// re-collecting a fresh `Vec` every frame. `dates` is the shared x-axis —
/// one allocation reused by all eight charts.
#[derive(Debug, Clone)]
struct MetricsChartData {
    dates: Arc<Vec<SharedString>>,
    max_cpu_percent: f64,
    min_cpu_percent: f64,
    cpu_sys: Arc<Vec<f64>>,
    cpu_user: Arc<Vec<f64>>,
    max_memory: f64,
    min_memory: f64,
    memory: Arc<Vec<f64>>,
    min_latency_ms: f64,
    max_latency_ms: f64,
    latency: Arc<Vec<f64>>,
    max_connected_clients: f64,
    min_connected_clients: f64,
    connected_clients: Arc<Vec<f64>>,
    max_total_commands_processed: f64,
    min_total_commands_processed: f64,
    total_commands_processed: Arc<Vec<f64>>,
    max_net_kbps: f64,
    min_net_kbps: f64,
    input_kbps: Arc<Vec<f64>>,
    output_kbps: Arc<Vec<f64>>,
    max_blocked_clients: f64,
    blocked_clients: Arc<Vec<f64>>,
    max_fragmentation: f64,
    min_fragmentation: f64,
    fragmentation: Arc<Vec<f64>>,
    max_key_hit_rate: f64,
    min_key_hit_rate: f64,
    key_hit_rate: Arc<Vec<f64>>,
    max_evicted_keys: f64,
    min_evicted_keys: f64,
    evicted_keys: Arc<Vec<f64>>,
}

/// Chart time window: `Live` renders the in-memory 2s-resolution cache
/// (session-only, the pre-existing behavior); the other ranges load the
/// persisted 1/min samples from redb, so they survive restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MetricsRange {
    Live,
    LastHour,
    LastDay,
    LastWeek,
}

impl MetricsRange {
    const ALL: [MetricsRange; 4] = [
        MetricsRange::Live,
        MetricsRange::LastHour,
        MetricsRange::LastDay,
        MetricsRange::LastWeek,
    ];
    fn button_id(self) -> &'static str {
        match self {
            MetricsRange::Live => "metrics-range-live",
            MetricsRange::LastHour => "metrics-range-1h",
            MetricsRange::LastDay => "metrics-range-24h",
            MetricsRange::LastWeek => "metrics-range-7d",
        }
    }
    fn label_key(self) -> &'static str {
        match self {
            MetricsRange::Live => "range_live",
            MetricsRange::LastHour => "range_1h",
            MetricsRange::LastDay => "range_24h",
            MetricsRange::LastWeek => "range_7d",
        }
    }
    fn duration_ms(self) -> i64 {
        match self {
            MetricsRange::Live => 0,
            MetricsRange::LastHour => 60 * 60 * 1000,
            MetricsRange::LastDay => 24 * 60 * 60 * 1000,
            MetricsRange::LastWeek => 7 * 24 * 60 * 60 * 1000,
        }
    }
    /// X-axis label format: seconds only make sense for the live window,
    /// and a week of labels needs the date to stay readable.
    fn time_format(self) -> &'static str {
        match self {
            MetricsRange::Live => TIME_FORMAT,
            MetricsRange::LastHour | MetricsRange::LastDay => "%H:%M",
            MetricsRange::LastWeek => "%m-%d %H:%M",
        }
    }
    /// Decimation budget: enough bars to show the trend without turning
    /// the band chart into a smear.
    fn max_points(self) -> usize {
        match self {
            MetricsRange::Live => 0,
            MetricsRange::LastHour => 120,
            MetricsRange::LastDay => 144,
            MetricsRange::LastWeek => 168,
        }
    }
}

pub struct ZedisMetrics {
    server_state: Entity<ZedisServerState>,
    server_id: String,
    active_tab: MetricsTab,
    command_stats: Option<Entity<ZedisServerLoad>>,
    raw_info: Option<Entity<ZedisServerInfo>>,
    range: MetricsRange,
    latest_metrics: Option<RedisMetrics>,
    metrics_chart_data: MetricsChartData,
    /// Label every how-many-th sample on a chart's x axis. Worked out in
    /// `render`, where the width of a chart is known ([`tick_margin_for`]).
    tick_margin: usize,
    overview_scroll: ScrollHandle,
    heartbeat_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

fn format_timestamp_ms_as(ts_ms: i64, fmt: &str) -> SharedString {
    format_unix_millis_with(ts_ms, fmt)
        .map(SharedString::from)
        .unwrap_or_else(|| "--".into())
}

pub(crate) fn format_timestamp_ms(ts_ms: i64) -> SharedString {
    format_timestamp_ms_as(ts_ms, TIME_FORMAT)
}

/// The floor a chart's maximum is given so an all-zero series still has an
/// axis; at or under it the series is drawn on 0–1 (see `chart_params`).
/// The width a chart on the metrics page has to draw its x axis in: the
/// content area split into `columns`, less the page's and the card's
/// paddings and the y axis' labels.
fn chart_plot_width(content_width: f32, columns: u16) -> f32 {
    const PAGE_PADDING: f32 = 16.;
    const GRID_GAP: f32 = 8.;
    const CARD_PADDING_AND_Y_AXIS: f32 = 88.;
    let columns = f32::from(columns.max(1));
    let card = (content_width - PAGE_PADDING - GRID_GAP * (columns - 1.)) / columns;
    (card - CARD_PADDING_AND_Y_AXIS).max(0.)
}

/// Label every how-many-th of `samples` so that labels `label_width` wide
/// (measured: the axis draws them at a fixed size, whatever the UI font
/// size) fit in `chart_width` with a gap between them.
///
/// A label and a half apart, not one: the chart right-aligns the label of
/// its last point to the edge, and centres the one before it, so when the
/// newest sample is one that carries a label — one beat in every
/// `tick_margin` — that pair needs half a label more room than any other,
/// and ran together as "22:12:0422:16:51" (#200).
fn tick_margin_for(samples: usize, label_width: f32, chart_width: f32) -> usize {
    const LABEL_GAP: f32 = 12.;
    let spacing = label_width * 1.5 + LABEL_GAP;
    let fits = (chart_width / spacing).floor().max(1.);
    ((samples as f32 / fits).ceil() as usize).max(1)
}

fn convert_metrics_to_chart_data(history_metrics: Vec<RedisMetrics>, time_format: &str) -> MetricsChartData {
    let mut prev_metrics = RedisMetrics::default();
    let n = history_metrics.len();

    let mut dates = Vec::with_capacity(n);

    let mut cpu_sys = Vec::with_capacity(n);
    let mut cpu_user = Vec::with_capacity(n);
    // `<f64>::MIN`, not `f64::MIN`: bare `f64::MIN` resolves to the
    // deprecated `std::f64` module constant, which the nightly toolchain the
    // browser build uses warns about (stable does not). The angle brackets
    // name the primitive, so the associated constant wins — don't simplify.
    let mut max_cpu_percent = <f64>::MIN;
    let mut min_cpu_percent = <f64>::MAX;

    let mut memory = Vec::with_capacity(n);
    let mut max_memory = <f64>::MIN;
    let mut min_memory = <f64>::MAX;

    let mut latency = Vec::with_capacity(n);
    let mut min_latency_ms = <f64>::MAX;
    let mut max_latency_ms = <f64>::MIN;

    let mut connected_clients = Vec::with_capacity(n);
    let mut max_connected_clients = <f64>::MIN;
    let mut min_connected_clients = <f64>::MAX;

    let mut total_commands_processed = Vec::with_capacity(n);
    let mut max_total_commands_processed = <f64>::MIN;
    let mut min_total_commands_processed = <f64>::MAX;

    let mut input_kbps = Vec::with_capacity(n);
    let mut output_kbps = Vec::with_capacity(n);
    let mut max_net_kbps = <f64>::MIN;
    let mut min_net_kbps = <f64>::MAX;

    let mut blocked_clients = Vec::with_capacity(n);
    let mut max_blocked_clients = <f64>::MIN;

    let mut fragmentation = Vec::with_capacity(n);
    let mut max_fragmentation = <f64>::MIN;
    let mut min_fragmentation = <f64>::MAX;

    let mut key_hit_rate = Vec::with_capacity(n);
    let mut max_key_hit_rate = <f64>::MIN;
    let mut min_key_hit_rate = <f64>::MAX;

    let mut evicted_keys = Vec::with_capacity(n);
    let mut max_evicted_keys = <f64>::MIN;
    let mut min_evicted_keys = <f64>::MAX;

    for metrics in history_metrics.iter() {
        let duration_ms = if prev_metrics.timestamp_ms != 0 {
            metrics.timestamp_ms - prev_metrics.timestamp_ms
        } else {
            0
        };
        if duration_ms <= 0 {
            prev_metrics = *metrics;
            continue;
        }

        dates.push(format_timestamp_ms_as(metrics.timestamp_ms, time_format));
        let delta_time = (duration_ms as f64) / 1000.;

        // Counters (CPU time, commands, hits, evictions) reset when the
        // server restarts. Persisted history spans restarts, so deltas are
        // clamped at zero instead of wrapping into absurd spikes.
        let used_cpu_sys_percent = ((metrics.used_cpu_sys - prev_metrics.used_cpu_sys) / delta_time * 100.).max(0.);
        let used_cpu_user_percent = ((metrics.used_cpu_user - prev_metrics.used_cpu_user) / delta_time * 100.).max(0.);
        max_cpu_percent = max_cpu_percent.max(used_cpu_sys_percent.max(used_cpu_user_percent));
        min_cpu_percent = min_cpu_percent.min(used_cpu_sys_percent.min(used_cpu_user_percent));
        cpu_sys.push(used_cpu_sys_percent);
        cpu_user.push(used_cpu_user_percent);

        let used_memory = metrics.used_memory as f64 / BYTES_TO_MB;
        max_memory = max_memory.max(used_memory);
        min_memory = min_memory.min(used_memory);
        memory.push(used_memory);

        let latency_ms = metrics.latency_ms as f64;
        max_latency_ms = max_latency_ms.max(latency_ms);
        min_latency_ms = min_latency_ms.min(latency_ms);
        latency.push(latency_ms);

        let clients = metrics.connected_clients as f64;
        max_connected_clients = max_connected_clients.max(clients);
        min_connected_clients = min_connected_clients.min(clients);
        connected_clients.push(clients);

        // Per second: samples come every 2s in front and every 30s in a
        // background tab, and a count per sample drew each switch between
        // the two as a spike (or a drop) fifteen times its size.
        let processed = metrics
            .total_commands_processed
            .saturating_sub(prev_metrics.total_commands_processed) as f64
            / delta_time;
        max_total_commands_processed = max_total_commands_processed.max(processed);
        min_total_commands_processed = min_total_commands_processed.min(processed);
        total_commands_processed.push(processed);

        // One axis for both directions, so in and out compare by eye. A
        // rate below zero is a server saying it keeps none (`net_rate_label`)
        // and is drawn as the flat line it is, not as a dip under the axis.
        let input = metrics.instantaneous_input_kbps.max(0.);
        let output = metrics.instantaneous_output_kbps.max(0.);
        max_net_kbps = max_net_kbps.max(input.max(output));
        min_net_kbps = min_net_kbps.min(input.min(output));
        input_kbps.push(input);
        output_kbps.push(output);

        let blocked = metrics.blocked_clients as f64;
        max_blocked_clients = max_blocked_clients.max(blocked);
        blocked_clients.push(blocked);

        let ratio = metrics.mem_fragmentation_ratio;
        max_fragmentation = max_fragmentation.max(ratio);
        min_fragmentation = min_fragmentation.min(ratio);
        fragmentation.push(ratio);

        let keyspace_hits = metrics.keyspace_hits.saturating_sub(prev_metrics.keyspace_hits);
        let keyspace_misses = metrics.keyspace_misses.saturating_sub(prev_metrics.keyspace_misses);
        let keyspace_total = keyspace_hits + keyspace_misses;
        let rate = if keyspace_total > 0 {
            keyspace_hits as f64 / keyspace_total as f64 * 100.
        } else {
            100.
        };
        max_key_hit_rate = max_key_hit_rate.max(rate);
        min_key_hit_rate = min_key_hit_rate.min(rate);
        key_hit_rate.push(rate);

        let evicted = metrics.evicted_keys.saturating_sub(prev_metrics.evicted_keys) as f64;
        max_evicted_keys = max_evicted_keys.max(evicted);
        min_evicted_keys = min_evicted_keys.min(evicted);
        evicted_keys.push(evicted);

        prev_metrics = *metrics;
    }

    MetricsChartData {
        dates: Arc::new(dates),
        cpu_sys: Arc::new(cpu_sys),
        cpu_user: Arc::new(cpu_user),
        max_cpu_percent,
        min_cpu_percent,
        memory: Arc::new(memory),
        max_memory,
        min_memory,
        latency: Arc::new(latency),
        min_latency_ms,
        max_latency_ms,
        connected_clients: Arc::new(connected_clients),
        max_connected_clients,
        min_connected_clients,
        total_commands_processed: Arc::new(total_commands_processed),
        max_total_commands_processed,
        min_total_commands_processed,
        input_kbps: Arc::new(input_kbps),
        output_kbps: Arc::new(output_kbps),
        max_net_kbps,
        min_net_kbps,
        blocked_clients: Arc::new(blocked_clients),
        max_blocked_clients,
        fragmentation: Arc::new(fragmentation),
        max_fragmentation,
        min_fragmentation,
        key_hit_rate: Arc::new(key_hit_rate),
        min_key_hit_rate,
        max_key_hit_rate,
        evicted_keys: Arc::new(evicted_keys),
        max_evicted_keys,
        min_evicted_keys,
    }
}

impl ZedisMetrics {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let server_id = server_state.read(cx).server_id().to_string();
        let metrics_history = get_metrics_cache().list_metrics(&server_id);
        let latest_metrics = metrics_history.last().copied();
        let metrics_chart_data = convert_metrics_to_chart_data(metrics_history, TIME_FORMAT);
        let global_state = cx.global::<ZedisGlobalStore>().state();
        let initial_tab = global_state
            .update(cx, |state, _| state.take_pending_metrics_tab())
            .unwrap_or_default();
        let command_stats = (initial_tab == MetricsTab::CommandStats)
            .then(|| cx.new(|cx| ZedisServerLoad::new(server_state.clone(), window, cx)));
        let raw_info = (initial_tab == MetricsTab::RawInfo)
            .then(|| cx.new(|cx| ZedisServerInfo::new(server_state.clone(), window, cx)));
        let mut subscriptions = vec![cx.subscribe(&global_state, |_this, _global, event, cx| {
            if let GlobalEvent::RouteChanged(Route::Server {
                view: ServerView::Metrics,
                ..
            }) = event
            {
                cx.notify();
            }
        })];
        subscriptions.push(cx.subscribe(&server_state, |this, _state, event, cx| {
            if matches!(
                event,
                ServerEvent::ServerRedisInfoUpdated | ServerEvent::ServerSelected(_)
            ) {
                this.tick(cx);
            }
        }));

        let mut this = Self {
            server_state,
            server_id,
            active_tab: initial_tab,
            command_stats,
            raw_info,
            range: MetricsRange::Live,
            latest_metrics,
            metrics_chart_data,
            tick_margin: 1,
            overview_scroll: ScrollHandle::new(),
            heartbeat_task: None,
            _subscriptions: subscriptions,
        };
        this.start_heartbeat(cx);
        this
    }

    /// Switch between Overview, Command Stats, and Raw INFO, dropping inactive
    /// child panels so `INFO commandstats` polling stops when leaving that tab.
    fn set_tab(&mut self, tab: MetricsTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_tab == tab {
            return;
        }
        self.active_tab = tab;
        if tab == MetricsTab::CommandStats {
            let state = self.server_state.clone();
            self.command_stats
                .get_or_insert_with(|| cx.new(|cx| ZedisServerLoad::new(state, window, cx)));
        } else {
            self.command_stats = None;
        }
        if tab == MetricsTab::RawInfo {
            let state = self.server_state.clone();
            self.raw_info
                .get_or_insert_with(|| cx.new(|cx| ZedisServerInfo::new(state, window, cx)));
        } else {
            self.raw_info = None;
        }
        cx.notify();
    }

    /// Focus the active Metrics sub-tab's search/filter input (`⌘F`).
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_tab {
            MetricsTab::Overview => {}
            MetricsTab::CommandStats => {
                if let Some(panel) = &self.command_stats {
                    panel.update(cx, |panel, cx| panel.focus_search(window, cx));
                }
            }
            MetricsTab::RawInfo => {
                if let Some(panel) = &self.raw_info {
                    panel.update(cx, |panel, cx| panel.focus_search(window, cx));
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn active_search_focus(&self, cx: &App) -> Option<FocusHandle> {
        match self.active_tab {
            MetricsTab::Overview => None,
            MetricsTab::CommandStats => self
                .command_stats
                .as_ref()
                .map(|panel| panel.read(cx).search_focus_handle(cx)),
            MetricsTab::RawInfo => self
                .raw_info
                .as_ref()
                .map(|panel| panel.read(cx).search_focus_handle(cx)),
        }
    }

    /// Switch the chart window. `Live` re-renders from the in-memory cache
    /// immediately; history ranges load the persisted samples off the UI
    /// thread (redb read + JSON decode) and apply on completion, dropping
    /// the result if the user has already switched again.
    fn set_range(&mut self, range: MetricsRange, cx: &mut Context<Self>) {
        if self.range == range {
            return;
        }
        self.range = range;
        if range == MetricsRange::Live {
            let history = get_metrics_cache().list_metrics(&self.server_id);
            self.metrics_chart_data = convert_metrics_to_chart_data(history, TIME_FORMAT);
            cx.notify();
            return;
        }
        let server_id = self.server_id.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let history = cx
                .background_spawn(async move {
                    load_persisted_metrics(&server_id, range.duration_ms(), range.max_points()).await
                })
                .await;
            let _ = this.update(cx, |state, cx| {
                if state.range != range {
                    return;
                }
                state.metrics_chart_data = convert_metrics_to_chart_data(history, range.time_format());
                cx.notify();
            });
        })
        .detach();
    }
    /// Start the heartbeat task
    fn start_heartbeat(&mut self, cx: &mut Context<Self>) {
        self.heartbeat_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(pacing::HEARTBEAT_INTERVAL).await;
                let _ = this.update(cx, |state, cx| state.tick(cx));
            }
        }));
    }

    /// One heartbeat: pull the latest samples for the tab's connection.
    /// The connection is read each time rather than once at construction —
    /// a restored tab connects after its route (and this view) is up, so a
    /// view built against an empty id would otherwise load forever.
    fn tick(&mut self, cx: &mut Context<Self>) {
        let server_id = self.server_state.read(cx).server_id().to_string();
        let server_changed = server_id != self.server_id;
        if server_changed {
            self.server_id = server_id;
            self.range = MetricsRange::Live;
            self.latest_metrics = None;
        }
        if self.server_id.is_empty() {
            if server_changed {
                cx.notify();
            }
            return;
        }
        let latest = get_metrics_cache().latest_metrics(&self.server_id);
        let sample_changed = latest.map(|m| m.timestamp_ms) != self.latest_metrics.map(|m| m.timestamp_ms);
        if !server_changed && !sample_changed {
            return;
        }
        self.latest_metrics = latest;
        // Stat cards stay live in every range; the charts only follow the
        // heartbeat in the Live window — a history window is a frozen
        // snapshot until re-selected.
        if self.range == MetricsRange::Live {
            let metrics_history = get_metrics_cache().list_metrics(&self.server_id);
            self.metrics_chart_data = convert_metrics_to_chart_data(metrics_history, TIME_FORMAT);
        }
        cx.notify();
    }
    /// Export the samples of the shown range — every persisted one, not the
    /// decimated set the charts draw — as CSV, one row per sample.
    fn export_csv(&mut self, cx: &mut Context<Self>) {
        let range = self.range;
        if range == MetricsRange::Live {
            let samples = get_metrics_cache().list_metrics(&self.server_id);
            self.finish_export(samples, cx);
            return;
        }
        let server_id = self.server_id.clone();
        cx.spawn(async move |this, cx| {
            let samples = cx
                .background_spawn(
                    async move { load_persisted_metrics(&server_id, range.duration_ms(), usize::MAX).await },
                )
                .await;
            let _ = this.update(cx, |this, cx| this.finish_export(samples, cx));
        })
        .detach();
    }

    fn finish_export(&mut self, samples: Vec<RedisMetrics>, cx: &mut Context<Self>) {
        if samples.is_empty() {
            let message = i18n_metrics(cx, "export_empty");
            self.server_state
                .update(cx, |state, cx| state.emit_info_notification(message, cx));
            return;
        }
        let server = get_server(&self.server_id)
            .map(|server| server.name)
            .unwrap_or_else(|_| self.server_id.clone());
        let server: String = server
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let suggested = format!(
            "metrics-{server}-{}.csv",
            self.range.label_key().trim_start_matches("range_")
        );
        let csv = metrics_csv(&samples);
        export_to_file(
            cx,
            self.server_state.clone(),
            csv.into_bytes(),
            &suggested,
            i18n_common(cx, "csv_exported"),
            i18n_common(cx, "csv_export_failed"),
        );
    }
}

impl Render for ZedisMetrics {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(pending) = cx.global::<ZedisGlobalStore>().read(cx).pending_metrics_tab() {
            let consumed = cx.update_global::<ZedisGlobalStore, _>(|store, cx| {
                store.update(cx, |state, _| state.take_pending_metrics_tab())
            });
            if let Some(tab) = consumed.or(Some(pending)) {
                self.set_tab(tab, window, cx);
            }
        }
        let window_width = window.viewport_size().width;
        let columns = if window_width > px(1200.) { 2 } else { 1 };
        // As many x labels as a chart is wide enough for: a fixed ten ran
        // into each other at the default size and overlapped when zoomed.
        let dates = self.metrics_chart_data.dates.clone();
        let widest = dates.iter().max_by_key(|date| date.len()).cloned().unwrap_or_default();
        let label_width = measure_text_width(&widest, px(TEXT_SIZE), window);
        let chart_width = chart_plot_width(content_area_width(window, cx).as_f32(), columns);
        self.tick_margin = tick_margin_for(dates.len(), label_width, chart_width);
        let active_tab = self.active_tab;
        let tab_label = |tab: MetricsTab, cx: &App| match tab {
            MetricsTab::Overview => i18n_metrics(cx, "tab_overview"),
            MetricsTab::CommandStats => i18n_server_load(cx, "title"),
            MetricsTab::RawInfo => i18n_server_info(cx, "title"),
        };
        let tab_id = |tab: MetricsTab| match tab {
            MetricsTab::Overview => METRICS_TAB_OVERVIEW_ID,
            MetricsTab::CommandStats => METRICS_TAB_COMMAND_STATS_ID,
            MetricsTab::RawInfo => METRICS_TAB_RAW_INFO_ID,
        };
        let tabs = ButtonGroup::new("metrics-tabs")
            .compact()
            .small()
            .outline()
            .children(METRICS_TABS.into_iter().map(|tab| {
                Button::new(tab_id(tab))
                    .label(tab_label(tab, cx))
                    .selected(active_tab == tab)
            }))
            .on_click(cx.listener(|this, clicks: &Vec<usize>, window, cx| {
                if let Some(&tab) = clicks.first().and_then(|ix| METRICS_TABS.get(*ix)) {
                    this.set_tab(tab, window, cx);
                }
            }));

        let has_chart_data = !self.metrics_chart_data.dates.is_empty();
        let memory_report = self
            .server_state
            .read(cx)
            .command_block(ServerCommand::MemoryDoctor)
            .is_none();
        let alerts_enabled = self.server_state.read(cx).alerts_enabled();
        let active_alert_count = self.server_state.read(cx).active_alerts().len();
        let alerts_label: SharedString = if active_alert_count > 0 {
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
            t!(
                "metrics.alerts_button_active",
                count = active_alert_count,
                locale = locale
            )
            .to_string()
            .into()
        } else if alerts_enabled {
            i18n_metrics(cx, "alerts_button_on")
        } else {
            i18n_metrics(cx, "alerts_button_off")
        };
        let header = panel_header()
            .justify_between()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child(Icon::new(IconName::Activity))
                    .child(Label::new(i18n_metrics(cx, "title")).font_semibold())
                    .child(tabs),
            )
            .when(active_tab == MetricsTab::Overview, |this| {
                this.child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .when(memory_report, |this| {
                            this.child(
                                Button::new("metrics-memory-report")
                                    .ghost()
                                    .small()
                                    .icon(IconName::MemoryStick)
                                    .tooltip(i18n_metrics(cx, "memory_report_tooltip"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        open_server_report_dialog(
                                            this.server_state.clone(),
                                            ServerReport::Memory,
                                            window,
                                            cx,
                                        )
                                    })),
                            )
                        })
                        .child({
                            let btn = Button::new(METRICS_ALERTS_BTN_ID)
                                .small()
                                .icon(IconName::Bell)
                                .label(alerts_label)
                                .tooltip(i18n_metrics(cx, "alerts_button_tooltip"));
                            let btn = if active_alert_count > 0 {
                                btn.danger()
                            } else if alerts_enabled {
                                btn.outline()
                            } else {
                                btn.ghost()
                            };
                            btn.on_click(cx.listener(|this, _, window, cx| {
                                open_server_alerts_dialog(this.server_state.clone(), window, cx);
                            }))
                        })
                        .when(saves_files(), |this| {
                            this.child(
                                Button::new("metrics-export-csv")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Download)
                                    .tooltip(i18n_metrics(cx, "export_tooltip"))
                                    .on_click(cx.listener(|this, _, _window, cx| this.export_csv(cx))),
                            )
                        }),
                )
            });

        let subbar = (active_tab == MetricsTab::Overview).then(|| {
            panel_subbar().child(
                ButtonGroup::new("metrics-range")
                    .compact()
                    .small()
                    .outline()
                    .children(MetricsRange::ALL.into_iter().map(|range| {
                        Button::new(range.button_id())
                            .label(i18n_metrics(cx, range.label_key()))
                            .selected(self.range == range)
                    }))
                    .on_click(cx.listener(|this, clicks: &Vec<usize>, _window, cx| {
                        if let Some(&range) = clicks.first().and_then(|ix| MetricsRange::ALL.get(*ix)) {
                            this.set_range(range, cx);
                        }
                    })),
            )
        });

        let body: gpui::AnyElement = match active_tab {
            MetricsTab::Overview => {
                if self.latest_metrics.is_none() {
                    ZedisSkeletonLoading::new()
                        .text(i18n_common(cx, "loading"))
                        .into_any_element()
                } else {
                    v_flex()
                        .id("metrics-overview-viewport")
                        .test_support()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(
                            div()
                                .id("metrics-overview-scroll")
                                .test_support()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .overflow_y_scroll()
                                .track_scroll(&self.overview_scroll)
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .p_3()
                                        .pr_4()
                                        .grid()
                                        .gap_2()
                                        .grid_cols(columns)
                                        .items_start()
                                        .justify_start()
                                        .child(self.render_stat_cards(window, cx))
                                        .when(has_chart_data, |this| {
                                            this.child(self.render_cpu_usage_chart(cx))
                                                .child(self.render_memory_usage_chart(cx))
                                                .child(self.render_fragmentation_chart(cx))
                                                .child(self.render_latency_chart(cx))
                                                .child(self.render_connected_clients_chart(cx))
                                                .child(self.render_net_kbps_chart(cx))
                                                .child(self.render_total_commands_processed_chart(cx))
                                                .child(self.render_key_hit_rate_chart(cx))
                                                .child(self.render_evicted_keys_chart(cx))
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .id("metrics-overview-scrollbar")
                                .test_support()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .child(Scrollbar::vertical(&self.overview_scroll).mode(ScrollbarMode::Always)),
                        )
                        .into_any_element()
                }
            }
            MetricsTab::CommandStats => self
                .command_stats
                .get_or_insert_with(|| {
                    let state = self.server_state.clone();
                    cx.new(|cx| ZedisServerLoad::new(state, window, cx))
                })
                .clone()
                .into_any_element(),
            MetricsTab::RawInfo => self
                .raw_info
                .get_or_insert_with(|| {
                    let state = self.server_state.clone();
                    cx.new(|cx| ZedisServerInfo::new(state, window, cx))
                })
                .clone()
                .into_any_element(),
        };

        v_flex()
            .size_full()
            .child(header)
            .children(subbar)
            .child(v_flex().flex_1().min_h_0().w_full().child(body))
            .into_any_element()
    }
}

/// One row per sample, the raw INFO numbers plus a readable time.
fn metrics_csv(samples: &[RedisMetrics]) -> String {
    let rows: Vec<Vec<String>> = samples
        .iter()
        .map(|m| {
            vec![
                format_timestamp_ms_as(m.timestamp_ms, "%Y-%m-%d %H:%M:%S").to_string(),
                m.timestamp_ms.to_string(),
                m.latency_ms.to_string(),
                m.connected_clients.to_string(),
                m.blocked_clients.to_string(),
                m.rejected_connections.to_string(),
                m.used_memory.to_string(),
                m.used_memory_rss.to_string(),
                m.mem_fragmentation_ratio.to_string(),
                m.total_connections_received.to_string(),
                m.total_commands_processed.to_string(),
                m.instantaneous_ops_per_sec.to_string(),
                m.instantaneous_input_kbps.to_string(),
                m.instantaneous_output_kbps.to_string(),
                m.keyspace_hits.to_string(),
                m.keyspace_misses.to_string(),
                m.expired_keys.to_string(),
                m.evicted_keys.to_string(),
                m.used_cpu_sys.to_string(),
                m.used_cpu_user.to_string(),
            ]
        })
        .collect();
    build_csv(
        &[
            "time",
            "timestamp_ms",
            "latency_ms",
            "connected_clients",
            "blocked_clients",
            "rejected_connections",
            "used_memory",
            "used_memory_rss",
            "mem_fragmentation_ratio",
            "total_connections_received",
            "total_commands_processed",
            "instantaneous_ops_per_sec",
            "instantaneous_input_kbps",
            "instantaneous_output_kbps",
            "keyspace_hits",
            "keyspace_misses",
            "expired_keys",
            "evicted_keys",
            "used_cpu_sys",
            "used_cpu_user",
        ],
        &rows,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(target_family = "wasm"))]
    use crate::helpers::set_configured_proxy;
    use crate::states::get_active_alerts_snapshot;
    use crate::test_support::init_ui;
    #[cfg(not(target_family = "wasm"))]
    use crate::test_support::{hold_the_alert_snapshot, hold_the_proxy};
    use alerts_dialog::{
        ALERTS_MASTER_CHECKBOX_ID, ALERTS_RESET_BTN_ID, ALERTS_WEBHOOK_ERROR_ID, ALERTS_WEBHOOK_INPUT_ID,
        ZedisServerAlertsDialog,
    };
    use gpui::{AppContext, TestAppContext, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;
    use zedis_core::alerts::{AlertComparator, AlertMetric, AlertRule, AlertSample};
    use zedis_db::get_alert_rules_manager;

    #[test]
    fn a_rate_the_server_does_not_measure_is_not_shown_as_minus_one() {
        assert_eq!(net_rate_label(1.25, 30.), "1.2 / 30.0 KB/s");
        assert_eq!(net_rate_label(0., 0.), "0.0 / 0.0 KB/s");
        // Dragonfly's `instantaneous_*_kbps:-1`.
        assert_eq!(net_rate_label(-1., -1.), "--");
    }

    /// The x labels are as many as the chart has room for — a fixed ten ran
    /// into each other — and the two at the right edge never touch, the
    /// last one being right-aligned (#200).
    #[test]
    fn x_labels_are_thinned_to_what_the_chart_is_wide_enough_for() {
        // Two columns in a 1280px window with the sidebar open.
        let width = chart_plot_width(1100., 2);
        assert!((440.0..460.0).contains(&width), "{width}");
        // "22:13:20" at the axis' 10px, about 48px: five labels fit, so 60
        // samples are labelled every twelfth.
        assert_eq!(tick_margin_for(60, 48., width), 12);
        // Wider labels: fewer of them. One column: more.
        assert!(tick_margin_for(60, 60., width) > 12);
        assert!(tick_margin_for(60, 48., chart_plot_width(1100., 1)) < 12);
        // Whatever the room, two labelled samples are far enough apart for
        // a centred label beside a right-aligned one.
        for (samples, label, width) in [(60, 48., width), (1800, 48., 900.), (61, 70., 300.)] {
            let margin = tick_margin_for(samples, label, width);
            let spacing = margin as f32 * width / samples as f32;
            assert!(
                spacing >= label * 1.5,
                "{samples} samples, {label}px labels in {width}px"
            );
        }
        // Never zero — the chart would label nothing — however few samples
        // or little room there is.
        assert_eq!(tick_margin_for(3, 48., width), 1);
        assert_eq!(tick_margin_for(0, 0., 0.), 1);
        assert_eq!(tick_margin_for(60, 48., 0.), 60);
    }

    #[test]
    fn the_memory_axis_frames_the_samples_instead_of_starting_at_zero() {
        // Steady: a band around the value, the line in its middle.
        let (low, high) = memory_axis(508.0, 508.0);
        assert!(
            low > 490.0 && low < 508.0 && high > 508.0 && high < 526.0,
            "{low}..{high}"
        );
        // Moving: the range plus a quarter of it either side.
        assert_eq!(memory_axis(100.0, 500.0), (0.0, 600.0));
        assert_eq!(memory_axis(400.0, 500.0), (375.0, 525.0));
        // Small numbers never go below zero; no samples is still an axis.
        assert_eq!(memory_axis(0.5, 0.5).0, 0.0);
        assert_eq!(memory_axis(f64::MAX, f64::MIN), (0.0, 1.0));
    }

    #[test]
    fn the_csv_has_one_row_per_sample_with_the_raw_numbers() {
        let samples = vec![
            RedisMetrics {
                timestamp_ms: 1_700_000_000_000,
                used_memory: 1024,
                mem_fragmentation_ratio: 1.25,
                blocked_clients: 2,
                ..Default::default()
            },
            RedisMetrics {
                timestamp_ms: 1_700_000_060_000,
                used_memory: 2048,
                ..Default::default()
            },
        ];
        let csv = metrics_csv(&samples);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("time,timestamp_ms,latency_ms,connected_clients,blocked_clients"));
        assert!(lines[1].contains(",1700000000000,0,0,2,0,1024,0,1.25,"), "{}", lines[1]);
        assert!(lines[2].contains(",1700000060000,0,0,0,0,2048,0,0,"), "{}", lines[2]);
    }

    #[gpui::test]
    fn alerts_are_off_by_default_and_can_be_opted_in_from_the_dialog(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_id = "metrics-alert-test-srv";
        assert!(
            !get_alert_rules_manager().is_enabled(server_id, None),
            "alerts must be off by default"
        );
        let server_state = cx.new(|_| ZedisServerState::new_for_test(server_id));
        let mut dialog_entity = None;
        let handle = cx.open_window(size(px(800.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisServerAlertsDialog::new(server_state.clone(), window, cx));
            dialog_entity = Some(view.clone());
            Root::new(view, window, cx)
        });
        let dialog_entity = dialog_entity.expect("dialog view created");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(ALERTS_MASTER_CHECKBOX_ID).is_some());
            assert!(window.try_find(ALERTS_RESET_BTN_ID).is_some());
            let (enabled, rules) = dialog_entity.read(cx).collect_config(cx);
            assert!(!enabled, "dialog starts unchecked when server has not opted in");
            assert!(!rules.is_empty());

            window.click(ALERTS_MASTER_CHECKBOX_ID, cx);
        })
        .expect("window open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let (enabled, rules) = dialog_entity.read(cx).collect_config(cx);
            assert!(enabled, "clicking master checkbox opts in");
            get_alert_rules_manager()
                .save_config(server_id, enabled, rules)
                .expect("save alert config");
            assert!(get_alert_rules_manager().is_enabled(server_id, None));
        })
        .expect("window open");
    }

    #[gpui::test]
    fn switching_metrics_tabs_manages_child_panel_lifecycles(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::new_for_test("metrics-tab-test-srv"));
        let mut metrics_entity = None;
        let handle = cx.open_window(size(px(960.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisMetrics::new(server_state.clone(), window, cx));
            metrics_entity = Some(view.clone());
            Root::new(view, window, cx)
        });
        let metrics_entity = metrics_entity.expect("metrics view created");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(metrics_entity.read(cx).active_tab, MetricsTab::Overview);
            assert!(metrics_entity.read(cx).command_stats.is_none());
            assert!(metrics_entity.read(cx).raw_info.is_none());

            window.click(METRICS_TAB_COMMAND_STATS_ID, cx);
        })
        .expect("window open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(metrics_entity.read(cx).active_tab, MetricsTab::CommandStats);
            assert!(metrics_entity.read(cx).command_stats.is_some());
            assert!(metrics_entity.read(cx).raw_info.is_none());

            window.click(METRICS_TAB_RAW_INFO_ID, cx);
        })
        .expect("window open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(metrics_entity.read(cx).active_tab, MetricsTab::RawInfo);
            assert!(
                metrics_entity.read(cx).command_stats.is_none(),
                "leaving CommandStats drops its PanelPoll"
            );
            assert!(metrics_entity.read(cx).raw_info.is_some());

            window.click(METRICS_TAB_OVERVIEW_ID, cx);
        })
        .expect("window open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(metrics_entity.read(cx).active_tab, MetricsTab::Overview);
            assert!(metrics_entity.read(cx).command_stats.is_none());
            assert!(metrics_entity.read(cx).raw_info.is_none());
        })
        .expect("window open");
    }

    #[gpui::test]
    fn idle_ticks_skip_redundant_rebuilds_and_notify_only_on_new_samples(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_id = "metrics-idle-test";
        let cache = get_metrics_cache();
        cache.remove_server(server_id);
        cache.add_metrics(
            server_id,
            RedisMetrics {
                timestamp_ms: 1_700_000_000_000,
                used_memory: 1024,
                ..Default::default()
            },
        );

        let server_state = cx.new(|_| ZedisServerState::new_for_test(server_id));
        let mut metrics_view = None;
        let handle = cx.open_window(size(px(960.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisMetrics::new(server_state.clone(), window, cx));
            metrics_view = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("window open");
        let metrics = metrics_view.expect("metrics view created");

        let notify_count = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let counter = notify_count.clone();
        let _sub = cx.update(|cx| {
            cx.observe(&metrics, move |_, _| {
                counter.set(counter.get() + 1);
            })
        });

        metrics.update(cx, |m, cx| {
            m.tick(cx);
            m.tick(cx);
            m.tick(cx);
        });
        assert_eq!(
            notify_count.get(),
            0,
            "idle ticks with unchanged latest timestamp should not re-notify"
        );

        cache.add_metrics(
            server_id,
            RedisMetrics {
                timestamp_ms: 1_700_000_002_000,
                used_memory: 2048,
                ..Default::default()
            },
        );
        metrics.update(cx, |m, cx| m.tick(cx));
        assert_eq!(notify_count.get(), 1, "new sample timestamp should trigger one update");
        assert_eq!(
            metrics.read_with(cx, |m, _| m.latest_metrics.map(|s| s.used_memory)),
            Some(2048)
        );

        cache.remove_server(server_id);
    }

    #[gpui::test]
    fn overview_kpi_tiles_and_multi_series_legends_render_without_back_button(cx: &mut TestAppContext) {
        use crate::helpers::DEFAULT_UI_FONT_SIZE;
        use gpui::Role;
        use gpui_kit::component::Theme;

        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_id = "metrics-overview-kpi-test";
        let cache = get_metrics_cache();
        cache.remove_server(server_id);
        for (idx, ts) in [1_700_000_000_000_i64, 1_700_000_002_000_i64].into_iter().enumerate() {
            cache.add_metrics(
                server_id,
                RedisMetrics {
                    timestamp_ms: ts,
                    used_memory: 1024 * 1024 * (10 + idx as u64),
                    connected_clients: 4 + idx as u64,
                    latency_ms: 2 + idx as u64,
                    used_cpu_sys: 1.5 + idx as f64,
                    used_cpu_user: 2.5 + idx as f64,
                    mem_fragmentation_ratio: 1.05,
                    ..Default::default()
                },
            );
        }

        let server_state = cx.new(|_| ZedisServerState::new_for_test(server_id));
        let handle = cx.open_window(size(px(1100.), px(760.)), |window, cx| {
            let view = cx.new(|cx| ZedisMetrics::new(server_state.clone(), window, cx));
            Root::new(view, window, cx)
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("metrics-back").is_none());
            for key in [
                "memory",
                "clients",
                "ops",
                "latency",
                "hit-rate",
                "net",
                "fragmentation",
                "evicted",
            ] {
                assert!(
                    window.find(format!("metrics-stat-card-{key}")).visible(),
                    "missing compact KPI tile {key}"
                );
            }
            let sys_labels: Vec<String> = window
                .within("metrics-cpu-legend-0")
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|l| l.value().map(str::to_string))
                .collect();
            let user_labels: Vec<String> = window
                .within("metrics-cpu-legend-1")
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|l| l.value().map(str::to_string))
                .collect();
            assert_eq!(sys_labels, vec!["System"]);
            assert_eq!(user_labels, vec!["User"]);
        })
        .expect("metrics overview window open");

        cache.remove_server(server_id);
    }

    #[gpui::test]
    fn overview_scroll_container_exposes_overflow_and_scrollbar(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_id = "metrics-overview-scroll-test";
        let cache = get_metrics_cache();
        cache.remove_server(server_id);
        for (idx, ts) in [1_700_000_000_000_i64, 1_700_000_002_000_i64].into_iter().enumerate() {
            cache.add_metrics(
                server_id,
                RedisMetrics {
                    timestamp_ms: ts,
                    used_memory: 1024 * 1024 * (10 + idx as u64),
                    connected_clients: 4 + idx as u64,
                    latency_ms: 2 + idx as u64,
                    used_cpu_sys: 1.5 + idx as f64,
                    used_cpu_user: 2.5 + idx as f64,
                    mem_fragmentation_ratio: 1.05,
                    ..Default::default()
                },
            );
        }

        let server_state = cx.new(|_| ZedisServerState::new_for_test(server_id));
        let mut metrics_view = None;
        let handle = cx.open_window(size(px(960.), px(520.)), |window, cx| {
            let view = cx.new(|cx| ZedisMetrics::new(server_state.clone(), window, cx));
            metrics_view = Some(view.clone());
            Root::new(view, window, cx)
        });
        let metrics = metrics_view.expect("metrics view created");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let viewport_bounds = window.find("metrics-overview-viewport").bounds();
            let scroll_bounds = window.find("metrics-overview-scroll").bounds();
            assert!(
                scroll_bounds.size.height <= px(520.) && scroll_bounds.size.height <= viewport_bounds.size.height,
                "scroll viewport must stay constrained inside overview height: {scroll_bounds:?} vs {viewport_bounds:?}"
            );
            assert!(
                metrics.read(cx).overview_scroll.max_offset().y > px(0.),
                "overview charts must overflow vertically so the scrollbar can scroll"
            );
            assert!(window.find("metrics-overview-scrollbar").visible());
        })
        .expect("metrics scroll window open");

        cache.remove_server(server_id);
    }

    #[gpui::test]
    fn alerts_dialog_validates_and_persists_webhook_url(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_id = "metrics-alert-webhook-dialog-srv";
        let _ = get_alert_rules_manager().save_rules(server_id, false, vec![], None);

        let server_state = cx.new(|_| ZedisServerState::new_for_test(server_id));
        let mut metrics_view = None;
        let handle = cx.open_window(size(px(960.), px(760.)), |window, cx| {
            let view = cx.new(|cx| ZedisMetrics::new(server_state.clone(), window, cx));
            metrics_view = Some(view.clone());
            Root::new(view, window, cx)
        });
        let _metrics = metrics_view.expect("metrics view created");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            open_server_alerts_dialog(server_state.clone(), window, cx);
        })
        .expect("window open");
        cx.run_until_parked();

        // Enter a blocked cloud metadata URL and click Save -> stays open with inline error.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(ALERTS_WEBHOOK_INPUT_ID).is_some());
            assert!(window.try_find(ALERTS_WEBHOOK_ERROR_ID).is_none());
            window.click(ALERTS_WEBHOOK_INPUT_ID, cx);
            window.render_frame(cx);
            window.input("http://169.254.169.254/latest", cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("window open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find(ALERTS_WEBHOOK_ERROR_ID).is_some(),
                "invalid webhook URL shows inline error"
            );
            assert!(
                window.try_find(ALERTS_WEBHOOK_INPUT_ID).is_some(),
                "dialog remains open on validation failure"
            );
            assert_eq!(get_alert_rules_manager().webhook_url_for(server_id), None);

            // Select all and clear the invalid URL cleanly, then type valid URL.
            window.click(ALERTS_WEBHOOK_INPUT_ID, cx);
            window.press("secondary-a", cx);
            window.press("backspace", cx);
        })
        .expect("window open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find(ALERTS_WEBHOOK_INPUT_ID).value(), Some(""));
            window.input("https://hooks.example.com/alerts", cx);
            window.click(ALERTS_MASTER_CHECKBOX_ID, cx);
        })
        .expect("window open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find(ALERTS_WEBHOOK_ERROR_ID).is_none(),
                "editing webhook clears inline error"
            );
            window.click("zedis-dialog-ok", cx);
        })
        .expect("window open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find(ALERTS_WEBHOOK_INPUT_ID).is_none(),
                "valid webhook closes the dialog"
            );
            assert!(get_alert_rules_manager().is_enabled(server_id, None));
            assert_eq!(
                get_alert_rules_manager().webhook_url_for(server_id).as_deref(),
                Some("https://hooks.example.com/alerts")
            );
            // Re-open dialog and verify prefilled webhook URL.
            open_server_alerts_dialog(server_state.clone(), window, cx);
        })
        .expect("window open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find(ALERTS_WEBHOOK_INPUT_ID).value(),
                Some("https://hooks.example.com/alerts")
            );
        })
        .expect("window open");
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn evaluated_alerts_update_snapshot_and_dispatch_webhook(cx: &mut TestAppContext) {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let _proxy_guard = hold_the_proxy();
        let _alert_guard = hold_the_alert_snapshot();
        set_configured_proxy("none");
        init_ui(cx);
        get_active_alerts_snapshot().clear();

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind webhook listener");
        let addr = listener.local_addr().expect("listener addr");
        let server_thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept webhook");
            let mut raw = Vec::new();
            let mut buf = [0u8; 1024];
            let header_end = loop {
                let n = stream.read(&mut buf).expect("read webhook");
                assert!(n > 0, "unexpected EOF before HTTP headers");
                raw.extend_from_slice(&buf[..n]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let headers = String::from_utf8_lossy(&raw[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, val) = line.split_once(':')?;
                    name.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| val.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while raw.len() < header_end + content_length {
                let n = stream.read(&mut buf).expect("read webhook body");
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
            }
            let req = String::from_utf8_lossy(&raw).to_string();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .expect("write webhook ack");
            req
        });

        let server_id = "metrics-alert-dispatch-srv";
        let rule = AlertRule {
            metric: AlertMetric::MemoryPercent,
            enabled: true,
            comparator: AlertComparator::Above,
            threshold: 80.0,
            sustained_secs: 0,
            cooldown_secs: 60,
        };
        get_alert_rules_manager()
            .save_rules(server_id, true, vec![rule], Some(format!("http://{addr}/hook")))
            .expect("save alert rules");

        let server_state = cx.new(|_| ZedisServerState::new_for_test(server_id));
        server_state.update(cx, |state, cx| {
            state.evaluate_alert_sample_for_test(
                AlertSample {
                    timestamp_ms: 10_000,
                    used_memory: 900,
                    maxmemory: 1_000,
                    ..Default::default()
                },
                cx,
            );
            assert_eq!(state.active_alerts().len(), 1);
            assert_eq!(get_active_alerts_snapshot().count_for(server_id), 1);
        });
        cx.run_until_parked();

        let raw_req = server_thread.join().expect("webhook server thread");
        assert!(raw_req.starts_with("POST /hook HTTP/"), "{raw_req}");
        assert!(
            raw_req.to_ascii_lowercase().contains("content-type: application/json"),
            "{raw_req}"
        );
        let body = raw_req.split("\r\n\r\n").nth(1).unwrap_or("");
        let json: serde_json::Value = serde_json::from_str(body).expect("webhook json");
        assert_eq!(json["event"], "zedis.alert.triggered");
        assert_eq!(json["server_id"], server_id);
        assert_eq!(json["metric"], "memory_percent");
        assert_eq!(json["observed_value"], 90.0);

        // Recovery clears the shared active alert snapshot.
        server_state.update(cx, |state, cx| {
            state.evaluate_alert_sample_for_test(
                AlertSample {
                    timestamp_ms: 20_000,
                    used_memory: 400,
                    maxmemory: 1_000,
                    ..Default::default()
                },
                cx,
            );
            assert!(state.active_alerts().is_empty());
            assert_eq!(get_active_alerts_snapshot().count_for(server_id), 0);
        });

        // Re-breach after cooldown -> disabling alerts clears the snapshot.
        server_state.update(cx, |state, cx| {
            state.evaluate_alert_sample_for_test(
                AlertSample {
                    timestamp_ms: 90_000,
                    used_memory: 950,
                    maxmemory: 1_000,
                    ..Default::default()
                },
                cx,
            );
            assert_eq!(get_active_alerts_snapshot().count_for(server_id), 1);
            state.notify_alert_config_changed(false, cx);
            assert_eq!(get_active_alerts_snapshot().count_for(server_id), 0);
        });

        // Re-enable and trigger again -> disconnect clears the snapshot cleanly.
        server_state.update(cx, |state, cx| {
            state.evaluate_alert_sample_for_test(
                AlertSample {
                    timestamp_ms: 160_000,
                    used_memory: 950,
                    maxmemory: 1_000,
                    ..Default::default()
                },
                cx,
            );
            assert_eq!(get_active_alerts_snapshot().count_for(server_id), 1);
            state.disconnect(cx);
            assert_eq!(get_active_alerts_snapshot().count_for(server_id), 0);
        });

        set_configured_proxy("");
        get_active_alerts_snapshot().clear();
    }
}
