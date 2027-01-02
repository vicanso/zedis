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

use crate::constants::SIDEBAR_AUTO_COLLAPSE_WIDTH;
use crate::helpers::{ConfigRecovery, apply_font_fallbacks};
use crate::startup::PKG_NAME;
use crate::states::{ReadySessionRestore, ServerFormRequest, ZedisGlobalStore};
use crate::views::{
    ZedisCommandPalette, ZedisContent, ZedisMultiSearch, ZedisRecentKeysPalette, ZedisShortcutsOverlay, ZedisSidebar,
    ZedisTitleBar, open_server_form_for_request,
};
use gpui::{Bounds, Entity, Pixels, ScrollHandle, Task, Window, div, prelude::*};
use gpui_kit::component::{ActiveTheme, h_flex, notification::Notification, v_flex};
use std::collections::HashSet;

/// The desktop-only half of the root — see the module for why it is one.
#[cfg(not(target_family = "wasm"))]
mod desktop;
mod diagnostics;
mod handlers;
mod housekeeping;
mod overlays;
mod sidebar_actions;
mod sidebar_resize;
mod tabs;
/// The browser twin of [`desktop`] for shared window-state and focus hooks.
#[cfg(target_family = "wasm")]
mod web;

#[cfg(not(target_family = "wasm"))]
use desktop::DesktopOnly;
use housekeeping::start_housekeeping;
use sidebar_resize::SidebarDrag;
use tabs::PendingNewTab;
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
    /// Queued Add/Edit/Clone server form modal waiting for a `Window` outside `ZedisAppState` borrow.
    pending_server_form: Option<ServerFormRequest>,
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
        let shortcuts_overlay = cx.new(|cx| ZedisShortcutsOverlay::new(page_focus, window, cx));
        let global_state = cx.global::<ZedisGlobalStore>().state();
        cx.subscribe_in(&global_state, window, |this, _global_state, event, window, cx| {
            handlers::on_global_event(this, event, window, cx)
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
            pending_server_form: None,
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
    pub(super) fn active_content(&self) -> Entity<ZedisContent> {
        self.tabs[self.active_tab].content.clone()
    }

    #[cfg(test)]
    pub(crate) fn active_content_for_test(&self) -> Entity<ZedisContent> {
        self.active_content()
    }

    #[cfg(test)]
    pub(crate) fn tab_count_for_test(&self) -> usize {
        self.tabs.len()
    }

    #[cfg(test)]
    pub(crate) fn sidebar_for_test(&self) -> Entity<ZedisSidebar> {
        self.sidebar.clone()
    }

    fn render_titlebar(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let Some(title_bar) = self.title_bar.as_ref() else {
            return h_flex().into_any_element();
        };
        title_bar.clone().into_any_element()
    }

    /// What a frame does before it draws: the window's placement saved
    /// when it moved, what was left to say (notifications, recovered
    /// configuration), the prompts, the font size, and a tab asked for —
    /// which needs the `Window` to be built.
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
        self.flush_pending_notifications(window, cx);
        // The crash report, the install-quit prompt, and the What's New toast.
        #[cfg(not(target_family = "wasm"))]
        self.open_desktop_prompts(window, cx);
        if let Some(font_size) = cx.global::<ZedisGlobalStore>().read(cx).font_rem_px() {
            window.set_rem_size(font_size);
        }
        if let Some(plan) = self.pending_session_restore.take() {
            self.apply_restored_session(plan, window, cx);
        }
        self.open_pending_new_tab(window, cx);
        self.open_pending_server_form(window, cx);
    }

    pub(super) fn open_pending_server_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.pending_server_form.take() else {
            return;
        };
        self.keep_focus_in_page(window, cx);
        open_server_form_for_request(&request, window, cx);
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
                if let Some(title_bar) = &self.title_bar {
                    title_bar.update(cx, |_, cx| cx.notify());
                }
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
            .on_action(cx.listener(handlers::on_toggle_sidebar))
            .on_action(cx.listener(handlers::on_window))
            .on_action(cx.listener(handlers::on_menu))
            .on_action(cx.listener(handlers::on_editor))
            .on_action(cx.listener(handlers::on_nav))
    }
}

#[cfg(test)]
mod tests;
