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

use crate::views::ZedisProtoEditor;
#[cfg(not(target_family = "wasm"))]
use crate::views::ZedisScriptEditor;
use crate::views::{ZedisKeyspaceNotifications, ZedisMonitor, ZedisTopology};
use crate::{
    constants::EDITOR_MIN_WIDTH,
    helpers::{EditorAction, effective_key_tree_width},
    states::{
        GlobalEvent, LinkProblem, Route, ServerEvent, ServerView, ZedisAppState, ZedisGlobalStore, ZedisServerState,
        content_area_width, i18n_common, update_session_and_save_quiet_debounced,
    },
    views::{
        EditorEvent, TerminalViewEvent, UnsavedChecker, ZedisAclManager, ZedisClientsManager, ZedisConfigEditor,
        ZedisEditor, ZedisFunctionEditor, ZedisHotkeys, ZedisKeyTree, ZedisLuaScriptLibrary, ZedisMemoryAnalysis,
        ZedisMetrics, ZedisPersistence, ZedisPubsubEditor, ZedisSearchManager, ZedisServers, ZedisSlowlogEditor,
        ZedisStatusBar, ZedisTerminal, ZedisTimeSeriesExplorer, ZedisUnsupportedPanel, ZedisValueSearch,
        activate_or_toggle_terminal,
    },
};
use gpui::{
    AnyElement, AnyView, App, Entity, EventEmitter, FocusHandle, Focusable, Pixels, Role, Subscription, Window, div,
    prelude::*, px, rems,
};
use gpui_kit::component::{
    resizable::{ResizableState, h_resizable, resizable_panel},
    v_flex,
};
use std::collections::HashMap;
use std::rc::Rc;
use tracing::{debug, info};
use zedis_ui::ZedisSkeletonLoading;

// Constants for UI dimensions
const LOADING_SKELETON_MAX_REMS: f32 = 37.5;

type FocusSearchHook = Box<dyn Fn(&mut Window, &mut App)>;
type RevisitHook = Box<dyn Fn(&mut App)>;
type LeaveHook = Box<dyn Fn(&mut App)>;

/// Type-erased cached tool view together with its statically bound hooks.
struct PanelSlot {
    view: AnyView,
    is_placeholder: bool,
    focus_search: Option<FocusSearchHook>,
    on_revisit: Option<RevisitHook>,
    on_leave: Option<LeaveHook>,
}

impl PanelSlot {
    fn placeholder(view: AnyView) -> Self {
        Self {
            view,
            is_placeholder: true,
            focus_search: None,
            on_revisit: None,
            on_leave: None,
        }
    }

    fn panel<V: Render>(entity: &Entity<V>) -> Self {
        Self {
            view: entity.clone().into(),
            is_placeholder: false,
            focus_search: None,
            on_revisit: None,
            on_leave: None,
        }
    }

    fn with_search<V: Render>(mut self, entity: &Entity<V>, focus: fn(&mut V, &mut Window, &mut Context<V>)) -> Self {
        let entity = entity.clone();
        self.focus_search = Some(Box::new(move |window, cx| {
            entity.update(cx, |panel, cx| focus(panel, window, cx));
        }));
        self
    }

    fn with_revisit<V: Render>(mut self, entity: &Entity<V>, revisit: fn(&mut V, &mut Context<V>)) -> Self {
        let entity = entity.clone();
        self.on_revisit = Some(Box::new(move |cx| {
            entity.update(cx, revisit);
        }));
        self
    }

    fn with_leave<V: Render>(mut self, entity: &Entity<V>, leave: fn(&mut V, &mut Context<V>)) -> Self {
        let entity = entity.clone();
        self.on_leave = Some(Box::new(move |cx| {
            entity.update(cx, leave);
        }));
        self
    }
}

/// Main content area component for the Zedis application
///
/// Manages the application's main views and routing:
/// - Server list view (Route::Home): Display and manage Redis server connections
/// - Editor view (Route::Server(ServerView::Editor)): Display key tree and value editor for selected server
///
/// Views are lazily initialized. Tool panels (Metrics, Slowlog, …) are dropped
/// when left so they don't hold large scan buffers. The **editor suite**
/// (key tree + value editor + terminal) is kept for the whole server session
/// so switching to Metrics/Slowlog and back preserves expand state, scroll,
/// multi-select, and the search box — and is only dropped when leaving
/// Events emitted by [`ZedisContent`] to its enclosing workspace tab.
pub enum ContentEvent {
    DirtyChanged,
}

impl EventEmitter<ContentEvent> for ZedisContent {}

/// server routes entirely or when the active connection `(id, db)` changes.
pub struct ZedisContent {
    /// Reference to the server state containing Redis connection and data
    server_state: Entity<ZedisServerState>,

    /// Cached views - lazily initialized and cleared when switching routes
    servers: Option<Entity<ZedisServers>>,
    proto_editor: Option<Entity<ZedisProtoEditor>>,
    #[cfg(not(target_family = "wasm"))]
    script_editor: Option<Entity<ZedisScriptEditor>>,
    value_editor: Option<Entity<ZedisEditor>>,
    terminal: Option<Entity<ZedisTerminal>>,
    key_tree: Option<Entity<ZedisKeyTree>>,
    /// Cached tool-panel slots (Metrics, Slowlog, Monitor, …) keyed by their
    /// route view. Created on first visit (`tool_view`) with typed `focus_search`
    /// and `on_revisit` hooks bound statically — zero `AnyView::downcast` on
    /// hot paths — and dropped uniformly by `clear_views`.
    tool_views: HashMap<ServerView, PanelSlot>,
    status_bar: Entity<ZedisStatusBar>,

    /// Persisted width of the key tree panel (resizable by user)
    key_tree_width: Pixels,
    /// Retained split state for `h_resizable("editor-container")`, reset when
    /// the UI font size changes before the user has set a custom split width.
    editor_resizable_state: Entity<ResizableState>,
    /// UI rem size that `editor_resizable_state` was initialized for.
    editor_resizable_rem: Pixels,
    /// Viewport width that `editor_resizable_state` was initialized for.
    editor_resizable_viewport_width: Pixels,

    /// Cached current route to avoid unnecessary updates
    current_route: Route,
    should_focus: bool,
    focus_handle: FocusHandle,

    /// Whether this content is the active tab. Only the active tab reacts to
    /// the global `RouteChanged` / `ServerSelected` broadcasts, so parallel
    /// tabs don't stomp on each other's connection or views; the
    /// `ServerListUpdated` cleanup still applies to every tab.
    active: bool,
    /// Last `server_state.is_busy()` value known to this view, so
    /// `ServerEvent::ServerInfoUpdated` only triggers a re-render when the busy
    /// gate actually flips.
    was_busy: bool,
    last_dirty_emitted: bool,
    editor_dirty_subscription: Option<Subscription>,
    terminal_subscription: Option<Subscription>,

    /// Event subscriptions for reactive updates
    _subscriptions: Vec<Subscription>,
}

impl ZedisContent {
    /// Returns `true` when this tab's value editor currently holds unsaved edits.
    pub fn has_unsaved_edits(&self, cx: &App) -> bool {
        self.value_editor
            .as_ref()
            .is_some_and(|editor| editor.read(cx).has_unsaved_edits(cx))
    }

    fn emit_dirty_changed_if_toggled(&mut self, cx: &mut Context<Self>) {
        let dirty = self.has_unsaved_edits(cx);
        if dirty != self.last_dirty_emitted {
            self.last_dirty_emitted = dirty;
            cx.emit(ContentEvent::DirtyChanged);
        }
    }

    /// Drop key tree / value editor / terminal. Called when leaving server
    /// routes entirely, or when the active `(server_id, db)` changes so UI
    /// state from the previous connection cannot leak.
    fn drop_editor_suite(&mut self, cx: &mut Context<Self>) {
        self.key_tree.take();
        self.value_editor.take();
        self.editor_dirty_subscription = None;
        self.terminal.take();
        self.terminal_subscription = None;
        self.emit_dirty_changed_if_toggled(cx);
    }

    fn drop_tool_views(&mut self) {
        self.tool_views.clear();
    }

    /// Keep only server-wide stream panels (`Monitor`, `KeyspaceNotifications`)
    /// across a same-server DB change (e.g., `"Open key"` jumping to another DB),
    /// dropping DB-scoped panels so their results never leak into the new DB.
    fn retain_server_scoped_tool_views(&mut self) {
        self.tool_views
            .retain(|view, _| matches!(view, ServerView::Monitor | ServerView::KeyspaceNotifications));
    }

    fn pause_live_tool_streams(&self, excluding: Option<ServerView>, cx: &mut App) {
        for (view, slot) in &self.tool_views {
            if Some(*view) != excluding
                && let Some(leave) = &slot.on_leave
            {
                leave(cx);
            }
        }
    }

    /// Immediately pause/stop live streams and drop retained panels when the
    /// enclosing workspace tab is closed.
    pub(crate) fn prepare_close(&mut self, cx: &mut Context<Self>) {
        self.pause_live_tool_streams(None, cx);
        self.drop_tool_views();
        self.drop_editor_suite(cx);
    }

    fn clear_views(&mut self, cx: &mut Context<Self>) {
        let route = self.current_route.clone();
        if route != Route::Home {
            self.servers.take();
        }
        // Editor suite: keep for any `Route::Server` and across non-server
        // sub-editors (`Protos`, `Scripts`) so opening/closing them via route
        // never wipes expand/scroll/multi-select/keyword. Drop only when
        // leaving to Home / Settings.
        let keep_server_workspace = route.is_server() || matches!(route, Route::Protos | Route::Scripts);
        if !keep_server_workspace {
            self.drop_editor_suite(cx);
        } else if route.server_view() != Some(ServerView::Editor)
            && let Some(terminal) = &self.terminal
        {
            terminal.update(cx, |terminal, cx| terminal.set_maximized(false, cx));
        }
        if route != Route::Protos {
            self.proto_editor.take();
        }
        if route != Route::Scripts {
            #[cfg(not(target_family = "wasm"))]
            self.script_editor.take();
        }
        // Pause/stop active streaming feeds (Monitor, KeyspaceNotifications) on
        // leave so hidden views never issue background Redis traffic (ADR 5),
        // while still retaining captured rows, filters, and sample summaries.
        let current_tool = route.server_view();
        self.pause_live_tool_streams(current_tool, cx);
        let connected = !matches!(
            self.server_state.read(cx).link_problem(),
            Some(LinkProblem::Disconnected)
        );
        self.tool_views.retain(|view, slot| {
            Some(*view) == current_tool
                || (keep_server_workspace
                    && view.survives_navigation()
                    && !slot.is_placeholder
                    && (!matches!(
                        *view,
                        ServerView::Pubsub | ServerView::Monitor | ServerView::KeyspaceNotifications
                    ) || connected))
        });
    }

    /// The route is back on a panel that was kept while it was away. Such a
    /// panel is not built again, so what a new one does on its first render
    /// has to be asked for via its statically bound `on_revisit` hook.
    fn revisit_kept_panel(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.current_route.server_view()
            && let Some(revisit) = self.tool_views.get(&view).and_then(|slot| slot.on_revisit.as_ref())
        {
            revisit(cx);
        }
    }

    /// The feature matrix or server facts changed: drop every cached panel whose
    /// placeholder-or-real status no longer matches, so the next render
    /// builds the right one. Real panels that are still fine keep their state.
    fn reconcile_tool_views(&mut self, cx: &mut Context<Self>) {
        let stale: Vec<ServerView> = {
            let state = self.server_state.read(cx);
            self.tool_views
                .iter()
                .filter(|(view, slot)| slot.is_placeholder != state.panel_block(**view).is_some())
                .map(|(view, _)| *view)
                .collect()
        };
        if stale.is_empty() {
            return;
        }
        for view in stale {
            self.tool_views.remove(&view);
        }
        cx.notify();
    }
    /// Create a new content view with route-aware view management
    ///
    /// The single, app-lifetime [`ZedisServerState`] entity (reset on server
    /// switch). Shared with the command palette so it can fuzzy-search the
    /// active connection's loaded keys.
    pub fn server_state(&self) -> Entity<ZedisServerState> {
        self.server_state.clone()
    }

    /// The status bar entity, so the root layout (`main.rs`) can render it as a
    /// full-width row beneath the sidebar + content instead of inside this
    /// content column.
    pub fn status_bar(&self) -> Entity<ZedisStatusBar> {
        self.status_bar.clone()
    }

    /// Mark this content as the active tab (or not). Called by the root
    /// (`main.rs`) when the active tab changes; see the `active` field.
    /// Also flips the server state's `background` flag so an inactive tab's
    /// heartbeat drops to the relaxed cadence (and recovers on activation).
    ///
    /// Activating a tab re-arms [`Self::should_focus`]: the previous tab's
    /// focused element is unmounted, and `project_active_tab` often short-
    /// circuits `go_to` when the global route is unchanged (two Home tabs),
    /// so no `RouteChanged` would restore a focus path. Without this, ⌘F /
    /// Esc land on nothing until the user clicks the page.
    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        self.active = active;
        self.server_state.update(cx, |state, _| state.set_background(!active));
        if active {
            // Flag only — callers (`activate_tab`, close handlers) always
            // `cx.notify()` / `project_active_tab` next. Notifying here would
            // paint once against the *old* global route before projection.
            self.should_focus = true;
        }
    }

    fn subscribe_global_events(global_state: &Entity<ZedisAppState>, cx: &mut Context<Self>) -> Subscription {
        cx.subscribe(global_state, |this, _global_state, event, cx| match event {
            GlobalEvent::RouteChanged(route) => {
                // Inactive tabs keep their route/views frozen; the root
                // re-broadcasts the projected route when a tab is
                // re-activated.
                if !this.active {
                    return;
                }
                this.current_route = route.clone();
                this.clear_views(cx);
                this.revisit_kept_panel(cx);
                // clear_views drops the previously focused view, so the
                // window is left with no focus target — global
                // keybindings (e.g. Esc → back on tool pages) wouldn't
                // dispatch until the user clicked. Re-focus the content
                // container so they work immediately. A destination view
                // that wants its own input focused overrides this when
                // it renders.
                this.should_focus = true;
                cx.notify();
            }
            GlobalEvent::ServerSelected(server_id, db) => {
                // Only the active tab follows server selection — an
                // inactive tab must keep its own connection.
                if !this.active {
                    return;
                }
                if server_id.is_empty() {
                    // Disconnect / Home: drop the suite and any cached
                    // tool views so a later reconnect starts clean.
                    this.drop_editor_suite(cx);
                    this.drop_tool_views();
                    this.was_busy = this.server_state.read(cx).is_busy();
                    cx.notify();
                    return;
                }
                // Compare before `select` mutates server_state.
                let (prev_id, prev_db) = {
                    let s = this.server_state.read(cx);
                    (s.server_id().to_string(), s.db())
                };
                let server_changed = prev_id.as_str() != server_id.as_str();
                let db_changed = prev_db != *db;
                this.server_state.update(cx, |state, cx| {
                    state.select(server_id.clone(), *db, cx);
                });
                // Fresh `(server, db)` ⇒ fresh editor suite and DB-scoped tool
                // views so kept panels never leak state across servers or DBs;
                // Monitor and Keyspace Notifications observe the whole server,
                // so retain them when only `db` changes on the same server.
                if server_changed || db_changed {
                    this.drop_editor_suite(cx);
                }
                if server_changed {
                    this.drop_tool_views();
                } else if db_changed {
                    this.retain_server_scoped_tool_views();
                }
                // Multi-database search handoff: if the palette queued a
                // key for exactly this connection, select it now —
                // `select_key` loads the value through the connection
                // manager on its own, so it needn't wait for the scan.
                // Ordered *after* the suite drop so `KeySelected` (and
                // the ValueUpdated following the async load) land on the
                // rebuilt views, not on ones about to be dropped.
                let pending = cx.global::<ZedisGlobalStore>().clone().update(cx, |state, _| {
                    state.take_multi_search_pending_key(server_id.as_ref(), *db)
                });
                if let Some(key) = pending {
                    this.server_state
                        .update(cx, |state, cx| state.select_key(key.into(), cx));
                }
                // `select` flips `server_status` to Loading — re-render so
                // the busy skeleton appears immediately (and clears later
                // when ServerInfoUpdated fires below).
                this.was_busy = this.server_state.read(cx).is_busy();
                cx.notify();
            }
            GlobalEvent::ServerListUpdated => {
                // If the currently-tracked server was just deleted,
                // stop the heartbeat from logging "config not found"
                // every tick by clearing our reference to it.
                this.server_state.update(cx, |state, cx| {
                    state.clear_if_removed(cx);
                });
            }
            _ => {}
        })
    }

    fn subscribe_server_events(server_state: &Entity<ZedisServerState>, cx: &mut Context<Self>) -> Subscription {
        // Content's full-page busy gate reads `server_state.is_busy()`.
        // GPUI does not re-render this entity when only `server_state`
        // notifies, so we must `cx.notify()` ourselves when load status
        // changes — otherwise a cold start can leave the skeleton up after
        // SelectServer finishes (Idle/Failed) until some other event happens.
        cx.subscribe(server_state, |this, _server_state, event, cx| match event {
            ServerEvent::TerminalToggled(_) => {
                this.should_focus = true;
                cx.notify();
            }
            ServerEvent::ServerSelected(server_id) => {
                this.was_busy = !server_id.is_empty();
                cx.notify();
            }
            ServerEvent::ServerInfoUpdated => {
                let is_busy = this.server_state.read(cx).is_busy();
                if is_busy != this.was_busy {
                    this.was_busy = is_busy;
                    cx.notify();
                }
                if !is_busy {
                    this.reconcile_tool_views(cx);
                }
            }
            ServerEvent::FeaturesProbed => this.reconcile_tool_views(cx),
            ServerEvent::ConnectionHealthChanged
                if matches!(
                    this.server_state.read(cx).link_problem(),
                    Some(LinkProblem::Disconnected)
                ) =>
            {
                let active_view = this.current_route.server_view();
                let mut removed = false;
                this.tool_views.retain(|view, _| {
                    let keep = !matches!(
                        view,
                        ServerView::Pubsub | ServerView::Monitor | ServerView::KeyspaceNotifications
                    ) || Some(*view) == active_view;
                    if !keep {
                        removed = true;
                    }
                    keep
                });
                if removed {
                    cx.notify();
                }
            }
            _ => {}
        })
    }

    fn build_unsaved_checker(cx: &Context<Self>) -> UnsavedChecker {
        let content_weak = cx.entity().downgrade();
        Rc::new(move |cx| content_weak.upgrade().is_some_and(|c| c.read(cx).has_unsaved_edits(cx)))
    }

    /// Sets up subscriptions to automatically clean up cached views when
    /// switching routes to optimize memory usage.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let global_state = cx.global::<ZedisGlobalStore>().state();
        let server_state = cx.new(|_cx| ZedisServerState::new());
        let unsaved_checker = Self::build_unsaved_checker(cx);
        let status_bar = cx.new(|cx| {
            let mut bar = ZedisStatusBar::new(server_state.clone(), window, cx);
            bar.set_unsaved_checker(Some(unsaved_checker), cx);
            bar
        });
        let subscriptions = vec![
            Self::subscribe_global_events(&global_state, cx),
            Self::subscribe_server_events(&server_state, cx),
        ];

        // Restore persisted key tree width from global state
        let global_store = cx.global::<ZedisGlobalStore>().read(cx);
        let key_tree_width = global_store.key_tree_width();
        let route = global_store.route();
        let editor_resizable_state = cx.new(|_| ResizableState::default());
        let editor_resizable_rem = window.rem_size();
        info!("Creating new content view");

        Self {
            server_state,
            status_bar,
            current_route: route,
            servers: None,
            value_editor: None,
            terminal: None,
            tool_views: HashMap::new(),
            key_tree: None,
            key_tree_width,
            editor_resizable_state,
            editor_resizable_rem,
            editor_resizable_viewport_width: Pixels::ZERO,
            should_focus: false,
            focus_handle,
            active: true,
            was_busy: false,
            last_dirty_emitted: false,
            editor_dirty_subscription: None,
            terminal_subscription: None,
            proto_editor: None,
            #[cfg(not(target_family = "wasm"))]
            script_editor: None,
            _subscriptions: subscriptions,
        }
    }

    /// Lazily create (or reuse) the Home/Settings server-list view.
    fn ensure_servers(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<ZedisServers> {
        self.servers
            .get_or_insert_with(|| {
                debug!("Creating new servers view");
                cx.new(|cx| ZedisServers::new(window, cx))
            })
            .clone()
    }

    /// Focus the page's primary search/filter box (⌘F / `EditorAction::Search`).
    ///
    /// Called from the window root as well as the content shell: after a tab
    /// click focus often sits on the tab pill (a *sibling* of this view), so
    /// handlers only registered under content never see the action.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let route = cx.global::<ZedisGlobalStore>().read(cx).route();
        match route {
            Route::Home | Route::Settings => {
                let servers = self.ensure_servers(window, cx);
                servers.update(cx, |servers, cx| {
                    servers.focus_search(window, cx);
                });
            }
            // Tool pages that own a search box get the action via their
            // statically bound `PanelSlot::focus_search` hook; the key tree
            // only answers on the editor route, where it is actually on screen.
            _ if route.is_server() => match route.server_view() {
                Some(ServerView::Editor) => {
                    if let Some(key_tree) = self.key_tree.clone() {
                        key_tree.update(cx, |tree, cx| {
                            tree.focus_search(window, cx);
                        });
                    }
                }
                Some(view) => {
                    if let Some(focus) = self.tool_views.get(&view).and_then(|slot| slot.focus_search.as_ref()) {
                        focus(window, cx);
                    }
                }
                None => {}
            },
            _ => {}
        }
    }

    /// Whether the focus is somewhere in this content.
    pub fn contains_focused(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle.contains_focused(window, cx)
    }

    /// The page's own container. It is in the tree on every route and
    /// carries the workspace's key context, which makes it the handle an
    /// overlay that closes hands the focus on to (the ⌘K / ⌘P palettes).
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// Reclaim a focus path onto this content after a tab switch. The tab
    /// strip click leaves focus on the pill; without this, non-Search
    /// keybindings (Esc, …) also have nowhere to land when `go_to` no-ops.
    pub fn reclaim_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let route = cx.global::<ZedisGlobalStore>().read(cx).route();
        match route {
            Route::Home | Route::Settings => {
                let servers = self.ensure_servers(window, cx);
                servers.focus_handle(cx).focus(window, cx);
            }
            Route::Protos => {
                let proto_editor = self.ensure_proto_editor(window, cx);
                proto_editor.focus_handle(cx).focus(window, cx);
            }
            #[cfg(not(target_family = "wasm"))]
            Route::Scripts => {
                let script_editor = self.ensure_script_editor(window, cx);
                script_editor.focus_handle(cx).focus(window, cx);
            }
            _ => {
                self.focus_handle.focus(window, cx);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn value_editor_for_test(&self) -> Option<Entity<ZedisEditor>> {
        self.value_editor.clone()
    }

    #[cfg(test)]
    pub(crate) fn editor_suite_entity_ids(&self) -> (Option<gpui::EntityId>, Option<gpui::EntityId>) {
        (
            self.key_tree.as_ref().map(|entity| entity.entity_id()),
            self.value_editor.as_ref().map(|entity| entity.entity_id()),
        )
    }

    #[cfg(test)]
    pub(crate) fn has_kept_tool_view(&self, view: ServerView) -> bool {
        self.tool_views.contains_key(&view)
    }

    #[cfg(test)]
    pub(crate) fn pubsub_editor_for_test(&self) -> Option<Entity<ZedisPubsubEditor>> {
        self.tool_views
            .get(&ServerView::Pubsub)
            .and_then(|slot| slot.view.clone().downcast::<ZedisPubsubEditor>().ok())
    }

    #[cfg(test)]
    pub(crate) fn monitor_for_test(&self) -> Option<Entity<ZedisMonitor>> {
        self.tool_views
            .get(&ServerView::Monitor)
            .and_then(|slot| slot.view.clone().downcast::<ZedisMonitor>().ok())
    }

    #[cfg(test)]
    pub(crate) fn keyspace_notifications_for_test(&self) -> Option<Entity<ZedisKeyspaceNotifications>> {
        self.tool_views
            .get(&ServerView::KeyspaceNotifications)
            .and_then(|slot| slot.view.clone().downcast::<ZedisKeyspaceNotifications>().ok())
    }

    /// Render the server management view (home page)
    fn render_servers(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let servers = self.ensure_servers(window, cx);
        // A long server list (many connections / groups) must scroll instead
        // of overflowing and clipping the lower cards. Mirror the bounded-box
        // pattern the other routes use: a `flex_1 relative` shell with an
        // `absolute inset_0` child pins the scroll viewport to a definite size
        // (a plain `size_full` flex child still sizes to its content here), so
        // `overflow_y_scroll` has real bounds to scroll within.
        div().flex_1().w_full().relative().child(
            div()
                .id("servers-scroll")
                .absolute()
                .inset_0()
                .size_full()
                .overflow_y_scroll()
                // Inset via padding, not margin: a scroll viewport often omits
                // its content's trailing margin from the scrollable height, so
                // a bottom margin would clip the last row. Padding on this
                // in-flow child is part of its box height and always scrolls
                // into reach.
                .child(div().p_4().child(servers)),
        )
    }

    fn ensure_proto_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<ZedisProtoEditor> {
        self.proto_editor
            .get_or_insert_with(|| {
                debug!("Creating new proto editor view");
                cx.new(|cx| ZedisProtoEditor::new(self.server_state.clone(), window, cx))
            })
            .clone()
    }

    #[cfg(not(target_family = "wasm"))]
    fn ensure_script_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<ZedisScriptEditor> {
        self.script_editor
            .get_or_insert_with(|| {
                debug!("Creating new script editor view");
                cx.new(|cx| ZedisScriptEditor::new(self.server_state.clone(), window, cx))
            })
            .clone()
    }

    /// Cached tool-panel view for a server route, created on first visit.
    /// `None` for [`ServerView::Editor`] — the editor suite has its own
    /// dedicated fields (`render_editor`) because its parts are accessed
    /// typed elsewhere (terminal toggle, key-tree width persistence).
    fn tool_view(&mut self, view: ServerView, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyView> {
        if let Some(existing) = self.tool_views.get(&view) {
            return Some(existing.view.clone());
        }
        let state = self.server_state.clone();
        // The panel's hard dependency is missing or denied on this server:
        // show the placeholder (same cache slot, so navigation and
        // `clear_views` treat it like any panel) instead of a view that can
        // only fail.
        if view != ServerView::Editor
            && let Some((command, status)) = state.read(cx).panel_block(view)
        {
            debug!(view = ?view, ?command, ?status, "tool view unavailable on this server");
            let placeholder: AnyView = cx
                .new(|_| ZedisUnsupportedPanel::new(state, view, command, status))
                .into();
            self.tool_views
                .insert(view, PanelSlot::placeholder(placeholder.clone()));
            return Some(placeholder);
        }
        debug!(view = ?view, "creating tool view");
        let slot = match view {
            ServerView::Editor => return None,
            ServerView::Metrics => {
                let entity = cx.new(|cx| ZedisMetrics::new(state, window, cx));
                PanelSlot::panel(&entity).with_search(&entity, ZedisMetrics::focus_search)
            }
            ServerView::Slowlog => {
                let entity = cx.new(|cx| ZedisSlowlogEditor::new(state, window, cx));
                PanelSlot::panel(&entity).with_search(&entity, ZedisSlowlogEditor::focus_search)
            }
            ServerView::MemoryAnalysis => {
                let entity = cx.new(|cx| ZedisMemoryAnalysis::new(state, window, cx));
                PanelSlot::panel(&entity)
            }
            ServerView::Clients => {
                let entity = cx.new(|cx| ZedisClientsManager::new(state, window, cx));
                PanelSlot::panel(&entity).with_search(&entity, ZedisClientsManager::focus_search)
            }
            ServerView::Monitor => {
                let entity = cx.new(|cx| ZedisMonitor::new(state, window, cx));
                PanelSlot::panel(&entity)
                    .with_search(&entity, ZedisMonitor::focus_search)
                    .with_leave(&entity, ZedisMonitor::pause_on_leave)
            }
            ServerView::Config => {
                let entity = cx.new(|cx| ZedisConfigEditor::new(state, window, cx));
                PanelSlot::panel(&entity).with_search(&entity, ZedisConfigEditor::focus_search)
            }
            ServerView::Acl => {
                let entity = cx.new(|cx| ZedisAclManager::new(state, window, cx));
                PanelSlot::panel(&entity)
            }
            ServerView::Search => {
                let entity = cx.new(|cx| ZedisSearchManager::new(state, window, cx));
                PanelSlot::panel(&entity).with_search(&entity, ZedisSearchManager::focus_search)
            }
            ServerView::Functions => {
                let entity = cx.new(|cx| ZedisFunctionEditor::new(state, window, cx));
                PanelSlot::panel(&entity).with_search(&entity, ZedisFunctionEditor::focus_search)
            }
            ServerView::LuaScripts => {
                let entity = cx.new(|cx| ZedisLuaScriptLibrary::new(state, window, cx));
                PanelSlot::panel(&entity).with_search(&entity, ZedisLuaScriptLibrary::focus_search)
            }
            ServerView::Persistence => {
                let entity = cx.new(|cx| ZedisPersistence::new(state, window, cx));
                PanelSlot::panel(&entity)
            }
            ServerView::KeyspaceNotifications => {
                let entity = cx.new(|cx| ZedisKeyspaceNotifications::new(state, window, cx));
                PanelSlot::panel(&entity)
                    .with_search(&entity, ZedisKeyspaceNotifications::focus_search)
                    .with_leave(&entity, ZedisKeyspaceNotifications::pause_on_leave)
            }
            ServerView::Pubsub => {
                let entity = cx.new(|cx| ZedisPubsubEditor::new(state, window, cx));
                PanelSlot::panel(&entity).with_search(&entity, ZedisPubsubEditor::focus_search)
            }
            ServerView::Topology => {
                let entity = cx.new(|cx| ZedisTopology::new(state, window, cx));
                PanelSlot::panel(&entity)
            }
            ServerView::Hotkeys => {
                let entity = cx.new(|cx| ZedisHotkeys::new(state, window, cx));
                PanelSlot::panel(&entity)
            }
            ServerView::TimeSeriesExplorer => {
                let entity = cx.new(|cx| ZedisTimeSeriesExplorer::new(state, window, cx));
                PanelSlot::panel(&entity).with_search(&entity, ZedisTimeSeriesExplorer::focus_search)
            }
            ServerView::ValueSearch => {
                let entity = cx.new(|cx| ZedisValueSearch::new(state, window, cx));
                PanelSlot::panel(&entity)
                    .with_search(&entity, ZedisValueSearch::focus_search)
                    .with_revisit(&entity, ZedisValueSearch::shown_again)
            }
        };
        let created = slot.view.clone();
        self.tool_views.insert(view, slot);
        Some(created)
    }

    fn render_loading(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().w_full().h_full().items_center().justify_center().px_4().child(
            div()
                .w_full()
                .max_w(rems(LOADING_SKELETON_MAX_REMS))
                .child(ZedisSkeletonLoading::new().text(i18n_common(cx, "loading"))),
        )
    }

    fn ensure_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<ZedisTerminal> {
        let server_state = self.server_state.clone();
        self.terminal
            .get_or_insert_with(|| {
                debug!("Creating new terminal view");
                let entity = cx.new(|cx| ZedisTerminal::new(server_state, window, cx));
                self.terminal_subscription = Some(cx.subscribe(&entity, |_, _, _: &TerminalViewEvent, cx| {
                    cx.notify();
                }));
                entity
            })
            .clone()
    }

    /// Render the main editor interface with resizable panels
    ///
    /// Layout:
    /// - Left panel: Key tree for browsing Redis keys
    /// - Right panel: Value editor or terminal for the selected key
    ///
    /// The key tree width is user-adjustable and persisted to disk.
    fn render_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let server_state = self.server_state.clone();
        let is_terminal = server_state.read(cx).is_terminal();
        if is_terminal {
            let terminal = self.ensure_terminal(window, cx);
            if terminal.read(cx).is_maximized() {
                return div().size_full().child(terminal).into_any_element();
            }
        }

        let key_tree = self
            .key_tree
            .get_or_insert_with(|| {
                debug!("Creating new key tree view");
                let unsaved_checker = Self::build_unsaved_checker(cx);
                cx.new(|cx| {
                    let mut tree = ZedisKeyTree::new(server_state.clone(), window, cx);
                    tree.set_unsaved_checker(Some(unsaved_checker), cx);
                    tree
                })
            })
            .clone();

        let rem_size = window.rem_size();
        let viewport_width = window.viewport_size().width;
        let available = content_area_width(window, cx);
        let (key_tree_width, min_width, effective_max) =
            effective_key_tree_width(self.key_tree_width, rem_size, available);
        if self.key_tree_width <= Pixels::ZERO {
            let rem_changed = (self.editor_resizable_rem.as_f32() - rem_size.as_f32()).abs() >= 0.5;
            let viewport_changed = self.editor_resizable_viewport_width > Pixels::ZERO
                && (self.editor_resizable_viewport_width - viewport_width).abs() >= px(1.0);
            if rem_changed || viewport_changed {
                self.editor_resizable_rem = rem_size;
                self.editor_resizable_viewport_width = viewport_width;
                self.editor_resizable_state = cx.new(|_| ResizableState::default());
            } else if self.editor_resizable_viewport_width <= Pixels::ZERO && viewport_width > Pixels::ZERO {
                self.editor_resizable_viewport_width = viewport_width;
            }
        }

        let right_panel_content = if is_terminal {
            self.ensure_terminal(window, cx).into_any_element()
        } else {
            let value_editor = self
                .value_editor
                .get_or_insert_with(|| {
                    debug!("Creating new value editor view");
                    let editor = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
                    self.editor_dirty_subscription = Some(cx.subscribe(&editor, |this, _, event, cx| match event {
                        EditorEvent::DirtyChanged => this.emit_dirty_changed_if_toggled(cx),
                    }));
                    editor
                })
                .clone();
            value_editor.into_any_element()
        };

        h_resizable("editor-container")
            .with_state(&self.editor_resizable_state)
            .child(
                resizable_panel()
                    .size(key_tree_width)
                    .size_range(min_width..effective_max)
                    .fixed()
                    .child(key_tree),
            )
            .child(
                resizable_panel()
                    .size_range(EDITOR_MIN_WIDTH..Pixels::MAX)
                    .child(right_panel_content),
            )
            .on_resize(cx.listener(move |this, event: &Entity<ResizableState>, _window, cx| {
                let Some(width) = event.read(cx).sizes().first() else {
                    return;
                };
                this.key_tree_width = *width;
                // Drags fire a stream of resize events — update state per
                // event, write the config once the drag settles. Quiet: the
                // width repaints locally via `this.key_tree_width` already.
                let width = *width;
                update_session_and_save_quiet_debounced(cx, "save_key_tree_width", move |state, _| {
                    state.set_key_tree_width(width);
                });
            }))
            .into_any_element()
    }
}

impl Render for ZedisContent {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let route = cx.global::<ZedisGlobalStore>().read(cx).route();
        let should_focus = std::mem::take(&mut self.should_focus);
        self.was_busy = self.server_state.read(cx).is_busy();
        let base = v_flex()
            .id("main-container")
            .role(Role::Main)
            .track_focus(&self.focus_handle)
            // Scope the Esc→back keybinding to the workspace only. The
            // command palette is a sibling of this view (see main.rs), so
            // it does NOT inherit this context — Esc there is handled by
            // the palette's own capture handler instead of being eaten by
            // NavAction::Back.
            .key_context("Workspace")
            .flex_1()
            .min_h_0()
            .h_full();

        match route {
            Route::Home | Route::Settings => {
                // Ensure the servers view exists *before* focusing. After
                // RouteChanged we used to focus the content shell only —
                // and `EditorAction::Search` (⌘F) is handled on the servers
                // page root, which is *not* on the focus path when the
                // shell holds focus. Re-target the servers focus handle so
                // ⌘F reaches the toolbar filter (same contract as key-tree).
                let servers = self.ensure_servers(window, cx);
                if should_focus {
                    servers.focus_handle(cx).focus(window, cx);
                }
                // Belt-and-suspenders: if focus lands on the content shell
                // (or a Home-route ancestor that bubbles here), still focus
                // the filter. The servers view's own handler covers the
                // page-root case.
                base.on_action(cx.listener(|this, e: &EditorAction, window, cx| match e {
                    EditorAction::Search => {
                        if let Some(servers) = this.servers.clone() {
                            servers.update(cx, |servers, cx| {
                                servers.focus_search(window, cx);
                            });
                        }
                    }
                    _ => cx.propagate(),
                }))
                .child(self.render_servers(window, cx))
                .into_any_element()
            }
            Route::Protos => {
                let proto_editor = self.ensure_proto_editor(window, cx);
                if should_focus {
                    proto_editor.focus_handle(cx).focus(window, cx);
                }
                base.child(div().size_full().child(proto_editor)).into_any_element()
            }
            #[cfg(not(target_family = "wasm"))]
            Route::Scripts => {
                let script_editor = self.ensure_script_editor(window, cx);
                if should_focus {
                    script_editor.focus_handle(cx).focus(window, cx);
                }
                base.child(div().size_full().child(script_editor)).into_any_element()
            }
            _ => {
                if should_focus {
                    self.focus_handle.focus(window, cx);
                }
                let is_busy = self.was_busy;
                // Tool panel for the current route; `None` ⇒ the editor
                // suite. Created only when actually shown (not while the
                // busy skeleton is up).
                let tool = if is_busy {
                    None
                } else {
                    route.server_view().and_then(|view| self.tool_view(view, window, cx))
                };

                base.when(is_busy, |this| this.child(self.render_loading(window, cx)))
                    .when(!is_busy, |this| {
                        this.child(
                            div().flex_1().w_full().relative().child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .size_full()
                                    .overflow_hidden()
                                    .map(|this| match tool {
                                        Some(view) => this.child(div().size_full().child(view)),
                                        None => this.child(self.render_editor(window, cx)),
                                    }),
                            ),
                        )
                    })
                    .on_action(cx.listener(move |this, event: &EditorAction, _window, cx| match event {
                        EditorAction::UpdateTtl
                        | EditorAction::Reload
                        | EditorAction::Rename
                        | EditorAction::Create
                        | EditorAction::ReloadKeyTree => {
                            this.server_state.update(cx, move |state, cx| {
                                state.emit_editor_action(*event, cx);
                            });
                        }
                        EditorAction::Cmd => {
                            activate_or_toggle_terminal(Some(&this.server_state), cx);
                        }
                        _ => {
                            cx.propagate();
                        }
                    }))
                    .into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_ui;
    use gpui::{AppContext, TestAppContext, px, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;
    use std::cell::Cell;
    use std::rc::Rc;

    #[gpui::test]
    fn server_info_updated_only_notifies_when_busy_gate_flips(cx: &mut TestAppContext) {
        init_ui(cx);
        let mut content_view = None;
        let handle = cx.open_window(size(px(900.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisContent::new(window, cx));
            content_view = Some(view.clone());
            Root::new(view, window, cx)
        });
        let content = content_view.expect("content built");
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("window open");

        let notify_count = Rc::new(Cell::new(0usize));
        let counter = notify_count.clone();
        let _sub = cx.update(|cx| {
            cx.observe(&content, move |_, _| {
                counter.set(counter.get() + 1);
            })
        });

        let server_state = content.read_with(cx, |c, _| c.server_state());
        server_state.update(cx, |_state, cx| {
            cx.emit(ServerEvent::ServerInfoUpdated);
        });
        assert_eq!(
            notify_count.get(),
            0,
            "unchanged is_busy should not re-render ZedisContent"
        );

        server_state.update(cx, |state, cx| {
            state.select("missing-server-for-test".into(), 0, cx);
        });
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("window open");
        assert!(notify_count.get() >= 1, "entering Loading should notify");

        notify_count.set(0);
        cx.run_until_parked();
        assert!(
            notify_count.get() >= 1,
            "leaving Loading via ServerInfoUpdated should notify to dismiss skeleton"
        );

        notify_count.set(0);
        server_state.update(cx, |_state, cx| {
            cx.emit(ServerEvent::ServerInfoUpdated);
        });
        assert_eq!(
            notify_count.get(),
            0,
            "subsequent ServerInfoUpdated with unchanged busy flag should be ignored"
        );
    }

    #[gpui::test]
    fn panel_slot_focuses_search_across_tool_panels_and_route_hops(cx: &mut TestAppContext) {
        use crate::states::MetricsTab;

        init_ui(cx);
        let mut content_view = None;
        let handle = cx.open_window(size(px(1100.), px(760.)), |window, cx| {
            let view = cx.new(|cx| ZedisContent::new(window, cx));
            content_view = Some(view.clone());
            Root::new(view, window, cx)
        });
        let content = content_view.expect("content built");
        cx.run_until_parked();

        let goto_view = |view: ServerView, tab: Option<MetricsTab>, cx: &mut TestAppContext| {
            cx.update(|cx| {
                cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
                    state.set_pending_metrics_tab(tab);
                    state.go_to(
                        Route::Server {
                            id: "srv-slot-test".into(),
                            db: 0,
                            view,
                        },
                        cx,
                    );
                });
            });
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .expect("window open");
            cx.run_until_parked();
        };

        // Config: ⌘F focuses Config filter input.
        goto_view(ServerView::Config, None, cx);
        let config_focus = cx
            .update_window(handle.into(), |_, window, cx| {
                content.update(cx, |c, cx| c.focus_search(window, cx));
                window.render_frame(cx);
                let slot = content
                    .read(cx)
                    .tool_views
                    .get(&ServerView::Config)
                    .expect("config slot");
                let cfg = slot
                    .view
                    .clone()
                    .downcast::<ZedisConfigEditor>()
                    .expect("config entity");
                let focus = cfg.read(cx).active_search_focus(cx);
                assert_eq!(window.focused(cx), Some(focus.clone()));
                focus
            })
            .expect("window open");

        // Hop Config -> Editor -> Config: Config survives navigation in PanelSlot and keeps focus hook.
        goto_view(ServerView::Editor, None, cx);
        goto_view(ServerView::Config, None, cx);
        cx.update_window(handle.into(), |_, window, cx| {
            content.update(cx, |c, cx| c.focus_search(window, cx));
            window.render_frame(cx);
            assert_eq!(window.focused(cx), Some(config_focus));
        })
        .expect("window open");

        // Clients & Slowlog panels focus their keyword filters.
        goto_view(ServerView::Clients, None, cx);
        cx.update_window(handle.into(), |_, window, cx| {
            content.update(cx, |c, cx| c.focus_search(window, cx));
            let slot = content
                .read(cx)
                .tool_views
                .get(&ServerView::Clients)
                .expect("clients slot");
            let clients = slot
                .view
                .clone()
                .downcast::<ZedisClientsManager>()
                .expect("clients entity");
            assert_eq!(window.focused(cx), Some(clients.read(cx).active_search_focus(cx)));
        })
        .expect("window open");

        goto_view(ServerView::Slowlog, None, cx);
        cx.update_window(handle.into(), |_, window, cx| {
            content.update(cx, |c, cx| c.focus_search(window, cx));
            let slot = content
                .read(cx)
                .tool_views
                .get(&ServerView::Slowlog)
                .expect("slowlog slot");
            let slowlog = slot
                .view
                .clone()
                .downcast::<ZedisSlowlogEditor>()
                .expect("slowlog entity");
            assert_eq!(window.focused(cx), Some(slowlog.read(cx).active_search_focus(cx)));
        })
        .expect("window open");

        // Metrics CommandStats & RawInfo sub-tabs delegate focus to their active child filter.
        goto_view(ServerView::Metrics, Some(MetricsTab::CommandStats), cx);
        cx.update_window(handle.into(), |_, window, cx| {
            content.update(cx, |c, cx| c.focus_search(window, cx));
            let slot = content
                .read(cx)
                .tool_views
                .get(&ServerView::Metrics)
                .expect("metrics slot");
            let metrics = slot.view.clone().downcast::<ZedisMetrics>().expect("metrics entity");
            assert_eq!(window.focused(cx), metrics.read(cx).active_search_focus(cx));
        })
        .expect("window open");

        goto_view(ServerView::Editor, None, cx);
        goto_view(ServerView::Metrics, Some(MetricsTab::RawInfo), cx);
        cx.update_window(handle.into(), |_, window, cx| {
            content.update(cx, |c, cx| c.focus_search(window, cx));
            let slot = content
                .read(cx)
                .tool_views
                .get(&ServerView::Metrics)
                .expect("metrics slot");
            let metrics = slot.view.clone().downcast::<ZedisMetrics>().expect("metrics entity");
            assert_eq!(window.focused(cx), metrics.read(cx).active_search_focus(cx));
        })
        .expect("window open");
    }
}
