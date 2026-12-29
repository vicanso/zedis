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

//! ⌘K command palette: fuzzy-search configured servers, navigation
//! commands, and the active connection's *loaded* keys, keyboard-driven.
//! Whole-keyspace search (a fresh SCAN per query) stays out of scope and is
//! served by the ⌘F key-tree filter instead.

use crate::db::{get_favorites_manager, get_recent_keys_manager, recent_keys_scope};
use crate::states::{ZedisServerState, i18n_command_palette};
use crate::views::overlay_handoff::{HeldFocus, OverlayHandoff};
use crate::views::placeholders::Placeholders;
use gpui::{App, Context, Entity, FocusHandle, Focusable, Point, ScrollHandle, SharedString, Window, prelude::*};
use gpui_kit::component::input::InputState;
use std::mem::take;

mod build;
mod defaults;
mod execute;
mod items;
mod render;

#[cfg(test)]
use build::{DbCommandSource, push_database_commands};
use defaults::RECENT_KEYS_DEFAULT_LIMIT;
#[cfg(not(target_family = "wasm"))]
use items::AppChore;
#[cfg(test)]
use items::{KEY_RESULT_CAP, top_matching_keys};
use items::{PaletteCommand, PaletteItem, PaletteSection, Scope};

/// The dim layer behind the panel; a click on it closes the palette.
pub(crate) const COMMAND_PALETTE_BACKDROP_ID: &str = "command-palette-backdrop";

pub struct ZedisCommandPalette {
    /// The active connection's state — source of loaded keys for deep search.
    server_state: Entity<ZedisServerState>,
    /// Favorited keys for the active server, snapshotted when the palette
    /// opens so the per-keystroke `build_items` stays DB- and alloc-light.
    favorites: Vec<SharedString>,
    /// Recently opened keys for the active `(server_id, db)`, snapshotted on open.
    recent_keys: Vec<SharedString>,
    open: bool,
    query: Entity<InputState>,
    selected: usize,
    focus_handle: FocusHandle,
    /// Set when the palette is opened; `render` consumes it to reset
    /// and focus the search input. `toggle` runs from a focus-
    /// independent global action handler that has no `Window`, so the
    /// actual input focus is deferred to the next render.
    pending_focus: bool,
    /// Focus that was live when the palette opened; handed back on close.
    prev_focus: Option<FocusHandle>,
    /// The active tab's page: a handle that is in the tree on every route,
    /// and so where the focus goes when there is nothing to hand it back to.
    page_focus: FocusHandle,
    /// Set on close; the next (closed) render restores `prev_focus` — or
    /// hands on to the page when there is none ([`Self::hand_focus_on`]).
    /// Deferred because `toggle` has no `Window`.
    pending_restore: bool,
    /// The focus another overlay held for its opener when it yielded to
    /// this one ([`OverlayHandoff`]).
    handoff: OverlayHandoff,
    /// Scroll handle for the results list. The list overflows the
    /// fixed-height panel, so keyboard navigation calls
    /// `scroll_to_item` to keep the selected row in view — otherwise
    /// selection silently moves off-screen and looks like it ran past
    /// the last element.
    scroll_handle: ScrollHandle,
    /// Built candidate list + ranking, cached under `items_signature`:
    /// `render` runs on every notify (arrow-key selection moves, hover)
    /// but only a changed query — or a key-tree page landing mid-scan —
    /// should re-clone the server list and re-score thousands of keys.
    cached_items: Vec<PaletteItem>,
    cached_order: Vec<usize>,
    /// `(scope, query, key_tree_id)` the cache was built for; `None`
    /// forces a rebuild (set on every open so favorites/server edits
    /// from the previous session are re-read).
    items_signature: Option<(Scope, String, String)>,
    /// The search field's placeholder, worded again after a language change.
    placeholders: Placeholders,
}

impl ZedisCommandPalette {
    pub fn new(
        server_state: Entity<ZedisServerState>,
        page_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx));
        let mut placeholders = Placeholders::new(cx);
        placeholders.add(&query, |cx| i18n_command_palette(cx, "search_placeholder"), window, cx);
        Self {
            server_state,
            favorites: Vec::new(),
            recent_keys: Vec::new(),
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
            cached_items: Vec::new(),
            cached_order: Vec::new(),
            items_signature: None,
            placeholders,
        }
    }

    /// Rebind to another tab (the root swaps this on workspace-tab switch):
    /// its server state, so the palette searches the active tab's keys, and
    /// its page, so a command leaves the focus in the tab it ran in.
    pub fn bind_to_tab(&mut self, server_state: Entity<ZedisServerState>, page_focus: FocusHandle) {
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

    /// Open the palette (or close it if already open). `render`
    /// performs the input reset+focus on open via `pending_focus`,
    /// since this is invoked from a global action handler with no
    /// `Window`.
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        self.handoff.sync_open(self.open);
        if self.open {
            self.selected = 0;
            self.pending_focus = true;
            // Rebuild on open: servers/favorites/route may have changed
            // since the cache was last filled.
            self.items_signature = None;
            // Snapshot the active server's favorites + recent keys once per open —
            // the `build_items` run on every keystroke must stay DB-free.
            let (server_id, db) = {
                let s = self.server_state.read(cx);
                (s.server_id().to_string(), s.db())
            };
            self.favorites = get_favorites_manager()
                .records(&server_id)
                .unwrap_or_default()
                .into_iter()
                .map(Into::into)
                .collect();
            let recent_scope = recent_keys_scope(&server_id, db);
            self.recent_keys = if server_id.is_empty() {
                Vec::new()
            } else {
                get_recent_keys_manager()
                    .records(&recent_scope)
                    .unwrap_or_default()
                    .into_iter()
                    .take(RECENT_KEYS_DEFAULT_LIMIT)
                    .map(Into::into)
                    .collect()
            };
            // The ScrollHandle keeps its offset across open/close, so
            // without this the list stays scrolled where it was last
            // time while the selection is back at the top.
            self.scroll_handle.set_offset(Point::default());
        } else {
            self.pending_restore = true;
        }
        cx.notify();
    }

    /// Close after executing a command: the route may just have changed,
    /// so the pre-open focus target could be gone — the focus goes on to
    /// the page instead of back ([`Self::hand_focus_on`]). Critical either
    /// way: when open we focus the search input, and the closed render
    /// drops that element; leaving focus orphaned on a handle no longer in
    /// the tree kills every focus-routed keyboard action.
    fn close(&mut self, cx: &mut Context<Self>) {
        self.prev_focus = None;
        self.dismiss(cx);
    }

    /// The closed render's half of a close: give the focus back to what had
    /// it, or on to the page.
    ///
    /// On to the page only while the palette still holds it. The page is
    /// rendered before the palette, and the one a command went to has by
    /// now put the focus where it wants it — a new panel in its first
    /// field. This used to blur without looking, after the page had its
    /// turn, so every "Go to …" ended with nothing focused: the field was
    /// not ready to type into and Esc, ⌘J and the rest went nowhere until
    /// something was clicked.
    fn hand_focus_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.prev_focus.take() {
            Some(prev) => prev.focus(window, cx),
            None if self.focus_handle.contains_focused(window, cx) => self.page_focus.focus(window, cx),
            None => {}
        }
    }

    /// Close and hand focus back to whatever had it before the palette
    /// opened (Esc / backdrop / ⌘K re-toggle). A bare `blur()` leaves the
    /// window with nothing focused, so every focus-routed keybinding dies
    /// until the next click. The restore runs in the next (closed) render
    /// pass, which — unlike `toggle` — has a `Window`.
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.handoff.sync_open(false);
        self.pending_restore = true;
        cx.notify();
    }
}

impl Focusable for ZedisCommandPalette {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests;
