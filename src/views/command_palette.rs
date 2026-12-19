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

use super::key_tree::db_select::{open_switch_db_dialog, selectable_db_indices, should_show_db_switcher};
use crate::db::{get_favorites_manager, get_recent_keys_manager, recent_keys_scope};
use crate::helpers::{
    ShortcutsAction, fuzzy_score_prepared, get_mono_font_family, overlay_backdrop_color, prepare_fuzzy_query,
    saves_files,
};
use crate::states::{
    LoadedKeys, MetricsTab, RedisKeySpaceStats, Route, ServerToolsAction, ServerView, SettingsAction, ZedisGlobalStore,
    ZedisServerState, command_status_label, i18n_command_palette, i18n_features, i18n_shortcuts,
};
use crate::states::{i18n_status_bar, i18n_trash, i18n_troubleshoot};
// The application's own chores: About is a window and the rest are about an
// installed program, none of which a page has (#240).
use crate::views::OverlayLayout;
use crate::views::overlay_handoff::{HeldFocus, OverlayHandoff};
use crate::views::placeholders::Placeholders;
#[cfg(not(target_family = "wasm"))]
use crate::{
    helpers::{DiagnosticsAction, MemuAction, UpdateAction, is_app_store_build},
    states::i18n_sidebar,
};
use gpui::{App, Context, FocusHandle, Focusable, KeyDownEvent, ScrollHandle, SharedString, Window, div, prelude::*};
use gpui_kit::TestSupportExt;
use gpui_kit::base::FocusTrapElement;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{ActiveTheme, StyledExt, kbd::Kbd, label::Label, v_flex};
use rust_i18n::t;
use std::collections::{BinaryHeap, HashMap};
use std::mem::take;

mod defaults;
use defaults::{RECENT_KEYS_DEFAULT_LIMIT, build_empty_general_items, push_servers};

/// Cap on loaded-key matches shown in the palette. Keeps a non-empty query
/// on a large keyspace from turning tens of thousands of loaded keys into
/// palette rows (and from scoring/sorting an unbounded list per keystroke).
const KEY_RESULT_CAP: usize = 50;

/// Leading sigils that switch the palette's scope (VS Code style): `>` lists
/// navigation commands/pages, `*` lists the active server's favorites. With
/// neither, the palette searches servers + the active connection's loaded keys.
const CMD_SIGIL: char = '>';
const FAV_SIGIL: char = '*';
/// The dim layer behind the panel; a click on it closes the palette.
pub(crate) const COMMAND_PALETTE_BACKDROP_ID: &str = "command-palette-backdrop";

/// Orders candidate keys in `BinaryHeap` so the *worst* entry sits at the
/// root (lowest fuzzy score first, or lexicographically largest key on a tie),
/// letting a bounded heap of `KEY_RESULT_CAP` replace the 50th-best candidate
/// in O(log K) without allocating a full match vector across 100k+ keys.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ScoredKey<'a> {
    score: i32,
    key: &'a SharedString,
    type_hint: &'static str,
}

impl Ord for ScoredKey<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other.score.cmp(&self.score).then_with(|| self.key.cmp(other.key))
    }
}

impl PartialOrd for ScoredKey<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn top_matching_keys<'a>(keys: &'a LoadedKeys, query: &str) -> Vec<(i32, &'a SharedString, &'static str)> {
    let prepared = prepare_fuzzy_query(query);
    let mut heap: BinaryHeap<ScoredKey<'a>> = BinaryHeap::with_capacity(KEY_RESULT_CAP);
    for (key, key_type) in keys.iter() {
        let Some(score) = fuzzy_score_prepared(&prepared, key) else {
            continue;
        };
        let cand = ScoredKey {
            score,
            key,
            type_hint: key_type.as_str(),
        };
        if heap.len() < KEY_RESULT_CAP {
            heap.push(cand);
        } else if let Some(mut worst) = heap.peek_mut()
            && (cand.score > worst.score || (cand.score == worst.score && cand.key < worst.key))
        {
            *worst = cand;
        }
    }
    let mut out = heap.into_vec();
    out.sort_unstable_by(|a, b| b.score.cmp(&a.score).then_with(|| a.key.cmp(b.key)));
    out.into_iter().map(|s| (s.score, s.key, s.type_hint)).collect()
}

/// Which slice of candidates the palette shows, selected by a leading sigil.
#[derive(Clone, Copy, PartialEq)]
enum Scope {
    /// No sigil: configured servers + (when typing) loaded keys and commands.
    General,
    /// `>`: navigation commands / pages + the shortcuts reference.
    Commands,
    /// `*`: the active server's favorited keys.
    Favorites,
}

/// Section headings used when `⌘K` opens with an empty query.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum PaletteSection {
    RecentKeys,
    QuickActions,
    Servers,
}

impl PaletteSection {
    fn i18n_key(self) -> &'static str {
        match self {
            Self::RecentKeys => "section_recent_keys",
            Self::QuickActions => "section_quick_actions",
            Self::Servers => "section_servers",
        }
    }
}

/// What activating a palette row does.
#[derive(Clone)]
pub(super) enum PaletteCommand {
    /// Connect to / switch to a configured server (by id).
    Server(String),
    /// Navigate to a route.
    Route(Route),
    /// Jump to a sub-tab inside [`ServerView::Metrics`].
    MetricsTab(MetricsTab),
    /// Jump to a loaded key on the active server (select it + open the
    /// editor). Only built for a non-empty query or recent-key defaults.
    Key(gpui::SharedString),
    /// Switch the active server connection to database `usize`.
    SwitchDatabase(usize),
    /// Open the manual database index prompt ("Switch database…").
    OpenSwitchDatabaseDialog,
    /// Open the keyboard-shortcuts reference overlay (⌘/). Handed off
    /// to the global `ShortcutsAction` handler so the palette stays
    /// decoupled from the overlay entity.
    ShowShortcuts,
    /// Switch the editor area into Pub/Sub (channel) mode on the active
    /// connection — needs the ServerState entity, so handled like `Key`.
    PubsubMode,
    /// Open the Settings window. Handed to the global `SettingsAction`
    /// handler like the shortcuts reference: Settings is a window of its
    /// own, and `Route::Settings` draws the connections page — going
    /// there is what "Open Settings" used to do instead.
    OpenSettings,
    /// A Tools-menu entry that opens a dialog or a window rather than a
    /// page — the recycle bin, import, export, compare, the capability
    /// matrix. Handed to the root's `ServerToolsAction` handler, the same
    /// one the status bar's menu dispatches to (#221).
    Tool(ServerToolsAction),
    /// The title-bar menu's application items — About, the update check,
    /// the logs folder, the diagnostics bundle — handed to the handlers the
    /// menu dispatches to. The desktop's alone: a page has no second window
    /// to open and no installed program to update, so the browser build has
    /// neither the variant nor the rows (#240).
    #[cfg(not(target_family = "wasm"))]
    AppChore(AppChore),
}

/// The application items of the title-bar menu, as the palette lists them.
#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum AppChore {
    About,
    CheckUpdates,
    OpenLogs,
    ExportDiagnostics,
}

pub(super) struct PaletteItem {
    pub(super) label: gpui::SharedString,
    /// Secondary muted text (host:port for servers, empty for commands).
    pub(super) hint: gpui::SharedString,
    /// String the fuzzy query is scored against.
    pub(super) search: String,
    /// Score already computed against the *current* query during
    /// `build_items` (key rows are scored there to cap them) — `ranked`
    /// reuses it instead of scoring the same string a second time.
    pub(super) prescore: Option<i32>,
    pub(super) section: Option<PaletteSection>,
    pub(super) command: PaletteCommand,
}

/// One `<sigil> label` segment of the palette footer's scope legend.
fn scope_hint(sigil: &str, label: gpui::SharedString, text: gpui::Hsla) -> impl IntoElement {
    gpui_kit::component::h_flex()
        .id(gpui::SharedString::from(format!("palette-scope-{sigil}")))
        .gap_1p5()
        .items_center()
        .child(Kbd::label(sigil.to_string()))
        .child(Label::new(label).text_xs().text_color(text))
}

pub struct ZedisCommandPalette {
    /// The active connection's state — source of loaded keys for deep search.
    server_state: gpui::Entity<ZedisServerState>,
    /// Favorited keys for the active server, snapshotted when the palette
    /// opens so the per-keystroke `build_items` stays DB- and alloc-light.
    favorites: Vec<gpui::SharedString>,
    /// Recently opened keys for the active `(server_id, db)`, snapshotted on open.
    recent_keys: Vec<gpui::SharedString>,
    open: bool,
    query: gpui::Entity<gpui_kit::component::input::InputState>,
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

/// Source parameters for populating database switch commands.
struct DbCommandSource<'a> {
    databases: usize,
    databases_known: bool,
    is_cluster: bool,
    current_db: usize,
    keyspace: Option<&'a HashMap<String, RedisKeySpaceStats>>,
}

/// Push `"Switch to database N"` and `"Switch database…"` commands for the active server.
fn push_database_commands(items: &mut Vec<PaletteItem>, src: &DbCommandSource<'_>, locale: &str, cx: &App) {
    if !should_show_db_switcher(src.databases, src.databases_known, src.is_cluster) {
        return;
    }
    for db in selectable_db_indices(src.databases, src.databases_known, src.current_db, src.keyspace) {
        let label: SharedString = t!("command_palette.cmd_switch_db_n", db = db, locale = locale).into();
        let search = format!("{label} db{db} database select switch");
        items.push(PaletteItem {
            label,
            hint: SharedString::default(),
            search,
            prescore: None,
            section: None,
            command: PaletteCommand::SwitchDatabase(db),
        });
    }
    let switch_label = i18n_command_palette(cx, "cmd_switch_db");
    let switch_search = format!("{switch_label} db database switch select other");
    items.push(PaletteItem {
        label: switch_label,
        hint: SharedString::default(),
        search: switch_search,
        prescore: None,
        section: None,
        command: PaletteCommand::OpenSwitchDatabaseDialog,
    });
}

impl ZedisCommandPalette {
    pub fn new(
        server_state: gpui::Entity<ZedisServerState>,
        page_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx));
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

    /// Open the palette (or close it if already open). `render`
    /// performs the input reset+focus on open via `pending_focus`,
    /// since this is invoked from a global action handler with no
    /// `Window`.
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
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
            self.scroll_handle.set_offset(gpui::Point::default());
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
        self.pending_restore = true;
        cx.notify();
    }

    /// Split the raw input into (scope, effective query). A leading `>` or `*`
    /// sigil selects the scope; the remaining text is what actually gets
    /// matched. With no sigil the trimmed input searches the General scope.
    fn parse_query(&self, cx: &Context<Self>) -> (Scope, String) {
        let raw = self.query.read(cx).value().to_string();
        let trimmed = raw.trim_start();
        if let Some(rest) = trimmed.strip_prefix(CMD_SIGIL) {
            (Scope::Commands, rest.trim().to_string())
        } else if let Some(rest) = trimmed.strip_prefix(FAV_SIGIL) {
            (Scope::Favorites, rest.trim().to_string())
        } else {
            (Scope::General, raw.trim().to_string())
        }
    }

    /// Build the candidate list for the current scope. General lists servers
    /// first, then (on a non-empty query) loaded-key matches and commands; `>` lists
    /// navigation commands + the shortcuts reference; `*` lists the active
    /// server's favorites. `query` is the effective query (sigil stripped);
    /// `ranked` scores against the same string.
    fn build_items(&self, scope: Scope, query: &str, cx: &Context<Self>) -> Vec<PaletteItem> {
        let mut items: Vec<PaletteItem> = Vec::new();

        // `selected_server` can linger after navigating back to Home, so a
        // server is "in context" only when one is selected AND we're not on a
        // global page — otherwise Home would list server-scoped entries too.
        let (has_server, current_route) = {
            let state = cx.global::<ZedisGlobalStore>().read(cx);
            (state.selected_server().is_some(), state.route())
        };
        let in_server_context = has_server && !matches!(current_route, Route::Home | Route::Settings);

        match scope {
            // `*` — the active server's starred keys (a leading star marks
            // them). Kept out of the General list so servers stay up top; this
            // is the keyboard-fast path to favorites.
            Scope::Favorites => {
                if in_server_context {
                    for key in &self.favorites {
                        items.push(PaletteItem {
                            label: format!("★ {key}").into(),
                            hint: gpui::SharedString::default(),
                            search: key.to_string(),
                            prescore: None,
                            section: None,
                            command: PaletteCommand::Key(key.clone()),
                        });
                    }
                }
            }

            // `>` — navigation commands / pages, then the shortcuts reference.
            Scope::Commands => self.push_commands(&mut items, &current_route, cx),

            // No sigil — empty query surfaces sectioned defaults (recent keys,
            // quick actions, configured servers); non-empty queries search servers,
            // loaded keys, and commands together.
            Scope::General if query.is_empty() => {
                return build_empty_general_items(self, in_server_context, &current_route, cx);
            }
            Scope::General => {
                push_servers(&mut items, None);
                // Scored live on every keystroke against the SCAN-paginated
                // subset the tree holds (not the whole keyspace; that search
                // is the ⌘F tree filter). "Load more" can grow that subset to
                // hundreds of thousands, so a hit is a borrow until it makes
                // the shown few: the best `KEY_RESULT_CAP` are picked out
                // without sorting — or cloning — every key that matched.
                if in_server_context {
                    let state = self.server_state.read(cx);
                    for (score, key, type_hint) in top_matching_keys(state.keys(), query) {
                        items.push(PaletteItem {
                            label: key.clone(),
                            hint: type_hint.into(),
                            search: key.to_string(),
                            // Carry the score so `ranked` doesn't fuzzy-match
                            // the same key against the same query again.
                            prescore: Some(score),
                            section: None,
                            command: PaletteCommand::Key(key.clone()),
                        });
                    }
                }
                // And the commands, once there is something to match them
                // against: "metrics" typed without the `>` used to find
                // nothing, on a palette the welcome dialog introduces as where
                // every tool lives. The sigil still narrows the list to them
                // and, with nothing typed, lists them all.
                self.push_commands(&mut items, &current_route, cx);
            }
        }

        items
    }

    /// The navigation commands — every page reachable from `current_route` —
    /// then Pub/Sub mode and the shortcuts reference.
    fn push_commands(&self, items: &mut Vec<PaletteItem>, current_route: &Route, cx: &Context<Self>) {
        // Server views are offered against the current connection —
        // `None` (not on a server route) hides them, replacing the old
        // `needs_server` gate.
        let conn = current_route.server();
        let view_route = |view: ServerView| conn.clone().map(|(id, db)| Route::Server { id, db, view });
        // Same capability gates as the status-bar Tools menu — the
        // menu shows those entries disabled with a reason; a palette
        // row can't carry that affordance, so gated tools are hidden
        // outright instead of failing after navigation.
        let (supports_search, supports_acl, supports_functions, supports_topology) = {
            let state = self.server_state.read(cx);
            (
                state.supports_search(),
                state.supports_acl(),
                state.supports_functions(),
                state.supports_topology(),
            )
        };
        // (i18n key, target, available) — order defines empty-query
        // display order.
        let commands: [(&str, Option<Route>, bool); 18] = [
            ("cmd_home", Some(Route::Home), true),
            ("cmd_editor", view_route(ServerView::Editor), true),
            ("cmd_metrics", view_route(ServerView::Metrics), true),
            ("cmd_performance", view_route(ServerView::Slowlog), true),
            ("cmd_memory", view_route(ServerView::MemoryAnalysis), true),
            ("cmd_clients", view_route(ServerView::Clients), true),
            ("cmd_monitor", view_route(ServerView::Monitor), true),
            ("cmd_hotkeys", view_route(ServerView::Hotkeys), true),
            (
                "cmd_timeseries_explorer",
                view_route(ServerView::TimeSeriesExplorer),
                true,
            ),
            ("cmd_persistence", view_route(ServerView::Persistence), true),
            (
                "cmd_keyspace_notifications",
                view_route(ServerView::KeyspaceNotifications),
                true,
            ),
            ("cmd_topology", view_route(ServerView::Topology), supports_topology),
            ("cmd_config", view_route(ServerView::Config), true),
            ("cmd_acl", view_route(ServerView::Acl), supports_acl),
            ("cmd_value_search", view_route(ServerView::ValueSearch), true),
            ("cmd_search", view_route(ServerView::Search), supports_search),
            ("cmd_functions", view_route(ServerView::Functions), supports_functions),
            ("cmd_lua_scripts", view_route(ServerView::LuaScripts), true),
        ];
        for (key, route, available) in commands {
            if !available {
                continue;
            }
            let Some(route) = route else { continue };
            // A panel this build does not have is not a command here either
            // (the browser has no `MONITOR`, keyspace events or Topology).
            if route.server_view().is_some_and(|view| !view.in_this_build()) {
                continue;
            }
            // Don't offer to navigate to the page we're already on.
            if route == *current_route {
                continue;
            }
            // A panel the probe found unusable on this server stays
            // listed (navigating lands on the explanatory placeholder)
            // but carries the reason as its hint.
            let hint = route
                .server_view()
                .and_then(|view| self.server_state.read(cx).panel_block(view))
                .map(|(command, status)| command_status_label(cx, command, status))
                .unwrap_or_default();
            let label = i18n_command_palette(cx, key);
            items.push(PaletteItem {
                label: label.clone(),
                hint,
                search: label.to_string(),
                prescore: None,
                section: None,
                command: PaletteCommand::Route(route),
            });
        }
        if conn.is_some() {
            let hint = self
                .server_state
                .read(cx)
                .panel_block(ServerView::Metrics)
                .map(|(command, status)| command_status_label(cx, command, status))
                .unwrap_or_default();
            for (key, tab) in [
                ("cmd_server_load", MetricsTab::CommandStats),
                ("cmd_server_info", MetricsTab::RawInfo),
            ] {
                let label = i18n_command_palette(cx, key);
                items.push(PaletteItem {
                    label: label.clone(),
                    hint: hint.clone(),
                    search: label.to_string(),
                    prescore: None,
                    section: None,
                    command: PaletteCommand::MetricsTab(tab),
                });
            }
        }
        let settings_label = i18n_command_palette(cx, "cmd_settings");
        items.push(PaletteItem {
            label: settings_label.clone(),
            hint: gpui::SharedString::default(),
            search: settings_label.to_string(),
            prescore: None,
            section: None,
            command: PaletteCommand::OpenSettings,
        });
        #[cfg(not(target_family = "wasm"))]
        self.push_app_chores(items, cx);
        // Pub/Sub mode only makes sense against a connection.
        if conn.is_some() {
            let label = i18n_command_palette(cx, "cmd_pubsub");
            items.push(PaletteItem {
                label: label.clone(),
                hint: gpui::SharedString::default(),
                search: label.to_string(),
                prescore: None,
                section: None,
                command: PaletteCommand::PubsubMode,
            });
        }
        // The Tools menu's dialogs and windows, on the menu's terms (#221):
        // import and export are desktop features, and import writes, so a
        // read-only connection does not list it — a palette row cannot carry
        // the menu's "disabled, and why".
        if conn.is_some() {
            let mut tools: Vec<(gpui::SharedString, Option<gpui::SharedString>, ServerToolsAction)> = Vec::new();
            tools.push((
                i18n_trash(cx, "menu"),
                Some(i18n_command_palette(cx, "recycle_bin_keywords")),
                ServerToolsAction::Trash,
            ));
            #[cfg(not(target_family = "wasm"))]
            if !self.server_state.read(cx).readonly() {
                tools.push((
                    i18n_status_bar(cx, "import_keys_menu"),
                    None,
                    ServerToolsAction::ImportKeys,
                ));
            }
            if saves_files() {
                tools.push((
                    i18n_status_bar(cx, "export_keys_menu"),
                    None,
                    ServerToolsAction::ExportKeys,
                ));
            }
            tools.push((
                i18n_status_bar(cx, "compare_keys_menu"),
                None,
                ServerToolsAction::CompareKeys,
            ));
            tools.push((
                format!("{}…", i18n_features(cx, "dialog_title")).into(),
                None,
                ServerToolsAction::Capabilities,
            ));
            tools.push((
                i18n_troubleshoot(cx, "menu"),
                Some(i18n_troubleshoot(cx, "keywords")),
                ServerToolsAction::TroubleshootingReport,
            ));
            for (label, keywords, action) in tools {
                // Other names people look for it by, as the issue did: the
                // label alone answered "recycle" and not "trash".
                let search = match keywords {
                    Some(keywords) => format!("{label} {keywords}"),
                    None => label.to_string(),
                };
                items.push(PaletteItem {
                    label,
                    hint: gpui::SharedString::default(),
                    search,
                    prescore: None,
                    section: None,
                    command: PaletteCommand::Tool(action),
                });
            }
            let (databases, databases_known, is_cluster, current_db, keyspace) = {
                let s = self.server_state.read(cx);
                (
                    s.databases(),
                    s.databases_known(),
                    s.is_cluster(),
                    s.db(),
                    s.redis_info().map(|info| info.keyspace.clone()),
                )
            };
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
            push_database_commands(
                items,
                &DbCommandSource {
                    databases,
                    databases_known,
                    is_cluster,
                    current_db,
                    keyspace: keyspace.as_ref(),
                },
                &locale,
                cx,
            );
        }
        let shortcuts_label = i18n_shortcuts(cx, "title");
        items.push(PaletteItem {
            label: shortcuts_label.clone(),
            hint: gpui::SharedString::default(),
            search: shortcuts_label.to_string(),
            prescore: None,
            section: None,
            command: PaletteCommand::ShowShortcuts,
        });
    }

    /// Filter+rank `items` by `query`. Returns indices into `items`, best
    /// match first. Empty query keeps the natural (insertion) order.
    /// About, Check for Updates, Open Logs Folder and Export Diagnostics,
    /// on the title-bar menu's terms: an App Store build updates through the
    /// store and is not offered the check. About is the quickest way to read
    /// which build is running — what a nightly tester asks the palette for
    /// — and "about" used to answer "No matches" (#240).
    #[cfg(not(target_family = "wasm"))]
    fn push_app_chores(&self, items: &mut Vec<PaletteItem>, cx: &Context<Self>) {
        let mut chores: Vec<(gpui::SharedString, Option<gpui::SharedString>, AppChore)> = vec![(
            i18n_command_palette(cx, "cmd_about"),
            Some(i18n_command_palette(cx, "about_keywords")),
            AppChore::About,
        )];
        if !is_app_store_build() {
            chores.push((i18n_sidebar(cx, "check_updates"), None, AppChore::CheckUpdates));
        }
        chores.push((i18n_sidebar(cx, "open_logs"), None, AppChore::OpenLogs));
        chores.push((
            i18n_sidebar(cx, "export_diagnostics"),
            None,
            AppChore::ExportDiagnostics,
        ));
        for (label, keywords, chore) in chores {
            let search = match keywords {
                Some(keywords) => format!("{label} {keywords}"),
                None => label.to_string(),
            };
            items.push(PaletteItem {
                label,
                hint: gpui::SharedString::default(),
                search,
                prescore: None,
                section: None,
                command: PaletteCommand::AppChore(chore),
            });
        }
    }

    fn ranked(items: &[PaletteItem], query: &str) -> Vec<usize> {
        let prepared = prepare_fuzzy_query(query);
        let mut scored: Vec<(i32, usize)> = items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| match it.prescore {
                // Key rows were already scored against this same query in
                // `build_items` — reuse instead of scoring twice.
                Some(s) => Some((s, i)),
                None => fuzzy_score_prepared(&prepared, &it.search).map(|s| (s, i)),
            })
            .collect();
        // Stable sort, higher score first. Equal scores (e.g. empty
        // query → all 0) keep insertion order (sort_by_key is stable).
        scored.sort_by_key(|b| std::cmp::Reverse(b.0));
        scored.into_iter().map(|(_, i)| i).collect()
    }

    fn execute(&mut self, command: &PaletteCommand, window: &mut Window, cx: &mut Context<Self>) {
        let command = command.clone();
        // The shortcuts overlay is owned by the `Zedis` root, not the
        // palette; close here and let its global action handler open it.
        if let PaletteCommand::ShowShortcuts = command {
            self.close(cx);
            window.dispatch_action(Box::new(ShortcutsAction::Toggle), cx);
            return;
        }
        // The Settings window is opened by the root's handler too.
        if let PaletteCommand::OpenSettings = command {
            self.close(cx);
            window.dispatch_action(Box::new(SettingsAction::Editor), cx);
            return;
        }
        // So are the Tools menu's dialogs and windows.
        if let PaletteCommand::Tool(action) = command {
            self.close(cx);
            window.dispatch_action(Box::new(action), cx);
            return;
        }
        // And the application's chores: the root answers About and the logs
        // folder, the global handlers the update check and the diagnostics.
        #[cfg(not(target_family = "wasm"))]
        if let PaletteCommand::AppChore(chore) = command {
            self.close(cx);
            match chore {
                AppChore::About => window.dispatch_action(Box::new(MemuAction::About), cx),
                AppChore::CheckUpdates => window.dispatch_action(Box::new(UpdateAction::Check), cx),
                AppChore::OpenLogs => window.dispatch_action(Box::new(MemuAction::OpenLogs), cx),
                AppChore::ExportDiagnostics => window.dispatch_action(Box::new(DiagnosticsAction::Export), cx),
            }
            return;
        }
        // Selecting a key needs the per-connection ServerState entity (not the
        // global store), so handle it here rather than in the update_global
        // block below: select the key, then jump to the editor.
        if let PaletteCommand::Key(key) = &command {
            let key = key.clone();
            self.server_state.update(cx, |state, cx| state.select_key(key, cx));
            cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                store.update(cx, |state, cx| state.go_to_view(ServerView::Editor, cx));
            });
            self.close(cx);
            return;
        }
        // Like `Key`: needs the per-connection ServerState entity.
        if let PaletteCommand::PubsubMode = &command {
            self.server_state.update(cx, |state, cx| state.change_channel_mode(cx));
            cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                store.update(cx, |state, cx| state.go_to_view(ServerView::Editor, cx));
            });
            self.close(cx);
            return;
        }
        if let PaletteCommand::OpenSwitchDatabaseDialog = &command {
            self.close(cx);
            open_switch_db_dialog(self.server_state.clone(), window, cx);
            return;
        }
        let active_server_id = self.server_state.read(cx).server_id().to_string();
        cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
            store.update(cx, |state, cx| match command {
                PaletteCommand::Server(id) => {
                    let db = state.open_db_for(&id);
                    state.connect_server(id, db, cx);
                }
                PaletteCommand::Route(route) => {
                    // Mirror the sidebar Home button: returning to Home leaves
                    // the server context, so clear the selected connection
                    // (which itself routes Home) — otherwise the sidebar keeps
                    // the old server row highlighted instead of Home.
                    if route == Route::Home {
                        state.clear_selected_server(cx);
                    } else {
                        state.go_to(route, cx);
                    }
                }
                PaletteCommand::MetricsTab(tab) => {
                    state.go_to_metrics_tab(tab, cx);
                }
                PaletteCommand::SwitchDatabase(db) => {
                    if !active_server_id.is_empty() && state.selected_server() != Some(&(active_server_id.clone(), db))
                    {
                        state.set_selected_server((active_server_id.clone(), db), cx);
                    }
                }
                // Handled above (early return); arms kept for exhaustiveness.
                PaletteCommand::ShowShortcuts => {}
                PaletteCommand::OpenSettings => {}
                PaletteCommand::Tool(_) => {}
                #[cfg(not(target_family = "wasm"))]
                PaletteCommand::AppChore(_) => {}
                PaletteCommand::Key(_) => {}
                PaletteCommand::PubsubMode => {}
                PaletteCommand::OpenSwitchDatabaseDialog => {}
            });
        });
        self.close(cx);
    }
}

impl Focusable for ZedisCommandPalette {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ZedisCommandPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            // Zero-footprint when closed; hand back (or on) the focus the
            // palette took, deferred here from the window-less close paths.
            if take(&mut self.pending_restore) {
                self.hand_focus_on(window, cx);
            }
            return div().into_any_element();
        }

        // Long-lived (the root keeps it), so the placeholder follows a
        // language change made since it was built (#222).
        self.placeholders.follow(window, cx);

        // Deferred from `toggle` (global action handler has no Window):
        // reset and focus the search input on the first render after open.
        if self.pending_focus {
            self.pending_focus = false;
            // Remember the pre-open focus so a dismissal can hand it back.
            self.prev_focus = self.handoff.opener_focus(|| window.focused(cx));
            self.query.update(cx, |state, cx| {
                state.set_value(gpui::SharedString::default(), window, cx);
                state.focus(window, cx);
            });
        }

        let (scope, query_str) = self.parse_query(cx);
        // Rebuild + re-rank only when the inputs actually changed: the
        // query text, the scope sigil, or the loaded key set (a scan page
        // landing while the palette is open bumps `key_tree_id`). Plain
        // notifies — arrow-key selection, hover — reuse the cache.
        let key_tree_id = self.server_state.read(cx).key_tree_id().to_string();
        let signature_current = self
            .items_signature
            .as_ref()
            .is_some_and(|(s, q, id)| *s == scope && q == &query_str && id == &key_tree_id);
        if !signature_current {
            // A new query (or scope) is a new list: the best match is the
            // one to highlight, not whatever row the old list had selected.
            // A scan page landing under the same query keeps the selection.
            let query_changed = self
                .items_signature
                .as_ref()
                .is_none_or(|(s, q, _)| *s != scope || q != &query_str);
            if query_changed {
                self.selected = 0;
                self.scroll_handle.scroll_to_item(0);
            }
            self.cached_items = self.build_items(scope, &query_str, cx);
            self.cached_order = Self::ranked(&self.cached_items, &query_str);
            self.items_signature = Some((scope, query_str.clone(), key_tree_id));
        }
        let items = &self.cached_items;
        let order = &self.cached_order;
        let count = order.len();
        // Clamp selection to the filtered list.
        let selected = if count == 0 { 0 } else { self.selected.min(count - 1) };

        let theme = cx.theme();
        let panel_bg = theme.background;
        let border = theme.border;
        let active = theme.list_active;
        let hover = theme.list_hover;
        let muted = theme.muted_foreground;
        let radius = theme.radius;
        let radius_lg = theme.radius_lg;

        let layout = OverlayLayout::for_viewport(window, 40.0, 31.5);

        // Rows are direct children of this tracked, scrollable
        // container so `scroll_handle.scroll_to_item(ix)` lines up with
        // the row index. `max_h` caps the list and triggers scrolling;
        // because the panel is no longer stretched (backdrop uses
        // `items_start`), the list sizes to its content below the cap,
        // so the popup is adaptive on Home. The sibling scrollbar
        // (added on the wrapper) reads the same handle.
        let mut list = v_flex()
            .id("zedis-palette-list")
            .w_full()
            .gap_0p5()
            .p_1()
            .max_h(layout.list_max_h(6.0))
            .overflow_y_scroll()
            .track_scroll(&self.scroll_handle);
        let mut row_to_child: Vec<usize> = Vec::with_capacity(count);
        if count == 0 {
            list = list.child(
                Label::new(i18n_command_palette(cx, "empty"))
                    .text_sm()
                    .text_color(muted)
                    .p_2(),
            );
        } else {
            let mut last_section: Option<PaletteSection> = None;
            let mut child_idx: usize = 0;
            for (row, &item_idx) in order.iter().enumerate() {
                let it = &items[item_idx];
                if query_str.is_empty()
                    && let Some(section) = it.section
                    && last_section != Some(section)
                {
                    last_section = Some(section);
                    let header_idx = child_idx;
                    child_idx += 1;
                    list = list.child(
                        div()
                            .id(("zedis-palette-section", header_idx))
                            .test_support()
                            .px_2()
                            .when(row > 0, |this| this.pt_2())
                            .when(row == 0, |this| this.pt_0p5())
                            .pb_0p5()
                            .child(
                                Label::new(i18n_command_palette(cx, section.i18n_key()))
                                    .text_xs()
                                    .font_medium()
                                    .text_color(muted),
                            ),
                    );
                }
                row_to_child.push(child_idx);
                child_idx += 1;
                let is_sel = row == selected;
                let cmd = it.command.clone();
                let is_key = matches!(it.command, PaletteCommand::Key(_));
                let mut r = gpui_kit::component::h_flex()
                    .id(("zedis-palette-row", row))
                    .test_support()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded(radius)
                    .when(!is_sel, |this| this.hover(move |this| this.bg(hover)))
                    .child(
                        div().flex_1().min_w_0().overflow_hidden().child(
                            Label::new(it.label.clone())
                                .text_sm()
                                .when(is_key, |label| label.font_family(get_mono_font_family()))
                                .truncate(),
                        ),
                    )
                    .when(!it.hint.is_empty(), |this| {
                        this.child(
                            div()
                                .flex_none()
                                .child(Label::new(it.hint.clone()).text_xs().text_color(muted)),
                        )
                    })
                    // Pressed shows on mouse-down; the command runs on a
                    // click (down and up on this row), so dragging off
                    // cancels. stop_propagation keeps the click from
                    // reaching the backdrop's close handler.
                    .active(move |this| this.bg(active))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.execute(&cmd, window, cx);
                        cx.stop_propagation();
                    }));
                if is_sel {
                    r = r.bg(active);
                }
                list = list.child(r);
            }
        }

        // Snapshot the resolved command for the keyboard handler so it
        // doesn't need to re-rank inside the listener.
        let chosen: Option<PaletteCommand> = order.get(selected).map(|&i| items[i].command.clone());

        div()
            .id(COMMAND_PALETTE_BACKDROP_ID)
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            // The backdrop is a flex row; its default cross-axis
            // align is `stretch`, which would stretch the panel to
            // its `max_h` and leave Home looking half-empty. Align to
            // the top so the panel stays content-sized (adaptive).
            .items_start()
            .bg(overlay_backdrop_color())
            // Wheel events stay on the palette instead of scrolling the page.
            .occlude()
            .track_focus(&self.focus_handle)
            .focus_trap("command-palette-focus-trap", &self.focus_handle)
            // A click (down and up) on the dim backdrop closes. The panel
            // swallows its own mouse-downs, so a drag that starts inside
            // the panel and ends out here is not a click.
            .on_click(cx.listener(|this, _, _window, cx| this.dismiss(cx)))
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        this.dismiss(cx);
                        cx.stop_propagation();
                    }
                    "down" => {
                        if count > 0 {
                            this.selected = (selected + 1).min(count - 1);
                            // Keep the (clamped) selection on-screen;
                            // without this the highlight scrolls out of
                            // the fixed-height list and looks like it
                            // ran past the last item. Map logical row index to
                            // actual child index (accounting for section headers).
                            let child_ix = row_to_child.get(this.selected).copied().unwrap_or(this.selected);
                            this.scroll_handle.scroll_to_item(child_ix);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "up" => {
                        this.selected = selected.saturating_sub(1);
                        let child_ix = if this.selected == 0 {
                            0
                        } else {
                            row_to_child.get(this.selected).copied().unwrap_or(this.selected)
                        };
                        this.scroll_handle.scroll_to_item(child_ix);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "enter" => {
                        if let Some(cmd) = &chosen {
                            this.execute(cmd, window, cx);
                        }
                        cx.stop_propagation();
                    }
                    // Everything else (typing) falls through to the input.
                    _ => {}
                }
            }))
            .child(
                v_flex()
                    .mt(layout.top_margin)
                    .w(layout.width)
                    .max_h(layout.max_height)
                    .bg(panel_bg)
                    .border_1()
                    .border_color(border)
                    .rounded(radius_lg)
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx: &mut gpui::App| {
                        // Clicks inside the panel must not bubble to the
                        // backdrop close handler.
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .p_2()
                            .border_b_1()
                            .border_color(border)
                            .child(gpui_kit::component::input::Input::new(&self.query)),
                    )
                    .child(
                        // Relative wrapper so the absolutely-positioned
                        // scrollbar overlays the list (not the window),
                        // and stays a sibling of the scroller so it
                        // doesn't scroll with the content.
                        div().relative().child(list).child(
                            // `ScrollbarMode::Always`: the theme
                            // default is `Scrolling`, which only
                            // shows the bar for a brief fade after
                            // the offset *changes* — and keyboard
                            // nav only changes the offset once
                            // selection is pushed past the viewport
                            // (near the bottom), so the bar appeared
                            // to show "only at the bottom". Always
                            // keeps it visible the whole time the
                            // list overflows; it still auto-hides
                            // when the list fits (scrollbar.rs:574).
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .child(Scrollbar::vertical(&self.scroll_handle).mode(ScrollbarMode::Always)),
                        ),
                    )
                    .when(scope == Scope::General, |this| {
                        // Footer: the `>` / `*` scope legend, plus (while typing)
                        // a note that ⌘K key results are the *loaded* subset and
                        // ⌘F searches the whole database — drawing the ⌘K/⌘F line.
                        this.child(
                            v_flex()
                                .w_full()
                                .border_t_1()
                                .border_color(border)
                                .child(
                                    gpui_kit::component::h_flex()
                                        .gap_4()
                                        .px_3()
                                        .py_1p5()
                                        .child(scope_hint(">", i18n_command_palette(cx, "scope_commands"), muted))
                                        .child(scope_hint("*", i18n_command_palette(cx, "scope_favorites"), muted)),
                                )
                                .when(!query_str.is_empty(), |this| {
                                    this.child(
                                        Label::new(i18n_command_palette(cx, "keys_hint"))
                                            .text_xs()
                                            .text_color(muted)
                                            .px_3()
                                            .pb_1p5(),
                                    )
                                }),
                        )
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_ui;
    use gpui::{AppContext, TestAppContext, px, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;

    /// A row runs on a click — down and up on the row — not on the press:
    /// pressing and dragging off cancels, a drag from the panel out to the
    /// backdrop does not close it, and only a whole click on the backdrop does.
    #[gpui::test]
    fn rows_and_backdrop_commit_on_click_not_on_mouse_down(cx: &mut TestAppContext) {
        use gpui::{ElementId, MouseButton, point};
        use gpui_kit::test::TestEventExt;

        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut palette = None;
        let handle: gpui::AnyWindowHandle = cx
            .open_window(size(px(600.), px(400.)), |window, cx| {
                let page_focus = cx.focus_handle();
                let view = cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus, window, cx));
                palette = Some(view.clone());
                Root::new(view, window, cx)
            })
            .into();
        let palette = palette.expect("the window built the palette");
        let row: ElementId = ("zedis-palette-row", 0_usize).into();
        let open = |cx: &mut TestAppContext| {
            palette.update(cx, |palette, cx| {
                if !palette.is_open() {
                    palette.toggle(cx);
                }
            });
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("the window is open");
            cx.run_until_parked();
            // A benign command to run: it only changes the route.
            cx.update_window(handle, |_, window, cx| {
                let query = palette.read(cx).query.clone();
                query.update(cx, |state, cx| state.set_value("settings", window, cx));
                window.render_frame(cx);
            })
            .expect("the window is open");
            cx.run_until_parked();
        };
        let is_open = |cx: &mut TestAppContext| palette.read_with(cx, |palette, _| palette.is_open());
        let backdrop = point(px(6.), px(390.));

        // Pressed but not released: nothing runs.
        open(cx);
        let row_center = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let center = window.find(row.clone()).bounds().center();
                window.pointer_move(center, None, cx);
                window.pointer_down(center, MouseButton::Left, cx);
                center
            })
            .expect("the window is open");
        cx.run_until_parked();
        assert!(is_open(cx), "a press alone must not run the row");

        // Dragged off the row (still inside the panel) and released: cancelled.
        cx.update_window(handle, |_, window, cx| {
            let off = point(row_center.x, row_center.y - px(36.));
            window.pointer_move(off, Some(MouseButton::Left), cx);
            window.pointer_up(off, MouseButton::Left, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(is_open(cx), "releasing off the row must not run it");

        // Pressed in the panel, released on the backdrop: not a backdrop click.
        cx.update_window(handle, |_, window, cx| {
            window.pointer_move(row_center, None, cx);
            window.pointer_down(row_center, MouseButton::Left, cx);
            window.pointer_move(backdrop, Some(MouseButton::Left), cx);
            window.pointer_up(backdrop, MouseButton::Left, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(is_open(cx), "a drag out of the panel must not close it");

        // A whole click on the row runs it, and running closes the palette.
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click(row.clone(), cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(!is_open(cx), "a click runs the row");

        // A press on the backdrop alone keeps it open; the release closes it.
        open(cx);
        cx.update_window(handle, |_, window, cx| {
            window.pointer_move(backdrop, None, cx);
            window.pointer_down(backdrop, MouseButton::Left, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(is_open(cx), "a press on the backdrop alone must not close it");
        cx.update_window(handle, |_, window, cx| {
            window.pointer_up(backdrop, MouseButton::Left, cx)
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(!is_open(cx), "a whole click on the backdrop closes it");
    }

    /// The Tools menu's dialogs are commands too, and the recycle bin is
    /// found by the names the issue looked for it by — "trash" and
    /// "deleted" as well as its own (#221).
    #[gpui::test]
    fn the_recycle_bin_is_a_command_found_as_trash(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| {
            let store = cx.global::<ZedisGlobalStore>().clone();
            store.update(cx, |state, cx| {
                state.go_to(
                    Route::Server {
                        id: "server-1".into(),
                        db: 0,
                        view: ServerView::Editor,
                    },
                    cx,
                )
            });
        });
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut palette = None;
        cx.open_window(size(px(600.), px(400.)), |window, cx| {
            let page_focus = cx.focus_handle();
            let view = cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus, window, cx));
            palette = Some(view.clone());
            Root::new(view, window, cx)
        });
        let palette = palette.expect("the window built the palette");

        palette.update(cx, |palette, cx| {
            let finds_the_bin = |query: &str| {
                let items = palette.build_items(Scope::General, query, cx);
                ZedisCommandPalette::ranked(&items, query)
                    .first()
                    .is_some_and(|&ix| matches!(items[ix].command, PaletteCommand::Tool(ServerToolsAction::Trash)))
            };
            for query in ["recycle", "trash", "deleted"] {
                assert!(finds_the_bin(query), "{query}");
            }
            // The other dialogs are listed with it.
            let items = palette.build_items(Scope::Commands, "", cx);
            for action in [
                ServerToolsAction::ImportKeys,
                ServerToolsAction::ExportKeys,
                ServerToolsAction::CompareKeys,
                ServerToolsAction::Capabilities,
                ServerToolsAction::TroubleshootingReport,
            ] {
                assert!(
                    items
                        .iter()
                        .any(|item| matches!(item.command, PaletteCommand::Tool(listed) if listed == action)),
                    "{action:?}"
                );
            }
            // Command stats & Raw INFO jump straight to their Metrics sub-tab.
            for tab in [MetricsTab::CommandStats, MetricsTab::RawInfo] {
                assert!(
                    items
                        .iter()
                        .any(|item| matches!(item.command, PaletteCommand::MetricsTab(listed) if listed == tab)),
                    "{tab:?}"
                );
            }
        });
    }

    /// The title-bar menu's application items are commands too: About is
    /// found by "about" and by "version", the word someone checking which
    /// build is running would type, and the chores are listed beside it
    /// (#240).
    #[gpui::test]
    fn about_is_a_command_found_as_version(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut palette = None;
        cx.open_window(size(px(600.), px(400.)), |window, cx| {
            let page_focus = cx.focus_handle();
            let view = cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus, window, cx));
            palette = Some(view.clone());
            Root::new(view, window, cx)
        });
        let palette = palette.expect("the window built the palette");

        palette.update(cx, |palette, cx| {
            for query in ["about", "version"] {
                let items = palette.build_items(Scope::General, query, cx);
                let first = ZedisCommandPalette::ranked(&items, query).first().copied();
                assert!(
                    first.is_some_and(|ix| matches!(items[ix].command, PaletteCommand::AppChore(AppChore::About))),
                    "{query}"
                );
            }
            let items = palette.build_items(Scope::Commands, "", cx);
            for chore in [AppChore::OpenLogs, AppChore::ExportDiagnostics] {
                assert!(
                    items
                        .iter()
                        .any(|item| matches!(item.command, PaletteCommand::AppChore(listed) if listed == chore)),
                    "{chore:?}"
                );
            }
        });
    }

    /// The palette lives as long as the window, so its search field is
    /// worded again when the language changes after it was built — it kept
    /// the English it was built in (#222).
    #[gpui::test]
    fn the_search_placeholder_follows_a_language_change(cx: &mut TestAppContext) {
        init_ui(cx);
        let set_locale = |locale: &str, cx: &mut TestAppContext| {
            let locale = locale.to_string();
            cx.update(|cx| {
                let store = cx.global::<ZedisGlobalStore>().clone();
                store.update(cx, |state, _| state.set_locale(locale));
            });
        };
        set_locale("en", cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut palette = None;
        let handle = cx.open_window(size(px(600.), px(400.)), |window, cx| {
            let page_focus = cx.focus_handle();
            let view = cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus, window, cx));
            palette = Some(view.clone());
            Root::new(view, window, cx)
        });
        let palette = palette.expect("the window built the palette");
        let placeholder = |cx: &mut TestAppContext| {
            palette.read_with(cx, |palette, cx| {
                palette.query.read(cx).presentation().placeholder().to_string()
            })
        };
        assert_eq!(placeholder(cx), "Search servers and keys");

        set_locale("zh", cx);
        // Opened as `toggle` opens it, without the favorites it reads from
        // the local database.
        palette.update(cx, |palette, cx| {
            palette.open = true;
            cx.notify();
        });
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        assert_eq!(placeholder(cx), "搜索服务器与键");
    }

    #[test]
    fn top_matching_keys_matches_full_sort_and_bounds_cap() {
        use crate::states::KeyType;

        let mut keys = LoadedKeys::new();
        for i in 0..250usize {
            let k = if i % 2 == 0 {
                format!("user:{i:03}:profile")
            } else {
                format!("cache:user:{i:03}")
            };
            keys.insert(SharedString::from(k), KeyType::Hash);
        }
        let query = "user";
        let prepared = prepare_fuzzy_query(query);
        let mut full: Vec<(i32, &SharedString, &'static str)> = keys
            .iter()
            .filter_map(|(k, t)| fuzzy_score_prepared(&prepared, k).map(|s| (s, k, t.as_str())))
            .collect();
        full.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        full.truncate(KEY_RESULT_CAP);

        let top = top_matching_keys(&keys, query);
        assert_eq!(top.len(), KEY_RESULT_CAP);
        assert_eq!(top, full);
    }

    #[gpui::test]
    fn database_switch_commands_reflect_known_fallback_and_cluster(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt;

        struct DbPaletteHost(gpui::Entity<ZedisCommandPalette>);
        impl gpui::Render for DbPaletteHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0.clone()
            }
        }

        init_ui(cx);
        let mut palette_entity: Option<gpui::Entity<ZedisCommandPalette>> = None;
        let handle = cx.open_window(gpui::size(px(960.), px(600.)), |window, cx| {
            let server_state = cx.new(|_| ZedisServerState::new());
            let page_focus = cx.focus_handle();
            let palette = cx.new(|cx| ZedisCommandPalette::new(server_state, page_focus, window, cx));
            palette_entity = Some(palette.clone());
            let view = cx.new(|_| DbPaletteHost(palette));
            Root::new(view, window, cx)
        });
        let palette = palette_entity.expect("palette created");

        cx.update(|cx| {
            // Known 4-DB server exposes Switch to database 0..3 + Switch database….
            let mut items = Vec::new();
            push_database_commands(
                &mut items,
                &DbCommandSource {
                    databases: 4,
                    databases_known: true,
                    is_cluster: false,
                    current_db: 0,
                    keyspace: None,
                },
                "en",
                cx,
            );
            let labels: Vec<String> = items.iter().map(|i| i.label.to_string()).collect();
            assert_eq!(
                labels,
                vec![
                    "Switch to database 0",
                    "Switch to database 1",
                    "Switch to database 2",
                    "Switch to database 3",
                    "Switch database…",
                ]
            );

            // Fallback (CONFIG blocked, empty keyspace) still exposes db 0 + Switch database….
            let mut items = Vec::new();
            push_database_commands(
                &mut items,
                &DbCommandSource {
                    databases: 1,
                    databases_known: false,
                    is_cluster: false,
                    current_db: 0,
                    keyspace: None,
                },
                "en",
                cx,
            );
            let labels: Vec<String> = items.iter().map(|i| i.label.to_string()).collect();
            assert_eq!(labels, vec!["Switch to database 0", "Switch database…"]);

            // Fallback with INFO keyspace db0 & db7 includes both + Switch database….
            let mut items = Vec::new();
            let ks = HashMap::from([
                (
                    "db0".into(),
                    RedisKeySpaceStats {
                        keys: 5,
                        ..Default::default()
                    },
                ),
                (
                    "db7".into(),
                    RedisKeySpaceStats {
                        keys: 2,
                        ..Default::default()
                    },
                ),
            ]);
            push_database_commands(
                &mut items,
                &DbCommandSource {
                    databases: 16,
                    databases_known: false,
                    is_cluster: false,
                    current_db: 0,
                    keyspace: Some(&ks),
                },
                "en",
                cx,
            );
            let labels: Vec<String> = items.iter().map(|i| i.label.to_string()).collect();
            assert_eq!(
                labels,
                vec!["Switch to database 0", "Switch to database 7", "Switch database…"]
            );

            // Single-DB cluster exposes nothing.
            let mut items = Vec::new();
            push_database_commands(
                &mut items,
                &DbCommandSource {
                    databases: 1,
                    databases_known: true,
                    is_cluster: true,
                    current_db: 0,
                    keyspace: None,
                },
                "en",
                cx,
            );
            assert!(items.is_empty());
        });

        // Executing "Switch database…" opens the Switch database dialog.
        cx.update_window(handle.into(), |_, window, cx| {
            palette.update(cx, |this, cx| {
                this.execute(&PaletteCommand::OpenSwitchDatabaseDialog, window, cx);
            });
            assert!(window.has_active_dialog(cx));
        })
        .expect("window open");
    }

    #[gpui::test]
    fn empty_general_query_shows_sectioned_defaults(cx: &mut TestAppContext) {
        use crate::connection::{RedisServer, get_servers, set_servers_cache};
        use crate::test_support::hold_the_server_list;

        init_ui(cx);
        let _list = hold_the_server_list();
        let before = get_servers().unwrap_or_default();
        set_servers_cache(vec![RedisServer {
            id: "srv-default-1".into(),
            name: "local-dev".into(),
            host: "127.0.0.1".into(),
            port: 6379,
            ..Default::default()
        }]);

        let server_state = cx.new(|_| ZedisServerState::default());
        let mut palette = None;
        let handle = cx.open_window(size(px(640.), px(480.)), |window, cx| {
            let page_focus = cx.focus_handle();
            let view = cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus, window, cx));
            palette = Some(view.clone());
            Root::new(view, window, cx)
        });
        let palette = palette.expect("palette built");

        // On Home (not in server context): Connections + Quick actions, no server routes.
        cx.update(|cx| {
            let store = cx.global::<ZedisGlobalStore>().clone();
            store.update(cx, |state, cx| state.clear_selected_server(cx));
        });
        palette.update(cx, |palette, cx| {
            let items = palette.build_items(Scope::General, "", cx);
            assert!(items.iter().any(
                |it| it.section == Some(PaletteSection::Servers) && matches!(it.command, PaletteCommand::Server(_))
            ));
            assert!(items.iter().any(|it| {
                it.section == Some(PaletteSection::QuickActions) && matches!(it.command, PaletteCommand::OpenSettings)
            }));
            assert!(
                !items
                    .iter()
                    .any(|it| matches!(it.command, PaletteCommand::Route(Route::Server { .. })))
            );
        });

        // In server context: Recent keys + Quick actions (excluding active Editor) + Connections.
        cx.update(|cx| {
            let store = cx.global::<ZedisGlobalStore>().clone();
            store.update(cx, |state, cx| state.connect_server("srv-default-1".into(), 0, cx));
        });
        palette.update(cx, |palette, cx| {
            palette.recent_keys = vec!["session:42".into(), "user:7".into()];
            let items = palette.build_items(Scope::General, "", cx);
            assert_eq!(
                items
                    .iter()
                    .filter(|it| it.section == Some(PaletteSection::RecentKeys))
                    .map(|it| it.label.as_ref())
                    .collect::<Vec<_>>(),
                vec!["session:42", "user:7"]
            );
            assert!(items.iter().any(|it| {
                it.section == Some(PaletteSection::QuickActions)
                    && matches!(
                        it.command,
                        PaletteCommand::Route(Route::Server {
                            view: ServerView::Metrics,
                            ..
                        })
                    )
            }));
            assert!(!items.iter().any(|it| {
                matches!(
                    it.command,
                    PaletteCommand::Route(Route::Server {
                        view: ServerView::Editor,
                        ..
                    })
                )
            }));
            assert!(items.iter().any(|it| {
                it.section == Some(PaletteSection::QuickActions) && matches!(it.command, PaletteCommand::PubsubMode)
            }));
            assert!(items.iter().any(
                |it| it.section == Some(PaletteSection::Servers) && matches!(it.command, PaletteCommand::Server(_))
            ));
            palette.open = true;
            palette.items_signature = None;
            cx.notify();
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(("zedis-palette-section", 0usize)).is_some());
        })
        .expect("window open");

        set_servers_cache(before);
    }
}
