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

use crate::states::{command_status_label, i18n_features, i18n_trash, i18n_troubleshoot};
use crate::{
    connection::{
        CommandStatus, DangerKind, KillTarget, RedisClientDescription, ServerCommand, ServerFeatures, ServerFlavor,
        WRITE_UNLOCK_SECS, get_server,
    },
    constants::STATUS_BAR_HEIGHT,
    helpers::{
        client_counts, format_lag_bytes, get_mono_font_family, group_thousands, healthy_color, kills_runaway_scripts,
        pacing, resolve_tag_chip, saves_files, with_hot_key,
    },
    states::{
        ConnectionErrorKind, ConnectionHealth, ErrorMessage, RedisKeySpaceStats, ReplicaInfo, ServerEvent,
        ServerToolsAction, ServerView, ZedisGlobalStore, ZedisServerState, content_area_width, i18n_acl,
        i18n_clients_manager, i18n_common, i18n_config_editor, i18n_functions, i18n_hotkeys, i18n_key_tree,
        i18n_keyspace_notifications, i18n_lua_scripts, i18n_memory_analysis, i18n_metrics, i18n_monitor,
        i18n_persistence, i18n_search, i18n_sidebar, i18n_slowlog_editor, i18n_status_bar, i18n_timeseries,
        i18n_topology, i18n_value_search,
    },
    views::{confirm_dangerous_command, open_connection_diagnostics},
};
use gpui::{
    Anchor, App, ClipboardItem, Entity, Hsla, MouseButton, Pixels, SharedString, Subscription, Task, Window, div,
    prelude::*, rems,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::SelectableText;
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, IndexPath, Sizable, StyledExt, WindowExt,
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
use std::{collections::HashMap, sync::Arc, time::Duration};
use tracing::{debug, info};
use zedis_ui::ZedisDivider;

mod server_status;
mod telemetry;
mod tools_menu;

pub(crate) use server_status::product_line;
use server_status::{format_nodes, format_nodes_description};
use telemetry::format_latency;
use tools_menu::ToolsMenuGates;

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

// --- Local State ---

/// Make `db` the database select's committed choice, unless it already is.
///
/// `set_items` swaps the rows and nothing else. A choice made while there
/// were none — the first build, the moment after a server switch — stays
/// empty, and the trigger still reads "DB: n" off the list's cursor; Esc then
/// puts that cursor back on the (empty) committed choice and the trigger goes
/// blank. Not re-applied when it already matches: the rows are rebuilt
/// whenever a key count changes, and that would pull the cursor back under a
/// user moving it through the open menu.
fn commit_selected_db(
    state: &mut SelectState<Vec<DbInfo>>,
    db: usize,
    window: &mut Window,
    cx: &mut Context<SelectState<Vec<DbInfo>>>,
) {
    if state.selected_value() != Some(&db) {
        state.set_selected_index(Some(IndexPath::new(db)), window, cx);
    }
}

/// The content width from which the bar names its counts ("0 / 2 clients"
/// rather than "0 / 2" beside an icon).
const UNITS_MIN_WIDTH: f32 = 1020.;
/// The content width from which the link chip says "Connected" beside its icon.
const LINK_LABEL_MIN_WIDTH: f32 = 810.;
/// Below this effective content width (e.g. minimum 960px window with expanded
/// sidebar or large UI font), drop secondary telemetry chips (clients / slowlog)
/// so nothing is clipped at the window edge.
const ALL_METRICS_MIN_WIDTH: f32 = 770.;

/// What the bar has room for, from the most to the least. A bar that has to
/// stay one line gives things up in this order, and whole: first the words
/// beside its counts, then the link chip lets its word go and keeps its icon,
/// then secondary telemetry chips yield — never half of something cut by the
/// window's edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum BarFit {
    Full,
    NoUnits,
    LinkIconOnly,
    CompactTelemetry,
}

impl BarFit {
    fn for_width(width: f32, rem_px: f32) -> Self {
        let effective_width = width * (16.0 / rem_px.max(12.0));
        if effective_width >= UNITS_MIN_WIDTH {
            BarFit::Full
        } else if effective_width >= LINK_LABEL_MIN_WIDTH {
            BarFit::NoUnits
        } else if effective_width >= ALL_METRICS_MIN_WIDTH {
            BarFit::LinkIconOnly
        } else {
            BarFit::CompactTelemetry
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
    nodes: SharedString,
    scan_finished: bool,
    nodes_description: SharedString,
    slow_log_tips: SharedString,
    tag: SharedString,
    /// Stored tag color *preset key* (e.g. `magenta`), resolved to
    /// mode-aware chip colors at render time.
    tag_color_key: Option<String>,
    /// True when the server carries a high-risk tag (e.g. `Prod`), whose pill
    /// is already elevated into the title bar.
    is_high_risk: bool,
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

/// DB-dropdown row geometry in `rems`, shared by the row renderer and the
/// menu-width calculation so they scale together with UI font size.
const DB_MENU_CHAR_REMS: f32 = 0.56;
/// Fixed label column ("DB: 15" = 6 mono chars) so the counts line up.
const DB_LABEL_COL_REMS: f32 = 3.5;

#[derive(Debug, Clone)]
struct DbInfo {
    label: SharedString,
    db: usize,
    /// Key count from the heartbeat's `INFO keyspace` (0 = empty or not
    /// yet sampled) — rendered as a muted figure beside the label so the
    /// dropdown answers "which db has the keys?" without switching.
    keys: u64,
}

impl SelectItem for DbInfo {
    type Value = usize;
    fn title(&self) -> SharedString {
        self.label.clone()
    }
    fn value(&self) -> &Self::Value {
        &self.db
    }
    // Dropdown row only — the trigger falls back to `title()` and stays
    // a compact "DB: n".
    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        h_flex()
            .gap_3()
            // Fixed label column so the counts line up (mono font cascades
            // from the status bar).
            .child(div().min_w(rems(DB_LABEL_COL_REMS)).child(self.label.clone()))
            .when(self.keys > 0, |this| {
                this.child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(SharedString::from(group_thousands(self.keys))),
                )
            })
    }
}

/// Map the `INFO keyspace` section (`"db0"` → stats) onto a dense per-db
/// key-count vec of length `databases` (missing dbs are empty ⇒ 0).
fn keyspace_key_counts(keyspace: &HashMap<String, RedisKeySpaceStats>, databases: usize) -> Vec<u64> {
    let mut counts = vec![0u64; databases];
    for (name, stats) in keyspace {
        if let Some(db) = name.strip_prefix("db").and_then(|s| s.parse::<usize>().ok())
            && db < counts.len()
        {
            counts[db] = stats.keys;
        }
    }
    counts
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

    db_state: Entity<SelectState<Vec<DbInfo>>>,
    /// The database list is open — from the press on its trigger until the
    /// select reports a choice or a dismissal. The trigger's tooltip is
    /// held back meanwhile: it opened over the bottom rows of the list.
    db_menu_open: bool,
    should_reset_db: Option<bool>,
    should_rebuild_db_items: Option<usize>,
    server_state: Entity<ZedisServerState>,
    heartbeat_task: Option<Task<()>>,
    databases: usize,
    /// Latest per-db key counts (index = db) from `INFO keyspace`; a change
    /// triggers a db-item rebuild so the dropdown shows fresh counts.
    db_key_counts: Vec<u64>,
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
                    this.readonly = server_state.read(cx).readonly();
                    let databases = server_state.read(cx).databases();
                    if this.databases != databases {
                        this.databases = databases;
                        this.should_rebuild_db_items = Some(databases);
                    }
                    server_state.update(cx, |state, cx| {
                        state.refresh_redis_info(cx);
                    });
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
                _ => {
                    return;
                }
            }
            cx.notify();
        }));

        let db_state = cx.new(|cx| SelectState::new(vec![], Some(IndexPath::new(0)), window, cx));
        subscriptions.push(cx.subscribe_in(
            &db_state,
            window,
            |view, _state, event: &SelectEvent<Vec<DbInfo>>, _window, cx| match event {
                SelectEvent::Confirm(value) => {
                    // A choice or a dismissal: either way the list is closed.
                    view.db_menu_open = false;
                    cx.notify();
                    let Some(db) = *value else {
                        return;
                    };
                    let server_id = view.server_state.read(cx).server_id().to_string();
                    cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                        store.update(cx, |state, cx| {
                            state.set_selected_server((server_id, db), cx);
                        });
                    });
                }
            },
        ));

        let readonly = server_state.read(cx).readonly();
        let databases = server_state.read(cx).databases();

        let mut this = Self {
            databases,
            db_key_counts: Vec::new(),
            should_rebuild_db_items: Some(databases),
            heartbeat_task: None,
            db_state,
            db_menu_open: false,
            should_reset_db: None,
            server_state: server_state.clone(),
            _subscriptions: subscriptions,
            state: StatusBarState { ..Default::default() },
            readonly,
        };
        this.fill_state(server_state.clone(), cx);
        this.start_heartbeat(server_state, cx);

        info!("Creating new status bar view");
        this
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
        self.should_reset_db = Some(true);
        // Drop the previous server's key counts right away — the new
        // server's arrive with its first heartbeat INFO.
        if !self.db_key_counts.is_empty() {
            self.db_key_counts.clear();
            self.should_rebuild_db_items = Some(self.databases);
        }
        self.state.error = None;
    }
    fn fill_state(&mut self, server_state: Entity<ZedisServerState>, cx: &Context<Self>) {
        let state = server_state.read(cx);
        let Some(redis_info) = state.redis_info() else {
            return;
        };
        let clients = if redis_info.metrics.connected_clients == 0 {
            "--".to_string()
        } else {
            client_counts(redis_info.metrics.connected_clients, redis_info.metrics.blocked_clients)
        };
        let used_memory = if redis_info.metrics.used_memory == 0 {
            "--".to_string()
        } else {
            humansize::format_size(
                redis_info.metrics.used_memory,
                humansize::FormatSizeOptions::default().decimal_places(0),
            )
        };

        let slow_log_tips = format!(
            "{} / {}",
            group_thousands(state.last_slow_log_count() as u64),
            group_thousands(state.slow_logs().len() as u64)
        )
        .into();
        let tag = self.state.server_state.tag.clone();
        let tag_color_key = self.state.server_state.tag_color_key.clone();
        let is_high_risk = self.state.server_state.is_high_risk;
        let supports_search = state.supports_search();
        let supports_acl = state.supports_acl();
        let supports_functions = state.supports_functions();
        let supports_topology = state.supports_topology();
        self.state.server_state = StatusBarServerState {
            server_id: state.server_id().to_string().into(),
            size: format_size(state.dbsize(), state.listed_count()),
            latency: format_latency(Some(Duration::from_millis(redis_info.metrics.latency_ms)), cx),
            health: state.connection_health(),
            last_connection_error: state.last_connection_error(),
            used_memory: used_memory.into(),
            clients: clients.into(),
            nodes: {
                // Node discovery only lists replicas for Cluster; on plain
                // master-replica (and Sentinel) splice in the count the
                // heartbeat's `INFO replication` reports, so the chip
                // agrees with the tooltip's replica lines.
                let (masters, discovered_replicas) = state.nodes();
                let replica_count = if discovered_replicas == 0 {
                    redis_info.replicas.len()
                } else {
                    discovered_replicas
                };
                format_nodes((masters, replica_count))
            },
            scan_finished: state.scan_completed(),
            slow_log_tips,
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
            supports_search,
            supports_acl,
            supports_functions,
            supports_topology,
            is_replica: redis_info.meta.role == "slave",
            features: state.features(),
            active_alert_count: state.active_alerts().len(),
        };
        // Per-db key counts for the DB dropdown (#116). Rebuild the select
        // items only on an actual change so the 2s heartbeat doesn't churn
        // the dropdown state.
        let db_key_counts = keyspace_key_counts(&redis_info.keyspace, self.databases);
        if self.db_key_counts != db_key_counts {
            self.db_key_counts = db_key_counts;
            self.should_rebuild_db_items = Some(self.databases);
        }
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

    /// Whether the bar is wide enough to say what its counts are. Three
    /// bare "n / m" pairs beside three icons were only readable to someone
    /// who already knew them; the words go away again where they would push
    /// the rest of the bar out of the window.
    fn shows_units(&self, window: &Window, cx: &App) -> bool {
        self.bar_fit(window, cx) == BarFit::Full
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

impl Render for ZedisStatusBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        debug!("render status bar view");
        if self.state.server_state.server_id.is_empty() {
            return h_flex();
        }
        if let Some(true) = self.should_reset_db.take() {
            let db = cx
                .global::<ZedisGlobalStore>()
                .read(cx)
                .selected_server()
                .map(|(_, db)| *db)
                .unwrap_or_default();
            self.db_state.update(cx, |state, cx| {
                state.set_selected_index(Some(IndexPath::new(db)), window, cx);
            });
        }
        if let Some(databases) = self.should_rebuild_db_items.take() {
            let db_items = (0..databases)
                .map(|db| DbInfo {
                    label: format!("DB: {}", db).into(),
                    db,
                    keys: self.db_key_counts.get(db).copied().unwrap_or(0),
                })
                .collect::<Vec<_>>();
            let db = cx
                .global::<ZedisGlobalStore>()
                .read(cx)
                .selected_server()
                .map(|(_, db)| *db)
                .unwrap_or_default();
            self.db_state.update(cx, |state, cx| {
                state.set_items(db_items, window, cx);
                commit_selected_db(state, db, window, cx);
            });
        }
        let health_live = self.live_health_announcement(cx);
        let error_live = self.live_error_announcement();
        let status_text = cx.theme().muted_foreground;
        h_flex()
            .relative()
            .items_center()
            .w_full()
            .h(STATUS_BAR_HEIGHT)
            .text_sm()
            // Monospace for the whole bar — cascades to every child label /
            // button / select text (icons are SVGs, unaffected).
            .font_family(get_mono_font_family())
            .px_3()
            .gap_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .text_color(status_text)
            // Left: connection context (env tag · DB · readonly · tools | keyspace).
            .child(self.render_server_status(window, cx))
            // Middle: flexible spacer; also right-aligns any error text and
            // pushes the telemetry cluster to the far right (matches the design).
            .child(self.render_errors(window, cx))
            // Right: telemetry (Connected · metrics).
            .child(self.render_telemetry(window, cx))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_ui;
    use gpui::{AnyWindowHandle, ElementId, Role, TestAppContext, px, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::{TestQueryExt, TestWindowExt};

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
                    "Pub/Sub mode",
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

    fn db_rows(count: usize) -> Vec<DbInfo> {
        (0..count)
            .map(|db| DbInfo {
                label: format!("DB: {db}").into(),
                db,
                keys: 0,
            })
            .collect()
    }

    /// The order the status bar builds its database select in: created
    /// empty, told which database is open before the rows arrive, then given
    /// them. Esc puts the list's cursor back on the committed choice, so an
    /// empty one blanked the trigger.
    #[gpui::test]
    fn the_open_database_is_committed_once_the_rows_arrive(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let window = cx.add_empty_window();
        window.update(|window, cx| {
            let select = cx.new(|cx| SelectState::new(Vec::<DbInfo>::new(), Some(IndexPath::new(0)), window, cx));
            select.update(cx, |state, cx| {
                state.set_selected_index(Some(IndexPath::new(2)), window, cx);
                state.set_items(db_rows(4), window, cx);
                assert_eq!(state.selected_value(), None, "set_items commits nothing by itself");

                commit_selected_db(state, 2, window, cx);
                assert_eq!(state.selected_value(), Some(&2));
                assert_eq!(state.selected_index(cx), Some(IndexPath::new(2)));

                // New key counts rebuild the rows; the choice stands.
                state.set_items(db_rows(4), window, cx);
                commit_selected_db(state, 2, window, cx);
                assert_eq!(state.selected_value(), Some(&2));
            });
        });
    }

    #[test]
    fn format_size_groups_both_counts() {
        assert_eq!(format_size(Some(500_000), 10_535).as_ref(), "10,535/500,000");
        assert_eq!(format_size(None, 10_535).as_ref(), "--");
    }

    #[test]
    fn keyspace_key_counts_maps_dense_and_ignores_out_of_range() {
        let mut keyspace = HashMap::new();
        keyspace.insert(
            "db0".to_string(),
            RedisKeySpaceStats {
                keys: 42,
                ..Default::default()
            },
        );
        keyspace.insert(
            "db15".to_string(),
            RedisKeySpaceStats {
                keys: 7,
                ..Default::default()
            },
        );
        // Out of range for the configured db count — must not panic or land.
        keyspace.insert(
            "db99".to_string(),
            RedisKeySpaceStats {
                keys: 1,
                ..Default::default()
            },
        );
        // Not a keyspace line shape — ignored.
        keyspace.insert("dbx".to_string(), RedisKeySpaceStats::default());

        let counts = keyspace_key_counts(&keyspace, 16);
        assert_eq!(counts.len(), 16);
        assert_eq!(counts[0], 42);
        assert_eq!(counts[15], 7);
        // Every db INFO didn't mention is empty.
        assert!(counts[1..15].iter().all(|&c| c == 0));

        assert!(keyspace_key_counts(&keyspace, 0).is_empty());
    }

    /// The bar gives things up one at a time as the content narrows, in one
    /// order, and later with the editor's controls on it than without. The
    /// default window (1020 of content) used to cut "Viewer: Auto" at its
    /// edge; there the editor's controls are folded into one button.
    #[test]
    fn the_bar_gives_things_up_in_order_as_it_narrows() {
        let fit = |width: f32| BarFit::for_width(width, 16.0);
        assert_eq!(fit(1020.), BarFit::Full);
        assert_eq!(fit(900.), BarFit::NoUnits);
        assert_eq!(fit(780.), BarFit::LinkIconOnly);
        assert_eq!(fit(720.), BarFit::CompactTelemetry);
        // Larger UI font scales down effective width so controls fold sooner.
        assert_eq!(BarFit::for_width(1020., 20.0), BarFit::NoUnits);
        assert_eq!(BarFit::for_width(1000., 20.0), BarFit::LinkIconOnly);
        assert_eq!(BarFit::for_width(900., 20.0), BarFit::CompactTelemetry);
        // Narrower never shows more.
        let mut last = BarFit::Full;
        for width in (600..1500).rev().step_by(10) {
            let step = fit(width as f32);
            assert!(step >= last, "{width}");
            last = step;
        }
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
}
