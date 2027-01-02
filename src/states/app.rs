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

#[cfg(not(target_family = "wasm"))]
use crate::connection::{
    DEFAULT_CONNECTION_TIMEOUT, DEFAULT_RESPONSE_TIMEOUT, set_redis_connection_timeout, set_redis_response_timeout,
};
use crate::connection::{
    DEFAULT_KEY_SCAN_COUNT, MAX_KEY_SCAN_COUNT, MIN_KEY_SCAN_COUNT, RedisServer, ReplyFormat, get_server, get_servers,
    save_servers,
};
use crate::constants::effective_sidebar_width;
use crate::error::Error;
#[cfg(not(target_family = "wasm"))]
use crate::helpers::set_configured_proxy;
#[cfg(any(not(target_family = "wasm"), test))]
use crate::helpers::{ConfigRecovery, load_config_with_recovery};
use crate::helpers::{DEFAULT_DATE_FORMAT, TimeZonePref};
use crate::helpers::{
    DEFAULT_EDITOR_FONT_SIZE, DEFAULT_UI_FONT_SIZE, EDITOR_FONT_SIZE_MAX, EDITOR_FONT_SIZE_MIN, UpdateInfo,
    effective_key_tree_width,
};
use crate::startup::is_nightly_build;
use crate::states::i18n_common;
use gpui::{Action, App, AppContext, Bounds, Context, Entity, EventEmitter, Global, Pixels, SharedString, Window, px};
use gpui_kit::component::ThemeMode;
use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use std::collections::HashMap;
#[cfg(any(not(target_family = "wasm"), test))]
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;
use sys_locale::get_locale;
use tracing::{error, warn};
use uuid::Uuid;

type Result<T, E = Error> = std::result::Result<T, E>;

// Submodules organize route definitions, tool catalog, persistence lifetimes,
// display preferences, user preferences, workspace session, server operations,
// and updater state while keeping a unified `states::app` surface.
mod catalog;
mod persistence;
mod prefs;
mod route;
mod servers;
mod updates;
mod user_prefs;
mod workspace_session;

pub use catalog::{
    MenuToolEntry, PaletteActionEntry, PaletteViewEntry, SidebarPanelMeta, ToolCatalog, ToolGateSnapshot, ToolGroup,
    ToolMenuPlacement, ToolVerdict,
};
#[cfg(not(target_family = "wasm"))]
use persistence::app_state_path;
pub use persistence::{
    content_area_width, dialog_button_props, escalate_dangerous_body, flush_app_state_on_quit, save_app_state,
    save_session_state, update_app_state_and_save, update_app_state_and_save_debounced,
    update_app_state_and_save_quiet, update_app_state_and_save_quiet_debounced, update_session_and_save,
    update_session_and_save_quiet, update_session_and_save_quiet_debounced,
};
use persistence::{seal_secret, timeout_text, to_state_toml, unseal_secret};
pub use prefs::{RowDensity, SidebarShortcut};
pub use route::{MetricsTab, Route, ServerView};
pub use servers::default_server_name;
pub use user_prefs::UserPreferences;
use workspace_session::PendingSessionRestore;
pub use workspace_session::{MAX_WORKSPACE_TABS, ReadySessionRestore, WorkspaceSession};

/// Flip the sidebar's collapsed/expanded state in the global store and
/// persist the change to the workspace session.
pub fn toggle_sidebar_collapsed_and_save(cx: &mut App) {
    let next = !cx.global::<ZedisGlobalStore>().read(cx).sidebar_collapsed();
    cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
        state.set_sidebar_collapsed(next);
        cx.notify();
    });
    update_session_and_save(cx, "toggle_sidebar_collapsed", move |state, _| {
        state.set_sidebar_collapsed(next);
    });
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum FontSize {
    Small,
    #[default]
    Medium,
    Large,
}
impl FontSize {
    pub fn to_pixels(self) -> Option<f32> {
        match self {
            FontSize::Small => Some(14.0),
            FontSize::Medium => None,
            FontSize::Large => Some(18.0),
        }
    }
}

/// Theme selection actions for the settings menu
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum ThemeAction {
    /// Light theme mode
    Light,
    /// Dark theme mode
    Dark,
    /// Follow system theme
    System,
}

/// Apply a named theme from the registry (carries the theme's name, e.g.
/// "Ayu Dark"). Dispatched from the title-bar theme menu.
#[derive(Clone, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub struct SelectThemeAction {
    pub name: String,
}

/// Locale/language selection actions for the settings menu
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum LocaleAction {
    /// English language
    En,
    /// Simplified Chinese language
    Zh,
    /// Traditional Chinese language
    ZhTw,
    /// Japanese language
    Ja,
    /// Korean language
    Ko,
    /// Russian language
    Ru,
    /// Portuguese language
    Pt,
    /// German language
    De,
    /// French language
    Fr,
    /// Spanish language
    Es,
}

#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum SettingsAction {
    Editor,
    Protos,
    Scripts,
}

/// Server-scoped tools that open a sub-route or server dialog/window.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum ServerToolsAction {
    Metrics,
    MemoryAnalysis,
    Clients,
    Slowlog,
    Monitor,
    Config,
    Acl,
    Search,
    Functions,
    LuaScripts,
    Persistence,
    KeyspaceNotifications,
    Topology,
    Hotkeys,
    ValueSearch,
    TimeSeriesExplorer,
    /// Opens the local recycle-bin dialog (soft-deleted keys).
    Trash,
    /// Opens the key dump import window/dialog for the current server / db.
    ImportKeys,
    /// Opens the export window/download for loaded keys in the active tree.
    ExportKeys,
    /// Compare the keys under a prefix with another server / db.
    CompareKeys,
    /// Switches to the Pub/Sub panel on the active connection.
    Pubsub,
    /// `FLUSHDB` on the active connection.
    FlushDb,
    /// `FLUSHALL` on the active connection.
    FlushAll,
    /// The probed command matrix for the active connection.
    Capabilities,
    /// A troubleshooting report of the active connection (ADR 19).
    TroubleshootingReport,
}

/// How the editor opens a JSON value: as its text, or as a tree.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum JsonView {
    #[default]
    Text,
    Tree,
}

impl JsonView {
    pub const ALL: [JsonView; 2] = [JsonView::Text, JsonView::Tree];

    pub fn from_name(name: &str) -> Self {
        match name {
            "tree" => JsonView::Tree,
            _ => JsonView::Text,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            JsonView::Text => "text",
            JsonView::Tree => "tree",
        }
    }
}

const LIGHT_THEME_MODE: &str = "light";
const DARK_THEME_MODE: &str = "dark";

/// Route query key that asks the connections page to open one entry's form.
pub const EDIT_SERVER_QUERY: &str = "edit";
/// Route query key that asks the connections page to clone one entry.
pub const CLONE_SERVER_QUERY: &str = "clone";
/// One-time onboarding hint keys (`dismissed_hints`).
pub const HINT_EDITOR_GUIDE: &str = "editor_guide";
pub const HINT_TOPOLOGY: &str = "topology";
pub const HINT_MEMORY_ANALYSIS: &str = "memory_analysis";

/// Notification category for user feedback
#[derive(Clone, PartialEq, Debug, Deserialize, JsonSchema, Default)]
pub enum NotificationCategory {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

/// Notification action that can be triggered in the UI
#[derive(Clone, PartialEq, Debug, Deserialize, JsonSchema, Action, Default)]
pub struct NotificationAction {
    pub title: Option<SharedString>,
    pub category: NotificationCategory,
    pub message: SharedString,
}

impl NotificationAction {
    pub fn new_info(message: SharedString) -> Self {
        Self {
            category: NotificationCategory::Info,
            message,
            ..Default::default()
        }
    }

    pub fn new_success(message: SharedString) -> Self {
        Self {
            category: NotificationCategory::Success,
            message,
            ..Default::default()
        }
    }

    pub fn new_warning(message: SharedString) -> Self {
        Self {
            category: NotificationCategory::Warning,
            message,
            ..Default::default()
        }
    }

    pub fn new_error(message: SharedString) -> Self {
        Self {
            category: NotificationCategory::Error,
            message,
            ..Default::default()
        }
    }

    pub fn with_title(mut self, title: SharedString) -> Self {
        self.title = Some(title);
        self
    }
}

/// Which entry the connection form should open for (without altering the
/// active route).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerFormRequest {
    New,
    Edit(SharedString),
    Clone(SharedString),
}

pub enum GlobalEvent {
    /// A notification has been emitted.
    Notification(NotificationAction),
    /// User selected a different server
    ServerSelected(SharedString, usize),
    /// Ask the workspace root to open or reveal a connection tab.
    ServerOpenInNewTab(SharedString, usize, bool),
    /// Ask the workspace root to focus an alerting server's Metrics Overview
    /// while preserving any open tab, its live DB, and active alerts.
    OpenServerMetrics(SharedString),
    /// Open the Add / Edit / Clone server form modal over the active view.
    OpenServerForm(ServerFormRequest),
    /// Server list config has been modified (add/remove/edit) or loaded.
    ServerListUpdated,
    /// Route has been changed.
    RouteChanged(Route),
    /// Row density preference changed in Settings.
    RowDensityChanged(RowDensity),
    /// Slow-log "show this app's own commands" filter changed.
    SlowlogShowOwnChanged(bool),
    /// Update availability changed.
    UpdateAvailable,
    /// Installer download progress changed.
    UpdateDownloadProgress,
    /// Active server alert counts changed.
    AlertsUpdated,
    /// Persisted "View as" key-pattern rules changed (created/updated/deleted).
    ViewAsRulesChanged,
    /// In the browser: page data refreshed from the bridge (ADR 17).
    PageDataRefreshed {
        key_notes_of: Vec<String>,
        rows: bool,
        scripts: bool,
        protos: bool,
        view_as_rules: bool,
    },
}

const MAX_WINDOW_PLACEMENTS: usize = 8;

/// A window placement anchored to a specific display.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowPlacement {
    pub display_uuid: String,
    pub bounds: Bounds<Pixels>,
    #[serde(default)]
    pub maximized: bool,
}

/// Persisted scope of the multi-database search palette.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub enum MultiSearchScope {
    #[default]
    #[serde(alias = "ActiveTab")]
    OpenTabs,
    Group(String),
    Servers(Vec<String>),
}

/// Application state partitioned internally into portable [`UserPreferences`],
/// device/browser-local [`WorkspaceSession`], desktop-only host fields, and
/// runtime state. Flattened serialization keeps desktop `zedis.toml` identical
/// across releases while allowing the web build to store each lifetime separately.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ZedisAppState {
    #[serde(skip)]
    route: Route,
    #[serde(skip)]
    query: Option<HashMap<String, String>>,
    #[serde(flatten)]
    pub(super) prefs: UserPreferences,
    #[serde(flatten)]
    pub(super) session: WorkspaceSession,
    // Desktop-only persisted fields (excluded on web `UserPreferences` sync).
    ai_api_key: Option<String>,
    http_proxy: Option<String>,
    last_update_check: Option<i64>,
    skipped_version: Option<String>,
    #[serde(default)]
    last_seen_version: Option<String>,
    bounds: Option<Bounds<Pixels>>,
    #[serde(default)]
    window_placements: Vec<WindowPlacement>,
    // Runtime-only fields.
    #[serde(skip)]
    multi_search_pending_key: Option<(String, usize, String)>,
    #[serde(skip)]
    pending_metrics_tab: Option<MetricsTab>,
    #[serde(skip)]
    sidebar_auto_collapsed: bool,
    #[serde(skip)]
    available_update: Option<UpdateInfo>,
    #[serde(skip)]
    download_progress: Option<(u64, u64)>,
    #[serde(skip)]
    update_checking: bool,
    #[serde(skip)]
    update_prompt_open: bool,
    #[serde(skip)]
    servers_ready: bool,
    #[serde(skip)]
    pending_restore: Option<PendingSessionRestore>,
    #[serde(skip)]
    ready_restore: Option<ReadySessionRestore>,
    #[cfg(test)]
    #[serde(skip)]
    test_state_path: Option<PathBuf>,
}

impl EventEmitter<GlobalEvent> for ZedisAppState {}

#[derive(Debug, Clone)]
pub struct ZedisGlobalStore {
    app_state: Entity<ZedisAppState>,
}

impl ZedisGlobalStore {
    pub fn new(app_state: Entity<ZedisAppState>) -> Self {
        Self { app_state }
    }
    pub fn state(&self) -> Entity<ZedisAppState> {
        self.app_state.clone()
    }
    pub fn update<R, C: AppContext>(
        &self,
        cx: &mut C,
        update: impl FnOnce(&mut ZedisAppState, &mut Context<ZedisAppState>) -> R,
    ) -> R {
        self.app_state.update(cx, update)
    }
    pub fn read<'a>(&self, cx: &'a App) -> &'a ZedisAppState {
        self.app_state.read(cx)
    }
}

impl Global for ZedisGlobalStore {}

/// The bundled UI locales — one `locales/<lang>.toml` each.
pub const SUPPORTED_LOCALES: [&str; 10] = ["en", "zh", "zh-TW", "de", "es", "fr", "ja", "ko", "pt", "ru"];

/// The bundled locale for an OS language tag.
pub fn language_from_system_locale(tag: Option<&str>) -> &'static str {
    let base = tag
        .unwrap_or_default()
        .trim()
        .split(['.', '@'])
        .next()
        .unwrap_or_default();
    let mut parts = base.split(['-', '_']).filter(|s| !s.is_empty());
    let Some(primary) = parts.next() else {
        return "en";
    };
    let lang = primary.to_ascii_lowercase();
    if lang == "zh" {
        let is_traditional = parts.any(|sub| matches!(sub.to_ascii_lowercase().as_str(), "tw" | "hk" | "mo" | "hant"));
        return if is_traditional { "zh-TW" } else { "zh" };
    }
    SUPPORTED_LOCALES
        .iter()
        .copied()
        .find(|bundled| *bundled == lang)
        .unwrap_or("en")
}

/// The OS language as a bundled locale, read once per process.
fn system_language() -> &'static str {
    static LANGUAGE: OnceLock<&'static str> = OnceLock::new();
    LANGUAGE.get_or_init(|| language_from_system_locale(get_locale().as_deref()))
}

impl ZedisAppState {
    #[cfg(not(target_family = "wasm"))]
    pub fn try_new() -> Result<Self> {
        let path = app_state_path()?;
        Self::try_load_from(&path)
    }

    #[cfg(target_family = "wasm")]
    pub fn try_new() -> Result<Self> {
        persistence::try_new_web()
    }

    #[cfg(any(not(target_family = "wasm"), test))]
    pub(super) fn try_load_from(path: &Path) -> Result<Self> {
        let loaded = load_config_with_recovery(path, |text| toml::from_str::<Self>(text).map_err(|e| e.to_string()))?;
        match &loaded.recovery {
            Some(ConfigRecovery::RestoredFromBackup { corrupt_path, .. }) => {
                warn!(corrupt = %corrupt_path.display(), "zedis.toml was unreadable; restored from backup")
            }
            Some(ConfigRecovery::Reset { corrupt_path, .. }) => {
                error!(corrupt = %corrupt_path.display(), "zedis.toml was unreadable and no backup parsed; reset to defaults")
            }
            None => {}
        }
        let mut state = loaded.value.unwrap_or_default();
        state.finish_load(true);
        Ok(state)
    }

    /// Construct an app state from explicitly separated [`UserPreferences`] and
    /// [`WorkspaceSession`] values (used on the web build and in deferred-restore tests).
    pub fn from_parts(prefs: UserPreferences, session: WorkspaceSession, servers_ready: bool) -> Self {
        let mut state = Self {
            prefs,
            session,
            ..Default::default()
        };
        state.finish_load(servers_ready);
        state
    }

    fn finish_load(&mut self, servers_ready: bool) {
        if self.prefs.locale.as_deref().is_none_or(|l| l.trim().is_empty()) {
            self.prefs.locale = Some(system_language().to_string());
        }
        self.servers_ready = servers_ready;
        if !self.restore_session_on_startup() {
            self.session.selected_server = None;
            self.session.open_tabs.clear();
            self.session.route_token = Route::Home.as_str().to_string();
            self.pending_restore = None;
            self.ready_restore = None;
            self.pending_metrics_tab = None;
            self.route = Route::Home;
        } else if servers_ready {
            let (route, _, metrics_tab) = workspace_session::resolve_restored_route(
                &self.session.route_token,
                self.session.selected_server.as_ref(),
                |_, db| db,
                false,
            );
            self.pending_metrics_tab = metrics_tab;
            self.route = route;
            self.session.route_token = self.route.as_str().to_string();
        } else {
            if self.session.needs_deferred_restore() {
                self.pending_restore = Some(PendingSessionRestore {
                    open_tabs: self.session.open_tabs.clone(),
                    selected_server: self.session.selected_server.clone(),
                    route_token: self.session.route_token.clone(),
                    route_superseded: false,
                });
            }
            self.route = Route::app_from_name(&self.session.route_token).unwrap_or(Route::Home);
        }
        self.apply_native_timeouts();
    }

    #[cfg(not(target_family = "wasm"))]
    fn apply_native_timeouts(&self) {
        if let Some(redis_connection_timeout) = self.prefs.redis_connection_timeout.filter(|t| !t.is_zero()) {
            set_redis_connection_timeout(redis_connection_timeout);
        }
        if let Some(redis_response_timeout) = self.prefs.redis_response_timeout.filter(|t| !t.is_zero()) {
            set_redis_response_timeout(redis_response_timeout);
        }
    }

    #[cfg(target_family = "wasm")]
    fn apply_native_timeouts(&self) {}

    pub fn new() -> Self {
        Self {
            servers_ready: true,
            ..Default::default()
        }
    }

    pub fn content_width(&self) -> Option<Pixels> {
        let bounds = self.bounds?;
        let rem_size = px(self.font_rem_px().unwrap_or(DEFAULT_UI_FONT_SIZE));
        let content_area = (bounds.size.width - self.sidebar_px()).max(Pixels::ZERO);
        let (key_tree_width, _, _) = effective_key_tree_width(self.session.key_tree_width, rem_size, content_area);
        Some((content_area - key_tree_width).max(Pixels::ZERO))
    }

    /// The sidebar's *current* width.
    pub fn sidebar_px(&self) -> Pixels {
        let rem_size = px(self.font_rem_px().unwrap_or(DEFAULT_UI_FONT_SIZE));
        let viewport_width = self.bounds.map(|b| b.size.width).unwrap_or(Pixels::ZERO);
        effective_sidebar_width(
            self.sidebar_collapsed(),
            self.session.sidebar_width,
            rem_size,
            viewport_width,
        )
    }

    pub fn sidebar_auto_collapsed(&self) -> bool {
        self.sidebar_auto_collapsed
    }

    pub fn set_sidebar_auto_collapsed(&mut self, collapsed: bool) {
        self.sidebar_auto_collapsed = collapsed;
    }

    pub fn route(&self) -> Route {
        self.route.clone()
    }

    pub fn bounds(&self) -> Option<&Bounds<Pixels>> {
        self.bounds.as_ref()
    }

    pub fn set_bounds(&mut self, bounds: Bounds<Pixels>) {
        self.bounds = Some(bounds);
    }

    pub fn window_placements(&self) -> &[WindowPlacement] {
        &self.window_placements
    }

    pub fn upsert_window_placement(&mut self, mut placement: WindowPlacement) {
        if placement.maximized
            && let Some(previous) = self
                .window_placements
                .iter()
                .find(|p| p.display_uuid == placement.display_uuid)
        {
            placement.bounds = previous.bounds;
        }
        self.window_placements
            .retain(|p| p.display_uuid != placement.display_uuid);
        self.window_placements.insert(0, placement);
        self.window_placements.truncate(MAX_WINDOW_PLACEMENTS);
    }

    /// Persist navigation state in the background on the session lifetime.
    pub(super) fn persist_nav(&self, cx: &mut Context<Self>) {
        let snapshot = self.clone();
        cx.background_executor()
            .spawn(async move {
                if let Err(e) = save_session_state(&snapshot) {
                    error!(error = %e, "failed to persist route");
                }
            })
            .detach();
    }

    fn go_to_with_query(&mut self, route: Route, query: Option<HashMap<String, String>>, cx: &mut Context<Self>) {
        if self.route == route && self.query == query {
            if self.supersede_pending_restore_route() {
                self.session.route_token = route.as_str().to_string();
                if route == Route::Home {
                    self.session.selected_server = None;
                }
                cx.notify();
                self.persist_nav(cx);
            }
            return;
        }
        self.query = query;
        self.apply_route(route, cx);
        cx.notify();
        self.persist_nav(cx);
    }

    fn apply_route(&mut self, route: Route, cx: &mut Context<Self>) {
        if route.server().is_some() {
            self.cancel_pending_restore();
        } else {
            self.supersede_pending_restore_route();
            self.ready_restore = None;
            if route == Route::Home {
                self.session.selected_server = None;
            }
        }
        let prev_view = self.route.server_view();
        if route.server_view() != Some(ServerView::Metrics) {
            self.pending_metrics_tab = None;
        }
        self.session.route_token = route.as_str().to_string();
        self.route = route.clone();
        prefs::record_server_view_open(prev_view, &route, cx);
        if let Some((id, db)) = route.server() {
            let changed = self
                .session
                .selected_server
                .as_ref()
                .map(|(sid, sdb)| sid.as_str() != id.as_ref() || *sdb != db)
                .unwrap_or(true);
            if changed {
                self.session.last_db.insert(id.to_string(), db);
                self.session.selected_server = Some((id.to_string(), db));
                cx.emit(GlobalEvent::ServerSelected(id, db));
            }
        }
        cx.emit(GlobalEvent::RouteChanged(route));
    }

    pub fn go_to(&mut self, route: Route, cx: &mut Context<Self>) {
        self.go_to_with_query(route, None, cx);
    }

    pub fn go_with_query(&mut self, route: Route, query: HashMap<String, String>, cx: &mut Context<Self>) {
        self.go_to_with_query(route, Some(query), cx);
    }

    pub fn get_route_query(&self) -> Option<&HashMap<String, String>> {
        self.query.as_ref()
    }

    pub fn go_to_view(&mut self, view: ServerView, cx: &mut Context<Self>) {
        let conn = self.route.server().or_else(|| {
            self.session
                .selected_server
                .as_ref()
                .filter(|(id, _)| get_server(id).is_ok())
                .map(|(id, db)| (SharedString::from(id.clone()), *db))
        });
        let Some((id, db)) = conn else {
            warn!(view = view.as_str(), "no active server for view; ignoring");
            return;
        };
        self.go_to(Route::Server { id, db, view }, cx);
    }

    pub fn toggle_view(&mut self, view: ServerView, cx: &mut Context<Self>) {
        if self.route.server_view() == Some(view) {
            self.go_to_view(ServerView::Editor, cx);
        } else {
            if view == ServerView::Metrics {
                self.pending_metrics_tab = None;
            }
            self.go_to_view(view, cx);
        }
    }

    pub fn pending_metrics_tab(&self) -> Option<MetricsTab> {
        self.pending_metrics_tab
    }

    pub fn set_pending_metrics_tab(&mut self, tab: Option<MetricsTab>) {
        self.pending_metrics_tab = tab;
    }

    pub fn take_pending_metrics_tab(&mut self) -> Option<MetricsTab> {
        self.pending_metrics_tab.take()
    }

    pub fn go_to_metrics_tab(&mut self, tab: MetricsTab, cx: &mut Context<Self>) {
        let conn = self.route.server().or_else(|| {
            self.session
                .selected_server
                .as_ref()
                .filter(|(id, _)| get_server(id).is_ok())
                .map(|(id, db)| (SharedString::from(id.clone()), *db))
        });
        let Some((id, db)) = conn else {
            warn!(
                view = ServerView::Metrics.as_str(),
                "no active server for view; ignoring"
            );
            return;
        };
        self.pending_metrics_tab = Some(tab);
        self.query = None;
        self.apply_route(
            Route::Server {
                id,
                db,
                view: ServerView::Metrics,
            },
            cx,
        );
        cx.notify();
        self.persist_nav(cx);
    }

    pub fn activate(&mut self, route: Route, cx: &mut Context<Self>) {
        self.cancel_pending_restore();
        self.session.route_token = route.as_str().to_string();
        self.route = route.clone();
        if let Some((id, db)) = route.server() {
            self.session.last_db.insert(id.to_string(), db);
            self.session.selected_server = Some((id.to_string(), db));
            cx.emit(GlobalEvent::ServerSelected(id, db));
        }
        cx.emit(GlobalEvent::RouteChanged(route));
        cx.notify();
        self.persist_nav(cx);
    }

    pub fn set_multi_search_pending_key(&mut self, server_id: String, db: usize, key: String) {
        self.multi_search_pending_key = Some((server_id, db, key));
    }

    pub fn take_multi_search_pending_key(&mut self, server_id: &str, db: usize) -> Option<String> {
        match &self.multi_search_pending_key {
            Some((sid, sdb, _)) if sid == server_id && *sdb == db => {
                self.multi_search_pending_key.take().map(|(_, _, key)| key)
            }
            _ => None,
        }
    }

    pub fn redacted_toml(&self) -> Result<String> {
        let mut copy = self.clone();
        copy.ai_api_key = copy.ai_api_key.as_ref().map(|_| "<redacted>".to_string());
        copy.http_proxy = copy.http_proxy.as_ref().map(|_| "<redacted>".to_string());
        to_state_toml(&copy)
    }

    pub fn http_proxy(&self) -> String {
        self.http_proxy.as_deref().map(unseal_secret).unwrap_or_default()
    }

    pub fn set_http_proxy(&mut self, value: String) {
        let value = value.trim().to_string();
        #[cfg(not(target_family = "wasm"))]
        set_configured_proxy(&value);
        let stored = if value.contains('@') {
            seal_secret(&value)
        } else {
            value.clone()
        };
        self.http_proxy = if value.is_empty() { None } else { Some(stored) };
    }

    pub fn ai_api_key(&self) -> String {
        self.ai_api_key.as_deref().map(unseal_secret).unwrap_or_default()
    }

    pub fn set_ai_api_key(&mut self, api_key: String) {
        let api_key = api_key.trim();
        self.ai_api_key = if api_key.is_empty() {
            None
        } else {
            Some(seal_secret(api_key))
        };
    }
}

#[cfg(test)]
mod upgrade_fixtures {
    use super::*;
    use crate::constants::{SIDEBAR_COLLAPSED_WIDTH, SIDEBAR_WIDTH, sidebar_width};

    const V0_4_0: &str = include_str!("fixtures/zedis-v0.4.0.toml");
    const V0_6_0: &str = include_str!("fixtures/zedis-v0.6.0.toml");

    fn load(fixture: &str) -> ZedisAppState {
        toml::from_str(fixture).expect("an old zedis.toml must keep parsing")
    }

    #[test]
    fn a_timeout_reads_back_as_what_was_typed() {
        use std::time::Duration;
        assert_eq!(timeout_text(Duration::from_secs(10)), "10");
        assert_eq!(timeout_text(Duration::from_millis(500)), "500ms");
        assert_eq!(timeout_text(Duration::from_millis(1500)), "1s 500ms");
    }

    #[test]
    fn an_empty_file_parses_to_defaults() {
        let state: ZedisAppState = toml::from_str("").expect("empty file");
        assert_eq!(state.prefs.locale, None);
        assert_eq!(state.key_tree_width(), Pixels::ZERO);
        assert_eq!(state.redis_connection_timeout(), "10");
        assert_eq!(state.redis_response_timeout(), "20");
    }

    #[test]
    fn value_search_guardrails_clamp_and_reset() {
        let mut state: ZedisAppState = toml::from_str("").expect("empty file");
        assert_eq!(state.value_search_scan_cap(), 10_000);
        assert_eq!(state.value_search_time_budget_secs(), 10);
        assert_eq!(state.value_search_max_matches(), 500);

        state.set_value_search_scan_cap(5);
        assert_eq!(state.value_search_scan_cap(), 1_000);
        state.set_value_search_time_budget_secs(9_999);
        assert_eq!(state.value_search_time_budget_secs(), 300);
        state.set_value_search_max_matches(2_000);
        assert_eq!(state.value_search_max_matches(), 2_000);

        state.set_value_search_scan_cap(0);
        state.set_value_search_time_budget_secs(0);
        state.set_value_search_max_matches(0);
        assert_eq!(state.value_search_scan_cap(), 10_000);
        assert_eq!(state.value_search_time_budget_secs(), 10);
        assert_eq!(state.value_search_max_matches(), 500);
    }

    #[test]
    fn key_scan_count_clamps_and_resets() {
        let mut state: ZedisAppState = toml::from_str("").expect("empty file");
        assert_eq!(state.key_scan_count(), DEFAULT_KEY_SCAN_COUNT);
        assert_eq!(state.key_scan_count_setting(), None);

        state.set_key_scan_count(5);
        assert_eq!(state.key_scan_count(), MIN_KEY_SCAN_COUNT);
        state.set_key_scan_count(1_000_000);
        assert_eq!(state.key_scan_count(), MAX_KEY_SCAN_COUNT);
        state.set_key_scan_count(5_000);
        assert_eq!(state.key_scan_count(), 5_000);

        state.set_key_scan_count(0);
        assert_eq!(state.key_scan_count(), DEFAULT_KEY_SCAN_COUNT);
        assert_eq!(state.key_scan_count_setting(), None);
    }

    #[test]
    fn v0_4_0_preferences_survive() {
        let state = load(V0_4_0);
        assert_eq!(state.session.route_token, "Editor");
        assert_eq!(state.prefs.locale.as_deref(), Some("zh"));
        assert_eq!(state.prefs.theme.as_deref(), Some("dark"));
        assert_eq!(state.prefs.font_size, Some(FontSize::Large));
        assert_eq!(state.key_tree_width(), px(280.));
        assert_eq!(state.prefs.max_key_tree_depth, Some(6));
        assert_eq!(state.prefs.key_scan_count, Some(500));
        assert_eq!(state.key_scan_count(), MIN_KEY_SCAN_COUNT);
        assert_eq!(state.session.selected_server, Some(("srv-1".to_string(), 2)));
        assert_eq!(state.prefs.redis_connection_timeout, Some(Duration::from_secs(10)));
        assert_eq!(state.prefs.tray_enabled, Some(true));
        assert_eq!(
            state.session.collapsed_server_groups.as_deref(),
            Some(&["Team A".to_string()][..])
        );
        let bounds = state.bounds.expect("bounds");
        assert_eq!(bounds.size.width, px(1200.));
        assert!(state.window_placements.is_empty());
        assert!(state.session.last_db.is_empty());
        assert_eq!(state.multi_search_scope(), MultiSearchScope::default());
        assert!(!state.key_tree_flat_view());
    }

    #[test]
    fn v0_6_0_preferences_survive() {
        let state = load(V0_6_0);
        assert_eq!(state.session.route_token, "metrics");
        assert_eq!(state.prefs.theme_name.as_deref(), Some("Catppuccin Latte"));
        assert_eq!(state.prefs.font_rem_px, Some(15.0));
        assert_eq!(state.prefs.ui_font_family.as_deref(), Some("Inter"));
        assert_eq!(state.kv_edit_panel_width(), Some(px(420.)));
        assert_eq!(state.open_tabs(), &[("srv-2".to_string(), 0), ("srv-3".to_string(), 1)]);
        assert_eq!(state.session.last_db.get("srv-3"), Some(&1));
        assert_eq!(state.window_placements.len(), 1);
        assert_eq!(state.prefs.soft_delete, Some(true));
        assert_eq!(state.session.sidebar_collapsed, Some(false));
        assert_eq!(state.sidebar_width(), None);
        assert_eq!(state.sidebar_px(), sidebar_width(px(15.0)));
    }

    #[test]
    fn sidebar_width_round_trips_and_collapses_without_losing_preference() {
        let mut state = ZedisAppState::default();
        assert_eq!(state.sidebar_width(), None);
        assert_eq!(state.sidebar_px(), SIDEBAR_WIDTH);

        state.set_sidebar_width(Some(px(260.)));
        assert_eq!(state.sidebar_width(), Some(px(260.)));
        assert_eq!(state.sidebar_px(), px(260.));

        let written = to_state_toml(&state).expect("serialize");
        let again: ZedisAppState = toml::from_str(&written).expect("re-parse");
        assert_eq!(again.sidebar_width(), Some(px(260.)));
        assert_eq!(again.sidebar_px(), px(260.));

        state.set_sidebar_collapsed(true);
        assert_eq!(state.sidebar_px(), SIDEBAR_COLLAPSED_WIDTH);
        assert_eq!(state.sidebar_width(), Some(px(260.)));

        state.set_sidebar_collapsed(false);
        assert_eq!(state.sidebar_px(), px(260.));

        state.set_sidebar_width(None);
        let written = to_state_toml(&state).expect("serialize");
        let again: ZedisAppState = toml::from_str(&written).expect("re-parse");
        assert_eq!(again.sidebar_width(), None);
        assert_eq!(again.sidebar_px(), SIDEBAR_WIDTH);
    }

    #[test]
    fn old_files_round_trip_through_the_current_writer() {
        for fixture in [V0_4_0, V0_6_0] {
            let state = load(fixture);
            let written = to_state_toml(&state).expect("serialize");
            let again: ZedisAppState = toml::from_str(&written).expect("re-parse");
            assert_eq!(again.prefs.locale, state.prefs.locale);
            assert_eq!(again.selected_server(), state.selected_server());
            assert_eq!(again.key_tree_width(), state.key_tree_width());
            assert_eq!(again.session.route_token, state.session.route_token);
        }
    }

    #[test]
    fn key_tree_flat_view_round_trips_through_toml() {
        let mut state = ZedisAppState::default();
        assert!(!state.key_tree_flat_view());

        state.set_key_tree_flat_view(true);
        let written = to_state_toml(&state).expect("serialize");
        let again: ZedisAppState = toml::from_str(&written).expect("re-parse");
        assert!(again.key_tree_flat_view());

        state.set_key_tree_flat_view(false);
        let written = to_state_toml(&state).expect("serialize");
        let again: ZedisAppState = toml::from_str(&written).expect("re-parse");
        assert!(!again.key_tree_flat_view());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::DeepLink;
    use crate::test_support::{hold_the_proxy, hold_the_server_list, isolate_config};
    use gpui::{Subscription, TestAppContext, point, size};
    use std::cell::RefCell;
    use std::rc::Rc;
    use zedis_connection::set_servers_cache;

    struct RestoreServers(Vec<RedisServer>);

    impl Drop for RestoreServers {
        fn drop(&mut self) {
            set_servers_cache(std::mem::take(&mut self.0));
        }
    }

    #[test]
    fn a_secret_setting_is_kept_encrypted_and_read_back_plain() {
        isolate_config();
        let _proxy = hold_the_proxy();
        let mut state = ZedisAppState::default();

        state.set_ai_api_key("  sk-test  ".to_string());
        assert_ne!(state.ai_api_key.as_deref(), Some("sk-test"));
        assert_eq!(state.ai_api_key(), "sk-test");
        state.set_ai_api_key(String::new());
        assert_eq!(state.ai_api_key, None);

        state.set_http_proxy("http://user:secret@proxy:3128".to_string());
        let kept = state.http_proxy.clone().unwrap_or_default();
        assert!(!kept.contains("secret"));
        assert_eq!(state.http_proxy(), "http://user:secret@proxy:3128");
        state.set_http_proxy("http://proxy:3128".to_string());
        assert_eq!(state.http_proxy.as_deref(), Some("http://proxy:3128"));
        assert_eq!(state.http_proxy(), "http://proxy:3128");
        state.set_http_proxy(String::new());
        assert_eq!(state.http_proxy, None);

        state.ai_api_key = Some("typed-by-hand".to_string());
        assert_eq!(state.ai_api_key(), "typed-by-hand");
    }

    type SelectedRecorder = Rc<RefCell<Vec<(String, usize)>>>;

    fn state_with_recorder(cx: &mut TestAppContext) -> (Entity<ZedisAppState>, SelectedRecorder, Subscription) {
        isolate_config();
        let state = cx.new(|_| ZedisAppState::default());
        let events: SelectedRecorder = Rc::default();
        let recorder = events.clone();
        let subscription = cx.update(|cx| {
            cx.subscribe(&state, move |_state, event: &GlobalEvent, _cx| {
                if let GlobalEvent::ServerSelected(id, db) = event {
                    recorder.borrow_mut().push((id.to_string(), *db));
                }
            })
        });
        (state, events, subscription)
    }

    #[gpui::test]
    fn connect_server_always_announces(cx: &mut TestAppContext) {
        let (state, events, _sub) = state_with_recorder(cx);
        state.update(cx, |state, _| {
            state.session.selected_server = Some(("srv-1".to_string(), 2))
        });
        state.update(cx, |state, cx| state.connect_server("srv-1".to_string(), 2, cx));
        assert_eq!(events.borrow().as_slice(), &[("srv-1".to_string(), 2)]);
        state.read_with(cx, |state, _| {
            assert_eq!(state.selected_server(), Some(&("srv-1".to_string(), 2)));
            assert_eq!(state.open_db_for("srv-1"), 2);
            assert!(matches!(
                state.route(),
                Route::Server {
                    db: 2,
                    view: ServerView::Editor,
                    ..
                }
            ));
        });
        state.update(cx, |state, cx| state.connect_server("srv-1".to_string(), 2, cx));
        assert_eq!(events.borrow().len(), 2);
    }

    #[gpui::test]
    fn navigation_does_not_reannounce_same_connection(cx: &mut TestAppContext) {
        let (state, events, _sub) = state_with_recorder(cx);
        state.update(cx, |state, cx| state.connect_server("srv-1".to_string(), 0, cx));
        assert_eq!(events.borrow().len(), 1);
        state.update(cx, |state, cx| state.go_to(Route::Settings, cx));
        state.update(cx, |state, cx| {
            state.go_to(
                Route::Server {
                    id: "srv-1".into(),
                    db: 0,
                    view: ServerView::Metrics,
                },
                cx,
            );
        });
        assert_eq!(events.borrow().len(), 1);
        state.update(cx, |state, cx| {
            state.go_to(
                Route::Server {
                    id: "srv-1".into(),
                    db: 3,
                    view: ServerView::Metrics,
                },
                cx,
            );
        });
        assert_eq!(
            events.borrow().as_slice(),
            &[("srv-1".to_string(), 0), ("srv-1".to_string(), 3)]
        );
    }

    #[gpui::test]
    fn new_connection_query_survives_clear(cx: &mut TestAppContext) {
        let (state, events, _sub) = state_with_recorder(cx);
        state.update(cx, |state, cx| state.connect_server("srv-1".to_string(), 0, cx));
        state.update(cx, |state, cx| {
            state.clear_selected_server(cx);
            let mut query = HashMap::new();
            query.insert("new".to_string(), "true".to_string());
            state.go_with_query(Route::Home, query, cx);
        });
        state.read_with(cx, |state, _| {
            assert_eq!(state.route(), Route::Home);
            assert_eq!(state.selected_server(), None);
            assert_eq!(
                state.get_route_query().and_then(|q| q.get("new")).map(String::as_str),
                Some("true")
            );
        });
        assert_eq!(events.borrow().last(), Some(&(String::new(), 0)));
    }

    #[gpui::test]
    fn activate_always_announces_server_route(cx: &mut TestAppContext) {
        let (state, events, _sub) = state_with_recorder(cx);
        state.update(cx, |state, _| {
            state.session.selected_server = Some(("srv-1".to_string(), 1))
        });
        state.update(cx, |state, cx| {
            state.activate(
                Route::Server {
                    id: "srv-1".into(),
                    db: 1,
                    view: ServerView::Editor,
                },
                cx,
            );
        });
        assert_eq!(events.borrow().as_slice(), &[("srv-1".to_string(), 1)]);
    }

    #[gpui::test]
    fn open_deep_link_resolves_server_and_queues_key(cx: &mut TestAppContext) {
        let (state, events, _sub) = state_with_recorder(cx);
        let _list = hold_the_server_list();
        let _restore = RestoreServers(get_servers().unwrap_or_default());
        set_servers_cache(vec![RedisServer {
            id: "srv-prod".to_string(),
            name: "Prod Cache".to_string(),
            host: "127.0.0.1".to_string(),
            port: 6379,
            ..Default::default()
        }]);
        let notifications: Rc<RefCell<Vec<String>>> = Rc::default();
        let notif_recorder = notifications.clone();
        let _notif_sub = cx.update(|cx| {
            cx.subscribe(&state, move |_state, event: &GlobalEvent, _cx| {
                if let GlobalEvent::Notification(action) = event {
                    notif_recorder.borrow_mut().push(action.message.to_string());
                }
            })
        });

        state.update(cx, |state, cx| {
            state.open_deep_link(
                DeepLink {
                    server: "prod cache".to_string(),
                    db: Some(4),
                    key: Some("user:42".to_string()),
                    view: Some("editor".to_string()),
                },
                cx,
            );
        });
        assert_eq!(events.borrow().as_slice(), &[("srv-prod".to_string(), 4)]);
        state.update(cx, |state, _| {
            assert_eq!(
                state.take_multi_search_pending_key("srv-prod", 4).as_deref(),
                Some("user:42")
            );
        });

        state.update(cx, |state, cx| {
            state.open_deep_link(
                DeepLink {
                    server: "nonexistent".to_string(),
                    db: Some(0),
                    key: None,
                    view: None,
                },
                cx,
            );
        });
        assert_eq!(events.borrow().len(), 1);
        assert_eq!(notifications.borrow().len(), 1);
        assert!(notifications.borrow()[0].contains("nonexistent"));
    }

    mod quit_flush {
        use super::*;

        #[gpui::test]
        fn quitting_writes_a_save_that_is_still_waiting_out_its_debounce(cx: &mut TestAppContext) {
            isolate_config();
            let probe = "quit-flush-probe";
            let state = cx.new(|_| ZedisAppState::for_test());
            let path = state.read_with(cx, |s, _| s.test_file_path());
            let file_text = || std::fs::read_to_string(&path).unwrap_or_default();

            cx.update(|cx| {
                cx.set_global(ZedisGlobalStore::new(state.clone()));
                flush_app_state_on_quit(cx);
                update_app_state_and_save_debounced(cx, "test", move |state, _| {
                    state.set_theme_name(Some(probe.to_string()));
                });
            });

            cx.run_until_parked();
            assert_eq!(state.read_with(cx, |s, _| s.theme_name()), Some(probe.to_string()));
            assert!(!file_text().contains(probe));

            cx.quit();
            assert!(file_text().contains(probe));
        }

        #[gpui::test]
        fn quitting_without_a_store_is_not_a_panic(cx: &mut TestAppContext) {
            isolate_config();
            cx.update(|cx| flush_app_state_on_quit(cx));
            cx.quit();
        }
    }

    #[test]
    fn preferences_and_session_serialize_cleanly_without_cross_leaks() {
        isolate_config();
        let _proxy = hold_the_proxy();
        let mut state = ZedisAppState::default();
        state.set_locale("zh".to_string());
        state.set_theme_name(Some("Ayu Dark".to_string()));
        state.set_restore_session_on_startup(false);
        state.set_ai_base_url("https://example.invalid/v1".to_string());
        state.set_redis_connection_timeout(Some(Duration::from_secs(7)));
        state.set_redis_response_timeout(Some(Duration::from_secs(15)));
        state.set_open_tabs(vec![("srv-a".to_string(), 0), ("srv-b".to_string(), 2)]);
        state.session.selected_server = Some(("srv-b".to_string(), 2));
        state.session.route_token = "config".to_string();
        state.session.last_db.insert("srv-b".to_string(), 2);
        state.set_key_tree_width(px(290.));
        state.set_kv_edit_panel_width(px(410.));
        state.set_sidebar_width(Some(px(210.)));
        state.set_sidebar_collapsed(false);
        state.set_multi_search_scope(MultiSearchScope::Group("prod".to_string()));
        state.toggle_server_group_collapsed("staging");
        state.set_ai_api_key("sk-roundtrip".to_string());
        state.set_http_proxy("http://user:pass@127.0.0.1:8080".to_string());
        state.mark_update_checked();
        state.set_bounds(Bounds {
            origin: point(px(12.), px(24.)),
            size: size(px(1280.), px(820.)),
        });
        state.upsert_window_placement(WindowPlacement {
            display_uuid: "disp-1".to_string(),
            bounds: Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(1280.), px(820.)),
            },
            maximized: false,
        });

        let full_toml = to_state_toml(&state).expect("full state serializes");
        let reparsed: ZedisAppState = toml::from_str(&full_toml).expect("full state reparses");
        assert_eq!(reparsed.prefs.locale.as_deref(), Some("zh"));
        assert_eq!(reparsed.open_tabs(), state.open_tabs());
        assert_eq!(
            reparsed.multi_search_scope(),
            MultiSearchScope::Group("prod".to_string())
        );
        assert_eq!(reparsed.redis_connection_timeout(), "7");

        let prefs_toml = to_state_toml(&state.prefs).expect("prefs serialize");
        let direct_prefs_toml = toml::to_string(&state.prefs).expect("direct prefs serialize without ValueAfterTable");
        assert!(direct_prefs_toml.contains("restore_session_on_startup = false"));
        let parsed_prefs: toml::Value = toml::from_str(&prefs_toml).expect("prefs TOML valid");
        let prefs_table = parsed_prefs.as_table().expect("table");
        assert!(prefs_table.contains_key("locale"));
        assert!(prefs_table.contains_key("restore_session_on_startup"));
        assert!(prefs_table.contains_key("ai_base_url"));
        for session_key in [
            "route",
            "open_tabs",
            "selected_server",
            "last_db",
            "key_tree_width",
            "kv_edit_panel_width",
            "sidebar_width",
            "sidebar_collapsed",
            "multi_search_scope",
            "ai_api_key",
            "bounds",
        ] {
            assert!(
                !prefs_table.contains_key(session_key),
                "leaked {session_key} into prefs"
            );
        }

        let session_toml = to_state_toml(&state.session).expect("session serialize");
        let parsed_session: toml::Value = toml::from_str(&session_toml).expect("session TOML valid");
        let session_table = parsed_session.as_table().expect("table");
        assert!(session_table.contains_key("route"));
        assert!(session_table.contains_key("open_tabs"));
        assert!(session_table.contains_key("last_db"));
        for pref_key in [
            "locale",
            "theme",
            "theme_name",
            "ai_base_url",
            "soft_delete",
            "restore_session_on_startup",
        ] {
            assert!(!session_table.contains_key(pref_key), "leaked {pref_key} into session");
        }
    }

    #[test]
    fn disabling_restore_session_on_startup_starts_on_home_and_keeps_layout_and_last_db() {
        assert!(ZedisAppState::default().restore_session_on_startup());

        let mut saved = ZedisAppState::for_test();
        let path = saved.test_file_path();
        saved.set_restore_session_on_startup(false);
        saved.set_open_tabs(vec![("srv-a".to_string(), 0), ("srv-b".to_string(), 2)]);
        saved.session.selected_server = Some(("srv-a".to_string(), 2));
        saved.session.route_token = "metrics".to_string();
        saved.session.last_db.insert("srv-b".to_string(), 2);
        saved.set_key_tree_width(px(300.));
        saved.set_sidebar_width(Some(px(220.)));
        saved.set_sidebar_collapsed(true);
        save_app_state(&saved).expect("save app state");

        let loaded = ZedisAppState::try_load_from(&path).expect("reload persisted state");
        assert!(!loaded.restore_session_on_startup());
        assert_eq!(loaded.route(), Route::Home);
        assert_eq!(loaded.selected_server(), None);
        assert!(loaded.open_tabs().is_empty());
        assert!(!loaded.has_pending_server_restore());
        assert_eq!(loaded.pending_metrics_tab(), None);
        assert_eq!(loaded.open_db_for("srv-b"), 2);
        assert_eq!(loaded.key_tree_width(), px(300.));
        assert_eq!(loaded.sidebar_width(), Some(px(220.)));
        assert!(loaded.sidebar_collapsed());

        // Deferred / web boot (`servers_ready = false`) must also start cleanly on Home.
        let prefs = UserPreferences {
            restore_session_on_startup: Some(false),
            ..Default::default()
        };
        let mut session = WorkspaceSession::default();
        session.set_route_and_selection_for_test(
            "config",
            Some(("srv-a".to_string(), 1)),
            vec![("srv-a".to_string(), 1), ("srv-b".to_string(), 3)],
        );
        session.last_db.insert("srv-b".to_string(), 3);
        let deferred = ZedisAppState::from_parts(prefs, session, false);
        assert!(!deferred.has_pending_server_restore());
        assert_eq!(deferred.route(), Route::Home);
        assert_eq!(deferred.selected_server(), None);
        assert!(deferred.open_tabs().is_empty());
        assert_eq!(deferred.open_db_for("srv-b"), 3);
    }
}

#[cfg(test)]
mod system_locale_tests {
    use super::{SUPPORTED_LOCALES, language_from_system_locale};

    #[test]
    fn os_language_tags_map_to_bundled_locales() {
        assert_eq!(language_from_system_locale(Some("zh-Hans-CN")), "zh");
        assert_eq!(language_from_system_locale(Some("zh-CN")), "zh");
        assert_eq!(language_from_system_locale(Some("zh-SG")), "zh");
        assert_eq!(language_from_system_locale(Some("zh")), "zh");
        assert_eq!(language_from_system_locale(Some("zh_TW")), "zh-TW");
        assert_eq!(language_from_system_locale(Some("zh-TW")), "zh-TW");
        assert_eq!(language_from_system_locale(Some("zh_TW.UTF-8")), "zh-TW");
        assert_eq!(language_from_system_locale(Some("zh-HK")), "zh-TW");
        assert_eq!(language_from_system_locale(Some("zh-MO")), "zh-TW");
        assert_eq!(language_from_system_locale(Some("zh-Hant")), "zh-TW");
        assert_eq!(language_from_system_locale(Some("zh-Hant-HK")), "zh-TW");
        assert_eq!(language_from_system_locale(Some("en-US")), "en");
        assert_eq!(language_from_system_locale(Some("pt-BR")), "pt");
        assert_eq!(language_from_system_locale(Some("de_DE.UTF-8")), "de");
        assert_eq!(language_from_system_locale(Some("JA")), "ja");
        assert_eq!(language_from_system_locale(Some("ko-KR")), "ko");
        assert_eq!(language_from_system_locale(Some("ko_KR.UTF-8")), "ko");
        assert_eq!(language_from_system_locale(Some("nl-NL")), "en");
        assert_eq!(language_from_system_locale(Some("")), "en");
        assert_eq!(language_from_system_locale(None), "en");
        for &lang in &SUPPORTED_LOCALES {
            assert_eq!(language_from_system_locale(Some(lang)), lang);
        }
    }
}
