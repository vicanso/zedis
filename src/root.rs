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

//! The `Zedis` root view: sidebar, workspace tabs (one connection each),
//! title bar, and the global action handlers. `main.rs` only launches it.

#[cfg(not(target_family = "wasm"))]
use crate::connection::servers_toml_redacted;
use crate::connection::{DangerKind, clear_expired_cache, get_server, get_servers};
use crate::constants::{SIDEBAR_AUTO_COLLAPSE_WIDTH, editor_key_bar_height};
#[cfg(not(target_family = "wasm"))]
use crate::db::PanelUsageManager;
use crate::db::{TRASH_RETENTION_MS, purge_all_trash};
use crate::dialogs::*;
#[cfg(not(target_family = "wasm"))]
use crate::helpers::channel;
use crate::helpers::pacing;
#[cfg(not(target_family = "wasm"))]
use crate::helpers::{BuildVariant, CrashReport, UpdateInfo, get_or_create_config_dir, is_app_store_build};
use crate::helpers::{
    ConfigRecovery, DEFAULT_UI_FONT_SIZE, DiagnosticsAction, EditorAction, MemuAction, NavAction, SidebarServerAction,
    UI_FONT_SIZE_MAX, UI_FONT_SIZE_MIN, WindowAction, WorkspaceTabAction, ZoomAction, apply_default_ui_font_size,
    apply_font_fallbacks, get_mono_font_family, humanize_keystroke, is_quiet_tag, resolve_tag_color, unix_ts_millis,
    workspace_tab_bar_background,
};
#[cfg(not(target_family = "wasm"))]
use crate::helpers::{
    Delivery, DiagnosticsInput, download_and_verify, export_diagnostics, fetch_latest_release, install_update,
    installer_requires_quit, platform_info,
};
use crate::startup::PKG_NAME;
#[cfg(not(target_family = "wasm"))]
use crate::startup::{GIT_SHA, VERSION};
#[cfg(not(target_family = "wasm"))]
use crate::states::i18n_update;
use crate::states::{
    ConnectionHealth, GlobalEvent, LocaleAction, NotificationCategory, ReadySessionRestore, Route, SelectThemeAction,
    ServerEvent, ServerToolsAction, ServerView, SettingsAction, ThemeAction, ZedisGlobalStore,
    get_active_alerts_snapshot, get_metrics_cache, i18n_common, i18n_sidebar, save_ui_locale,
    update_app_state_and_save,
};
// The window placement is written to `zedis.toml`; a tab has no file (ADR 9).
#[cfg(not(target_family = "wasm"))]
use crate::states::{WindowPlacement, save_app_state, update_app_state_and_save_quiet};
use crate::views::{
    ExportSource, ZedisCommandPalette, ZedisContent, ZedisMultiSearch, ZedisRecentKeysPalette, ZedisShortcutsOverlay,
    ZedisSidebar, ZedisTitleBar, confirm_dangerous_command, confirm_remove_server, open_account, open_compare,
    open_connection_diagnostics, open_features_dialog, open_key_export, open_key_import, open_new_group_dialog,
    open_settings, open_trash_dialog, open_troubleshoot_report,
};
use crate::window_setup::*;
use gpui::{
    Action, App, Bounds, Entity, MouseButton, Pixels, Point, Role, ScrollHandle, SharedString, Subscription, Task,
    Window, div, prelude::*, px,
};
use std::collections::{HashMap, HashSet};
// Only the custom-drawn title bar path uses this (Linux/FreeBSD keep
// server-side decorations — see the cfg at the open_window call).
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, InteractiveElementExt, Sizable, StyledExt, Theme, ThemeMode, ThemeStyled,
    WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    label::Label,
    menu::ContextMenuExt,
    notification::Notification,
    scroll::ScrollableMask,
    tooltip::Tooltip,
    v_flex,
};
#[cfg(not(target_family = "wasm"))]
use rust_i18n::t;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tracing::{error, info};

/// The desktop-only half of the root — see the module for why it is one.
#[cfg(not(target_family = "wasm"))]
mod desktop;
mod handlers;
mod overlays;
mod sidebar_resize;
mod tabs;

#[cfg(not(target_family = "wasm"))]
use desktop::DesktopOnly;
#[cfg(test)]
use sidebar_resize::SIDEBAR_RESIZE_HANDLE_ID;
use sidebar_resize::SidebarDrag;
use tabs::PendingNewTab;
#[cfg(test)]
pub(crate) use tabs::WORKSPACE_NEW_TAB_ID;
pub(crate) use tabs::{ContentTab, MAX_TABS, TabAction};

pub struct Zedis {
    pending_notification: Option<Notification>,
    last_bounds: Bounds<Pixels>,
    // views
    sidebar: Entity<ZedisSidebar>,
    /// The press-and-drag on the sidebar's resize handle, while one is going.
    sidebar_drag: SidebarDrag,
    /// Workspace tabs (single tab today; the tab bar UI comes later). Only
    /// the active tab's content reacts to global route/server broadcasts.
    tabs: Vec<ContentTab>,
    active_tab: usize,
    /// The tab strip's sideways scroll: eight pills with long connection
    /// names are wider than a narrow window.
    tab_scroll: ScrollHandle,
    /// Server IDs whose alert counts this root window has published to
    /// `ActiveAlertsSnapshot`, so cleanup only removes servers owned by this
    /// window without clobbering parallel test windows.
    synced_alert_servers: HashSet<String>,
    /// A cmd+click "open in new tab" or tray alert request awaiting `render` (`Window` needed).
    pending_new_tab: Option<PendingNewTab>,
    /// Deferred workspace-tab restoration ready to materialize on the next frame.
    pending_session_restore: Option<ReadySessionRestore>,
    command_palette: Entity<ZedisCommandPalette>,
    recent_keys_palette: Entity<ZedisRecentKeysPalette>,
    /// The multi-database search palette (⌘⇧F).
    multi_search: Entity<ZedisMultiSearch>,
    shortcuts_overlay: Entity<ZedisShortcutsOverlay>,
    title_bar: Option<Entity<ZedisTitleBar>>,
    theme_update_task: Option<Task<()>>,
    _clear_expired_cache: Option<Task<()>>,
    /// Everything only the desktop app has — the updater, the crash report,
    /// window placement. One gated field, so the browser
    /// build drops the feature set in one place (`root/desktop.rs`).
    #[cfg(not(target_family = "wasm"))]
    pub(crate) desktop: DesktopOnly,
    /// Config files that were damaged and recovered (or reset) while loading
    /// at startup — before any window existed to report it. Consumed in
    /// `render`, one notification each.
    pub(crate) pending_config_recoveries: Vec<ConfigRecovery>,
}

/// The root's housekeeping loop, for as long as the window is open.
fn start_housekeeping(cx: &mut Context<Zedis>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        // 30s ticks. The recycle-bin sweep and the idle expiry of every
        // tab's key histories piggyback on this loop:
        // first run on the first tick (~30s after launch, so a previous
        // session's expired entries don't linger), then hourly — this
        // keeps the 24h retention honest even for a Zedis left running
        // for days. Off-thread: it's a full-table redb scan.
        // The tick and the hourly count are paced per target
        // (`helpers::pacing`): 30s × 120 on the desktop.
        const TRASH_SWEEP_EVERY_TICKS: u64 = pacing::HOUSEKEEPING_HOURLY_TICKS;
        let mut tick: u64 = 0;
        loop {
            cx.background_executor().timer(pacing::HOUSEKEEPING_TICK).await;
            clear_expired_cache();
            if tick.is_multiple_of(TRASH_SWEEP_EVERY_TICKS) {
                // A week-long expiry needs no finer check than hourly.
                let _ = this.update(cx, |root, cx| {
                    root.prune_closed_tab_metrics(cx);
                    root.sync_active_alerts(cx);
                    for tab in &root.tabs {
                        let state = tab.content.read(cx).server_state();
                        state.update(cx, |state, cx| state.sweep_expired_histories(cx));
                    }
                });
                cx.background_spawn(async {
                    match purge_all_trash(unix_ts_millis() - TRASH_RETENTION_MS) {
                        Ok(removed) if removed > 0 => info!(removed, "purged expired trash entries"),
                        Ok(_) => {}
                        Err(e) => error!(error = %e, "trash purge failed"),
                    }
                })
                .detach();
            }
            tick += 1;
        }
    })
}

/// The connection diagnostics window for a saved connection — the
/// sidebar's Diagnose Connection.
fn diagnose_connection(server_id: &str, window: &mut Window, cx: &mut App) {
    if let Ok(server) = get_server(server_id) {
        open_connection_diagnostics(server, window, cx);
    }
}

impl Zedis {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sidebar = cx.new(|cx| ZedisSidebar::new(window, cx));
        let (tabs, active_tab) = tabs::restore_tabs(window, cx);
        // The palette fuzzy-searches the active connection's loaded keys, so
        // hand it the active tab's shared ServerState entity.
        let (server_state, page_focus) = {
            let content = tabs[active_tab].content.read(cx);
            (content.server_state(), content.focus_handle())
        };
        sidebar.update(cx, |sidebar, cx| sidebar.bind_to_tab(server_state.clone(), cx));
        let command_palette =
            cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus.clone(), window, cx));
        let recent_keys_palette =
            cx.new(|cx| ZedisRecentKeysPalette::new(server_state, page_focus.clone(), window, cx));
        let multi_search = cx.new(|cx| ZedisMultiSearch::new(page_focus.clone(), window, cx));
        #[cfg(not(target_family = "wasm"))]
        let desktop = DesktopOnly::new(window, cx);
        let shortcuts_overlay = cx.new(|cx| ZedisShortcutsOverlay::new(page_focus, cx));
        let global_state = cx.global::<ZedisGlobalStore>().state();
        cx.subscribe(&global_state, |this, _global_state, event, cx| {
            handlers::on_global_event(this, event, cx)
        })
        .detach();
        cx.observe_window_appearance(window, |this, _window, cx| handlers::on_window_appearance(this, cx))
            .detach();
        let clear_expired_cache = Some(start_housekeeping(cx));
        let title_bar = Some(cx.new(|cx| ZedisTitleBar::new(window, cx)));

        Self {
            sidebar,
            sidebar_drag: SidebarDrag::default(),
            tabs,
            active_tab,
            tab_scroll: ScrollHandle::new(),
            synced_alert_servers: HashSet::new(),
            pending_new_tab: None,
            pending_session_restore: None,
            command_palette,
            recent_keys_palette,
            multi_search,
            #[cfg(not(target_family = "wasm"))]
            desktop,
            shortcuts_overlay,
            pending_notification: None,
            title_bar,
            theme_update_task: None,
            _clear_expired_cache: clear_expired_cache,
            last_bounds: Bounds::default(),
            pending_config_recoveries: Vec::new(),
        }
    }

    /// The active tab's content column (what the root lays out and whose
    /// status bar is shown).
    fn active_content(&self) -> Entity<ZedisContent> {
        self.tabs[self.active_tab].content.clone()
    }

    /// Writes the diagnostics bundle (see `helpers::diagnostics`) and reveals
    /// it. The summary is assembled here because only the root knows the
    /// active tab's connection.
    #[cfg(not(target_family = "wasm"))]
    fn export_diagnostics(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let info = platform_info();
        let store = cx.global::<ZedisGlobalStore>().read(cx);
        let mut summary = format!(
            "Zedis diagnostics\nversion: {VERSION} ({GIT_SHA})\nrenderer: {}\nos: {}-{}\narch: {}\nconfig_dir: {}\nlocale: {}\ntheme: {:?} / {:?}\napp_store_build: {}\ntime: {}\n",
            BuildVariant::current().renderer(),
            info.os_type,
            info.version,
            info.architecture,
            get_or_create_config_dir()
                .map(|d| d.display().to_string())
                .unwrap_or_default(),
            store.locale(),
            store.theme(),
            store.theme_name(),
            is_app_store_build(),
            jiff::ZonedDateTime::now().strftime("%Y-%m-%dT%H:%M:%S%:z"),
        );
        let app_config = store.redacted_toml().unwrap_or_else(|e| format!("<unavailable: {e}>"));
        let locale = store.locale().to_string();
        let state = self.active_content().read(cx).server_state();
        let state = state.read(cx);
        if !state.server_id().is_empty() {
            let features = state.features();
            let unusable: Vec<String> = features
                .unusable()
                .iter()
                .map(|(c, s)| format!("{} ({s:?})", c.label()))
                .collect();
            summary.push_str(&format!(
            "\n[active connection]\nserver_id: {}\nredis_version: {}\nserver_type: {}\nflavor: {}\nreadonly: {}\nhealth: {:?}\nlast_error: {:?}\nfeatures_probed: {}\nunusable_commands: {}\n",
            state.server_id(),
            state.version(),
            state.nodes_description().server_type,
            features.flavor.label(),
            state.readonly(),
            state.connection_health(),
            state.last_connection_error(),
            features.probed,
            if unusable.is_empty() {
                "none".to_string()
            } else {
                unusable.join(", ")
            },
        ));
        }
        let servers_config = servers_toml_redacted().unwrap_or_else(|e| format!("<unavailable: {e}>"));
        let mut input = DiagnosticsInput {
            summary,
            app_config,
            servers_config,
        };
        input.append_panel_usage(&PanelUsageManager::list_all());
        // Reading the logs and writing the zip is file work: off the UI
        // thread, and the notice lands when it is done.
        cx.spawn_in(window, async move |_, cx| {
            let result = cx.background_spawn(async move { export_diagnostics(&input) }).await;
            let _ = cx.update(|window, cx| match result {
                Ok(path) => {
                    info!(path = %path.display(), "diagnostics bundle written");
                    let message = t!(
                        "sidebar.diagnostics_saved",
                        path = path.display().to_string(),
                        locale = &locale
                    );
                    window.push_notification(Notification::success(message.to_string()), cx);
                    cx.reveal_path(&path);
                }
                Err(e) => {
                    error!(error = %e, "diagnostics bundle failed");
                    let message = t!("sidebar.diagnostics_failed", error = e.to_string(), locale = &locale);
                    window.push_notification(Notification::error(message.to_string()), cx);
                }
            });
        })
        .detach();
    }

    /// The bundle is a zip of local files; a tab has neither the files nor
    /// a place to put it. The menu item that reaches this is not offered.
    #[cfg(target_family = "wasm")]
    fn export_diagnostics(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = (window, cx);
        tracing::warn!("the diagnostics bundle is not available in the browser build");
    }

    /// Point the ⌘K / ⌘P palettes at the active tab — its server state, so
    /// they search the right connection's keys after a tab switch, and its
    /// page, which is where they and the other overlays (⌘/, ⌘⇧F) leave
    /// the focus.
    fn rebind_palettes(&mut self, cx: &mut Context<Self>) {
        let (server_state, page_focus) = {
            let content = self.tabs[self.active_tab].content.read(cx);
            (content.server_state(), content.focus_handle())
        };
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.bind_to_tab(server_state.clone(), cx));
        self.command_palette.update(cx, |palette, _| {
            palette.bind_to_tab(server_state.clone(), page_focus.clone());
        });
        self.recent_keys_palette
            .update(cx, |palette, _| palette.bind_to_tab(server_state, page_focus.clone()));
        self.multi_search
            .update(cx, |search, _| search.bind_to_page(page_focus.clone()));
        self.shortcuts_overlay
            .update(cx, |overlay, _| overlay.bind_to_page(page_focus));
    }

    /// Project the active tab's connection into the global store so the
    /// single-selection consumers (sidebar highlight, title bar, tray, status
    /// bar, …) follow the tab switch. Safe to call with an unchanged
    /// selection: `connect_server` re-announces it, and the active content's
    /// `select` is a no-op for the same `(server_id, db)`.
    fn project_active_tab(&mut self, cx: &mut Context<Self>) {
        let (id, db) = {
            let tab = &self.tabs[self.active_tab];
            (tab.server_id.clone(), tab.db)
        };
        cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
            if id.is_empty() {
                state.clear_selected_server(cx);
            } else {
                state.connect_server(id, db, cx);
            }
        });
    }

    /// The sidebar's menu on a connection (#204): each item is what the app
    /// already does from elsewhere — the row's click, the card's Edit, Clone
    /// and Delete, the status bar's link toggle — reached from the list.
    fn on_sidebar_server_action(&mut self, action: &SidebarServerAction, window: &mut Window, cx: &mut Context<Self>) {
        let store = cx.global::<ZedisGlobalStore>().clone();
        match action {
            SidebarServerAction::Open(id) => store.update(cx, |state, cx| {
                let db = state.open_db_for(id);
                state.connect_server(id.to_string(), db, cx);
            }),
            SidebarServerAction::OpenInNewTab(id) => store.update(cx, |state, cx| {
                let db = state.open_db_for(id);
                state.open_server_in_new_tab(id.to_string(), db, cx);
            }),
            SidebarServerAction::Edit(id) => store.update(cx, |state, cx| state.edit_server(id, cx)),
            SidebarServerAction::Clone(id) => store.update(cx, |state, cx| state.clone_server(id, cx)),
            SidebarServerAction::Diagnose(id) => diagnose_connection(id, window, cx),
            SidebarServerAction::MoveToGroup { id, group } => store.update(cx, |state, cx| {
                state.set_server_group(id, Some(group.to_string()), cx);
            }),
            SidebarServerAction::MoveToNewGroup(id) => open_new_group_dialog(id.clone(), window, cx),
            SidebarServerAction::Disconnect(id) | SidebarServerAction::Reconnect(id) => {
                let disconnect = matches!(action, SidebarServerAction::Disconnect(_));
                // Every tab on the connection: the sidebar's dot is theirs
                // together, and one left connected would keep it green.
                let states: Vec<_> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.server_id == id.as_ref())
                    .map(|tab| tab.content.read(cx).server_state())
                    .collect();
                for state in states {
                    state.update(cx, |state, cx| {
                        if disconnect {
                            state.disconnect(cx);
                        } else {
                            state.reconnect(cx);
                        }
                    });
                }
            }
            SidebarServerAction::Delete(id) => confirm_remove_server(id, window, cx),
        }
    }

    /// Hand the sidebar the link health of every open tab's server, so its
    /// dots say what the status bar says — for every tab, not only the
    /// active one. Two tabs on one server share a pool, so the better
    /// reading wins: a connected tab means the server answers.
    fn sync_sidebar_health(&self, cx: &mut Context<Self>) {
        fn rank(health: ConnectionHealth) -> u8 {
            match health {
                ConnectionHealth::Unknown => 0,
                ConnectionHealth::Offline => 1,
                ConnectionHealth::Reconnecting => 2,
                ConnectionHealth::Connected => 3,
            }
        }
        let mut health: HashMap<String, ConnectionHealth> = HashMap::new();
        for tab in &self.tabs {
            if tab.server_id.is_empty() {
                continue;
            }
            let reading = tab.content.read(cx).server_state().read(cx).connection_health();
            let slot = health.entry(tab.server_id.clone()).or_default();
            if rank(reading) > rank(*slot) {
                *slot = reading;
            }
        }
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_health(health, cx));
    }

    #[cfg(not(target_family = "wasm"))]
    fn persist_window_state(
        &mut self,
        new_bounds: Bounds<Pixels>,
        display: Option<(String, Point<Pixels>)>,
        maximized: bool,
        cx: &mut Context<Self>,
    ) {
        self.last_bounds = new_bounds;
        self.save_window_placement(new_bounds, display, maximized, cx);
    }

    /// The browser sizes the page, and a tab has no file to write a
    /// placement to: the comparison above is all there is (ADR 9).
    #[cfg(target_family = "wasm")]
    fn persist_window_state(
        &mut self,
        new_bounds: Bounds<Pixels>,
        display: Option<(String, Point<Pixels>)>,
        maximized: bool,
        cx: &mut Context<Self>,
    ) {
        self.last_bounds = new_bounds;
        let _ = (display, maximized, cx);
    }

    /// Put the focus in the page before a dialog opens over it.
    ///
    /// The desktop's Settings is a window of its own: it takes the focus and
    /// the main window keeps its own as it was, so there is nothing to do.
    #[cfg(not(target_family = "wasm"))]
    fn keep_focus_in_page(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// In the browser Settings is a dialog, and a dialog hands the focus
    /// back to whatever held it when it opened. Opened from the title bar's
    /// menu that is the menu's button — outside the element these action
    /// handlers hang off — so once the dialog closed, ⌘, and every other
    /// focus-routed shortcut did nothing until the page was clicked. A field
    /// in the page that already holds the focus keeps it: that is where the
    /// caret should come back to.
    #[cfg(target_family = "wasm")]
    fn keep_focus_in_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.active_content();
        if !content.read(cx).contains_focused(window, cx) {
            content.update(cx, |content, cx| content.reclaim_focus(window, cx));
        }
    }

    fn render_titlebar(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let Some(title_bar) = self.title_bar.as_ref() else {
            return h_flex().into_any_element();
        };
        title_bar.clone().into_any_element()
    }
}

impl Render for Zedis {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_frame(window, cx);

        // The status bar is the bottom row *of the content column*, not of the
        // window: it starts where the sidebar ends, which is what lets the sidebar
        // run the full height (down to the window's bottom edge) instead of
        // stopping at a full-width bar. Shown only on server routes (mirrors
        // content.rs's route match — Home/Settings/Protos/Scripts have none).
        let route = cx.global::<ZedisGlobalStore>().read(cx).route();
        let show_status_bar = route.is_server();
        let status_bar = self.active_content().read(cx).status_bar();
        // Sidebar collapses to a narrow icon-only rail; the toggle saves state +
        // refreshes windows, so this re-reads the width on the next render.
        let viewport_width = window.viewport_size().width;
        let narrow = viewport_width > Pixels::ZERO && viewport_width < SIDEBAR_AUTO_COLLAPSE_WIDTH;
        let (sidebar_collapsed, saved_sidebar_width) = {
            let store = cx.global::<ZedisGlobalStore>().clone();
            if store.read(cx).sidebar_auto_collapsed() != narrow {
                store.update(cx, |state, _| state.set_sidebar_auto_collapsed(narrow));
            }
            let state = store.read(cx);
            (state.sidebar_collapsed(), state.sidebar_width())
        };
        let sidebar_width = self.sidebar_render_width(sidebar_collapsed, saved_sidebar_width, window, cx);

        let content = v_flex()
            .id(PKG_NAME)
            // No font_family here: gpui-component's `Root` (which wraps this
            // view) already cascades `theme.font_family` (`.SystemUIFont` by
            // default), so setting it again is redundant — and would override
            // a theme that customizes the UI font.
            .size_full()
            .child(self.render_titlebar(window, cx))
            .child(
                h_flex()
                    .id("zedis-body")
                    // Body row takes the remaining height (between title bar and
                    // the full-width status bar below); `min_h_0` lets its
                    // scrollable children shrink instead of forcing overflow.
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .bg(cx.theme().background)
                    .on_drag_move(cx.listener(Self::on_sidebar_drag_move))
                    .child(div().w(sidebar_width).flex_none().h_full().child(self.sidebar.clone()))
                    // Content column: tab strip on top, then the content itself,
                    // then the status bar. All three are bounded by the column, so
                    // they line up with each other and leave the sidebar its own
                    // full-height strip to the left.
                    .child(
                        v_flex()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .children(self.render_tab_bar(window, cx))
                            // `flex_1` + `min_h_0`: the content takes what's left
                            // after the strip and the status bar, and yields (rather
                            // than overflowing) instead of pushing the bar off-screen.
                            .child(div().flex_1().min_h_0().w_full().child(self.active_content()))
                            .when(show_status_bar, |this| this.child(status_bar))
                            .when(!sidebar_collapsed, |this| {
                                this.child(self.sidebar_resize_handle(saved_sidebar_width, cx))
                            }),
                    ),
            )
            // Command palette overlays everything (absolute, full-size
            // when open; zero-footprint when closed).
            .child(self.command_palette.clone())
            // Recent-keys Quick Open (⌘P); same overlay model.
            .child(self.recent_keys_palette.clone());
        // Multi-database search (⌘⇧F); same overlay model.
        let content = content.child(self.multi_search.clone());
        // Keyboard-shortcuts reference overlay (⌘/), same overlay
        // model as the palette; rendered last so it stacks on top.
        let content = content.child(self.shortcuts_overlay.clone());
        content
            .map(apply_font_fallbacks)
            .on_action(cx.listener(handlers::on_theme))
            .on_action(cx.listener(handlers::on_select_theme))
            .on_action(cx.listener(handlers::on_locale))
            .on_action(cx.listener(handlers::on_settings))
            .on_action(cx.listener(handlers::on_diagnostics))
            .on_action(cx.listener(handlers::on_server_tool))
            .on_action(cx.listener(handlers::on_tab))
            .on_action(cx.listener(handlers::on_sidebar_server))
            .on_action(cx.listener(handlers::on_workspace_tab))
            .on_action(cx.listener(handlers::on_zoom))
            .on_action(cx.listener(handlers::on_window))
            .on_action(cx.listener(handlers::on_menu))
            .on_action(cx.listener(handlers::on_editor))
            .on_action(cx.listener(handlers::on_nav))
    }
}

impl Zedis {
    /// What a frame does before it draws: the window's placement saved
    /// when it moved, what was left to say (notifications, recovered
    /// configuration), the prompts and the welcome card, the font size,
    /// and a tab asked for — which needs the `Window` to be built.
    fn prepare_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current_bounds = window.bounds();
        if current_bounds != self.last_bounds {
            // The display the window is currently on, used to anchor the saved
            // placement to it (so it survives multi-monitor rearrangement).
            let display = window
                .display(cx)
                .and_then(|d| Some((d.uuid().ok()?.to_string(), d.bounds().origin)));
            self.persist_window_state(current_bounds, display, window.is_maximized(), cx);
        }
        if let Some(notification) = self.pending_notification.take() {
            window.push_notification(notification, cx);
        }
        for recovery in std::mem::take(&mut self.pending_config_recoveries) {
            let message = config_recovery_message(&recovery, cx);
            // Losing the server list (secrets included) is an error; a
            // successful restore from `.bak` is only worth a warning.
            let notification = match recovery {
                ConfigRecovery::Reset { .. } => Notification::error(message),
                ConfigRecovery::RestoredFromBackup { .. } => Notification::warning(message),
            };
            window.push_notification(notification, cx);
        }
        // The crash report, the install-quit prompt, and the What's New toast.
        #[cfg(not(target_family = "wasm"))]
        self.open_desktop_prompts(window, cx);
        if let Some(font_size) = cx.global::<ZedisGlobalStore>().read(cx).font_rem_px() {
            window.set_rem_size(font_size);
        }
        if let Some(plan) = self.pending_session_restore.take() {
            self.apply_restored_session(plan, window, cx);
        }
        if let Some(pending) = self.pending_new_tab.take() {
            let existing = (!pending.force)
                .then(|| {
                    self.tabs
                        .iter()
                        .position(|tab| tab.server_id.as_str() == pending.server_id.as_str() && tab.db == pending.db)
                })
                .flatten();
            if let Some(ix) = existing {
                self.activate_tab(ix, Some(window), cx);
                if pending.view == ServerView::Metrics {
                    self.focus_open_server_metrics_on_tab(ix, pending.server_id.into(), cx);
                } else {
                    self.project_active_tab(cx);
                }
            } else if self.tabs.len() >= MAX_TABS {
                // `pending_session_restore` just expanded the strip, so enforce
                // the tab cap before appending another tab and open in place.
                window.push_notification(Self::tab_limit_notification(cx), cx);
                self.open_target_in_active_tab(pending.server_id, pending.db, pending.view, cx);
            } else {
                // Build the new tab's content now that we have the `Window`, make
                // it the active tab, then project the connection — the fresh
                // content (already subscribed) receives the `ServerSelected` and
                // loads the server.
                let content = cx.new(|cx| ZedisContent::new(window, cx));
                self.tabs[self.active_tab]
                    .content
                    .update(cx, |content, cx| content.set_active(false, cx));
                self.tabs
                    .push(ContentTab::new(pending.server_id.clone(), pending.db, content, cx));
                self.active_tab = self.tabs.len() - 1;
                self.rebind_palettes(cx);
                self.open_target_in_active_tab(pending.server_id, pending.db, pending.view, cx);
            }
        }
    }
}

#[cfg(test)]
mod ui_tests {
    use super::*;
    use crate::connection::{RedisServer, set_servers_cache};
    use crate::states::ZedisAppState;
    use crate::test_support::{hold_the_server_list, init_ui};
    use gpui::{AnyWindowHandle, MouseButton, TestAppContext, point, px, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::{TestEventExt, TestWindowExt};

    fn open_root_with_size(cx: &mut TestAppContext, width: Pixels, height: Pixels) -> (AnyWindowHandle, Entity<Zedis>) {
        cx.update(place_notifications);
        let mut root = None;
        let handle = cx.open_window(size(width, height), |window, cx| {
            let view = cx.new(|cx| Zedis::new(window, cx));
            root = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        (handle.into(), root.expect("the window built the root"))
    }

    fn open_root(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Zedis>) {
        open_root_with_size(cx, px(1280.), px(800.))
    }

    /// Send `action` from inside the active page, as a key or a menu does.
    fn send(cx: &mut TestAppContext, handle: AnyWindowHandle, root: &Entity<Zedis>, action: impl Action) {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let focus = root.read(cx).active_content().read(cx).focus_handle();
            focus.focus(window, cx);
            window.dispatch_action(Box::new(action), cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
    }

    fn stored<T>(cx: &mut TestAppContext, read: impl FnOnce(&ZedisAppState) -> T) -> T {
        cx.read(|cx| read(cx.global::<ZedisGlobalStore>().read(cx)))
    }

    /// The strip as the root holds it: each tab's connection, and which tab
    /// is active.
    fn strip(cx: &mut TestAppContext, root: &Entity<Zedis>) -> (Vec<(String, usize)>, usize) {
        root.read_with(cx, |root, _| {
            (
                root.tabs.iter().map(|tab| (tab.server_id.clone(), tab.db)).collect(),
                root.active_tab,
            )
        })
    }

    /// Ask for a tab on each of `ids`, as the sidebar's Open in New Tab
    /// does; `force` is ⌘⇧-click, which opens one even where there is one.
    fn open_in_new_tabs(cx: &mut TestAppContext, handle: AnyWindowHandle, ids: &[&str], force: bool) {
        for id in ids {
            let id = SharedString::from(id.to_string());
            cx.update(|cx| {
                cx.global::<ZedisGlobalStore>()
                    .state()
                    .update(cx, |_, cx| cx.emit(GlobalEvent::ServerOpenInNewTab(id, 0, force)));
            });
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("the window is open");
            cx.run_until_parked();
        }
    }

    fn owned(tabs: &[(&str, usize)]) -> Vec<(String, usize)> {
        tabs.iter().map(|(id, db)| (id.to_string(), *db)).collect()
    }

    fn dialog_open(cx: &mut TestAppContext, handle: AnyWindowHandle) -> bool {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.has_active_dialog(cx)
        })
        .expect("the window is open")
    }

    /// The settings the root's actions change, and where its routes go: the
    /// language, the zoom, the theme, the Protos and Scripts pages, a
    /// server tool's view and Pub/Sub back on the editor.
    #[gpui::test]
    fn the_roots_actions_change_what_they_name(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, root) = open_root(cx);

        send(cx, handle, &root, LocaleAction::De);
        assert_eq!(stored(cx, |s| s.locale().to_string()), "de");
        send(cx, handle, &root, ZoomAction::In);
        assert_eq!(stored(cx, |s| s.font_rem_px()), Some(DEFAULT_UI_FONT_SIZE + 1.));
        send(cx, handle, &root, ZoomAction::Reset);
        // The default size is stored as no size at all.
        assert_eq!(
            stored(cx, |s| s.font_rem_px().unwrap_or(DEFAULT_UI_FONT_SIZE)),
            DEFAULT_UI_FONT_SIZE
        );
        send(cx, handle, &root, ThemeAction::Dark);
        assert_eq!(stored(cx, |s| s.theme()), Some(ThemeMode::Dark));
        assert!(cx.read(|cx| cx.theme().is_dark()));

        send(cx, handle, &root, SettingsAction::Protos);
        assert!(matches!(stored(cx, |s| s.route()), Route::Protos));
        send(cx, handle, &root, SettingsAction::Scripts);
        assert!(matches!(stored(cx, |s| s.route()), Route::Scripts));

        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .clone()
                .update(cx, |state, cx| state.connect_server("scratch".into(), 0, cx));
        });
        cx.run_until_parked();
        send(cx, handle, &root, ServerToolsAction::Monitor);
        assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Monitor));
        send(cx, handle, &root, ServerToolsAction::Persistence);
        assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Persistence));
        send(cx, handle, &root, ServerToolsAction::PubsubMode);
        assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Editor));
    }

    /// A tab asked for is built on the next frame; ⌘1 goes to the first,
    /// a tab's Close takes it away, and ⌘W closes the active tab while
    /// there is another.
    #[gpui::test]
    fn the_roots_tabs_follow_their_actions(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, root) = open_root(cx);
        let tabs = |cx: &mut TestAppContext| root.read_with(cx, |root, _| (root.tabs.len(), root.active_tab));
        assert_eq!(tabs(cx), (1, 0));

        for _ in 0..2 {
            cx.update(|cx| {
                cx.global::<ZedisGlobalStore>()
                    .state()
                    .update(cx, |_, cx| cx.emit(GlobalEvent::ServerOpenInNewTab("".into(), 0, true)));
            });
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("the window is open");
            cx.run_until_parked();
        }
        assert_eq!(tabs(cx), (3, 2));

        send(cx, handle, &root, WorkspaceTabAction::Select(0));
        assert_eq!(tabs(cx), (3, 0));
        send(cx, handle, &root, TabAction::Close(2));
        assert_eq!(tabs(cx).0, 2);
        send(cx, handle, &root, MemuAction::Close);
        assert_eq!(tabs(cx).0, 1);
        send(cx, handle, &root, MemuAction::Close);
        assert_eq!(tabs(cx).0, 1, "the last tab is the app's to close");
    }

    /// A drag moves a tab and the active one with it; Open in New Tab finds
    /// the tab already open on that connection rather than opening a second;
    /// the tab menu's Close Right and Close Others leave what they name —
    /// and each change is written down for the next launch.
    #[gpui::test]
    fn the_tab_strip_moves_finds_and_closes_its_tabs(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, root) = open_root(cx);
        open_in_new_tabs(cx, handle, &["a", "b", "c"], true);
        assert_eq!(strip(cx, &root), (owned(&[("", 0), ("a", 0), ("b", 0), ("c", 0)]), 3));

        root.update(cx, |root, cx| root.move_tab(3, 0, cx));
        cx.run_until_parked();
        assert_eq!(strip(cx, &root), (owned(&[("c", 0), ("", 0), ("a", 0), ("b", 0)]), 0));
        assert_eq!(stored(cx, |s| s.open_tabs().to_vec()), strip(cx, &root).0);

        open_in_new_tabs(cx, handle, &["a"], false);
        assert_eq!(strip(cx, &root), (owned(&[("c", 0), ("", 0), ("a", 0), ("b", 0)]), 2));

        send(cx, handle, &root, TabAction::CloseRight(1));
        assert_eq!(strip(cx, &root), (owned(&[("c", 0), ("", 0)]), 1));
        send(cx, handle, &root, TabAction::CloseOthers(0));
        assert_eq!(strip(cx, &root), (owned(&[("c", 0)]), 0));
        assert_eq!(stored(cx, |s| s.open_tabs().to_vec()), owned(&[("c", 0)]));
    }

    /// A selection made in a tab is that tab's connection from then on. Past
    /// the limit, Open in New Tab opens in the tab that is active and says
    /// why there is no new one.
    #[gpui::test]
    fn a_tab_follows_its_selection_and_one_past_the_limit_opens_in_place(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, root) = open_root(cx);
        // Home tabs: no connection, so nothing else has anything to say.
        let home = vec![""; MAX_TABS - 1];
        open_in_new_tabs(cx, handle, &home, true);
        assert_eq!(strip(cx, &root).0.len(), MAX_TABS);

        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .state()
                .update(cx, |_, cx| cx.emit(GlobalEvent::ServerSelected("picked".into(), 2)));
        });
        cx.run_until_parked();
        let (tabs, active) = strip(cx, &root);
        assert_eq!(tabs[active], ("picked".to_string(), 2));
        assert_eq!(stored(cx, |s| s.open_tabs().to_vec()), tabs);

        let shown = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.notifications(cx).len()
            })
            .expect("the window is open")
        };
        let before = shown(cx);
        open_in_new_tabs(cx, handle, &[""], true);
        assert_eq!(shown(cx), before + 1, "the limit is said");
        let (tabs, active) = strip(cx, &root);
        assert_eq!(tabs.len(), MAX_TABS, "no ninth tab");
        assert_eq!(tabs[active], (String::new(), 0), "the active tab took it");
    }

    /// The tabs a session ended with come back, each on its database: one on
    /// a connection that is gone is left out, and the remembered selection's
    /// tab is the active one.
    #[gpui::test]
    fn a_session_s_tabs_come_back_and_the_remembered_one_is_active(cx: &mut TestAppContext) {
        init_ui(cx);
        let _list = hold_the_server_list();
        let before = get_servers().unwrap_or_default();
        let entry = |id: &str| RedisServer {
            id: id.to_string(),
            name: id.to_string(),
            ..Default::default()
        };
        set_servers_cache(vec![entry("tab-a"), entry("tab-b")]);
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
                state.set_open_tabs(owned(&[("", 0), ("tab-a", 1), ("gone", 0), ("tab-b", 2)]));
                state.connect_server("tab-b".into(), 2, cx);
            });
        });
        cx.run_until_parked();
        let (_handle, root) = open_root(cx);
        let restored = strip(cx, &root);
        set_servers_cache(before);
        assert_eq!(restored, (owned(&[("", 0), ("tab-a", 1), ("tab-b", 2)]), 2));
    }

    /// First frame stays dialog-free (welcome modal removed); Esc closes an
    /// active dialog without leaving the route, and server tools open cleanly.
    #[gpui::test]
    fn the_root_opens_its_dialogs(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, root) = open_root(cx);
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();
        assert!(!dialog_open(cx, handle), "no welcome modal on empty launch");

        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .clone()
                .update(cx, |state, cx| state.connect_server("scratch".into(), 0, cx));
        });
        cx.run_until_parked();
        send(cx, handle, &root, ServerToolsAction::Capabilities);
        assert!(dialog_open(cx, handle), "Capabilities dialog opens");
        let route = stored(cx, |s| s.route());
        send(cx, handle, &root, NavAction::Back);
        assert!(!dialog_open(cx, handle), "Esc closes it");
        assert_eq!(stored(cx, |s| s.route()), route, "and goes nowhere");

        send(cx, handle, &root, ServerToolsAction::Trash);
        assert!(dialog_open(cx, handle), "Trash dialog opens");
        cx.update_window(handle, |_, window, cx| window.close_all_dialogs(cx))
            .expect("the window is open");
        cx.run_until_parked();
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn whats_new_notification_opens_changelog_dialog(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, root) = open_root(cx);
        root.update(cx, |root, cx| {
            root.desktop.pending_whats_new = Some("0.19.0".to_string());
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(!window.notifications(cx).is_empty(), "post-update toast is shown");
            assert!(window.find(WHATS_NEW_NOTIFICATION_ACTION_ID).visible());
            window.click(WHATS_NEW_NOTIFICATION_ACTION_ID, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(dialog_open(cx, handle), "clicking action opens changelog dialog");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find(WHATS_NEW_DIALOG_NOTES_ID).visible());
        })
        .expect("the window is open");
    }

    /// The workspace tab strip is hidden with a single tab; with two or more,
    /// its trailing New Tab button aligns horizontally with the sidebar's
    /// Home band, clicking it opens another Home tab, and reaching `MAX_TABS`
    /// disables it instead of growing past the limit.
    #[gpui::test]
    fn the_workspace_tab_strip_aligns_with_sidebar_and_creates_tabs_until_limit(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, root) = open_root(cx);

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find(WORKSPACE_NEW_TAB_ID).is_none(),
                "tab strip stays hidden when only one tab is open"
            );
        })
        .expect("the window is open");

        open_in_new_tabs(cx, handle, &[""], true);
        assert_eq!(strip(cx, &root), (owned(&[("", 0), ("", 0)]), 1));

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let new_btn = window.find(WORKSPACE_NEW_TAB_ID);
            let home_btn = window.find("sidebar-home-item");
            assert!(new_btn.visible());
            assert_ne!(new_btn.disabled(), Some(true));
            let new_center_y = new_btn.bounds().center().y;
            let home_center_y = home_btn.bounds().center().y;
            assert!(
                (new_center_y - home_center_y).abs() <= px(1.0),
                "tab strip new-tab button ({new_center_y:?}) should align with sidebar home ({home_center_y:?})"
            );
            window.click(WORKSPACE_NEW_TAB_ID, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();

        assert_eq!(strip(cx, &root), (owned(&[("", 0), ("", 0), ("", 0)]), 2));

        let remaining = vec![""; MAX_TABS - 3];
        open_in_new_tabs(cx, handle, &remaining, true);
        assert_eq!(strip(cx, &root).0.len(), MAX_TABS);

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let new_btn = window.find(WORKSPACE_NEW_TAB_ID);
            assert_eq!(new_btn.disabled(), Some(true));
            window.click(WORKSPACE_NEW_TAB_ID, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();

        assert_eq!(
            strip(cx, &root).0.len(),
            MAX_TABS,
            "disabled new-tab button must not exceed MAX_TABS"
        );
    }

    fn sidebar_width_px(cx: &mut TestAppContext, handle: AnyWindowHandle) -> Pixels {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.find("sidebar-container").bounds().size.width
        })
        .expect("the window is open")
    }

    fn drag_sidebar_to(cx: &mut TestAppContext, handle: AnyWindowHandle, target_x: Pixels) {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let center = window.find(SIDEBAR_RESIZE_HANDLE_ID).bounds().center();
            window.drag(center, point(target_x, center.y), cx);
            window.render_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
    }

    #[gpui::test]
    fn sidebar_border_drag_resizes_clamps_and_double_click_resets(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _) = open_root(cx);

        assert_eq!(sidebar_width_px(cx, handle), px(180.));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find(SIDEBAR_RESIZE_HANDLE_ID).visible());
        })
        .expect("the window is open");

        drag_sidebar_to(cx, handle, px(280.));
        assert_eq!(sidebar_width_px(cx, handle), px(280.));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(280.)));

        // Upper clamp: 400px max.
        drag_sidebar_to(cx, handle, px(500.));
        assert_eq!(sidebar_width_px(cx, handle), px(400.));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(400.)));

        // Lower clamp above collapse threshold (106px < 140px < 160px).
        drag_sidebar_to(cx, handle, px(140.));
        assert_eq!(sidebar_width_px(cx, handle), px(160.));
        assert!(!stored(cx, |s| s.sidebar_collapsed()));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(160.)));

        // Widen again, then double-click handle to reset to default 180px.
        drag_sidebar_to(cx, handle, px(280.));
        assert_eq!(sidebar_width_px(cx, handle), px(280.));

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.double_click(SIDEBAR_RESIZE_HANDLE_ID, cx);
            window.render_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        assert_eq!(stored(cx, |s| s.sidebar_width()), None);
        assert_eq!(sidebar_width_px(cx, handle), px(180.));
    }

    /// The edge moves by the pointer's travel since the press (grabbing it
    /// off the hairline never jumps it), and past a width limit it follows
    /// damped, then snaps back to the stored legal width on release.
    #[gpui::test]
    fn sidebar_drag_keeps_grab_offset_and_rubber_bands_past_limits(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _) = open_root(cx);
        assert_eq!(sidebar_width_px(cx, handle), px(180.));

        let press = |cx: &mut TestAppContext, dx: Pixels| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let center = window.find(SIDEBAR_RESIZE_HANDLE_ID).bounds().center();
                let grab = point(center.x + dx, center.y);
                window.pointer_move(grab, None, cx);
                window.pointer_down(grab, MouseButton::Left, cx);
                grab
            })
            .expect("the window is open")
        };
        let move_to = |cx: &mut TestAppContext, to: gpui::Point<Pixels>| {
            cx.update_window(handle, |_, window, cx| {
                window.pointer_move(to, Some(MouseButton::Left), cx);
            })
            .expect("the window is open");
            cx.run_until_parked();
        };
        let release = |cx: &mut TestAppContext, at: gpui::Point<Pixels>| {
            cx.update_window(handle, |_, window, cx| window.pointer_up(at, MouseButton::Left, cx))
                .expect("the window is open");
            cx.run_until_parked();
        };

        // Grabbed 3px right of the hairline and moved 4px: the edge moves 4px.
        // (The first 3px start the drag; GPUI reports moves after that.)
        let grab = press(cx, px(3.));
        move_to(cx, point(grab.x + px(3.), grab.y));
        move_to(cx, point(grab.x + px(4.), grab.y));
        assert_eq!(sidebar_width_px(cx, handle), px(184.), "the edge keeps the grab offset");

        // Far past the maximum: drawn damped beyond 400px, stored at 400px.
        let far = point(grab.x + px(400.), grab.y);
        move_to(cx, far);
        let stretched = sidebar_width_px(cx, handle);
        assert!(
            stretched > px(400.) && stretched < px(454.),
            "rubber band past max: {stretched:?}"
        );
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(400.)));
        release(cx, far);
        assert_eq!(sidebar_width_px(cx, handle), px(400.), "snaps to the legal width");

        // Between the collapse threshold and the minimum: damped, not collapsed.
        let grab = press(cx, px(0.));
        move_to(cx, point(grab.x - px(3.), grab.y));
        let short = point(grab.x - px(270.), grab.y);
        move_to(cx, short);
        let squeezed = sidebar_width_px(cx, handle);
        assert!(
            squeezed > px(106.) && squeezed < px(160.),
            "rubber band past min: {squeezed:?}"
        );
        assert!(!stored(cx, |s| s.sidebar_collapsed()));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(160.)));
        release(cx, short);
        assert_eq!(sidebar_width_px(cx, handle), px(160.), "snaps to the minimum");
    }

    #[gpui::test]
    fn sidebar_drag_past_threshold_auto_collapses_reexpands_and_preserves_width(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _) = open_root(cx);

        drag_sidebar_to(cx, handle, px(260.));
        assert_eq!(sidebar_width_px(cx, handle), px(260.));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(260.)));

        // Begin a continuous drag gesture on the handle and pull left past 106px threshold.
        let handle_center = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let center = window.find(SIDEBAR_RESIZE_HANDLE_ID).bounds().center();
                window.pointer_move(center, None, cx);
                window.pointer_down(center, MouseButton::Left, cx);
                window.pointer_move(point(center.x - px(10.), center.y), Some(MouseButton::Left), cx);
                window.pointer_move(point(px(80.), center.y), Some(MouseButton::Left), cx);
                window.render_frame(cx);
                center
            })
            .expect("the window is open");
        cx.run_until_parked();

        assert!(stored(cx, |s| s.sidebar_collapsed()));
        assert_eq!(sidebar_width_px(cx, handle), px(52.));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(260.)));

        // Without releasing, drag back right past the threshold to re-expand seamlessly.
        cx.update_window(handle, |_, window, cx| {
            window.pointer_move(point(px(220.), handle_center.y), Some(MouseButton::Left), cx);
            window.render_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        assert!(!stored(cx, |s| s.sidebar_collapsed()));
        assert_eq!(sidebar_width_px(cx, handle), px(220.));

        // Pull left again past threshold and release pointer: collapses & restores pre-drag 260px.
        cx.update_window(handle, |_, window, cx| {
            window.pointer_move(point(px(80.), handle_center.y), Some(MouseButton::Left), cx);
            window.pointer_up(point(px(80.), handle_center.y), MouseButton::Left, cx);
            window.render_frame(cx);
            assert!(window.try_find(SIDEBAR_RESIZE_HANDLE_ID).is_none());
        })
        .expect("the window is open");
        cx.run_until_parked();

        assert!(stored(cx, |s| s.sidebar_collapsed()));
        assert_eq!(sidebar_width_px(cx, handle), px(52.));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(260.)));

        // Clicking the rail expand button restores the pre-drag 260px width.
        cx.update_window(handle, |_, window, cx| {
            window.click("sidebar-rail-toggle", cx);
            window.render_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        assert!(!stored(cx, |s| s.sidebar_collapsed()));
        assert_eq!(sidebar_width_px(cx, handle), px(260.));
    }

    #[gpui::test]
    fn narrow_window_clamps_rendered_sidebar_without_overwriting_saved_width(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>().clone().update(cx, |state, _| {
                state.set_sidebar_collapsed(false);
                state.set_sidebar_width(Some(px(400.)));
            });
        });

        let (handle, _) = open_root_with_size(cx, px(960.), px(600.));
        assert_eq!(sidebar_width_px(cx, handle), px(360.));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(400.)));
    }

    #[gpui::test]
    fn narrow_window_auto_collapses_sidebar_until_user_expands(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _) = open_root_with_size(cx, px(960.), px(600.));

        assert_eq!(sidebar_width_px(cx, handle), px(52.));
        assert!(stored(cx, |s| s.sidebar_collapsed()));

        cx.update_window(handle, |_, window, cx| {
            window.click("sidebar-rail-toggle", cx);
            window.render_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        assert_eq!(sidebar_width_px(cx, handle), px(180.));
        assert!(!stored(cx, |s| s.sidebar_collapsed()));
    }

    #[gpui::test]
    fn editor_key_tree_stays_stable_when_sidebar_resizes(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _) = open_root(cx);

        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .clone()
                .update(cx, |state, cx| state.connect_server("scratch".into(), 0, cx));
        });
        cx.run_until_parked();

        let before_tree_width = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
                window.find("key-tree-container").bounds().size.width
            })
            .expect("the window is open");

        drag_sidebar_to(cx, handle, px(300.));
        assert_eq!(sidebar_width_px(cx, handle), px(300.));

        let after_tree_width = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
                window.find("key-tree-container").bounds().size.width
            })
            .expect("the window is open");

        assert!(
            (after_tree_width - before_tree_width).abs() <= px(1.0),
            "key tree width drifted during sidebar resize: before={before_tree_width:?}, after={after_tree_width:?}"
        );
    }

    #[gpui::test]
    fn deferred_web_session_restore_reconciles_multi_tab_and_empty_server_list(cx: &mut TestAppContext) {
        use crate::states::{UserPreferences, WorkspaceSession};

        init_ui(cx);
        let _list = hold_the_server_list();
        let before = get_servers().unwrap_or_default();
        let entry = |id: &str| RedisServer {
            id: id.to_string(),
            name: id.to_string(),
            ..Default::default()
        };

        // Case 1: Empty server cache at startup + deferred restore keeps remembered session
        // intact during Home boot, then restores valid tabs & active route on initial fetch.
        set_servers_cache(Vec::new());
        let mut session = WorkspaceSession::default();
        session.set_route_and_selection_for_test(
            "config",
            Some(("srv-b".to_string(), 2)),
            owned(&[("srv-a", 0), ("gone", 0), ("srv-b", 2)]),
        );
        let deferred_state = cx.new(|_| ZedisAppState::from_parts(UserPreferences::default(), session, false));
        cx.update(|cx| {
            cx.set_global(ZedisGlobalStore::new(deferred_state.clone()));
            deferred_state.update(cx, |state, cx| state.activate_deferred_boot(cx));
        });
        assert!(stored(cx, |s| s.has_pending_server_restore()));
        assert_eq!(stored(cx, |s| s.route()), Route::Home);

        let (handle, root) = open_root(cx);
        assert_eq!(strip(cx, &root), (owned(&[("", 0)]), 0));

        set_servers_cache(vec![entry("srv-a"), entry("srv-b")]);
        cx.update(|cx| {
            deferred_state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx));
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();

        assert!(!stored(cx, |s| s.has_pending_server_restore()));
        assert_eq!(strip(cx, &root), (owned(&[("srv-a", 0), ("srv-b", 2)]), 1));
        assert_eq!(
            stored(cx, |s| s.route()),
            Route::Server {
                id: "srv-b".into(),
                db: 2,
                view: ServerView::Config,
            }
        );

        // Case 2: Initial server list arrives empty `[]` — must still clear pending state and settle on Home.
        set_servers_cache(Vec::new());
        let mut empty_session = WorkspaceSession::default();
        empty_session.set_route_and_selection_for_test(
            "metrics",
            Some(("srv-missing".to_string(), 0)),
            owned(&[("srv-missing", 0)]),
        );
        let empty_state = cx.new(|_| ZedisAppState::from_parts(UserPreferences::default(), empty_session, false));
        cx.update(|cx| {
            cx.set_global(ZedisGlobalStore::new(empty_state.clone()));
            empty_state.update(cx, |state, cx| state.activate_deferred_boot(cx));
        });
        let (handle2, root2) = open_root(cx);
        cx.update(|cx| {
            empty_state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx));
        });
        cx.run_until_parked();
        cx.update_window(handle2, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();

        assert!(!stored(cx, |s| s.has_pending_server_restore()));
        assert_eq!(strip(cx, &root2), (owned(&[("", 0)]), 0));
        assert_eq!(stored(cx, |s| s.route()), Route::Home);

        set_servers_cache(before);
    }

    #[gpui::test]
    fn deferred_restore_keeps_open_tabs_when_navigating_to_protos_or_home_before_servers_load(cx: &mut TestAppContext) {
        use crate::states::{UserPreferences, WorkspaceSession};

        init_ui(cx);
        let _list = hold_the_server_list();
        let before = get_servers().unwrap_or_default();
        let entry = |id: &str| RedisServer {
            id: id.to_string(),
            name: id.to_string(),
            ..Default::default()
        };

        // Case A: Navigate to Route::Protos before /v1/servers resolves.
        set_servers_cache(Vec::new());
        let mut session = WorkspaceSession::default();
        session.set_route_and_selection_for_test(
            "config",
            Some(("srv-b".to_string(), 2)),
            owned(&[("srv-a", 0), ("srv-b", 2)]),
        );
        let state = cx.new(|_| ZedisAppState::from_parts(UserPreferences::default(), session, false));
        cx.update(|cx| {
            cx.set_global(ZedisGlobalStore::new(state.clone()));
            state.update(cx, |state, cx| state.activate_deferred_boot(cx));
        });
        let (handle, root) = open_root(cx);

        cx.update(|cx| state.update(cx, |state, cx| state.go_to(Route::Protos, cx)));
        cx.run_until_parked();
        assert!(stored(cx, |s| s.has_pending_server_restore()));
        assert_eq!(stored(cx, |s| s.route()), Route::Protos);

        set_servers_cache(vec![entry("srv-a"), entry("srv-b")]);
        cx.update(|cx| state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx)));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();

        assert!(!stored(cx, |s| s.has_pending_server_restore()));
        assert_eq!(stored(cx, |s| s.route()), Route::Protos);
        assert_eq!(strip(cx, &root), (owned(&[("srv-a", 0), ("srv-b", 2)]), 1));

        // Case B: Explicitly navigate to Route::Home while already on the boot Home route.
        set_servers_cache(Vec::new());
        let mut home_session = WorkspaceSession::default();
        home_session.set_route_and_selection_for_test(
            "config",
            Some(("srv-b".to_string(), 2)),
            owned(&[("srv-a", 0), ("srv-b", 2)]),
        );
        let home_state = cx.new(|_| ZedisAppState::from_parts(UserPreferences::default(), home_session, false));
        cx.update(|cx| {
            cx.set_global(ZedisGlobalStore::new(home_state.clone()));
            home_state.update(cx, |state, cx| state.activate_deferred_boot(cx));
        });
        let (handle_home, root_home) = open_root(cx);

        cx.update(|cx| home_state.update(cx, |state, cx| state.go_to(Route::Home, cx)));
        cx.run_until_parked();
        assert!(stored(cx, |s| s.has_pending_server_restore()));

        set_servers_cache(vec![entry("srv-a"), entry("srv-b")]);
        cx.update(|cx| home_state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx)));
        cx.run_until_parked();
        cx.update_window(handle_home, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();

        assert_eq!(stored(cx, |s| s.route()), Route::Home);
        assert_eq!(stored(cx, |s| s.selected_server().cloned()), None);
        assert_eq!(
            stored(cx, |s| s.open_tabs().to_vec()),
            owned(&[("srv-a", 0), ("srv-b", 2)])
        );
        assert_eq!(strip(cx, &root_home).0, owned(&[("srv-a", 0), ("srv-b", 2)]));

        // Case C: Protos -> clear_selected_server (sidebar Home) still restores open_tabs.
        set_servers_cache(Vec::new());
        let mut clear_session = WorkspaceSession::default();
        clear_session.set_route_and_selection_for_test(
            "config",
            Some(("srv-b".to_string(), 2)),
            owned(&[("srv-a", 0), ("srv-b", 2)]),
        );
        let clear_state = cx.new(|_| ZedisAppState::from_parts(UserPreferences::default(), clear_session, false));
        cx.update(|cx| {
            cx.set_global(ZedisGlobalStore::new(clear_state.clone()));
            clear_state.update(cx, |state, cx| state.activate_deferred_boot(cx));
        });
        let (handle_clear, root_clear) = open_root(cx);
        cx.update(|cx| {
            clear_state.update(cx, |state, cx| {
                state.go_to(Route::Protos, cx);
                state.clear_selected_server(cx);
            });
        });
        cx.run_until_parked();
        set_servers_cache(vec![entry("srv-a"), entry("srv-b")]);
        cx.update(|cx| clear_state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx)));
        cx.run_until_parked();
        cx.update_window(handle_clear, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();

        assert_eq!(stored(cx, |s| s.route()), Route::Home);
        assert_eq!(strip(cx, &root_clear).0, owned(&[("srv-a", 0), ("srv-b", 2)]));

        set_servers_cache(before);
    }

    #[gpui::test]
    fn deferred_restore_preserves_active_tab_across_inplace_startup_deep_link(cx: &mut TestAppContext) {
        use crate::helpers::DeepLink;
        use crate::states::{UserPreferences, WorkspaceSession};

        init_ui(cx);
        let _list = hold_the_server_list();
        let before = get_servers().unwrap_or_default();
        let entry = |id: &str| RedisServer {
            id: id.to_string(),
            name: id.to_string(),
            ..Default::default()
        };

        set_servers_cache(Vec::new());
        let mut session = WorkspaceSession::default();
        session.set_route_and_selection_for_test(
            "config",
            Some(("srv-b".to_string(), 2)),
            owned(&[("srv-a", 0), ("srv-b", 2)]),
        );
        let state = cx.new(|_| ZedisAppState::from_parts(UserPreferences::default(), session, false));
        cx.update(|cx| {
            cx.set_global(ZedisGlobalStore::new(state.clone()));
            state.update(cx, |state, cx| state.activate_deferred_boot(cx));
        });
        let (handle, root) = open_root(cx);

        // Initial server list loads, followed immediately (before prepare_frame) by an
        // in-place startup deep link to `srv-c` Metrics view.
        set_servers_cache(vec![entry("srv-a"), entry("srv-b"), entry("srv-c")]);
        cx.update(|cx| state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx)));
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.open_deep_link(
                    DeepLink {
                        server: "srv-c".to_string(),
                        db: Some(1),
                        key: Some("k1".to_string()),
                        view: Some("metrics".to_string()),
                    },
                    cx,
                );
            });
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();

        // Tab 0 ("srv-a") stays intact; the restored active tab (index 1, previously "srv-b")
        // handles the in-place deep link to ("srv-c", 1).
        assert_eq!(strip(cx, &root), (owned(&[("srv-a", 0), ("srv-c", 1)]), 1));
        assert_eq!(
            stored(cx, |s| s.route()),
            Route::Server {
                id: "srv-c".into(),
                db: 1,
                view: ServerView::Metrics,
            }
        );
        assert_eq!(
            stored(cx, |s| s.open_tabs().to_vec()),
            owned(&[("srv-a", 0), ("srv-c", 1)])
        );
        root.read_with(cx, |root, cx| {
            assert_ne!(
                root.tabs[0].content.read(cx).server_state().read(cx).server_id(),
                "srv-c"
            );
        });

        set_servers_cache(before);
    }

    #[gpui::test]
    fn deferred_restore_enforces_max_tabs_when_pending_new_tab_coincides_with_restore(cx: &mut TestAppContext) {
        use crate::helpers::DeepLink;
        use crate::states::{UserPreferences, WorkspaceSession};

        init_ui(cx);
        let _list = hold_the_server_list();
        let before = get_servers().unwrap_or_default();
        let entry = |id: &str| RedisServer {
            id: id.to_string(),
            name: id.to_string(),
            ..Default::default()
        };

        let saved_tabs = owned(&[
            ("s1", 0),
            ("s2", 0),
            ("s3", 0),
            ("s4", 0),
            ("s5", 0),
            ("s6", 0),
            ("s7", 0),
            ("s8", 0),
        ]);
        let mut servers: Vec<RedisServer> = (1..=9).map(|i| entry(&format!("s{i}"))).collect();
        set_servers_cache(Vec::new());
        let mut session = WorkspaceSession::default();
        session.set_route_and_selection_for_test("editor", Some(("s2".to_string(), 0)), saved_tabs);
        let state = cx.new(|_| ZedisAppState::from_parts(UserPreferences::default(), session, false));
        cx.update(|cx| {
            cx.set_global(ZedisGlobalStore::new(state.clone()));
            state.update(cx, |state, cx| state.activate_deferred_boot(cx));
        });
        let (handle, root) = open_root(cx);

        set_servers_cache(std::mem::take(&mut servers));
        cx.update(|cx| state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx)));
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.open_deep_link(
                    DeepLink {
                        server: "s9".to_string(),
                        db: Some(0),
                        key: None,
                        view: Some("editor".to_string()),
                    },
                    cx,
                );
            });
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();

        let (tabs, active) = strip(cx, &root);
        assert_eq!(tabs.len(), tabs::MAX_TABS);
        assert_eq!(active, 1);
        assert_eq!(
            tabs,
            owned(&[
                ("s1", 0),
                ("s9", 0),
                ("s3", 0),
                ("s4", 0),
                ("s5", 0),
                ("s6", 0),
                ("s7", 0),
                ("s8", 0)
            ])
        );
        assert_eq!(
            stored(cx, |s| s.route()),
            Route::Server {
                id: "s9".into(),
                db: 0,
                view: ServerView::Editor,
            }
        );

        set_servers_cache(before);
    }

    #[gpui::test]
    fn opening_server_metrics_focuses_alerting_tab_and_db_preserving_tabs_and_alerts(cx: &mut TestAppContext) {
        use crate::connection::save_servers;
        use crate::db::get_alert_rules_manager;
        use crate::states::MetricsTab;
        use crate::test_support::hold_the_alert_snapshot;
        use zedis_core::alerts::{AlertComparator, AlertMetric, AlertRule, AlertSample};

        init_ui(cx);
        let _list = hold_the_server_list();
        let _alerts = hold_the_alert_snapshot();
        get_active_alerts_snapshot().clear();
        let before = get_servers().unwrap_or_default();

        let servers = vec![
            RedisServer {
                id: "alert-srv".to_string(),
                name: "Alerting".to_string(),
                ..Default::default()
            },
            RedisServer {
                id: "other-srv".to_string(),
                name: "Other".to_string(),
                ..Default::default()
            },
            RedisServer {
                id: "unopened-srv".to_string(),
                name: "Unopened".to_string(),
                default_db: Some(4),
                ..Default::default()
            },
        ];
        smol::block_on(save_servers(servers)).expect("save servers");

        get_alert_rules_manager()
            .save_rules(
                "alert-srv",
                true,
                vec![AlertRule {
                    metric: AlertMetric::LinkOffline,
                    enabled: true,
                    comparator: AlertComparator::Above,
                    threshold: 0.0,
                    sustained_secs: 0,
                    cooldown_secs: 60,
                }],
                None,
            )
            .expect("save alert rules");

        let (handle, root) = open_root(cx);
        // Tab 0: ("alert-srv", 0) with no alerts
        // Tab 1: ("alert-srv", 3) with Failed status and LinkOffline alert
        // Tab 2 (active foreground): ("other-srv", 1)
        open_in_new_tabs(cx, handle, &["alert-srv", "other-srv"], true);
        cx.update(|cx| {
            root.update(cx, |root, cx| {
                root.tabs[0]
                    .content
                    .read(cx)
                    .server_state()
                    .update(cx, |state, _| state.bind_failed_server_for_test("alert-srv", 0));
                root.tabs[0].server_id = "alert-srv".to_string();
                root.tabs[0].db = 0;

                let alerting_state = root.tabs[1].content.read(cx).server_state();
                alerting_state.update(cx, |state, cx| {
                    state.bind_failed_server_for_test("alert-srv", 3);
                    state.evaluate_alert_sample_for_test(
                        AlertSample {
                            timestamp_ms: 10_000,
                            link_offline: true,
                            ..Default::default()
                        },
                        cx,
                    );
                    assert_eq!(state.active_alerts().len(), 1);
                });
                root.tabs[1].server_id = "alert-srv".to_string();
                root.tabs[1].db = 3;

                root.tabs[2]
                    .content
                    .read(cx)
                    .server_state()
                    .update(cx, |state, _| state.bind_failed_server_for_test("other-srv", 1));
                root.tabs[2].server_id = "other-srv".to_string();
                root.tabs[2].db = 1;
                root.active_tab = 2;
                root.sync_active_alerts(cx);
            });
            cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
                state.set_pending_metrics_tab(Some(MetricsTab::RawInfo));
                state.focus_open_server_metrics("other-srv".into(), 1, cx);
            });
        });
        cx.run_until_parked();

        // Trigger the tray alert jump for `alert-srv`.
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .clone()
                .update(cx, |state, cx| state.open_server_metrics("alert-srv".to_string(), cx));
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();

        // Preferred the alerting `db == 3` tab (index 1), preserved both sibling tabs
        // (`("alert-srv", 0)` and `("other-srv", 1)`), switched to Metrics Overview,
        // and kept `active_alerts` + snapshot intact without resetting `Failed` state.
        assert_eq!(
            strip(cx, &root),
            (owned(&[("alert-srv", 0), ("alert-srv", 3), ("other-srv", 1)]), 1)
        );
        assert_eq!(
            stored(cx, |s| s.selected_server().cloned()),
            Some(("alert-srv".to_string(), 3))
        );
        assert_eq!(
            stored(cx, |s| s.route()),
            Route::Server {
                id: "alert-srv".into(),
                db: 3,
                view: ServerView::Metrics,
            }
        );
        assert_eq!(
            stored(cx, |s| s.pending_metrics_tab()),
            None,
            "consumed by ZedisMetrics"
        );
        root.read_with(cx, |root, cx| {
            let tab1_state = root.tabs[1].content.read(cx).server_state().read(cx);
            assert_eq!(tab1_state.db(), 3);
            assert_eq!(tab1_state.active_alerts().len(), 1);
            assert_eq!(tab1_state.active_alerts()[0].metric, AlertMetric::LinkOffline);
            let tab2_state = root.tabs[2].content.read(cx).server_state().read(cx);
            assert_eq!(tab2_state.server_id(), "other-srv");
            assert_eq!(tab2_state.db(), 1);
        });
        assert_eq!(get_active_alerts_snapshot().count_for("alert-srv"), 1);

        // Fallback when no open tab matches `unopened-srv`: uses `open_db_for` (db=4)
        // and opens a new tab instead of overwriting the active `alert-srv` tab.
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
                state.open_server_metrics("unopened-srv".to_string(), cx);
            });
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();

        assert_eq!(
            strip(cx, &root),
            (
                owned(&[
                    ("alert-srv", 0),
                    ("alert-srv", 3),
                    ("other-srv", 1),
                    ("unopened-srv", 4)
                ]),
                3
            )
        );
        assert_eq!(
            stored(cx, |s| s.route()),
            Route::Server {
                id: "unopened-srv".into(),
                db: 4,
                view: ServerView::Metrics,
            }
        );
        root.read_with(cx, |root, cx| {
            let tab1_state = root.tabs[1].content.read(cx).server_state().read(cx);
            assert_eq!(tab1_state.active_alerts().len(), 1);
        });

        get_active_alerts_snapshot().clear();
        smol::block_on(save_servers(before)).expect("restore servers");
    }
}
