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

//! ⌘P recent-keys palette: pick from the current connection's MRU list
//! (same data as the key-tree "Recently Opened" submenu). Mirrors the
//! command-palette overlay model — global toggle, Esc/backdrop close,
//! ↑↓/Enter navigation — but only lists recent keys.

use crate::db::{get_recent_keys_manager, recent_keys_scope};
use crate::helpers::{fuzzy_score, get_mono_font_family};
use crate::states::{Route, ServerView, ZedisGlobalStore, ZedisServerState, i18n_recent_keys_palette};
use crate::views::OverlayLayout;
use crate::views::overlay_handoff::{
    HeldFocus, OverlayEntrance, OverlayHandoff, finish_overlay_backdrop, overlay_backdrop, overlay_dismiss_button,
    style_overlay_panel,
};
use crate::views::placeholders::Placeholders;
use gpui::{Context, FocusHandle, Focusable, KeyDownEvent, ScrollHandle, Window, div, prelude::*};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{ActiveTheme, label::Label, v_flex};
use std::mem::take;

/// The dim layer behind the panel; a click on it closes the palette.
const RECENT_KEYS_BACKDROP_ID: &str = "recent-keys-palette-backdrop";

pub struct ZedisRecentKeysPalette {
    server_state: gpui::Entity<ZedisServerState>,
    /// Snapshot of MRU keys taken when the palette opens.
    recent: Vec<gpui::SharedString>,
    /// Whether a server connection is in context (not Home/Settings).
    in_server_context: bool,
    open: bool,
    query: gpui::Entity<gpui_kit::component::input::InputState>,
    selected: usize,
    focus_handle: FocusHandle,
    pending_focus: bool,
    /// Focus that was live when the palette opened; handed back on close.
    prev_focus: Option<FocusHandle>,
    /// The active tab's page, where the focus goes when there is nothing
    /// to hand it back to (same contract as the command palette).
    page_focus: FocusHandle,
    /// Set on close; the next (closed) render restores `prev_focus` — or
    /// hands on to the page when there is none ([`Self::hand_focus_on`]).
    /// Deferred because `toggle` has no `Window`.
    pending_restore: bool,
    /// The focus another overlay held for its opener when it yielded to
    /// this one ([`OverlayHandoff`]).
    handoff: OverlayHandoff,
    scroll_handle: ScrollHandle,
    /// The search field's placeholder, worded again after a language change.
    placeholders: Placeholders,
}

impl ZedisRecentKeysPalette {
    pub fn new(
        server_state: gpui::Entity<ZedisServerState>,
        page_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx));
        let mut placeholders = Placeholders::new(cx);
        placeholders.add(
            &query,
            |cx| i18n_recent_keys_palette(cx, "search_placeholder"),
            window,
            cx,
        );
        Self {
            server_state,
            recent: Vec::new(),
            in_server_context: false,
            open: false,
            query,
            selected: 0,
            focus_handle: cx.focus_handle(),
            pending_focus: false,
            prev_focus: None,
            page_focus,
            pending_restore: false,
            handoff: OverlayHandoff::default(),
            scroll_handle: ScrollHandle::new(),
            placeholders,
        }
    }

    /// Rebind to another tab (the root swaps this on workspace-tab switch):
    /// its server state, so the palette lists the active tab's keys, and
    /// its page, so a jump leaves the focus in the tab it was made in.
    pub fn bind_to_tab(&mut self, server_state: gpui::Entity<ZedisServerState>, page_focus: FocusHandle) {
        self.server_state = server_state;
        self.page_focus = page_focus;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Close without handing the focus back, because another overlay is
    /// opening in its place ([`OverlayHandoff`]).
    pub fn yield_focus(&mut self, cx: &mut Context<Self>) -> HeldFocus {
        if !self.open {
            return None;
        }
        self.open = false;
        self.pending_restore = false;
        cx.notify();
        self.handoff
            .yield_held(take(&mut self.pending_focus), &mut self.prev_focus)
    }

    /// Hand back what a yielding overlay held, instead of the live focus.
    pub fn inherit_focus(&mut self, held: HeldFocus) {
        self.handoff.inherit(held);
    }

    /// Open (or close if already open). Input reset/focus is deferred to
    /// `render` because the global action handler has no `Window`.
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        self.handoff.sync_open(self.open);
        if self.open {
            self.selected = 0;
            self.pending_focus = true;
            self.scroll_handle.set_offset(gpui::Point::default());
            let (has_server, current_route) = {
                let state = cx.global::<ZedisGlobalStore>().read(cx);
                (state.selected_server().is_some(), state.route())
            };
            self.in_server_context = has_server && !matches!(current_route, Route::Home | Route::Settings);
            self.recent = if self.in_server_context {
                let s = self.server_state.read(cx);
                let scope = recent_keys_scope(s.server_id(), s.db());
                get_recent_keys_manager()
                    .records(&scope)
                    .unwrap_or_default()
                    .into_iter()
                    .map(Into::into)
                    .collect()
            } else {
                Vec::new()
            };
        } else {
            self.pending_restore = true;
        }
        cx.notify();
    }

    /// Close after jumping to a key: the route may just have changed, so
    /// the pre-open focus target may be gone — the focus goes on to the
    /// page instead of back (an orphaned focus handle would kill keyboard
    /// dispatch entirely).
    fn close(&mut self, cx: &mut Context<Self>) {
        self.prev_focus = None;
        self.dismiss(cx);
    }

    /// The closed render's half of a close: give the focus back to what had
    /// it, or on to the page — and on to the page only while the palette
    /// still holds it, since the page is rendered first and has by now put
    /// the focus where the editor it opened wants it. A blur here, after
    /// that, left every jump with nothing focused.
    fn hand_focus_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.prev_focus.take() {
            Some(prev) => prev.focus(window, cx),
            None if self.focus_handle.contains_focused(window, cx) => self.page_focus.focus(window, cx),
            None => {}
        }
    }

    /// Close and hand focus back to whatever had it before the palette
    /// opened (Esc / backdrop / ⌘P re-toggle). A bare `blur()` leaves the
    /// window with nothing focused, so every focus-routed keybinding dies
    /// until the next click. The restore runs in the next (closed) render
    /// pass, which — unlike `toggle` — has a `Window`.
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.handoff.sync_open(false);
        self.pending_restore = true;
        cx.notify();
    }

    /// Ranked indices into `self.recent`. Empty query keeps MRU order.
    fn ranked(&self, query: &str) -> Vec<usize> {
        let mut scored: Vec<(i32, usize)> = self
            .recent
            .iter()
            .enumerate()
            .filter_map(|(i, key)| fuzzy_score(query, key).map(|s| (s, i)))
            .collect();
        scored.sort_by_key(|b| std::cmp::Reverse(b.0));
        scored.into_iter().map(|(_, i)| i).collect()
    }

    fn execute(&mut self, key: &gpui::SharedString, cx: &mut Context<Self>) {
        let key = key.clone();
        self.server_state.update(cx, |state, cx| state.select_key(key, cx));
        cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
            store.update(cx, |state, cx| state.go_to_view(ServerView::Editor, cx));
        });
        self.close(cx);
    }
}

impl Focusable for ZedisRecentKeysPalette {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ZedisRecentKeysPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            self.handoff.sync_open(false);
            if take(&mut self.pending_restore) {
                self.hand_focus_on(window, cx);
            }
            return div().into_any_element();
        }
        let entrance_epoch = self.handoff.sync_open(true);

        // Long-lived (the root keeps it), so the placeholder follows a
        // language change made since it was built (#222).
        self.placeholders.follow(window, cx);

        if self.pending_focus {
            self.pending_focus = false;
            // Remember the pre-open focus so a dismissal can hand it back.
            self.prev_focus = self.handoff.opener_focus(|| window.focused(cx));
            self.query.update(cx, |state, cx| {
                state.set_value(gpui::SharedString::default(), window, cx);
                state.focus(window, cx);
            });
        }

        let query_str = self.query.read(cx).value().trim().to_string();
        let order = self.ranked(&query_str);
        let count = order.len();
        let selected = if count == 0 { 0 } else { self.selected.min(count - 1) };

        let theme = cx.theme();
        let border = theme.border;
        let active = theme.list_active;
        let hover = theme.list_hover;
        let muted = theme.muted_foreground;
        let radius = theme.radius;

        let empty_label = if !self.in_server_context {
            i18n_recent_keys_palette(cx, "no_connection")
        } else if self.recent.is_empty() {
            i18n_recent_keys_palette(cx, "empty")
        } else {
            i18n_recent_keys_palette(cx, "no_matches")
        };

        let layout = OverlayLayout::for_viewport(window, 40.0, 31.5);

        let mut list = v_flex()
            .id("zedis-recent-keys-list")
            .w_full()
            .gap_0p5()
            .p_1()
            .max_h(layout.list_max_h(7.0))
            .overflow_y_scroll()
            .track_scroll(&self.scroll_handle);

        if count == 0 {
            list = list.child(Label::new(empty_label).text_sm().text_color(muted).p_2());
        } else {
            for (row, &item_idx) in order.iter().enumerate() {
                let key = self.recent[item_idx].clone();
                let is_sel = row == selected;
                let key_for_click = key.clone();
                let mut r = gpui_kit::component::h_flex()
                    .id(("zedis-recent-keys-row", row))
                    .w_full()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded(radius)
                    .when(!is_sel, |this| this.hover(move |this| this.bg(hover)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(Label::new(key).text_sm().font_family(get_mono_font_family()).truncate()),
                    )
                    // Pressed shows on mouse-down; the jump happens on a
                    // click (down and up on this row), so dragging off
                    // cancels.
                    .active(move |this| this.bg(active))
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.execute(&key_for_click, cx);
                        cx.stop_propagation();
                    }));
                if is_sel {
                    r = r.bg(active);
                }
                list = list.child(r);
            }
        }

        let chosen: Option<gpui::SharedString> = order.get(selected).map(|&i| self.recent[i].clone());
        let entrance = OverlayEntrance::sample("recent-keys-entrance", entrance_epoch, window, cx);

        let backdrop = overlay_backdrop(RECENT_KEYS_BACKDROP_ID, &self.focus_handle, entrance)
            // Wheel events stay on the palette instead of scrolling the page.
            // A click (down and up) on the dim backdrop closes; the panel
            // swallows its own mouse-downs, so a drag out of it is not one.
            .on_click(cx.listener(|this, _, _window, cx| this.dismiss(cx)))
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, _window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        this.dismiss(cx);
                        cx.stop_propagation();
                    }
                    "down" => {
                        if count > 0 {
                            this.selected = (selected + 1).min(count - 1);
                            this.scroll_handle.scroll_to_item(this.selected);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "up" => {
                        this.selected = selected.saturating_sub(1);
                        this.scroll_handle.scroll_to_item(this.selected);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "enter" => {
                        if let Some(key) = &chosen {
                            this.execute(key, cx);
                        }
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }));
        let entity = cx.entity();
        let panel = style_overlay_panel(v_flex(), layout, entrance, cx)
            .overflow_hidden()
            .child(
                v_flex()
                    .px_3()
                    .py_2()
                    .gap_1()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        gpui_kit::component::h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                Label::new(i18n_recent_keys_palette(cx, "title"))
                                    .text_xs()
                                    .text_color(muted),
                            )
                            .child(overlay_dismiss_button(
                                "recent-keys-esc-dismiss",
                                move |_, cx| {
                                    entity.update(cx, |this, cx| this.dismiss(cx));
                                },
                                cx,
                            )),
                    )
                    .child(gpui_kit::component::input::Input::new(&self.query)),
            )
            .child(
                div().relative().child(list).child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .child(Scrollbar::vertical(&self.scroll_handle).mode(ScrollbarMode::Always)),
                ),
            );
        finish_overlay_backdrop(backdrop, "recent-keys-palette-focus-trap", &self.focus_handle, panel)
    }
}
