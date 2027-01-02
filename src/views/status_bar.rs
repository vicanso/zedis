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

use super::key_tree::db_select::KeyTreeDbSelect;
#[cfg(test)]
use super::key_tree::db_select::{KEY_TREE_DB_MENU_ID, STATUS_BAR_DB_SELECT_ID, TestDbOverride};
use crate::states::command_status_label;
use crate::{
    connection::{
        KillTarget, RedisClientDescription, ServerCommand, ServerFeatures, ServerFlavor, WRITE_UNLOCK_SECS, floors,
        get_server,
    },
    constants::status_bar_height,
    helpers::{
        DEFAULT_UI_FONT_SIZE, format_lag_bytes, get_mono_font_family, group_thousands, healthy_color,
        kills_runaway_scripts, pacing, resolve_tag_chip, with_hot_key,
    },
    states::{
        ConnectionErrorKind, ConnectionHealth, ErrorMessage, GlobalEvent, ReplicaInfo, ServerEvent, ServerView,
        ToolCatalog, ToolGateSnapshot, ZedisGlobalStore, ZedisServerState, content_area_width, i18n_common,
        i18n_sidebar, i18n_status_bar,
    },
    views::{UnsavedChecker, activate_or_toggle_terminal, confirm_unlock_writes, open_connection_diagnostics},
};
use gpui::{Anchor, App, ClipboardItem, Entity, Hsla, SharedString, Subscription, Task, Window, div, prelude::*, rems};
use gpui_kit::assets::IconName;
use gpui_kit::base::SelectableText;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    label::Label,
    live_region::LiveRegion,
    menu::{DropdownMenu, PopupMenu, PopupMenuItem},
    notification::Notification,
    popover::Popover,
    tag::Tag,
    tooltip::Tooltip,
    v_flex,
};
use rust_i18n::t;
use std::{sync::Arc, time::Duration};
use tracing::{debug, info};
use zedis_ui::ZedisDivider;

mod server_status;
mod telemetry;
mod tools_menu;

pub(crate) use server_status::product_line;
use server_status::{format_nodes, format_nodes_description};
use telemetry::format_latency;

/// The key count, "listed/total": the keys the tree lists of the ones the
/// database holds.
#[inline]
fn format_size(dbsize: Option<u64>, listed: usize) -> SharedString {
    if let Some(dbsize) = dbsize {
        format!("{}/{}", group_thousands(listed as u64), group_thousands(dbsize))
    } else {
        "--".to_string()
    }
    .into()
}

/// Formats connected / blocked clients for the compact status bar chip.
/// Omits `/ 0` when zero clients are blocked, and returns `true` when blocked
/// clients are nonzero so the caller can highlight the readout.
#[inline]
pub(super) fn format_status_clients(connected: u64, blocked: u64) -> (SharedString, bool) {
    if connected == 0 {
        ("--".into(), false)
    } else if blocked == 0 {
        (group_thousands(connected).into(), false)
    } else {
        (
            format!("{} / {}", group_thousands(connected), group_thousands(blocked)).into(),
            true,
        )
    }
}

/// Formats new slow-log entries for the status bar (`+N` when nonzero, `0`
/// when idle) and returns whether new entries arrived.
#[inline]
pub(super) fn format_status_slow(new_count: usize) -> (SharedString, bool) {
    if new_count > 0 {
        (format!("+{}", group_thousands(new_count as u64)).into(), true)
    } else {
        ("0".into(), false)
    }
}

// --- Local State ---

/// The content width (at `DEFAULT_UI_FONT_SIZE`) from which the link chip says
/// "Connected" beside its icon.
const LINK_LABEL_MIN_WIDTH: f32 = 900.;
/// Below this effective content width (e.g. minimum 960px window = 780px content),
/// keep all telemetry chips with their units and drop the "Connected" word.
const ALL_METRICS_MIN_WIDTH: f32 = 760.;
/// Below this effective content width (e.g. enlarged 20px font at 1280px = 716
/// effective, or 960px collapsed = 620 effective), fold secondary "nodes" and
/// "clients" units while keeping `0 slow` and all metric chips visible.
const COMPACT_UNITS_MIN_WIDTH: f32 = 560.;

/// What the bar has room for, from the most to the least. Secondary unit
/// labels fold before any metric chip, keeping `clients` and `slow` visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum BarFit {
    Full,
    LinkIconOnly,
    CompactUnits,
    TightTelemetry,
}

impl BarFit {
    fn for_width(width: f32, rem_px: f32) -> Self {
        let effective_width = width * (DEFAULT_UI_FONT_SIZE / rem_px.max(12.0));
        if effective_width >= LINK_LABEL_MIN_WIDTH {
            BarFit::Full
        } else if effective_width >= ALL_METRICS_MIN_WIDTH {
            BarFit::LinkIconOnly
        } else if effective_width >= COMPACT_UNITS_MIN_WIDTH {
            BarFit::CompactUnits
        } else {
            BarFit::TightTelemetry
        }
    }
}

#[derive(Default)]
struct StatusBarServerState {
    server_id: SharedString,
    size: SharedString,
    latency: (SharedString, Hsla),
    /// Live-connection health for the status dot, mirrored from
    /// `ZedisServerState::connection_health()` each heartbeat / health change.
    health: ConnectionHealth,
    /// Mirrors `ZedisServerState::last_connection_error()` — names the reason
    /// in the offline tooltip (auth / perms / timeout / network / tunnel).
    last_connection_error: ConnectionErrorKind,
    used_memory: SharedString,
    clients: SharedString,
    has_blocked_clients: bool,
    nodes: SharedString,
    show_nodes: bool,
    scan_finished: bool,
    nodes_description: SharedString,
    slow_log_tips: SharedString,
    slow_new_count: usize,
    slow_total_count: usize,
    has_new_slow_logs: bool,
    tag: SharedString,
    /// Stored tag color *preset key* (e.g. `magenta`), resolved to
    /// mode-aware chip colors at render time.
    tag_color_key: Option<String>,
    /// True when the server carries a high-risk tag (e.g. `Prod`), whose pill
    /// is already elevated into the title bar.
    is_high_risk: bool,
    /// True after `ZedisServerState` has populated `version` from a live connect.
    facts_loaded: bool,
    /// Mirrors `ZedisServerState::supports_search()` — gates the Search
    /// item in the Tools dropdown so servers without the RediSearch
    /// module don't get a dead-end menu entry.
    supports_search: bool,
    /// Mirrors `ZedisServerState::supports_acl()` — Redis 5.x and
    /// earlier don't expose the `ACL` command family, so hide the
    /// menu item entirely there.
    supports_acl: bool,
    /// Mirrors `ZedisServerState::supports_functions()` — `FUNCTION`
    /// commands are Redis 7+.
    supports_functions: bool,
    /// Mirrors `ZedisServerState::supports_topology()` — the Topology panel
    /// is hidden only while the server type is still unknown.
    supports_topology: bool,
    /// Mirrors `ZedisServerState::supports(floors::HOTKEYS)` — Redis 8.6+.
    supports_hotkeys: bool,
    /// Mirrors `ZedisServerState::supports_timeseries()`.
    supports_timeseries: bool,
    /// True when `INFO` reports `role:slave` — the connection points at a
    /// replica, so writes will bounce with `-READONLY`. Drives the quiet
    /// "Replica" badge next to the environment tag.
    is_replica: bool,
    /// Mirrors `ZedisServerState::features()` — the probed command matrix.
    /// Drives the "Limited" badge, disabled Tools entries and metric chips.
    features: Arc<ServerFeatures>,
    /// Number of currently active threshold alerts on this server.
    active_alert_count: usize,
}

/// Local state for the status bar to cache formatted strings and colors.
/// This prevents re-calculating strings on every render frame.
#[derive(Default)]
struct StatusBarState {
    server_state: StatusBarServerState,
    error: Option<ErrorMessage>,
}

pub struct ZedisStatusBar {
    state: StatusBarState,
    server_state: Entity<ZedisServerState>,
    db_select: Entity<KeyTreeDbSelect>,
    heartbeat_task: Option<Task<()>>,
    readonly: bool,
    _subscriptions: Vec<Subscription>,
}
impl ZedisStatusBar {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Initialize state from the current server state
        // Read only necessary fields to avoid cloning the entire state if it's large

        let mut subscriptions = vec![];
        subscriptions.push(cx.subscribe(&server_state, |this, server_state, event, cx| {
            match event {
                ServerEvent::ServerSelected(server_id) => {
                    this.reset(server_id.clone());
                }
                ServerEvent::ServerRedisInfoUpdated => {
                    this.fill_state(server_state, cx);
                }
                ServerEvent::ConnectionHealthChanged => {
                    // Heartbeat reported a link transition (e.g. a failed PING).
                    // The Ok path already refreshes health via fill_state; this
                    // arm covers the Err path, which emits no info update.
                    let s = server_state.read(cx);
                    this.state.server_state.health = s.connection_health();
                    this.state.server_state.last_connection_error = s.last_connection_error();
                    this.state.server_state.active_alert_count = s.active_alerts().len();
                }
                ServerEvent::ServerInfoUpdated => {
                    let s = server_state.read(cx);
                    this.readonly = s.readonly();
                    this.state.server_state.facts_loaded = !s.version().is_empty();
                    this.state.server_state.supports_search = s.supports_search();
                    this.state.server_state.supports_acl = s.supports_acl();
                    this.state.server_state.supports_functions = s.supports_functions();
                    this.state.server_state.supports_topology = s.supports_topology();
                    this.state.server_state.supports_hotkeys = s.supports(floors::HOTKEYS);
                    this.state.server_state.supports_timeseries = s.supports_timeseries();
                    this.state.server_state.features = s.features();
                    server_state.update(cx, |state, cx| {
                        state.refresh_redis_info(cx);
                    });
                }
                ServerEvent::FeaturesProbed => {
                    this.state.server_state.features = server_state.read(cx).features();
                }
                ServerEvent::KeyScanStarted => {
                    this.state.server_state.scan_finished = false;
                }
                ServerEvent::KeyScanFinished | ServerEvent::KeyScanPaged | ServerEvent::KeysListed => {
                    let state = server_state.read(cx);
                    this.state.server_state.size = format_size(state.dbsize(), state.listed_count());
                    this.state.server_state.scan_finished = state.scan_completed();
                }
                ServerEvent::ErrorOccurred(error) => {
                    debug!(
                        message = error.message.as_str(),
                        category = error.category.as_str(),
                        "error occurred"
                    );
                    this.state.error = Some(error.clone());
                }
                ServerEvent::TaskStarted(task) => {
                    // Background heartbeat (RefreshRedisInfo) fires every
                    // 2s (less while backing off) and never changes anything visible from
                    // this handler — return early so it doesn't trigger
                    // an empty re-render. Other tasks clear any stale
                    // error chip.
                    if task.is_background_refresh() {
                        return;
                    }
                    this.state.error = None;
                }
                ServerEvent::TerminalToggled(_) => {}
                _ => {
                    return;
                }
            }
            cx.notify();
        }));

        if let Some(global_state) = cx.try_global::<ZedisGlobalStore>().map(ZedisGlobalStore::state) {
            subscriptions.push(cx.subscribe(&global_state, |this, _store, event, cx| match event {
                GlobalEvent::SlowlogShowOwnChanged(_) => {
                    this.refresh_slow_log_summary(cx);
                    cx.notify();
                }
                GlobalEvent::RouteChanged(_) => {
                    cx.notify();
                }
                _ => {}
            }));
        }

        let readonly = server_state.read(cx).readonly();
        let db_select = cx.new(|cx| KeyTreeDbSelect::new_status_bar(server_state.clone(), window, cx));

        let mut this = Self {
            heartbeat_task: None,
            server_state: server_state.clone(),
            db_select,
            _subscriptions: subscriptions,
            state: StatusBarState { ..Default::default() },
            readonly,
        };
        this.fill_state(server_state.clone(), cx);
        this.start_heartbeat(server_state, cx);

        info!("Creating new status bar view");
        this
    }

    pub(crate) fn set_unsaved_checker(&mut self, checker: Option<UnsavedChecker>, cx: &mut Context<Self>) {
        self.db_select.update(cx, |db, _| db.set_unsaved_checker(checker));
    }

    #[cfg(test)]
    pub(crate) fn seed_db_for_test(&mut self, data: TestDbOverride, window: &mut Window, cx: &mut Context<Self>) {
        self.db_select.update(cx, |db, cx| db.seed_for_test(data, window, cx));
        cx.notify();
    }
    fn reset(&mut self, server_id: SharedString) {
        if self.state.server_state.server_id != server_id {
            self.state.server_state = StatusBarServerState::default();
            self.state.server_state.server_id = server_id.clone();
        } else {
            self.state.server_state.size = SharedString::default();
        }
        // Refresh the cached tag chip whenever the selection changes.
        if !server_id.is_empty()
            && let Ok(server) = get_server(server_id.as_ref())
        {
            self.state.server_state.tag = server.tag_label().unwrap_or_default().to_string().into();
            self.state.server_state.tag_color_key = server.tag_color.clone();
            self.state.server_state.is_high_risk = server.is_high_risk_tag();
        } else {
            self.state.server_state.tag = SharedString::default();
            self.state.server_state.tag_color_key = None;
            self.state.server_state.is_high_risk = false;
        }
        self.state.error = None;
    }
    fn fill_state(&mut self, server_state: Entity<ZedisServerState>, cx: &Context<Self>) {
        let state = server_state.read(cx);
        let Some(redis_info) = state.redis_info() else {
            return;
        };
        let (clients, has_blocked_clients) =
            format_status_clients(redis_info.metrics.connected_clients, redis_info.metrics.blocked_clients);
        let used_memory = if redis_info.metrics.used_memory == 0 {
            "--".to_string()
        } else {
            humansize::format_size(
                redis_info.metrics.used_memory,
                humansize::FormatSizeOptions::default().decimal_places(0),
            )
        };

        let show_own = cx
            .try_global::<ZedisGlobalStore>()
            .is_some_and(|store| store.read(cx).slowlog_show_own_commands());
        let (slow_new_count, slow_total_count) = state.slow_log_counts(show_own);
        let (slow_log_tips, has_new_slow_logs) = format_status_slow(slow_new_count);
        let (masters, discovered_replicas) = state.nodes();
        let replica_count = if discovered_replicas == 0 {
            redis_info.replicas.len()
        } else {
            discovered_replicas
        };
        let show_nodes = state.is_cluster()
            || masters > 1
            || discovered_replicas > 1
            || !redis_info.replicas.is_empty()
            || redis_info.meta.role == "slave";
        let tag = self.state.server_state.tag.clone();
        let tag_color_key = self.state.server_state.tag_color_key.clone();
        let is_high_risk = self.state.server_state.is_high_risk;
        let facts_loaded = !state.version().is_empty();
        let supports_search = state.supports_search();
        let supports_acl = state.supports_acl();
        let supports_functions = state.supports_functions();
        let supports_topology = state.supports_topology();
        let supports_hotkeys = state.supports(floors::HOTKEYS);
        let supports_timeseries = state.supports_timeseries();
        self.state.server_state = StatusBarServerState {
            server_id: state.server_id().to_string().into(),
            size: format_size(state.dbsize(), state.listed_count()),
            latency: format_latency(Some(Duration::from_millis(redis_info.metrics.latency_ms)), cx),
            health: state.connection_health(),
            last_connection_error: state.last_connection_error(),
            used_memory: used_memory.into(),
            clients,
            has_blocked_clients,
            nodes: format_nodes((masters, replica_count)),
            show_nodes,
            scan_finished: state.scan_completed(),
            slow_log_tips,
            slow_new_count,
            slow_total_count,
            has_new_slow_logs,
            nodes_description: {
                // The server-status tooltip also names what the probe found
                // unusable — the quiet place for it (the Tools menu has the
                // full matrix).
                let mut text = format_nodes_description(
                    state.nodes_description().clone(),
                    redis_info.replicas.as_slice(),
                    state.version(),
                    cx,
                )
                .to_string();
                let unusable = state.features().unusable();
                if !unusable.is_empty() {
                    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                    text.push_str("\n\n");
                    text.push_str(&t!(
                        "servers.diag_capabilities_limited",
                        count = unusable.len(),
                        locale = &locale
                    ));
                    for (command, status) in unusable {
                        text.push('\n');
                        text.push_str(&command_status_label(cx, command, status));
                    }
                }
                text.into()
            },
            tag,
            tag_color_key,
            is_high_risk,
            facts_loaded,
            supports_search,
            supports_acl,
            supports_functions,
            supports_topology,
            supports_hotkeys,
            supports_timeseries,
            is_replica: redis_info.meta.role == "slave",
            features: state.features(),
            active_alert_count: state.active_alerts().len(),
        };
    }
    /// Start the heartbeat task. 2-second cadence keeps the chips
    /// (latency, used memory, connected clients, replication lag)
    /// snappy — matches the Metrics panel heartbeat for consistency.
    /// The CPU baseline is dominated by other render paths anyway,
    /// so this interval doesn't move the needle either direction.
    /// The tick is only the metronome: `refresh_redis_info` decides
    /// whether an attempt goes out (one in flight at a time, exponential
    /// backoff while the server is unreachable, 30s in a background tab).
    fn start_heartbeat(&mut self, server_state: Entity<ZedisServerState>, cx: &mut Context<Self>) {
        self.heartbeat_task = Some(cx.spawn(async move |_this, cx| {
            loop {
                cx.background_executor().timer(pacing::HEARTBEAT_INTERVAL).await;
                server_state.update(cx, |state, cx| {
                    state.refresh_redis_info(cx);
                });
            }
        }));
    }

    fn refresh_slow_log_summary(&mut self, cx: &App) {
        let show_own = cx
            .try_global::<ZedisGlobalStore>()
            .is_some_and(|store| store.read(cx).slowlog_show_own_commands());
        let (slow_new_count, slow_total_count) = self.server_state.read(cx).slow_log_counts(show_own);
        let (slow_log_tips, has_new_slow_logs) = format_status_slow(slow_new_count);
        self.state.server_state.slow_new_count = slow_new_count;
        self.state.server_state.slow_total_count = slow_total_count;
        self.state.server_state.slow_log_tips = slow_log_tips;
        self.state.server_state.has_new_slow_logs = has_new_slow_logs;
    }

    /// What the bar has room for at the content's current width.
    fn bar_fit(&self, window: &Window, cx: &App) -> BarFit {
        BarFit::for_width(content_area_width(window, cx).as_f32(), window.rem_size().as_f32())
    }

    fn live_health_announcement(&self, cx: &App) -> SharedString {
        match self.state.server_state.health {
            ConnectionHealth::Unknown => SharedString::default(),
            ConnectionHealth::Connected => i18n_status_bar(cx, "conn_connected"),
            ConnectionHealth::Reconnecting => i18n_status_bar(cx, "conn_reconnecting"),
            ConnectionHealth::Offline => {
                let offline = i18n_status_bar(cx, "conn_offline");
                let kind = self.state.server_state.last_connection_error;
                if kind == ConnectionErrorKind::Unknown {
                    offline
                } else {
                    let reason = i18n_status_bar(cx, kind.reason_key());
                    format!("{offline}: {reason}").into()
                }
            }
        }
    }

    fn live_error_announcement(&self) -> SharedString {
        self.state.error.as_ref().map(|e| e.message.clone()).unwrap_or_default()
    }

    /// Render the error message with a clickable full-detail/copy popover and
    /// an inline close button to dismiss it.
    fn render_errors(&self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(data) = &self.state.error else {
            return h_flex().flex_1();
        };
        let summary = data.message.clone();
        let detail = data.detail.clone();
        let copy_payload: SharedString = if detail.is_empty() || detail == summary {
            summary.clone()
        } else {
            format!("{summary}\n\n{detail}").into()
        };
        let copy_label = i18n_common(cx, "copy");
        let copied_message = i18n_common(cx, "copied_to_clipboard");
        let dismiss_tooltip = i18n_common(cx, "close");
        let theme = cx.theme();
        let danger = theme.red;
        let muted = theme.muted_foreground;

        let trigger = Button::new("zedis-status-bar-error")
            .ghost()
            .xsmall()
            .max_w_full()
            .min_w_0()
            .text_color(danger)
            .icon(Icon::new(IconName::TriangleAlert).xsmall().text_color(danger))
            .label(summary.clone())
            .tooltip(summary.clone());

        let has_detail = !detail.is_empty() && detail != summary;
        let popover = Popover::new("zedis-status-bar-error-popover")
            .anchor(Anchor::BottomRight)
            .trigger(trigger)
            .w(rems(28.0))
            .content(move |_state, _window, _cx| {
                v_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        div()
                            .w_full()
                            .text_xs()
                            .text_color(danger)
                            .child(SelectableText::new("status-bar-error-summary", summary.clone())),
                    )
                    .when(has_detail, |this| {
                        this.child(
                            div()
                                .w_full()
                                .text_xs()
                                .font_family(get_mono_font_family())
                                .text_color(muted)
                                .child(SelectableText::new("status-bar-error-detail", detail.clone())),
                        )
                    })
                    .child(
                        h_flex().justify_end().child(
                            Button::new("zedis-status-bar-error-copy")
                                .outline()
                                .small()
                                .icon(IconName::Copy)
                                .label(copy_label.clone())
                                .on_click({
                                    let copy_payload = copy_payload.clone();
                                    let copied_message = copied_message.clone();
                                    move |_, window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(copy_payload.to_string()));
                                        window.push_notification(Notification::info(copied_message.clone()), cx);
                                    }
                                }),
                        ),
                    )
            });

        h_flex()
            .flex_1()
            .min_w_0()
            .justify_end()
            .items_center()
            .gap_1()
            .mr_1()
            .child(div().min_w_0().max_w_full().child(popover))
            .child(
                Button::new("zedis-status-bar-error-clear")
                    .ghost()
                    .xsmall()
                    .icon(IconName::X)
                    .tooltip(dismiss_tooltip)
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.state.error = None;
                        cx.notify();
                    })),
            )
    }
}

impl ZedisStatusBar {
    pub(super) fn render_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        debug!("render status bar view");
        if self.state.server_state.server_id.is_empty() {
            return h_flex();
        }
        let health_live = self.live_health_announcement(cx);
        let error_live = self.live_error_announcement();
        let status_text = cx.theme().muted_foreground;
        let fit = self.bar_fit(window, cx);
        h_flex()
            .relative()
            .items_center()
            .w_full()
            .h(status_bar_height(window.rem_size()))
            .text_sm()
            .when(fit < BarFit::CompactUnits, |this| this.px_3())
            .when(fit >= BarFit::CompactUnits, |this| this.px_2())
            .gap_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .text_color(status_text)
            // Left: connection context (env tag · DB · readonly · tools | keyspace).
            .child(
                div()
                    .min_w_0()
                    .flex_shrink(1.0)
                    .child(self.render_server_status(window, cx)),
            )
            // Middle: flexible spacer; also right-aligns any error text and
            // pushes the telemetry cluster to the far right (matches the design).
            .child(self.render_errors(window, cx))
            // Right: telemetry (Connected · metrics), kept flex-none so `0 slow` never clips.
            .child(div().flex_none().child(self.render_telemetry(window, cx)))
            .child(
                LiveRegion::new("zedis-status-bar-live-health", health_live)
                    .absolute()
                    .size_0()
                    .overflow_hidden(),
            )
            .child(
                LiveRegion::new("zedis-status-bar-live-error", error_live)
                    .assertive()
                    .absolute()
                    .size_0()
                    .overflow_hidden(),
            )
    }
}

impl Render for ZedisStatusBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_bar(window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::states::RedisKeySpaceStats;
    use crate::test_support::init_ui;
    use gpui::{AnyWindowHandle, ElementId, Role, TestAppContext, px, size};
    use gpui_kit::base::test_support::texts;
    use gpui_kit::component::{Root, Theme, ThemeMode};
    use gpui_kit::test::{TestQueryExt, TestWindowExt};
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::rc::Rc;

    fn open_bar(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<ZedisStatusBar>, Entity<ZedisServerState>) {
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut bar_entity = None;
        let handle = cx.open_window(size(px(1400.), px(200.)), |window, cx| {
            let view = cx.new(|cx| ZedisStatusBar::new(server_state.clone(), window, cx));
            bar_entity = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        server_state.update(cx, |state, cx| state.select("scratch".into(), 0, cx));
        cx.run_until_parked();
        (handle.into(), bar_entity.expect("status bar created"), server_state)
    }

    /// What the open Tools menu lists, top to bottom: its own entries, and
    /// those of the group whose submenu is open.
    fn menu_labels(window: &Window) -> (Vec<String>, Vec<String>) {
        let menu = ElementId::Name("popup-menu".into());
        let submenu = ElementId::Name("submenu".into());
        let mut entries: Vec<(bool, f32, String)> = window
            .elements()
            .into_iter()
            .filter(|element| element.path().contains(&menu) && element.role() != Some(Role::Menu))
            .filter_map(|element| {
                let label = element.label()?.to_string();
                Some((
                    element.path().contains(&submenu),
                    f32::from(element.bounds().origin.y),
                    label,
                ))
            })
            .collect();
        entries.sort_by(|a, b| a.1.total_cmp(&b.1));
        let pick = |inner: bool| entries.iter().filter(|e| e.0 == inner).map(|e| e.2.clone()).collect();
        (pick(false), pick(true))
    }

    /// Opens the Tools menu, walks its groups with the arrow key and closes
    /// it again: the menu's own entries, and each group's in turn.
    fn walk_tools_menu(cx: &mut TestAppContext, handle: AnyWindowHandle) -> (Vec<String>, Vec<Vec<String>>) {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("zedis-status-bar-tools", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        let mut top = Vec::new();
        let mut groups = Vec::new();
        for _ in 0..4 {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let (entries, group) = menu_labels(window);
                top = entries;
                groups.push(group);
                window.press("down", cx);
            })
            .expect("the window is open");
            cx.run_until_parked();
        }
        cx.update_window(handle, |_, window, cx| window.press("escape", cx))
            .expect("the window is open");
        cx.run_until_parked();
        (top, groups)
    }

    /// The bar for an open server: its context on the left (the terminal,
    /// the read-only switch, the Tools menu, more keys), the link and the
    /// four chips that open their panels on the right. No Kill button while
    /// the link is not down with `BUSY`, and none of the editor's controls
    /// off the editor.
    #[gpui::test]
    fn the_bar_draws_the_server_s_context_and_its_telemetry(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _bar, _server_state) = open_bar(cx);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for id in [
                "zedis-status-bar-server-terminal",
                "zedis-status-bar-server-toggle-readonly",
                "zedis-status-bar-tools",
                "zedis-status-bar-scan-more",
                "zedis-status-bar-conn-health",
                "zedis-status-bar-server-metrics",
                "zedis-status-bar-server-memory-analysis",
                "zedis-status-bar-clients",
                "zedis-status-bar-server-slow-logs",
            ] {
                assert!(window.try_find(id).is_some(), "{id} is drawn");
            }
            for id in [
                "zedis-status-bar-kill-script",
                "soft-wrap",
                "data-format",
                "zedis-status-bar-view",
            ] {
                assert!(window.try_find(id).is_none(), "{id} is not drawn on status bar");
            }
        })
        .expect("the window is open");
    }

    /// The Tools menu: four groups by purpose and the two reports beside
    /// them, each group's panels in its order — and on a read-only
    /// connection the writes stay listed, with the reason they are off.
    #[gpui::test]
    fn the_tools_menu_groups_the_panels_and_says_why_a_write_is_off(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _bar, server_state) = open_bar(cx);
        let (top, groups) = walk_tools_menu(cx, handle);
        assert_eq!(
            top,
            [
                "Observability",
                "Query & scripting",
                "Keys & data",
                "Administration",
                "Server capabilities…",
                "Troubleshooting report…"
            ]
        );
        assert_eq!(
            groups,
            [
                vec![
                    "Metrics",
                    "Memory analysis",
                    "Clients",
                    "Performance",
                    "Live monitor",
                    "Hot keys",
                    "Keyspace notifications",
                    "Time series explorer",
                    "Pub/Sub",
                ],
                vec!["Value search", "Lua scripts"],
                vec![
                    "Recycle bin…",
                    "Import keys…",
                    "Export loaded keys…",
                    "Compare with another server…"
                ],
                vec![
                    "Config",
                    "Persistence",
                    "Flush current database…",
                    "Flush all databases…"
                ],
            ]
        );

        server_state.update(cx, |state, cx| state.toggle_readonly(cx));
        cx.run_until_parked();
        let (_, groups) = walk_tools_menu(cx, handle);
        assert_eq!(
            groups[2],
            [
                "Recycle bin…",
                "Import keys…  ·  Disabled in read-only mode",
                "Export loaded keys…",
                "Compare with another server…"
            ]
        );
        assert_eq!(
            groups[3],
            [
                "Config",
                "Persistence",
                "Flush current database…  ·  Disabled in read-only mode",
                "Flush all databases…  ·  Disabled in read-only mode"
            ]
        );
    }

    /// The bar gives things up one at a time as the content narrows, in one
    /// order, and later with the editor's controls on it than without. The
    /// default window (1020 of content) used to cut "Viewer: Auto" at its
    /// edge; there the editor's controls are folded into one button.
    #[test]
    fn the_bar_gives_things_up_in_order_as_it_narrows() {
        let fit = |width: f32| BarFit::for_width(width, DEFAULT_UI_FONT_SIZE);
        assert_eq!(fit(1020.), BarFit::Full);
        assert_eq!(fit(850.), BarFit::LinkIconOnly);
        // Minimum 960px window (780px content after 180px sidebar) drops "Connected"
        // while keeping all four telemetry chips with their units intact.
        assert_eq!(fit(780.), BarFit::LinkIconOnly);
        assert_eq!(fit(680.), BarFit::CompactUnits);
        assert_eq!(fit(500.), BarFit::TightTelemetry);
        // Enlarged 18px / 20px UI font folds secondary units so `0 slow` stays inside window bounds.
        assert_eq!(BarFit::for_width(1020., 18.0), BarFit::LinkIconOnly);
        assert_eq!(BarFit::for_width(969., 18.0), BarFit::CompactUnits);
        assert_eq!(BarFit::for_width(700., 18.0), BarFit::TightTelemetry);
        assert_eq!(BarFit::for_width(1280., 20.0), BarFit::LinkIconOnly);
        assert_eq!(BarFit::for_width(1023., 20.0), BarFit::CompactUnits);
        assert_eq!(BarFit::for_width(886., 20.0), BarFit::CompactUnits);
        // Narrower never shows more.
        let mut last = BarFit::Full;
        for width in (500..1500).rev().step_by(10) {
            let step = fit(width as f32);
            assert!(step >= last, "{width}");
            last = step;
        }
    }

    #[test]
    fn status_bar_formats_clients_and_slowlog_concisely() {
        assert_eq!(format_status_clients(0, 0), ("--".into(), false));
        assert_eq!(format_status_clients(4, 0), ("4".into(), false));
        assert_eq!(format_status_clients(4, 2), ("4 / 2".into(), true));

        assert_eq!(format_status_slow(0), ("0".into(), false));
        assert_eq!(format_status_slow(3), ("+3".into(), true));
    }

    #[gpui::test]
    fn status_bar_error_is_copyable_and_dismissible(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, bar, server_state) = open_bar(cx);
        server_state.update(cx, |_, cx| {
            cx.emit(ServerEvent::ErrorOccurred(ErrorMessage {
                category: "test".into(),
                message: "Key holds a different data type".into(),
                detail: "WRONGTYPE Operation against a key".into(),
            }));
        });
        cx.run_until_parked();
        bar.read_with(cx, |bar, _| {
            assert_eq!(bar.live_error_announcement(), "Key holds a different data type");
            assert_eq!(
                LiveRegion::new("test", bar.live_error_announcement()).a11y_role(),
                Some(Role::Status)
            );
        });
        bar.update(cx, |bar, cx| {
            bar.state.server_state.health = ConnectionHealth::Unknown;
            assert!(bar.live_health_announcement(cx).is_empty());
            bar.state.server_state.health = ConnectionHealth::Connected;
            assert!(!bar.live_health_announcement(cx).is_empty());
            bar.state.server_state.health = ConnectionHealth::Offline;
            bar.state.server_state.last_connection_error = ConnectionErrorKind::Auth;
            let offline = bar.live_health_announcement(cx);
            assert!(offline.contains(':'));
            cx.notify();
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("zedis-status-bar-error").is_some());
            assert!(window.try_find("zedis-status-bar-error-clear").is_some());
            window.click("zedis-status-bar-error-clear", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        bar.read_with(cx, |bar, _| {
            assert!(bar.live_error_announcement().is_empty());
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("zedis-status-bar-error").is_none());
            assert!(window.try_find("zedis-status-bar-error-clear").is_none());
        })
        .expect("the window is open");
    }

    #[gpui::test]
    fn status_bar_limits_monospace_to_numeric_readouts(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, bar, server_state) = open_bar(cx);
        cx.update_window(handle, |_, window, cx| {
            bar.update(cx, |bar, cx| {
                bar.seed_db_for_test(
                    TestDbOverride {
                        server_id: "scratch".into(),
                        db: 0,
                        databases: 16,
                        databases_known: true,
                        is_cluster: false,
                        keyspace: HashMap::new(),
                    },
                    window,
                    cx,
                );
            });
        })
        .expect("seed status bar db");
        bar.update(cx, |bar, cx| {
            bar.state.server_state.health = ConnectionHealth::Connected;
            bar.state.server_state.latency = ("12ms".into(), healthy_color(false));
            bar.state.server_state.used_memory = "12 MiB".into();
            bar.state.server_state.clients = "4 / 1".into();
            bar.state.server_state.has_blocked_clients = true;
            bar.state.server_state.slow_log_tips = "+3".into();
            bar.state.server_state.slow_new_count = 3;
            bar.state.server_state.slow_total_count = 12;
            bar.state.server_state.has_new_slow_logs = true;
            bar.state.server_state.size = "100/500".into();
            bar.state.server_state.nodes = "1 / 2".into();
            bar.state.server_state.show_nodes = true;
            cx.notify();
        });
        server_state.update(cx, |_, cx| {
            cx.emit(ServerEvent::ErrorOccurred(ErrorMessage {
                category: "test".into(),
                message: "WRONGTYPE Operation".into(),
                detail: SharedString::default(),
            }));
        });
        cx.run_until_parked();

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            cx.update(|cx| Theme::change(mode, None, cx));
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let ui_font = cx.theme().font_family.clone();
                let mono_font: SharedString = get_mono_font_family().into();
                let muted = cx.theme().muted_foreground;

                // Root container does not force monospace across prose or unit labels.
                let root_font = bar.update(cx, |bar, cx| {
                    bar.render_bar(window, cx).style().text.font_family.clone()
                });
                assert_eq!(root_font, None, "root status bar must inherit UI font in {mode:?}");

                // Numeric readouts use mono; inline units in telemetry chips override back to UI font.
                let mut latency_chip = ZedisStatusBar::metric_chip(
                    telemetry::MetricChip {
                        disabled_reason: None,
                        id: "test-latency",
                        unit: None,
                        icon: IconName::Activity,
                        label: "12ms ".into(),
                        label_color: muted,
                        icon_color: muted,
                        tooltip: "hint".into(),
                        view: ServerView::Metrics,
                    },
                    ui_font.clone(),
                );
                assert_eq!(
                    latency_chip.style().text.font_family,
                    Some(mono_font.clone()),
                    "metric chip numeric value must use mono"
                );
                let mut unit_label = ZedisStatusBar::unit_label("clients".into(), muted, ui_font.clone());
                assert_eq!(
                    unit_label.style().text.font_family,
                    Some(ui_font.clone()),
                    "telemetry unit label must explicitly reset to UI font"
                );

                // Server status DB prefix inherits UI font while DB index, key count, and nodes count use mono; nodes unit inherits UI font.
                let mut db_prefix = ZedisStatusBar::db_prefix_label("DB:".into(), muted);
                assert_eq!(db_prefix.style().text.font_family, None);
                let mut db_index = ZedisStatusBar::db_index_label("0".into(), muted);
                assert_eq!(db_index.style().text.font_family, Some(mono_font.clone()));
                let mut key_count = ZedisStatusBar::key_count_label("100/500".into(), muted);
                assert_eq!(key_count.style().text.font_family, Some(mono_font.clone()));
                let mut nodes_count = ZedisStatusBar::nodes_count_label("1 / 2".into(), muted);
                assert_eq!(nodes_count.style().text.font_family, Some(mono_font.clone()));
                let mut nodes_unit = ZedisStatusBar::nodes_unit_label("nodes".into(), muted);
                assert_eq!(nodes_unit.style().text.font_family, None);

                // Rendered window preserves all controls, prose labels, units, and fixed latency width.
                let latency_snap = window.find("zedis-status-bar-server-metrics");
                assert_eq!(
                    latency_snap.label().map(str::len),
                    Some(telemetry::LATENCY_LABEL_CHARS),
                    "latency label keeps fixed-width mono padding"
                );
                assert_eq!(
                    window.find(STATUS_BAR_DB_SELECT_ID).selected(),
                    Some(false),
                    "status bar DB switcher starts closed"
                );
                assert!(
                    window.find(STATUS_BAR_DB_SELECT_ID).visible(),
                    "status bar DB label should be visible"
                );
                let db_labels: Vec<String> = window
                    .within("zedis-status-bar-db-select")
                    .find_all_by_role(Role::Label)
                    .into_iter()
                    .filter_map(|label| label.value().map(str::to_string))
                    .collect();
                assert_eq!(db_labels, vec!["DB:", "0"], "status bar DB label should show DB: 0");
                assert_eq!(window.find("zedis-status-bar-conn-health").label(), Some("Connected"));
                assert_eq!(
                    window.find("zedis-status-bar-server-memory-analysis").label(),
                    Some("12 MiB")
                );
                assert_eq!(window.find("zedis-status-bar-clients").label(), Some("4 / 1"));
                assert_eq!(window.find("zedis-status-bar-server-slow-logs").label(), Some("+3"));
                assert_eq!(
                    window.find("zedis-status-bar-error").label(),
                    Some("WRONGTYPE Operation")
                );
                let rendered: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
                for expected in ["clients", "slow", "nodes", "100/500", "1 / 2"] {
                    assert!(
                        rendered.iter().any(|text| text.contains(expected)),
                        "expected {expected:?} in rendered status bar texts {rendered:?}"
                    );
                }
            })
            .expect("the window is open");
        }

        // Minimum width (960px window -> 780px bar content) and enlarged 18px UI font fit cleanly.
        cx.update_window(handle, |_, window, cx| {
            window.resize(size(px(780.), px(200.)));
            window.set_rem_size(px(18.));
            window.render_frame(cx);
            for id in [
                "zedis-status-bar-conn-health",
                "zedis-status-bar-server-terminal",
                "zedis-status-bar-server-toggle-readonly",
                "zedis-status-bar-tools",
                "zedis-status-bar-server-metrics",
                "zedis-status-bar-server-memory-analysis",
            ] {
                assert!(window.find(id).visible(), "{id} stays visible at 780px / 18px font");
            }
            assert!(
                window.find("zedis-status-bar-db-select").visible(),
                "DB label stays visible at 780px / 18px font"
            );
            let db_labels: Vec<String> = window
                .within("zedis-status-bar-db-select")
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|label| label.value().map(str::to_string))
                .collect();
            assert_eq!(
                db_labels,
                vec!["DB:", "0"],
                "DB label stays readable at 780px / 18px font"
            );
            let rendered: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
            for expected in ["100/500", "1 / 2"] {
                assert!(
                    rendered.iter().any(|text| text.contains(expected)),
                    "expected {expected:?} to remain visible at 780px / 18px font: {rendered:?}"
                );
            }
            window.set_rem_size(px(DEFAULT_UI_FONT_SIZE));
        })
        .expect("the window is open");

        // Standalone single-node hides zedis-servers, while multi-node shows it;
        // at 780px (960px min window) all visible chips keep their units.
        bar.update(cx, |bar, cx| {
            bar.state.server_state.show_nodes = false;
            bar.state.server_state.clients = "4".into();
            bar.state.server_state.has_blocked_clients = false;
            bar.state.server_state.slow_log_tips = "0".into();
            bar.state.server_state.has_new_slow_logs = false;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.resize(size(px(780.), px(200.)));
            window.set_rem_size(px(DEFAULT_UI_FONT_SIZE));
            window.render_frame(cx);
            assert!(window.try_find("zedis-servers").is_none());
            let rendered: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
            for expected in ["clients", "slow"] {
                assert!(
                    rendered.iter().any(|text| text.contains(expected)),
                    "unit {expected:?} must stay visible at 780px: {rendered:?}"
                );
            }
        })
        .expect("standalone 780px render");
    }

    #[gpui::test]
    fn status_bar_db_switcher_opens_popover_switches_db_and_hides_on_single_db_cluster(cx: &mut TestAppContext) {
        struct BottomBarHost {
            bar: Entity<ZedisStatusBar>,
        }
        impl Render for BottomBarHost {
            fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                v_flex().size_full().justify_end().child(self.bar.clone())
            }
        }

        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut bar_entity = None;
        let window_handle = cx.open_window(size(px(1400.), px(420.)), |window, cx| {
            let bar = cx.new(|cx| ZedisStatusBar::new(server_state.clone(), window, cx));
            bar_entity = Some(bar.clone());
            let host = cx.new(|_| BottomBarHost { bar });
            Root::new(host, window, cx)
        });
        cx.run_until_parked();
        server_state.update(cx, |state, cx| state.select("scratch".into(), 0, cx));
        cx.run_until_parked();
        let handle: AnyWindowHandle = window_handle.into();
        let bar = bar_entity.expect("status bar created");
        let dirty = Rc::new(Cell::new(false));
        let dirty_flag = dirty.clone();
        bar.update(cx, |bar, cx| {
            bar.set_unsaved_checker(Some(Rc::new(move |_| dirty_flag.get())), cx);
        });

        let seed = |cx: &mut TestAppContext,
                    db: usize,
                    databases: usize,
                    known: bool,
                    is_cluster: bool,
                    keyspace: HashMap<String, RedisKeySpaceStats>| {
            cx.update_window(handle, |_, window, cx| {
                bar.update(cx, |bar, cx| {
                    bar.seed_db_for_test(
                        TestDbOverride {
                            server_id: "srv-status-db".into(),
                            db,
                            databases,
                            databases_known: known,
                            is_cluster,
                            keyspace,
                        },
                        window,
                        cx,
                    );
                });
            })
            .expect("the window is open");
            cx.run_until_parked();
        };

        // Multi-DB standalone: renders interactive `DB: 0` trigger with tooltip,
        // key counts inside BottomLeft popover, and switches active DB cleanly.
        let ks = HashMap::from([
            (
                "db0".into(),
                RedisKeySpaceStats {
                    keys: 1200,
                    ..Default::default()
                },
            ),
            (
                "db2".into(),
                RedisKeySpaceStats {
                    keys: 45,
                    ..Default::default()
                },
            ),
        ]);
        seed(cx, 0, 4, true, false, ks);

        let tooltip_quads = |window: &Window, cx: &App| -> usize {
            let border = cx.theme().border;
            window
                .painted_quads()
                .into_iter()
                .filter(|quad| {
                    quad.border_color == border && quad.border_widths.top.0 > 0.0 && quad.border_widths.bottom.0 > 0.0
                })
                .count()
        };

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find(STATUS_BAR_DB_SELECT_ID).visible());
            assert_eq!(window.find(STATUS_BAR_DB_SELECT_ID).selected(), Some(false));
            let labels: Vec<String> = window
                .within(STATUS_BAR_DB_SELECT_ID)
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|label| label.value().map(str::to_string))
                .collect();
            assert_eq!(labels, vec!["DB:", "0"]);
            assert_eq!(tooltip_quads(window, cx), 0);
            window.hover(STATUS_BAR_DB_SELECT_ID, cx);
        })
        .expect("the window is open");
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                tooltip_quads(window, cx) > 0,
                "hovering status bar DB trigger must paint db_tooltip"
            );
            window.click(STATUS_BAR_DB_SELECT_ID, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find(STATUS_BAR_DB_SELECT_ID).selected(), Some(true));
            let menu = window.find(KEY_TREE_DB_MENU_ID);
            assert!(menu.visible());
            let trigger_bounds = window.find(STATUS_BAR_DB_SELECT_ID).bounds();
            assert!(
                menu.bounds().bottom() <= trigger_bounds.top() + px(4.),
                "BottomLeft popover {:?} should anchor above trigger {:?}",
                menu.bounds(),
                trigger_bounds
            );
            let menu_texts: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
            assert!(
                menu_texts.iter().any(|t| t == "1,200"),
                "missing db0 key count: {menu_texts:?}"
            );
            assert!(
                menu_texts.iter().any(|t| t == "45"),
                "missing db2 key count: {menu_texts:?}"
            );
            window.click(("zedis-db-option", 2usize), cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| cx.global::<ZedisGlobalStore>().read(cx).selected_server().cloned()),
            Some(("srv-status-db".to_string(), 2))
        );
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find(STATUS_BAR_DB_SELECT_ID).selected(), Some(false));
            assert!(window.try_find(KEY_TREE_DB_MENU_ID).is_none());
        })
        .expect("popover closes cleanly");

        // Dirty guard: switching DB from status bar while dirty confirms before discarding edits.
        seed(cx, 2, 4, true, false, HashMap::new());
        dirty.set(true);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click(STATUS_BAR_DB_SELECT_ID, cx);
            window.render_frame(cx);
            window.click(("zedis-db-option", 1usize), cx);
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx), "dirty DB switch must prompt");
            window.click("zedis-dialog-cancel", cx);
        })
        .expect("cancel dirty switch");
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| cx.global::<ZedisGlobalStore>().read(cx).selected_server().cloned()),
            Some(("srv-status-db".to_string(), 2))
        );

        cx.update_window(handle, |_, window, cx| {
            window.click(STATUS_BAR_DB_SELECT_ID, cx);
            window.render_frame(cx);
            window.click(("zedis-db-option", 1usize), cx);
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx));
            window.click("zedis-dialog-ok", cx);
        })
        .expect("confirm dirty switch");
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| cx.global::<ZedisGlobalStore>().read(cx).selected_server().cloned()),
            Some(("srv-status-db".to_string(), 1))
        );
        dirty.set(false);

        // Fallback (`!databases_known && !is_cluster`): shows "Other database…" and opens dialog.
        seed(cx, 1, 1, false, false, HashMap::new());
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click(STATUS_BAR_DB_SELECT_ID, cx);
            window.render_frame(cx);
            let menu_texts: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
            let other = crate::states::i18n_key_tree(cx, "other_database");
            assert!(menu_texts.iter().any(|t| t == other.as_ref()), "{menu_texts:?}");
            // Items are [db0, db1, "Other database…"].
            window.click(("zedis-db-option", 2usize), cx);
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx), "Other database… opens switch dialog");
            window.press("escape", cx);
        })
        .expect("fallback Other database… opens dialog");
        cx.run_until_parked();

        // Keyboard access: focus trigger, Enter opens popover, Escape closes & restores focus.
        seed(cx, 3, 4, true, false, HashMap::new());
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let labels: Vec<String> = window
                .within(STATUS_BAR_DB_SELECT_ID)
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|label| label.value().map(str::to_string))
                .collect();
            assert_eq!(labels, vec!["DB:", "3"]);
            let trigger_focus = bar.read(cx).db_select.read(cx).trigger_focus();
            trigger_focus.focus(window, cx);
            window.press("enter", cx);
        })
        .expect("focus and enter trigger");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(KEY_TREE_DB_MENU_ID).is_some());
            window.press("escape", cx);
        })
        .expect("escape closes popover");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(KEY_TREE_DB_MENU_ID).is_none());
            assert_eq!(window.find(STATUS_BAR_DB_SELECT_ID).focused(), Some(true));
        })
        .expect("escape restores focus to status bar trigger");

        // Single-DB Redis Cluster (whether CONFIG databases is known or blocked): stays hidden.
        for known in [true, false] {
            seed(cx, 0, 1, known, true, HashMap::new());
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert!(
                    window.try_find(STATUS_BAR_DB_SELECT_ID).is_none(),
                    "single-DB cluster (known={known}) must hide status bar DB switcher"
                );
            })
            .expect("the window is open");
        }

        // Valkey 9 multi-DB cluster and non-cluster fallback keep the DB switcher visible.
        for (databases, known, is_cluster) in [(16, true, true), (1, false, false)] {
            seed(cx, 0, databases, known, is_cluster, HashMap::new());
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert!(
                    window.find(STATUS_BAR_DB_SELECT_ID).visible(),
                    "DB switcher should show for databases={databases} known={known} cluster={is_cluster}"
                );
            })
            .expect("the window is open");
        }
    }

    #[test]
    fn format_size_groups_both_counts() {
        assert_eq!(format_size(Some(500_000), 10_535).as_ref(), "10,535/500,000");
        assert_eq!(format_size(None, 10_535).as_ref(), "--");
    }

    #[gpui::test]
    fn status_bar_scales_height_and_keeps_slowlog_visible_at_20px_font(cx: &mut TestAppContext) {
        use crate::constants::sidebar_collapsed_width;

        struct ShellWithCollapsedSidebar {
            bar: Entity<ZedisStatusBar>,
        }
        impl Render for ShellWithCollapsedSidebar {
            fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                h_flex()
                    .w_full()
                    .child(div().w(sidebar_collapsed_width(window.rem_size())).flex_none())
                    .child(div().flex_1().min_w_0().child(self.bar.clone()))
            }
        }

        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut bar_entity = None;
        let window_width = px(960.);
        let window_handle = cx.open_window(size(window_width, px(200.)), |window, cx| {
            let bar = cx.new(|cx| ZedisStatusBar::new(server_state.clone(), window, cx));
            bar_entity = Some(bar.clone());
            let shell = cx.new(|_| ShellWithCollapsedSidebar { bar });
            Root::new(shell, window, cx)
        });
        let handle: AnyWindowHandle = window_handle.into();
        cx.run_until_parked();
        server_state.update(cx, |state, cx| state.select("scratch".into(), 0, cx));
        cx.run_until_parked();
        let bar = bar_entity.expect("bar built");
        cx.update_window(handle, |_, window, cx| {
            bar.update(cx, |bar, cx| {
                bar.seed_db_for_test(
                    TestDbOverride {
                        server_id: "scratch".into(),
                        db: 0,
                        databases: 16,
                        databases_known: true,
                        is_cluster: false,
                        keyspace: HashMap::new(),
                    },
                    window,
                    cx,
                );
            });
        })
        .expect("seed status bar db");
        bar.update(cx, |bar, cx| {
            bar.state.server_state.health = ConnectionHealth::Connected;
            bar.state.server_state.latency = ("1ms".into(), healthy_color(false));
            bar.state.server_state.used_memory = "1.2 MiB".into();
            bar.state.server_state.clients = "4".into();
            bar.state.server_state.slow_log_tips = "0".into();
            bar.state.server_state.size = "100,032/100,032".into();
            bar.state.server_state.nodes = "1 / 0".into();
            bar.state.server_state.show_nodes = true;
            cx.notify();
        });
        cx.run_until_parked();

        // 20px font at 960px window (collapsed sidebar 74px -> 886px status bar width).
        cx.update(|cx| {
            Theme::update(cx, |theme| theme.font_size = px(20.));
            cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
                state.set_sidebar_collapsed(true);
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            let content_w = content_area_width(window, cx);
            assert_eq!(content_w, px(886.));
            let slow = window.find("zedis-status-bar-server-slow-logs").bounds();
            let clients = window.find("zedis-status-bar-clients").bounds();
            assert!(
                slow.size.height >= px(28.) && slow.bottom() <= px(200.),
                "20px slow chip height/bounds unexpected: {slow:?}"
            );
            assert!(
                slow.right() <= window_width,
                "0 slow clips past {window_width:?} (bar {content_w:?}) at 20px font: {slow:?}"
            );
            assert!(
                clients.right() <= slow.left(),
                "clients {clients:?} overlaps slow {slow:?}"
            );
            let bar_height = status_bar_height(window.rem_size());
            assert_eq!(bar_height, px(50.));
            let rendered: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
            assert!(
                rendered.iter().any(|text| text.contains("slow")),
                "expected `slow` label to remain visible at 886px / 20px: {rendered:?}"
            );
        })
        .expect("20px narrow bar frame");
    }

    #[gpui::test]
    fn status_bar_distinguishes_write_locked_from_strict_readonly_and_fits_narrow_bar(cx: &mut TestAppContext) {
        use crate::connection::{AccessMode, RedisServer, ScriptedRespCarrier, register_test_server};
        use crate::constants::sidebar_collapsed_width;

        struct ShellWithCollapsedSidebar {
            bar: Entity<ZedisStatusBar>,
        }
        impl Render for ShellWithCollapsedSidebar {
            fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                h_flex()
                    .w_full()
                    .child(div().w(sidebar_collapsed_width(window.rem_size())).flex_none())
                    .child(div().flex_1().min_w_0().child(self.bar.clone()))
            }
        }

        init_ui(cx);
        let server = RedisServer {
            name: "prod-status-bar".into(),
            host: "127.0.0.1".into(),
            port: 6379,
            write_lock: Some(true),
            ..Default::default()
        };
        let guard = register_test_server(server, ScriptedRespCarrier::standalone("7.2.4"));
        let server_id = guard.server_id().to_string();

        let server_state = cx.new(|_| ZedisServerState::default());
        let mut bar_entity = None;
        let window_width = px(960.);
        let window_handle = cx.open_window(size(window_width, px(260.)), |window, cx| {
            let bar = cx.new(|cx| ZedisStatusBar::new(server_state.clone(), window, cx));
            bar_entity = Some(bar.clone());
            let shell = cx.new(|_| ShellWithCollapsedSidebar { bar });
            Root::new(shell, window, cx)
        });
        let handle: AnyWindowHandle = window_handle.into();
        cx.run_until_parked();

        let db_server_id: SharedString = server_id.clone().into();
        server_state.update(cx, |state, cx| {
            state.select(server_id.into(), 0, cx);
            state.set_access_mode_for_test(AccessMode::SafeMode);
            cx.emit(ServerEvent::ServerInfoUpdated);
        });
        cx.run_until_parked();

        let bar = bar_entity.expect("bar built");
        cx.update_window(handle, |_, window, cx| {
            bar.update(cx, |bar, cx| {
                bar.seed_db_for_test(
                    TestDbOverride {
                        server_id: db_server_id,
                        db: 0,
                        databases: 16,
                        databases_known: true,
                        is_cluster: false,
                        keyspace: HashMap::new(),
                    },
                    window,
                    cx,
                );
            });
        })
        .expect("seed status bar db");
        bar.update(cx, |bar, cx| {
            bar.state.server_state.health = ConnectionHealth::Connected;
            bar.state.server_state.latency = ("1ms".into(), healthy_color(false));
            bar.state.server_state.used_memory = "1.2 MiB".into();
            bar.state.server_state.clients = "4".into();
            bar.state.server_state.slow_log_tips = "0".into();
            bar.state.server_state.size = "100,032/100,032".into();
            bar.state.server_state.nodes = "1 / 0".into();
            bar.state.server_state.show_nodes = true;
            cx.notify();
        });
        cx.run_until_parked();

        // Write-locked: renders "Locked" chip (not "Read-only") and stays unclipped at 960px / 20px font.
        cx.update(|cx| {
            Theme::update(cx, |theme| theme.font_size = px(20.));
            cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
                state.set_sidebar_collapsed(true);
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("zedis-status-bar-server-toggle-readonly").disabled(), None);
            assert_eq!(
                window.find("zedis-status-bar-server-toggle-readonly").label(),
                Some(i18n_status_bar(cx, "locked_chip").as_ref())
            );
            let slow = window.find("zedis-status-bar-server-slow-logs").bounds();
            let clients = window.find("zedis-status-bar-clients").bounds();
            assert!(slow.right() <= window_width, "slow clipped: {slow:?}");
            assert!(clients.right() <= slow.left(), "clients overlaps slow");
        })
        .expect("write-locked narrow 20px check");

        // Tools menu explains write lock instead of "Disabled in read-only mode".
        let (_, groups) = walk_tools_menu(cx, handle);
        let import_label = groups[2]
            .iter()
            .find(|item| item.starts_with("Import keys…"))
            .expect("Import keys item present");
        assert!(
            import_label.contains("Writes are locked"),
            "expected write-locked wording in Tools menu: {import_label}"
        );

        // Clicking the Locked chip opens unlock confirm; confirming unlocks to "15 min", and clicking again relocks.
        cx.update_window(handle, |_, window, cx| {
            window.set_rem_size(px(DEFAULT_UI_FONT_SIZE));
            window.render_frame(cx);
            window.click("zedis-status-bar-server-toggle-readonly", cx);
        })
        .expect("click Locked chip");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx), "Locked chip opens unlock confirm");
            window.within("dialog").click("ok", cx);
        })
        .expect("confirm unlock");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(!server_state.read(cx).is_write_locked());
            assert_eq!(
                window.find("zedis-status-bar-server-toggle-readonly").label(),
                Some("15 min")
            );
            window.click("zedis-status-bar-server-toggle-readonly", cx);
        })
        .expect("relock early");
        cx.run_until_parked();
        assert!(server_state.read_with(cx, |state, _| state.is_write_locked()));

        // StrictReadOnly: disabled "Read-only" indicator (NOT "Locked"), even at 20px font & dark mode.
        server_state.update(cx, |state, cx| {
            state.set_access_mode_for_test(AccessMode::StrictReadOnly);
            cx.emit(ServerEvent::ServerInfoUpdated);
        });
        cx.update(|cx| {
            Theme::change(ThemeMode::Dark, None, cx);
            Theme::update(cx, |theme| theme.font_size = px(20.));
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("zedis-status-bar-server-toggle-readonly").disabled(),
                Some(true)
            );
            assert_eq!(
                window.find("zedis-status-bar-server-toggle-readonly").label(),
                Some(i18n_status_bar(cx, "readonly_chip").as_ref())
            );
            let slow = window.find("zedis-status-bar-server-slow-logs").bounds();
            assert!(slow.right() <= window_width, "slow clipped under strict ro: {slow:?}");
        })
        .expect("strict read-only check");
    }
}
