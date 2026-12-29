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
use gpui::{
    AnyElement, App, Entity, Pixels, ScrollHandle, SharedString, Subscription, Task, Window, div, prelude::*, px,
};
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

struct MetricsSeriesBuilder {
    dates: Vec<SharedString>,
    cpu_sys: Vec<f64>,
    cpu_user: Vec<f64>,
    max_cpu_percent: f64,
    min_cpu_percent: f64,
    memory: Vec<f64>,
    max_memory: f64,
    min_memory: f64,
    latency: Vec<f64>,
    min_latency_ms: f64,
    max_latency_ms: f64,
    connected_clients: Vec<f64>,
    max_connected_clients: f64,
    min_connected_clients: f64,
    total_commands_processed: Vec<f64>,
    max_total_commands_processed: f64,
    min_total_commands_processed: f64,
    input_kbps: Vec<f64>,
    output_kbps: Vec<f64>,
    max_net_kbps: f64,
    min_net_kbps: f64,
    blocked_clients: Vec<f64>,
    max_blocked_clients: f64,
    fragmentation: Vec<f64>,
    max_fragmentation: f64,
    min_fragmentation: f64,
    key_hit_rate: Vec<f64>,
    max_key_hit_rate: f64,
    min_key_hit_rate: f64,
    evicted_keys: Vec<f64>,
    max_evicted_keys: f64,
    min_evicted_keys: f64,
}

impl MetricsSeriesBuilder {
    fn with_capacity(n: usize) -> Self {
        // `<f64>::MIN`, not `f64::MIN`: bare `f64::MIN` resolves to the
        // deprecated `std::f64` module constant, which the nightly toolchain
        // the browser build uses warns about (stable does not).
        Self {
            dates: Vec::with_capacity(n),
            cpu_sys: Vec::with_capacity(n),
            cpu_user: Vec::with_capacity(n),
            max_cpu_percent: <f64>::MIN,
            min_cpu_percent: <f64>::MAX,
            memory: Vec::with_capacity(n),
            max_memory: <f64>::MIN,
            min_memory: <f64>::MAX,
            latency: Vec::with_capacity(n),
            min_latency_ms: <f64>::MAX,
            max_latency_ms: <f64>::MIN,
            connected_clients: Vec::with_capacity(n),
            max_connected_clients: <f64>::MIN,
            min_connected_clients: <f64>::MAX,
            total_commands_processed: Vec::with_capacity(n),
            max_total_commands_processed: <f64>::MIN,
            min_total_commands_processed: <f64>::MAX,
            input_kbps: Vec::with_capacity(n),
            output_kbps: Vec::with_capacity(n),
            max_net_kbps: <f64>::MIN,
            min_net_kbps: <f64>::MAX,
            blocked_clients: Vec::with_capacity(n),
            max_blocked_clients: <f64>::MIN,
            fragmentation: Vec::with_capacity(n),
            max_fragmentation: <f64>::MIN,
            min_fragmentation: <f64>::MAX,
            key_hit_rate: Vec::with_capacity(n),
            max_key_hit_rate: <f64>::MIN,
            min_key_hit_rate: <f64>::MAX,
            evicted_keys: Vec::with_capacity(n),
            max_evicted_keys: <f64>::MIN,
            min_evicted_keys: <f64>::MAX,
        }
    }

    fn push_sample(&mut self, prev: &RedisMetrics, metrics: &RedisMetrics, duration_ms: i64, time_format: &str) {
        self.dates
            .push(format_timestamp_ms_as(metrics.timestamp_ms, time_format));
        let delta_time = (duration_ms as f64) / 1000.;

        // Counters reset when the server restarts; clamp deltas at zero.
        let sys_pct = ((metrics.used_cpu_sys - prev.used_cpu_sys) / delta_time * 100.).max(0.);
        let user_pct = ((metrics.used_cpu_user - prev.used_cpu_user) / delta_time * 100.).max(0.);
        self.max_cpu_percent = self.max_cpu_percent.max(sys_pct.max(user_pct));
        self.min_cpu_percent = self.min_cpu_percent.min(sys_pct.min(user_pct));
        self.cpu_sys.push(sys_pct);
        self.cpu_user.push(user_pct);

        let used_memory = metrics.used_memory as f64 / BYTES_TO_MB;
        self.max_memory = self.max_memory.max(used_memory);
        self.min_memory = self.min_memory.min(used_memory);
        self.memory.push(used_memory);

        let latency_ms = metrics.latency_ms as f64;
        self.max_latency_ms = self.max_latency_ms.max(latency_ms);
        self.min_latency_ms = self.min_latency_ms.min(latency_ms);
        self.latency.push(latency_ms);

        let clients = metrics.connected_clients as f64;
        self.max_connected_clients = self.max_connected_clients.max(clients);
        self.min_connected_clients = self.min_connected_clients.min(clients);
        self.connected_clients.push(clients);

        // Per second so 2s foreground vs 30s background beats stay comparable.
        let processed = metrics
            .total_commands_processed
            .saturating_sub(prev.total_commands_processed) as f64
            / delta_time;
        self.max_total_commands_processed = self.max_total_commands_processed.max(processed);
        self.min_total_commands_processed = self.min_total_commands_processed.min(processed);
        self.total_commands_processed.push(processed);

        let input = metrics.instantaneous_input_kbps.max(0.);
        let output = metrics.instantaneous_output_kbps.max(0.);
        self.max_net_kbps = self.max_net_kbps.max(input.max(output));
        self.min_net_kbps = self.min_net_kbps.min(input.min(output));
        self.input_kbps.push(input);
        self.output_kbps.push(output);

        let blocked = metrics.blocked_clients as f64;
        self.max_blocked_clients = self.max_blocked_clients.max(blocked);
        self.blocked_clients.push(blocked);

        let ratio = metrics.mem_fragmentation_ratio;
        self.max_fragmentation = self.max_fragmentation.max(ratio);
        self.min_fragmentation = self.min_fragmentation.min(ratio);
        self.fragmentation.push(ratio);

        let hits = metrics.keyspace_hits.saturating_sub(prev.keyspace_hits);
        let misses = metrics.keyspace_misses.saturating_sub(prev.keyspace_misses);
        let total_lookups = hits + misses;
        let rate = if total_lookups > 0 {
            hits as f64 / total_lookups as f64 * 100.
        } else {
            100.
        };
        self.max_key_hit_rate = self.max_key_hit_rate.max(rate);
        self.min_key_hit_rate = self.min_key_hit_rate.min(rate);
        self.key_hit_rate.push(rate);

        let evicted = metrics.evicted_keys.saturating_sub(prev.evicted_keys) as f64;
        self.max_evicted_keys = self.max_evicted_keys.max(evicted);
        self.min_evicted_keys = self.min_evicted_keys.min(evicted);
        self.evicted_keys.push(evicted);
    }

    fn finish(self) -> MetricsChartData {
        MetricsChartData {
            dates: Arc::new(self.dates),
            cpu_sys: Arc::new(self.cpu_sys),
            cpu_user: Arc::new(self.cpu_user),
            max_cpu_percent: self.max_cpu_percent,
            min_cpu_percent: self.min_cpu_percent,
            memory: Arc::new(self.memory),
            max_memory: self.max_memory,
            min_memory: self.min_memory,
            latency: Arc::new(self.latency),
            min_latency_ms: self.min_latency_ms,
            max_latency_ms: self.max_latency_ms,
            connected_clients: Arc::new(self.connected_clients),
            max_connected_clients: self.max_connected_clients,
            min_connected_clients: self.min_connected_clients,
            total_commands_processed: Arc::new(self.total_commands_processed),
            max_total_commands_processed: self.max_total_commands_processed,
            min_total_commands_processed: self.min_total_commands_processed,
            input_kbps: Arc::new(self.input_kbps),
            output_kbps: Arc::new(self.output_kbps),
            max_net_kbps: self.max_net_kbps,
            min_net_kbps: self.min_net_kbps,
            blocked_clients: Arc::new(self.blocked_clients),
            max_blocked_clients: self.max_blocked_clients,
            fragmentation: Arc::new(self.fragmentation),
            max_fragmentation: self.max_fragmentation,
            min_fragmentation: self.min_fragmentation,
            key_hit_rate: Arc::new(self.key_hit_rate),
            min_key_hit_rate: self.min_key_hit_rate,
            max_key_hit_rate: self.max_key_hit_rate,
            evicted_keys: Arc::new(self.evicted_keys),
            max_evicted_keys: self.max_evicted_keys,
            min_evicted_keys: self.min_evicted_keys,
        }
    }
}

fn convert_metrics_to_chart_data(history_metrics: Vec<RedisMetrics>, time_format: &str) -> MetricsChartData {
    let mut builder = MetricsSeriesBuilder::with_capacity(history_metrics.len());
    let mut prev_metrics = RedisMetrics::default();
    for metrics in &history_metrics {
        let duration_ms = if prev_metrics.timestamp_ms != 0 {
            metrics.timestamp_ms - prev_metrics.timestamp_ms
        } else {
            0
        };
        if duration_ms > 0 {
            builder.push_sample(&prev_metrics, metrics, duration_ms, time_format);
        }
        prev_metrics = *metrics;
    }
    builder.finish()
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
    fn render_tabs_group(&self, cx: &mut Context<Self>) -> ButtonGroup {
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
        ButtonGroup::new("metrics-tabs")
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
            }))
    }

    fn render_panel_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tabs = self.render_tabs_group(cx);
        let active_tab = self.active_tab;
        let (memory_report, alerts_enabled, active_alert_count) = {
            let state = self.server_state.read(cx);
            (
                state.command_block(ServerCommand::MemoryDoctor).is_none(),
                state.alerts_enabled(),
                state.active_alerts().len(),
            )
        };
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

        panel_header()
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
            })
    }

    fn render_overview_body(&self, columns: u16, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.latest_metrics.is_none() {
            return ZedisSkeletonLoading::new()
                .text(i18n_common(cx, "loading"))
                .into_any_element();
        }
        let has_chart_data = !self.metrics_chart_data.dates.is_empty();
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
        let columns = if window.viewport_size().width > px(1200.) { 2 } else { 1 };
        // As many x labels as a chart is wide enough for: a fixed ten ran
        // into each other at the default size and overlapped when zoomed.
        let dates = self.metrics_chart_data.dates.clone();
        let widest = dates.iter().max_by_key(|date| date.len()).cloned().unwrap_or_default();
        let label_width = measure_text_width(&widest, px(TEXT_SIZE), window);
        let chart_width = chart_plot_width(content_area_width(window, cx).as_f32(), columns);
        self.tick_margin = tick_margin_for(dates.len(), label_width, chart_width);

        let header = self.render_panel_header(cx);
        let subbar = (self.active_tab == MetricsTab::Overview).then(|| {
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

        let body: AnyElement = match self.active_tab {
            MetricsTab::Overview => self.render_overview_body(columns, window, cx),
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
mod tests;
