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

// The Test button is the desktop's: the browser's entries are dialled by the
// bridge, which tests an edit itself before keeping it (ADR 9).
#[cfg(not(target_family = "wasm"))]
use crate::connection::test_connection;
use crate::connection::{
    ImportError, RedisServer, TAG_ENV_LABELS, get_server, get_server_groups, get_servers, sentinel_master_names,
    tag_color_index, writes_index,
};
use crate::error::Error;
use crate::helpers::{
    EditorAction, card_background, format_duration_units, format_unix_secs, get_mono_font_family, has_file_dialogs,
    humanize_keystroke, resolve_tag_chip, saves_files, unix_ts,
};
use crate::states::{
    CLONE_SERVER_QUERY, EDIT_SERVER_QUERY, GlobalEvent, NotificationAction, Route, ServerFormRequest, ZedisGlobalStore,
    account_is_read_only, dialog_button_props, escalate_dangerous_body, get_session_option, i18n_common, i18n_key_tree,
    i18n_servers, update_app_state_and_save,
};
use crate::views::placeholders::Placeholders;
use crate::views::{ZedisExportServersDialog, export_filename, export_to_file_global};
use crate::views::{focus_button, open_connection_diagnostics, open_new_group_dialog};
use gpui::{
    Action, Anchor, AnyElement, App, ClipboardItem, Entity, FocusHandle, Focusable, Hsla, Role, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::DropdownMenu;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    empty::{Empty, EmptyContent, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    label::Label,
    menu::PopupMenuItem,
    separator::Separator,
    tag::Tag,
};
use gpui_kit::component::{h_flex, v_flex};
use rust_i18n::t;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::time::Duration;
use substring::Substring;
use tracing::{info, warn};
use zedis_ui::ZedisCard;
use zedis_ui::ZedisDialog;
use zedis_ui::{ZedisFormField, ZedisFormFieldType, ZedisFormOptions};

// The form, quick connect hero, card grid, and import/export dialogs are their own files.
mod form;
mod grid;
mod import_dialog;
mod quick_connect;
mod transfer;

pub(crate) use form::{open_server_form_dialog, open_server_form_for_request};
use grid::{PageLook, group_section};
use import_dialog::import_error_message;
pub(crate) use transfer::open_server_export_dialog;

// Constants for UI layout
const DEFAULT_REDIS_PORT: u16 = 6379;
const VIEWPORT_BREAKPOINT_SMALL: f32 = 800.0; // Single column
const VIEWPORT_BREAKPOINT_MEDIUM: f32 = 1200.0; // Two columns
const UPDATED_AT_SUBSTRING_LENGTH: usize = 10; // Length of date string to display

/// Per-card actions dispatched from the right-click context menu and the
/// footer "⋯" dropdown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Action)]
enum ServersCardAction {
    Open(SharedString),
    OpenInNewTab(SharedString),
    Edit(SharedString),
    Export(SharedString),
    Delete(SharedString),
    Diagnose(SharedString),
    MoveToGroup {
        id: SharedString,
        group: SharedString,
    },
    MoveToNewGroup(SharedString),
    /// Open the add dialog pre-filled from this server, with a fresh id —
    /// the TLS material, SSH tunnel and credentials are the part worth
    /// copying, and they are also the part nobody wants to retype.
    Clone(SharedString),
}

/// Toolbar-level actions dispatched from the render root. Only the sort
/// selector for now; the payload is a `ServerSort::as_str` wire id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Action)]
enum ServersToolbarAction {
    SetSort(SharedString),
}

/// Toolbar order for the cards inside each group. Groups themselves keep
/// their own order; only the cards within one are re-arranged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ServerSort {
    /// The hand-made order the ↑/↓ buttons produce. The default, because a
    /// list someone arranged should not be re-sorted for them.
    #[default]
    Manual,
    Name,
    /// Most recently connected first; a server never connected sorts last.
    LastUsed,
}

impl ServerSort {
    const ALL: [ServerSort; 3] = [ServerSort::Manual, ServerSort::Name, ServerSort::LastUsed];

    fn as_str(self) -> &'static str {
        match self {
            ServerSort::Manual => "manual",
            ServerSort::Name => "name",
            ServerSort::LastUsed => "last_used",
        }
    }

    fn from_name(name: &str) -> Self {
        ServerSort::ALL
            .into_iter()
            .find(|sort| sort.as_str() == name)
            .unwrap_or_default()
    }

    fn i18n_key(self) -> &'static str {
        match self {
            ServerSort::Manual => "sort_manual",
            ServerSort::Name => "sort_name",
            ServerSort::LastUsed => "sort_last_used",
        }
    }

    /// Order one group's cards in place. `Manual` is a no-op: the list already
    /// arrives in the canonical order the ↑/↓ buttons write. Both other orders
    /// use a stable sort, so servers that tie (never connected, same name)
    /// keep that manual order between themselves.
    fn apply(self, servers: &mut [RedisServer], last_used: &HashMap<String, i64>) {
        match self {
            ServerSort::Manual => {}
            ServerSort::Name => servers.sort_by_key(|server| server.name.to_lowercase()),
            ServerSort::LastUsed => {
                servers.sort_by_key(|server| Reverse(last_used.get(&server.id).copied().unwrap_or(0)))
            }
        }
    }
}

/// When each server was last connected to, from the session store. Absent
/// for one never opened on this machine.
/// The entry whose form the route's query asks the connections page to open:
/// a blank one for `new` (the tray's New Connection), the named one for
/// `EDIT_SERVER_QUERY` (the editor's link panel, the sidebar's menu), a copy
/// of the named one for `CLONE_SERVER_QUERY` (the sidebar's menu). `None`
/// when it asks for none of them, or names an entry that is gone.
fn form_asked_for(query: Option<&HashMap<String, String>>, locale: &str) -> Option<RedisServer> {
    let query = query?;
    if let Some(server_id) = query.get(EDIT_SERVER_QUERY) {
        return get_server(server_id).ok();
    }
    if let Some(server_id) = query.get(CLONE_SERVER_QUERY) {
        return get_server(server_id).ok().map(|server| clone_of(&server, locale));
    }
    query.contains_key("new").then(|| RedisServer {
        port: DEFAULT_REDIS_PORT,
        ..Default::default()
    })
}

/// The add form's starting point for a copy of `server`: everything but the
/// identity — the TLS material, SSH tunnel and credentials are the part
/// worth copying, and also the part nobody wants to retype. An empty id is
/// what the form reads as "new", so saving creates a second entry.
fn clone_of(server: &RedisServer, locale: &str) -> RedisServer {
    RedisServer {
        id: String::new(),
        name: t!("servers.clone_name", name = server.name.as_str(), locale = locale).to_string(),
        updated_at: None,
        // Placed at the end of its group, the way an import is — the copy
        // has no earned position.
        sort_order: None,
        ..server.clone()
    }
}

/// The empty page's and the toolbar's *Add connection*: not drawn for a
/// read-only bridge account.
pub(super) const SERVERS_EMPTY_ADD_ID: &str = "servers-empty-add";
pub(super) const SERVERS_TOOLBAR_ADD_ID: &str = "servers-toolbar-add";

/// Ask before removing a saved connection, and remove it on yes — the
/// connection card's and the sidebar's Delete. The destructive shape:
/// Delete is the danger button and Return answers Cancel.
pub(crate) fn confirm_remove_server(server_id: &str, window: &mut Window, cx: &mut App) {
    let name = get_server(server_id)
        .map(|found| found.name)
        .unwrap_or_else(|_| "--".to_string());
    let server_id = server_id.to_string();
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
    let message = t!("servers.remove_prompt", server = name, locale = locale).to_string();
    ZedisDialog::new_alert(
        i18n_servers(cx, "remove_server_title"),
        escalate_dangerous_body(cx, &server_id, message),
    )
    .danger()
    .ok_text(i18n_common(cx, "delete"))
    .cancel_text(i18n_common(cx, "cancel"))
    .ok_shortcut(humanize_keystroke("secondary-enter"))
    .on_ok(move |_, _window, cx| {
        cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
            store.update(cx, |state, cx| state.remove_server(&server_id, cx));
        });
        true
    })
    .open(window, cx);
}

fn last_connected_map(servers: &[RedisServer]) -> HashMap<String, i64> {
    servers
        .iter()
        .filter_map(|server| {
            let at = get_session_option(&server.id).ok()?.last_connected_at?;
            Some((server.id.clone(), at))
        })
        .collect()
}

/// "used 2h ago" for a connect stamp, or `None` when there is none.
fn format_last_used(at: i64, locale: &str) -> String {
    let ago = unix_ts().saturating_sub(at).max(0) as u64;
    t!(
        "servers.last_used_label",
        ago = format_duration_units(Duration::from_secs(ago)),
        locale = locale
    )
    .to_string()
}

/// Server management view component
///
/// Displays a grid of server cards with:
/// - Server connection details (name, host, port)
/// - Action buttons (edit, delete)
/// - Add new server card
/// - Click to connect functionality
///
/// Uses a responsive grid layout that adjusts columns based on viewport width.
pub struct ZedisServers {
    /// The entry whose form a route asked for (`form_asked_for`), opened on
    /// the next render — a dialog needs the window.
    pending_server_form: Option<RedisServer>,
    /// Focus root for the page. Actions only travel the focus path, so the
    /// container has to hold focus for the `cmd-f` binding to reach the
    /// `EditorAction::Search` handler below (same pattern as the key tree).
    focus_handle: FocusHandle,
    /// Toolbar search box — live-filters the card grid by name / host /
    /// description.
    search_state: Entity<InputState>,
    /// One-line empty-hero quick connect target (`host:port` or `redis://…`).
    quick_connect_state: Entity<InputState>,
    /// Syntax/URI error shown inline under the quick-connect input.
    quick_connect_error: Option<SharedString>,
    /// Re-words the placeholders above after a language change (#198).
    placeholders: Placeholders,
    _subscriptions: Vec<Subscription>,
}

/// Toolbar search predicate: name / host / port / host:port / group / tag / description,
/// case-insensitive. `query` must already be trimmed and lowercased; an empty one matches
/// everything. Shared by the grid and the Enter shortcut so the two can never disagree about what
/// "matches" means.
fn matches_query(server: &RedisServer, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let endpoint = format!("{}:{}", server.host, server.port).to_lowercase();
    server.name.to_lowercase().contains(query)
        || endpoint.contains(query)
        || server
            .description
            .as_deref()
            .unwrap_or_default()
            .to_lowercase()
            .contains(query)
        || server
            .group
            .as_deref()
            .unwrap_or_default()
            .to_lowercase()
            .contains(query)
        || server.tag_label().unwrap_or_default().to_lowercase().contains(query)
}

impl ZedisServers {
    /// Create a new server management view
    ///
    /// Initializes all input field states with appropriate placeholders
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        info!("Creating new servers view");

        let global_state = cx.global::<ZedisGlobalStore>().state();
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe(&global_state, |this, state, event, cx| {
            match event {
                // The card grid reads `get_servers()` in `render` and holds no
                // copy, so it is correct as soon as it is drawn — and until this
                // arm existed, nothing here ever asked for it to be.
                //
                // It worked anyway, by borrowing. `upsert_server_then` calls
                // `cx.notify()` on the *app state*, which is not a view and
                // repaints nothing on its own; what actually repaints is the
                // sidebar's own `cx.notify()` in its `ServerListUpdated` handler,
                // which marks a view dirty and takes the whole window with it.
                // Depending on another view's repaint is not a thing to rely on,
                // and in the browser there is nothing else to fall back on:
                // measured idle, the desktop redraws this page about three times
                // a second while the browser redraws it **zero** times in ten
                // seconds — `helpers::pacing` slows every unprompted timer and
                // stops them outright when nobody is looking. So a save whose
                // repaint went missing left the new connection invisible until
                // the page was clicked or reloaded.
                GlobalEvent::ServerListUpdated => cx.notify(),
                GlobalEvent::RouteChanged(Route::Home) => {
                    let state = state.read(cx);
                    if let Some(server) = form_asked_for(state.get_route_query(), state.locale()) {
                        this.pending_server_form = Some(server);
                        cx.notify();
                    }
                }
                _ => {}
            }
        }));
        let state = global_state.read(cx);
        if let Some(server) = form_asked_for(state.get_route_query(), state.locale()) {
            cx.defer_in(window, move |_this, window, cx| {
                open_server_form_dialog(&server, window, cx);
            });
        }

        // Toolbar search box — re-render the grid on each change so the
        // filter is live.
        let search_state = cx.new(|cx| InputState::new(window, cx).clean_on_escape());
        let quick_connect_state = cx.new(|cx| InputState::new(window, cx).clean_on_escape());
        let mut placeholders = Placeholders::new(cx);
        placeholders.add(&search_state, |cx| i18n_servers(cx, "search_placeholder"), window, cx);
        placeholders.add(
            &quick_connect_state,
            |cx| i18n_servers(cx, "quick_connect_placeholder"),
            window,
            cx,
        );
        subscriptions.push(
            cx.subscribe_in(&search_state, window, |this, _state, event, _window, cx| match event {
                InputEvent::Change => cx.notify(),
                // Enter opens the match when the filter has narrowed the grid to
                // exactly one server — the "type a few letters, hit enter" flow.
                InputEvent::PressEnter { .. } => this.open_only_match(cx),
                _ => {}
            }),
        );
        subscriptions.push(cx.subscribe_in(
            &quick_connect_state,
            window,
            |this, _state, event, window, cx| match event {
                InputEvent::Change => {
                    if this.quick_connect_error.take().is_some() {
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => this.submit_quick_connect(window, cx),
                _ => {}
            },
        ));

        // Focused up front so `cmd-f` works on arrival, without a click first —
        // an action is only offered to the elements on the focus path.
        // Note: `ZedisContent` may re-focus its own shell after RouteChanged;
        // content re-targets this handle on Home (see content.rs).
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        Self {
            pending_server_form: None,
            focus_handle,
            search_state,
            quick_connect_state,
            quick_connect_error: None,
            placeholders,
            _subscriptions: subscriptions,
        }
    }

    /// Put the caret in the toolbar filter box (`EditorAction::Search` / ⌘F).
    pub fn focus_search(&self, window: &mut Window, cx: &mut App) {
        self.search_state.focus_handle(cx).focus(window, cx);
    }

    /// Enter in the filter box: open the server *if the query leaves exactly
    /// one*. Zero or several matches leave nothing unambiguous to open, so the
    /// key does nothing rather than guessing (opening the first of many would be
    /// a connection to the wrong instance — not a mistake worth risking).
    fn open_only_match(&mut self, cx: &mut Context<Self>) {
        let query = self.search_state.read(cx).value().trim().to_lowercase();
        let Ok(servers) = get_servers() else { return };
        let mut matched = servers.iter().filter(|server| matches_query(server, &query));
        // Exactly one: a first match, and no second.
        let (Some(server), None) = (matched.next(), matched.next()) else {
            return;
        };
        let id = server.id.clone();
        info!(server = %id, "opening the only server matching the filter");
        cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
            store.update(cx, |state, cx| {
                let db = state.open_db_for(&id);
                state.connect_server(id.clone(), db, cx);
            });
        });
    }

    fn handle_card_action(&mut self, action: &ServersCardAction, window: &mut Window, cx: &mut Context<Self>) {
        let store = cx.global::<ZedisGlobalStore>().clone();
        let find_server = |id: &str| get_servers().ok()?.into_iter().find(|s| s.id == id);
        match action {
            ServersCardAction::Open(id) => store.update(cx, |state, cx| {
                let db = state.open_db_for(id);
                state.connect_server(id.to_string(), db, cx);
            }),
            ServersCardAction::OpenInNewTab(id) => store.update(cx, |state, cx| {
                let db = state.open_db_for(id);
                state.open_server_in_new_tab(id.to_string(), db, cx);
            }),
            ServersCardAction::Edit(id) => {
                if let Some(server) = find_server(id) {
                    open_server_form_dialog(&server, window, cx);
                }
            }
            ServersCardAction::Diagnose(id) => {
                if let Some(server) = find_server(id) {
                    open_connection_diagnostics(server, window, cx);
                }
            }
            ServersCardAction::Export(id) => {
                if let Some(server) = find_server(id) {
                    self.export_server_dialog(&server, window, cx);
                }
            }
            ServersCardAction::MoveToGroup { id, group } => store.update(cx, |state, cx| {
                state.set_server_group(id, Some(group.to_string()), cx);
            }),
            ServersCardAction::MoveToNewGroup(id) => open_new_group_dialog(id.clone(), window, cx),
            ServersCardAction::Delete(id) => confirm_remove_server(id, window, cx),
            ServersCardAction::Clone(id) => {
                if let Some(server) = find_server(id) {
                    let locale = store.read(cx).locale().to_string();
                    open_server_form_dialog(&clone_of(&server, &locale), window, cx);
                }
            }
        }
    }
}

/// Format a stored `updated_at` (`Local::now().to_string()`, so it begins with
/// `YYYY-MM-DD`) as a localized relative time for the card — "Edited today" /
/// "Edited 3d ago" / "Edited 2mo ago". With its verb, like "Used 3m ago"
/// beside it: a bare "Today" did not say whether the entry was opened or
/// changed. Falls back to the raw string if the date
/// can't be parsed. Date-only granularity (no time-of-day) keeps it robust to
/// the `T`-vs-space separator and avoids timezone parsing.
fn format_updated_relative(updated_at: &str, locale: &str) -> String {
    let Some(date_str) = updated_at.get(..10) else {
        return updated_at.to_string();
    };
    let Ok(then) = date_str.parse::<jiff::civil::Date>() else {
        return updated_at.to_string();
    };
    let days = (jiff::ZonedDateTime::now().date() - then).get_days().max(0);
    if days == 0 {
        t!("servers.edited_today", locale = locale).to_string()
    } else if days < 30 {
        t!("servers.edited_days", count = days as usize, locale = locale).to_string()
    } else if days < 365 {
        t!("servers.edited_months", count = (days / 30) as usize, locale = locale).to_string()
    } else {
        t!("servers.edited_years", count = (days / 365) as usize, locale = locale).to_string()
    }
}

impl Focusable for ZedisServers {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ZedisServers {
    /// Main render method - displays responsive grid of server cards
    ///
    /// Layout adapts based on viewport width:
    /// - < 800px: 1 column
    /// - 800-1200px: 2 columns
    /// - > 1200px: 3 columns
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.placeholders.follow(window, cx);
        let width = window.viewport_size().width;
        // A read-only bridge account changes no entry — the bridge refuses
        // it — so it is offered no way to (the web version; always on the
        // desktop).
        let may_change = !account_is_read_only();

        if let Some(server) = self.pending_server_form.take() {
            open_server_form_dialog(&server, window, cx);
        }

        // First-run / empty Home: before any connection is configured, show a
        // centered welcome hero (primary "add" CTA + import shortcut) instead
        // of the near-blank page the floating Add/Import cards left behind.
        let all_servers = get_servers().unwrap_or_else(|e| {
            warn!(error = %e, "servers page: server list unavailable");
            Vec::new()
        });
        if all_servers.is_empty() {
            return self.render_empty(window, cx).into_any_element();
        }

        // Responsive grid columns scaled with UI font size so 18px drops earlier rather than squeezing cards.
        let scale = (window.rem_size() / px(14.0)).max(1.0);
        let cols = match width {
            width if width < px(VIEWPORT_BREAKPOINT_SMALL) * scale => 1,
            width if width < px(VIEWPORT_BREAKPOINT_MEDIUM) * scale => 2,
            _ => 3,
        };

        // Shared card surface (same helper the config-editor cards use).
        let bg = card_background(cx);

        let dark = cx.theme().is_dark();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let subtitle_font = get_mono_font_family();
        let update_tooltip = i18n_servers(cx, "update_tooltip");
        let move_up_tooltip = i18n_servers(cx, "move_up_tooltip");
        let move_down_tooltip = i18n_servers(cx, "move_down_tooltip");
        let ungrouped_label = i18n_servers(cx, "ungrouped_label");

        // Partition servers into ordered (group_label, servers) buckets.
        // `get_servers()` already returns them in canonical sort order
        // (group A→Z, then sort_order ASC, ungrouped last). We just
        // need to find the boundaries.
        // Toolbar search filter — match name / host / description (case
        // insensitive). Empty groups simply don't get built, so they vanish
        // while filtering.
        let query = self.search_state.read(cx).value().trim().to_lowercase();
        let mut groups: Vec<(Option<String>, Vec<RedisServer>)> = Vec::new();
        for server in &all_servers {
            if !matches_query(server, &query) {
                continue;
            }
            let g = server
                .group
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            match groups.last_mut() {
                Some((existing, list)) if *existing == g => list.push(server.clone()),
                _ => groups.push((g, vec![server.clone()])),
            }
        }

        let mut named_groups: Vec<String> = Vec::new();
        for g in all_servers
            .iter()
            .filter_map(|s| s.group.as_deref().map(str::trim).filter(|g| !g.is_empty()))
        {
            if !named_groups.iter().any(|existing| existing == g) {
                named_groups.push(g.to_string());
            }
        }

        // Connect stamps feed both the card footer's "used …" line and the
        // last-used order. `get_session_option` reads the in-memory session
        // cache, so this is a map lookup per card, not a file read.
        let last_used = last_connected_map(&all_servers);
        // The toolbar order applies *inside* each group; the groups themselves
        // keep the canonical order `get_servers()` returns.
        let sort = ServerSort::from_name(&cx.global::<ZedisGlobalStore>().read(cx).server_sort());
        for (_, group_servers) in groups.iter_mut() {
            sort.apply(group_servers, &last_used);
        }
        let hide_ungrouped_header = groups.len() == 1 && groups[0].0.is_none();
        let look = PageLook {
            may_change,
            hide_ungrouped_header,
            sort,
            cols,
            bg,
            dark,
            locale,
            subtitle_font,
            update_tooltip,
            move_up_tooltip,
            move_down_tooltip,
            ungrouped_label,
            named_groups,
        };

        // Build one section per group: header + grid of cards. Each
        // card gets ↑/↓ reorder buttons gated by group-edge position.
        let mut sections: Vec<gpui::AnyElement> = Vec::new();
        for (group_label, group_servers) in &groups {
            sections.push(group_section(&look, group_label, group_servers, &last_used, window, cx));
        }

        // Top toolbar (design): "Connections" + total-count badge on the left,
        // a live search box in the middle, and the New / Import / Export
        // actions on the right — the old bottom action cards moved up here.
        let toolbar = self.toolbar(&all_servers, sort, may_change, cx);

        gpui_kit::component::v_flex()
            .id("servers-page")
            .role(Role::Region)
            .gap_4()
            .w_full()
            .track_focus(&self.focus_handle)
            // `cmd-f` (the same `EditorAction::Search` the key tree binds) puts the
            // caret in the toolbar's filter box. Anything else is propagated so the
            // other editor bindings still reach their own handlers.
            .on_action(cx.listener(|this, e: &EditorAction, window, cx| match e {
                EditorAction::Search => {
                    this.search_state.focus_handle(cx).focus(window, cx);
                }
                _ => cx.propagate(),
            }))
            // Toolbar order selector.
            .on_action(cx.listener(|_this, e: &ServersToolbarAction, _window, cx| match e {
                ServersToolbarAction::SetSort(id) => {
                    let id = id.to_string();
                    update_app_state_and_save(cx, "server_sort", move |state, _| {
                        state.set_server_sort(&id);
                    });
                    cx.notify();
                }
            }))
            // Footer "⋯" dropdown and right-click context menu actions are dispatched here.
            .on_action(cx.listener(|this, e: &ServersCardAction, window, cx| {
                this.handle_card_action(e, window, cx);
            }))
            .child(toolbar)
            .when(sections.is_empty(), |this| {
                let muted = cx.theme().muted_foreground;
                this.child(
                    Empty::new()
                        .w_full()
                        .py_12()
                        .header(
                            EmptyHeader::new()
                                .media(
                                    EmptyMedia::new()
                                        .with_variant(EmptyMediaVariant::Icon)
                                        .text_color(muted)
                                        .child(Icon::new(IconName::Search)),
                                )
                                .title(
                                    EmptyTitle::new().child(
                                        Label::new(i18n_servers(cx, "no_matching_connections"))
                                            .text_base()
                                            .font_medium()
                                            .text_color(cx.theme().foreground),
                                    ),
                                ),
                        )
                        .content(
                            EmptyContent::new().child(
                                Button::new("servers-clear-search")
                                    .outline()
                                    .small()
                                    .label(i18n_servers(cx, "clear_search"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.search_state.update(cx, |state, cx| {
                                            state.set_value(SharedString::default(), window, cx);
                                            state.focus(window, cx);
                                        });
                                        cx.notify();
                                    })),
                            ),
                        ),
                )
            })
            .children(sections)
            .into_any_element()
    }
}

#[cfg(test)]
mod read_only_tests {
    use super::*;
    use crate::states::pretend_account_read_only;
    use crate::test_support::init_ui;
    use gpui::{AnyWindowHandle, TestAppContext, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;

    /// Whether the page offers to add a connection: on the empty page or in
    /// the toolbar, whichever the list (the process's) makes it draw.
    fn offers_to_add(cx: &mut TestAppContext, window: AnyWindowHandle) -> bool {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(SERVERS_EMPTY_ADD_ID).is_some() || window.try_find(SERVERS_TOOLBAR_ADD_ID).is_some()
        })
        .expect("the window is open")
    }

    /// A read-only bridge account is offered no way to add a connection —
    /// the bridge would refuse it — and an account that may write is.
    #[gpui::test]
    fn a_read_only_account_is_offered_no_way_to_add_a_connection(cx: &mut TestAppContext) {
        init_ui(cx);
        let mut servers = None;
        let window: AnyWindowHandle = cx
            .open_window(size(px(1200.), px(800.)), |window, cx| {
                let view = cx.new(|cx| ZedisServers::new(window, cx));
                servers = Some(view.clone());
                Root::new(view, window, cx)
            })
            .into();
        let servers = servers.expect("the window built the page");
        cx.run_until_parked();
        assert!(offers_to_add(cx, window), "an account that may write is offered one");

        pretend_account_read_only(true);
        servers.update(cx, |_, cx| cx.notify());
        assert!(!offers_to_add(cx, window), "a read-only one is not");
    }
}

#[cfg(test)]
mod page_tests {
    use super::*;
    use crate::connection::set_servers_cache;
    use crate::states::pretend_account_read_only;
    use crate::test_support::{hold_the_server_list, init_ui};
    use gpui::{AnyWindowHandle, MouseButton, TestAppContext, point, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::{TestEventExt, TestWindowExt};
    use std::cell::RefCell;
    use std::rc::Rc;

    type Sent = Rc<RefCell<Vec<String>>>;

    /// The page inside a view that takes what its cards' and its toolbar's
    /// menus send on its way down and keeps it: nothing they ask is done.
    struct PageHarness {
        page: Entity<ZedisServers>,
        sent: Sent,
    }

    impl Render for PageHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (cards, toolbar) = (self.sent.clone(), self.sent.clone());
            div()
                .size_full()
                .capture_action(move |action: &ServersCardAction, _, cx| {
                    cards.borrow_mut().push(format!("{action:?}"));
                    cx.stop_propagation();
                })
                .capture_action(move |action: &ServersToolbarAction, _, cx| {
                    toolbar.borrow_mut().push(format!("{action:?}"));
                    cx.stop_propagation();
                })
                .child(self.page.clone())
        }
    }

    /// The process's server list as it was, put back when the test ends,
    /// whether it passes or not.
    struct Restore(Vec<RedisServer>);

    impl Drop for Restore {
        fn drop(&mut self) {
            set_servers_cache(std::mem::take(&mut self.0));
        }
    }

    /// Three connections only this test has, each named with the word the
    /// search box narrows the page to: two in a group of their own, one in
    /// none.
    fn own_servers() -> Vec<RedisServer> {
        let server = |id: &str, group: Option<&str>, order: i64| RedisServer {
            id: id.into(),
            name: id.into(),
            host: "127.0.0.1".into(),
            port: 6379,
            group: group.map(str::to_string),
            sort_order: Some(order),
            ..Default::default()
        };
        vec![
            server("pagetest-a", Some("pagetest-group"), 0),
            server("pagetest-b", Some("pagetest-group"), 1),
            server("pagetest-c", None, 2),
        ]
    }

    fn open_page(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<ZedisServers>, Sent) {
        let sent = Sent::default();
        let mut page = None;
        let handle: AnyWindowHandle = cx
            .open_window(size(px(1280.), px(900.)), |window, cx| {
                let view = cx.new(|cx| ZedisServers::new(window, cx));
                page = Some(view.clone());
                let harness = cx.new(|_| PageHarness {
                    page: view,
                    sent: sent.clone(),
                });
                Root::new(harness, window, cx)
            })
            .into();
        let page = page.expect("the window built the page");
        cx.update_window(handle, |_, window, cx| {
            let search = page.read(cx).search_state.clone();
            search.update(cx, |state, cx| state.set_value("pagetest", window, cx));
        })
        .expect("the window is open");
        cx.run_until_parked();
        (handle, page, sent)
    }

    /// What the menu `open` shows offers, top to bottom: each item clicked
    /// in a menu opened afresh, `-` for one that sends nothing.
    fn menu_items(
        cx: &mut TestAppContext,
        handle: AnyWindowHandle,
        sent: &Sent,
        open: impl Fn(&mut Window, &mut App),
    ) -> Vec<String> {
        let mut items = Vec::new();
        for item in 0usize..20 {
            sent.borrow_mut().clear();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                open(window, cx);
            })
            .expect("the window is open");
            cx.run_until_parked();
            let offered = cx
                .update_window(handle, |_, window, cx| {
                    window.render_frame(cx);
                    let offered = window.within("popup-menu").try_find(item).is_some();
                    if offered {
                        window.within("popup-menu").click(item, cx);
                    }
                    offered
                })
                .expect("the window is open");
            cx.run_until_parked();
            // A click on the empty page under the cards closes what is open.
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let empty = point(px(10.), px(890.));
                window.pointer_down(empty, MouseButton::Left, cx);
                window.pointer_up(empty, MouseButton::Left, cx);
            })
            .expect("the window is open");
            cx.run_until_parked();
            if !offered {
                return items;
            }
            let sent = sent.borrow();
            assert!(sent.len() <= 1, "item {item} sent {sent:?}");
            items.push(sent.first().cloned().unwrap_or_else(|| "-".to_string()));
        }
        panic!("the menu kept offering items");
    }

    /// A card per connection, the group's two with the arrows that reorder
    /// them (the first not up, the last not down) and the one alone without;
    /// each card's edit and "…" (clone, export, delete), a click on it
    /// connecting it; the toolbar's add, import, export and order. A
    /// read-only account keeps the export and the order, and nothing else.
    #[gpui::test]
    fn the_page_draws_a_card_per_connection_and_its_actions(cx: &mut TestAppContext) {
        init_ui(cx);
        let _list = hold_the_server_list();
        let before = get_servers().unwrap_or_default();
        let _restore = Restore(before.clone());
        set_servers_cache(before.into_iter().chain(own_servers()).collect());
        let (handle, page, sent) = open_page(cx);

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for id in ["pagetest-a", "pagetest-b", "pagetest-c"] {
                assert!(
                    window.try_find(format!("servers-card-edit-{id}")).is_some(),
                    "card {id}"
                );
                assert!(
                    window.try_find(format!("servers-card-more-{id}")).is_some(),
                    "card {id}"
                );
            }
            assert!(window.try_find("servers-card-edit-pagetest-d").is_none(), "three cards");
            assert_eq!(window.find("servers-card-action-up-pagetest-a").disabled(), Some(true));
            assert_eq!(window.find("servers-card-action-down-pagetest-a").disabled(), None);
            assert_eq!(window.find("servers-card-action-up-pagetest-b").disabled(), None);
            assert_eq!(
                window.find("servers-card-action-down-pagetest-b").disabled(),
                Some(true)
            );
            assert!(window.try_find("servers-card-action-up-pagetest-c").is_none(), "alone");
            for id in [
                SERVERS_TOOLBAR_ADD_ID,
                "servers-toolbar-import",
                "servers-toolbar-export",
                "servers-toolbar-sort",
            ] {
                assert!(window.try_find(id).is_some(), "{id}");
            }
        })
        .expect("the window is open");

        let card_menu = |id: &'static str| {
            move |window: &mut Window, cx: &mut App| window.click(format!("servers-card-more-{id}"), cx)
        };
        assert_eq!(
            menu_items(cx, handle, &sent, card_menu("pagetest-a")),
            [
                "Clone(\"pagetest-a\")",
                "Export(\"pagetest-a\")",
                "Delete(\"pagetest-a\")"
            ]
        );
        let sorts: Vec<String> = ServerSort::ALL
            .iter()
            .map(|sort| format!("SetSort({:?})", sort.as_str()))
            .collect();
        assert_eq!(
            menu_items(cx, handle, &sent, |window, cx| window.click("servers-toolbar-sort", cx)),
            sorts
        );

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let edit = window.find("servers-card-edit-pagetest-c").bounds();
            let card = point(edit.left() - px(150.), edit.center().y);
            window.pointer_down(card, MouseButton::Left, cx);
            window.pointer_up(card, MouseButton::Left, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| cx.global::<ZedisGlobalStore>().read(cx).selected_server().cloned()),
            Some(("pagetest-c".to_string(), 0))
        );

        pretend_account_read_only(true);
        page.update(cx, |_, cx| cx.notify());
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("servers-card-edit-pagetest-a").is_none());
            assert!(window.try_find("servers-card-action-up-pagetest-b").is_none());
            assert!(window.try_find(SERVERS_TOOLBAR_ADD_ID).is_none());
            assert!(window.try_find("servers-toolbar-import").is_none());
            assert!(window.try_find("servers-toolbar-export").is_some());
        })
        .expect("the window is open");
        assert_eq!(
            menu_items(cx, handle, &sent, card_menu("pagetest-a")),
            ["Export(\"pagetest-a\")"]
        );
        pretend_account_read_only(false);
    }

    #[gpui::test]
    fn single_ungrouped_section_hides_header_and_shows_sort_prefix(cx: &mut TestAppContext) {
        init_ui(cx);
        let _list = hold_the_server_list();
        let before = get_servers().unwrap_or_default();
        let _restore = Restore(before);
        let solo = RedisServer {
            id: "pagetest-solo".into(),
            name: "pagetest-solo".into(),
            host: "127.0.0.1".into(),
            port: 6379,
            group: None,
            sort_order: Some(0),
            ..Default::default()
        };
        set_servers_cache(vec![solo]);
        // Even if "__none__" was persisted collapsed, a lone ungrouped section
        // stays visible because its toggle header is hidden.
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>().clone().update(cx, |state, _| {
                if !state.is_server_group_collapsed("__none__") {
                    state.toggle_server_group_collapsed("__none__");
                }
            });
        });

        let (handle, _page, _sent) = open_page(cx);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("group-header-__none__").is_none());
            assert!(window.try_find("servers-card-edit-pagetest-solo").is_some());
            assert_eq!(window.find("servers-toolbar-sort").label(), Some("Sort: Manual"));
        })
        .expect("the window is open");

        // Restore group collapse state so other tests start clean.
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>().clone().update(cx, |state, _| {
                if state.is_server_group_collapsed("__none__") {
                    state.toggle_server_group_collapsed("__none__");
                }
            });
        });

        // With named + ungrouped groups present, both headers are shown.
        set_servers_cache(own_servers());
        _page.update(cx, |_, cx| cx.notify());
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("group-header-pagetest-group").is_some());
            assert!(window.try_find("group-header-__none__").is_some());
        })
        .expect("the window is open");
    }

    #[gpui::test]
    fn home_server_card_secondary_click_and_context_menu_parity(cx: &mut TestAppContext) {
        use gpui::Modifiers;

        init_ui(cx);
        let _list = hold_the_server_list();
        let before = get_servers().unwrap_or_default();
        let _restore = Restore(before.clone());
        set_servers_cache(before.into_iter().chain(own_servers()).collect());
        let (handle, page, sent) = open_page(cx);

        let opened: Rc<RefCell<Vec<(String, bool)>>> = Rc::default();
        cx.update(|cx| {
            let global = cx.global::<ZedisGlobalStore>().state();
            let opened = opened.clone();
            cx.subscribe(&global, move |_, event, _| {
                if let GlobalEvent::ServerOpenInNewTab(id, _, duplicate) = event {
                    opened.borrow_mut().push((id.to_string(), *duplicate));
                }
            })
            .detach();
        });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let secondary = Modifiers::secondary_key(cx);
            let shift_secondary = Modifiers {
                shift: true,
                ..secondary
            };
            window.click_with_modifiers("servers-card-pagetest-a", secondary, cx);
            window.click_with_modifiers("servers-card-pagetest-a", shift_secondary, cx);
        })
        .expect("secondary-click card");
        cx.run_until_parked();
        assert_eq!(
            *opened.borrow(),
            vec![("pagetest-a".to_string(), false), ("pagetest-a".to_string(), true)]
        );

        let right_click_card = |window: &mut Window, cx: &mut App| window.right_click("servers-card-pagetest-a", cx);
        assert_eq!(
            menu_items(cx, handle, &sent, right_click_card),
            [
                "Open(\"pagetest-a\")",
                "OpenInNewTab(\"pagetest-a\")",
                "-",
                "Edit(\"pagetest-a\")",
                "Clone(\"pagetest-a\")",
                "Diagnose(\"pagetest-a\")",
                "Export(\"pagetest-a\")",
                "-",
                "-",
                "Delete(\"pagetest-a\")",
            ]
        );

        pretend_account_read_only(true);
        page.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(
            menu_items(cx, handle, &sent, right_click_card),
            [
                "Open(\"pagetest-a\")",
                "OpenInNewTab(\"pagetest-a\")",
                "-",
                "Diagnose(\"pagetest-a\")",
                "Export(\"pagetest-a\")",
            ]
        );
        pretend_account_read_only(false);
    }
}

#[cfg(test)]
mod clone_tests {
    use super::{RedisServer, clone_of};

    /// A copy is a new entry — no id, no place, no edit time — with
    /// everything else the original had, under a name that says it is a
    /// copy: the card's Clone and the sidebar's both build it here.
    #[test]
    fn a_clone_is_a_new_entry_with_the_same_settings() {
        let original = RedisServer {
            id: "orig".to_string(),
            name: "cache".to_string(),
            host: "10.0.0.5".to_string(),
            port: 6380,
            group: Some("prod".to_string()),
            sort_order: Some(2),
            ..Default::default()
        };
        let copy = clone_of(&original, "en");
        assert!(copy.id.is_empty() && copy.sort_order.is_none() && copy.updated_at.is_none());
        assert_ne!(copy.name, original.name);
        assert!(copy.name.contains("cache"), "{}", copy.name);
        assert_eq!(
            (copy.host.as_str(), copy.port, copy.group.as_deref()),
            ("10.0.0.5", 6380, Some("prod"))
        );
    }
}

#[cfg(test)]
mod server_sort_tests {
    use super::{RedisServer, ServerSort};
    use std::collections::HashMap;

    fn servers(names: &[&str]) -> Vec<RedisServer> {
        names
            .iter()
            .map(|name| RedisServer {
                id: name.to_string(),
                name: name.to_string(),
                ..Default::default()
            })
            .collect()
    }

    fn ids(servers: &[RedisServer]) -> Vec<&str> {
        servers.iter().map(|s| s.id.as_str()).collect()
    }

    #[test]
    fn from_name_falls_back_to_manual() {
        assert_eq!(ServerSort::from_name("name"), ServerSort::Name);
        assert_eq!(ServerSort::from_name("last_used"), ServerSort::LastUsed);
        // An unknown / stale wire id must not silently re-arrange the list.
        assert_eq!(ServerSort::from_name("whatever"), ServerSort::Manual);
        assert_eq!(ServerSort::from_name(""), ServerSort::Manual);
    }

    #[test]
    fn manual_keeps_the_incoming_order() {
        let mut list = servers(&["c", "a", "b"]);
        ServerSort::Manual.apply(&mut list, &HashMap::new());
        assert_eq!(ids(&list), vec!["c", "a", "b"]);
    }

    #[test]
    fn name_order_ignores_case() {
        let mut list = servers(&["beta", "Alpha", "gamma"]);
        ServerSort::Name.apply(&mut list, &HashMap::new());
        assert_eq!(ids(&list), vec!["Alpha", "beta", "gamma"]);
    }

    #[test]
    fn last_used_puts_the_newest_first_and_never_connected_last() {
        let mut list = servers(&["never", "old", "fresh", "also_never"]);
        let last_used = HashMap::from([("old".to_string(), 100_i64), ("fresh".to_string(), 200)]);
        ServerSort::LastUsed.apply(&mut list, &last_used);
        // Connected ones by recency, then the never-connected pair in the
        // manual order they arrived in (a stable sort over the same key).
        assert_eq!(ids(&list), vec!["fresh", "old", "never", "also_never"]);
    }

    #[test]
    fn matches_query_covers_host_port_group_tag_and_description() {
        let server = RedisServer {
            name: "primary-cache".to_string(),
            host: "10.0.1.15".to_string(),
            port: 6380,
            group: Some("payments".to_string()),
            tag: Some("prod".to_string()),
            description: Some("Session store".to_string()),
            ..Default::default()
        };
        assert!(super::matches_query(&server, ""));
        assert!(super::matches_query(&server, "primary"));
        assert!(super::matches_query(&server, "10.0.1.15"));
        assert!(super::matches_query(&server, "6380"));
        assert!(super::matches_query(&server, "10.0.1.15:6380"));
        assert!(super::matches_query(&server, "payments"));
        assert!(super::matches_query(&server, "prod"));
        assert!(super::matches_query(&server, "session"));
        assert!(!super::matches_query(&server, "staging"));
    }
}
