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

//! The workspace tab strip: one tab per connection, opened, activated,
//! moved, closed and remembered for the next launch, and the strip that draws
//! them as pills.

use super::Zedis;
use crate::connection::{get_server, get_servers};
use crate::constants::editor_key_bar_height;
use crate::helpers::{
    get_mono_font_family, humanize_keystroke, is_quiet_tag, resolve_tag_color, with_hot_key,
    workspace_tab_bar_background,
};
use crate::states::{
    GlobalEvent, MAX_WORKSPACE_TABS, ReadySessionRestore, ServerEvent, ServerView, ZedisGlobalStore,
    get_active_alerts_snapshot, get_metrics_cache, i18n_common, i18n_editor, i18n_sidebar,
    update_session_and_save_quiet,
};
use crate::views::{ContentEvent, ZedisContent, confirm_discard_unsaved_edits};
use gpui::{
    Action, App, Context, Entity, EntityId, KeyDownEvent, MouseButton, Pixels, Role, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, InteractiveElementExt, Sizable, StyledExt, ThemeStyled, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    label::Label,
    menu::ContextMenuExt,
    notification::Notification,
    scroll::ScrollableMask,
    tooltip::Tooltip,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Upper bound on workspace tabs — each tab holds its own `ZedisServerState`
/// (heartbeat, pooled connections, loaded keys), so the cap keeps a runaway
/// tab strip from piling up background Redis traffic.
pub(crate) const MAX_TABS: usize = MAX_WORKSPACE_TABS;

/// Element ID for the pinned trailing "+ New tab" button on the workspace strip.
pub(crate) const WORKSPACE_NEW_TAB_ID: &str = "workspace-tab-new";

/// Audited px cap so a single verbose server name truncates cleanly with an
/// ellipsis instead of pushing sibling tabs off the strip.
const TAB_TITLE_MAX_WIDTH: Pixels = px(160.0);

/// Audited px diameter for the UAT/Prod risk dot on workspace tab pills,
/// matching the sidebar environment marker scale.
const TAB_ENV_DOT_SIZE: Pixels = px(6.0);

/// Audited px thickness for the active tab's top brand-accent indicator bar.
const TAB_ACTIVE_ACCENT_HEIGHT: Pixels = px(2.0);

/// One workspace tab: a content column bound to a connection. `server_id`
/// stays empty until a server is selected in this tab.
pub(crate) struct ContentTab {
    pub(super) server_id: String,
    pub(super) db: usize,
    pub(super) content: Entity<ZedisContent>,
    /// The tab's server state, watched for its link health: the sidebar's
    /// dots follow every tab's heartbeat, not only the active one's.
    _health: Subscription,
    _dirty: Subscription,
}

/// Queued tab creation request resolved during `Zedis::prepare_frame` once a
/// `Window` is available to construct [`ZedisContent`].
pub(super) struct PendingNewTab {
    pub(super) server_id: String,
    pub(super) db: usize,
    pub(super) force: bool,
    pub(super) view: ServerView,
}

impl ContentTab {
    pub(super) fn new(server_id: String, db: usize, content: Entity<ZedisContent>, cx: &mut Context<Zedis>) -> Self {
        let server_state = content.read(cx).server_state();
        let _health = cx.subscribe(&server_state, |this, _server_state, event, cx| {
            if matches!(event, ServerEvent::ConnectionHealthChanged) {
                this.sync_sidebar_health(cx);
            }
            if matches!(
                event,
                ServerEvent::ServerRedisInfoUpdated | ServerEvent::ConnectionHealthChanged
            ) {
                this.sync_active_alerts(cx);
            }
        });
        let _dirty = cx.subscribe(&content, |_, _, event: &ContentEvent, cx| {
            if matches!(event, ContentEvent::DirtyChanged) {
                cx.notify();
            }
        });
        Self {
            server_id,
            db,
            content,
            _health,
            _dirty,
        }
    }
}

/// Context-menu actions on a workspace tab (dispatched by the tab strip's
/// right-click menu, handled on the `Zedis` root).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Action)]
pub(crate) enum TabAction {
    Close(usize),
    CloseOthers(usize),
    CloseRight(usize),
}

/// Drag payload for reordering workspace tabs.
pub(crate) struct DraggedTab {
    from: usize,
}

/// Floating preview shown while a tab is dragged.
pub(crate) struct TabDragPreview {
    title: SharedString,
}

impl Render for TabDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2p5()
            .py_1()
            .rounded(cx.theme().radius)
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .shadow_md()
            .child(
                Label::new(self.title.clone())
                    .text_xs()
                    .font_semibold()
                    .text_color(cx.theme().popover_foreground),
            )
    }
}

/// Where the active index lands after the tab at `from` is moved to `to`
/// (`Vec::remove` + `insert` semantics): the active tab follows itself, and a
/// tab crossing over it pushes the index one step the other way. Pure so the
/// arithmetic is unit-tested (see `tests` below).
pub(crate) fn moved_active_index(active: usize, from: usize, to: usize) -> usize {
    if active == from {
        to
    } else if from < active && to >= active {
        active - 1
    } else if from > active && to <= active {
        active + 1
    } else {
        active
    }
}

/// The strip once some of the connections its tabs were on are gone: the
/// tabs that stay (by index, in order) and which of them is active. A tab
/// on a connection that `exists` no more is dropped; a Home tab (no
/// connection) always stays. The active tab stays active if it stays, else
/// the nearest one left of it takes over, else the first. When none stays,
/// the active one is kept and `home` is set: the strip always has a tab, so
/// that one goes Home rather than going away.
struct SurvivingTabs {
    keep: Vec<usize>,
    active: usize,
    home: bool,
}

fn tabs_surviving_removal(ids: &[&str], active: usize, exists: impl Fn(&str) -> bool) -> SurvivingTabs {
    let keep: Vec<usize> = ids
        .iter()
        .enumerate()
        .filter(|(_, id)| id.is_empty() || exists(id))
        .map(|(ix, _)| ix)
        .collect();
    if keep.is_empty() {
        return SurvivingTabs {
            keep: vec![active],
            active: 0,
            home: true,
        };
    }
    let active = keep
        .iter()
        .position(|&ix| ix == active)
        .or_else(|| keep.iter().rposition(|&ix| ix < active))
        .unwrap_or(0);
    SurvivingTabs {
        keep,
        active,
        home: false,
    }
}

impl Zedis {
    /// Point the ⌘K / ⌘P palettes at the active tab — its server state, so
    /// they search the right connection's keys after a tab switch, and its
    /// page, which is where they and the other overlays (⌘/, ⌘⇧F) leave
    /// the focus.
    pub(super) fn rebind_palettes(&mut self, cx: &mut Context<Self>) {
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
    pub(super) fn project_active_tab(&mut self, cx: &mut Context<Self>) {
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

    /// Switch the active tab: the outgoing tab stops reacting to global
    /// route/server broadcasts, the incoming one resumes, and the palettes
    /// are rebound to the incoming tab's server state. No-op when `ix` is
    /// already active (or out of range).
    ///
    /// When `window` is provided, defers a focus reclaim onto the incoming
    /// content: a mouse click on the tab pill leaves focus on the strip (a
    /// sibling of the page), so content-local keybinding handlers never see
    /// actions until the user clicks the page. ⌘F is also handled at the
    /// window root as a second line of defense.
    pub(super) fn activate_tab(&mut self, ix: usize, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if ix == self.active_tab || ix >= self.tabs.len() {
            return;
        }
        self.tabs[self.active_tab]
            .content
            .update(cx, |content, cx| content.set_active(false, cx));
        self.active_tab = ix;
        self.tabs[ix]
            .content
            .update(cx, |content, cx| content.set_active(true, cx));
        // ⌘1–8 can pick a pill scrolled out of the strip.
        self.tab_scroll.scroll_to_item(ix);
        self.rebind_palettes(cx);
        if let Some(window) = window {
            // After the click/key event settles (focus may still be on the
            // tab pill), move it onto the page root so Esc/⌘F have a path.
            cx.defer_in(window, |this, window, cx| {
                this.active_content().update(cx, |content, cx| {
                    content.reclaim_focus(window, cx);
                });
            });
        }
        cx.notify();
    }

    pub(super) fn request_close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() <= 1 || ix >= self.tabs.len() {
            return;
        }
        if self.tabs[ix].content.read(cx).has_unsaved_edits(cx) {
            let target_id = self.tabs[ix].content.entity_id();
            let root = cx.entity().downgrade();
            confirm_discard_unsaved_edits(window, cx, move |_, cx| {
                let Some(root) = root.upgrade() else {
                    return;
                };
                root.update(cx, |this, cx| {
                    this.close_tab_by_id(target_id, cx);
                });
            });
        } else {
            self.close_tab(ix, cx);
        }
    }

    fn close_tab_by_id(&mut self, target_id: EntityId, cx: &mut Context<Self>) {
        if let Some(ix) = self.tabs.iter().position(|tab| tab.content.entity_id() == target_id) {
            self.close_tab(ix, cx);
        }
    }

    /// Close a tab, dropping its content entity (which tears down the tab's
    /// subscriptions, server state and connections). The last tab can't be
    /// closed; closing the active tab activates its left neighbor (or the
    /// new last tab) and projects that tab's connection.
    pub(super) fn close_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.tabs.len() <= 1 || ix >= self.tabs.len() {
            return;
        }
        let was_active = ix == self.active_tab;
        let removed = self.tabs.remove(ix);
        shutdown_removed_tabs(std::iter::once(removed), cx);
        if self.active_tab > ix {
            self.active_tab -= 1;
        } else if was_active {
            self.active_tab = ix.min(self.tabs.len() - 1);
            self.tabs[self.active_tab]
                .content
                .update(cx, |content, cx| content.set_active(true, cx));
            self.rebind_palettes(cx);
            self.project_active_tab(cx);
        }
        self.persist_tabs(cx);
        cx.notify();
    }

    /// Close the tabs of connections that are no longer in the list (#209).
    /// A deleted entry's tab used to stay, titled with its raw id over an
    /// empty tree with the status bar still saying "Connected". The strip is
    /// rebuilt in one step rather than tab by tab: closing them one at a time
    /// made a removed tab the active one, and connected to it, on the way.
    pub(super) fn close_tabs_of_removed_servers(&mut self, cx: &mut Context<Self>) {
        let Ok(servers) = get_servers() else {
            return;
        };
        let surviving = {
            let ids: Vec<&str> = self.tabs.iter().map(|tab| tab.server_id.as_str()).collect();
            tabs_surviving_removal(&ids, self.active_tab, |id| servers.iter().any(|server| server.id == id))
        };
        if surviving.keep.len() == self.tabs.len() && !surviving.home {
            return;
        }
        let active_id = self.tabs[self.active_tab].content.entity_id();
        let mut tabs: Vec<Option<ContentTab>> = std::mem::take(&mut self.tabs).into_iter().map(Some).collect();
        // Dropping a tab's content tears down its subscriptions, server
        // state and connections.
        self.tabs = surviving.keep.iter().filter_map(|&ix| tabs[ix].take()).collect();
        shutdown_removed_tabs(tabs.into_iter().flatten(), cx);
        self.active_tab = surviving.active;
        if surviving.home {
            let tab = &mut self.tabs[self.active_tab];
            tab.server_id.clear();
            tab.db = 0;
        }
        let active_changed = self.tabs[self.active_tab].content.entity_id() != active_id;
        if active_changed {
            self.tabs[self.active_tab]
                .content
                .update(cx, |content, cx| content.set_active(true, cx));
            self.rebind_palettes(cx);
        }
        if active_changed || surviving.home {
            self.project_active_tab(cx);
        }
        self.persist_tabs(cx);
        cx.notify();
    }

    pub(super) fn request_close_others(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() || self.tabs.len() <= 1 {
            return;
        }
        let dirty = self
            .tabs
            .iter()
            .enumerate()
            .any(|(i, tab)| i != ix && tab.content.read(cx).has_unsaved_edits(cx));
        if dirty {
            let keep_id = self.tabs[ix].content.entity_id();
            let root = cx.entity().downgrade();
            confirm_discard_unsaved_edits(window, cx, move |_, cx| {
                let Some(root) = root.upgrade() else {
                    return;
                };
                root.update(cx, |this, cx| {
                    if let Some(keep_ix) = this.tabs.iter().position(|tab| tab.content.entity_id() == keep_id) {
                        this.close_others(keep_ix, cx);
                    }
                });
            });
        } else {
            self.close_others(ix, cx);
        }
    }

    /// Close every tab except `ix` (context menu "close others").
    pub(super) fn close_others(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() || self.tabs.len() <= 1 {
            return;
        }
        let was_active = self.active_tab == ix;
        let keep = self.tabs.remove(ix);
        let removed = std::mem::replace(&mut self.tabs, vec![keep]);
        shutdown_removed_tabs(removed, cx);
        self.active_tab = 0;
        if !was_active {
            self.tabs[0]
                .content
                .update(cx, |content, cx| content.set_active(true, cx));
            self.rebind_palettes(cx);
            self.project_active_tab(cx);
        }
        self.persist_tabs(cx);
        cx.notify();
    }

    pub(super) fn request_close_right(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix + 1 >= self.tabs.len() {
            return;
        }
        let dirty = self
            .tabs
            .iter()
            .skip(ix + 1)
            .any(|tab| tab.content.read(cx).has_unsaved_edits(cx));
        if dirty {
            let anchor_id = self.tabs[ix].content.entity_id();
            let root = cx.entity().downgrade();
            confirm_discard_unsaved_edits(window, cx, move |_, cx| {
                let Some(root) = root.upgrade() else {
                    return;
                };
                root.update(cx, |this, cx| {
                    if let Some(anchor_ix) = this.tabs.iter().position(|tab| tab.content.entity_id() == anchor_id) {
                        this.close_right(anchor_ix, cx);
                    }
                });
            });
        } else {
            self.close_right(ix, cx);
        }
    }

    /// Close every tab to the right of `ix` (context menu "close right").
    pub(super) fn close_right(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix + 1 >= self.tabs.len() {
            return;
        }
        let active_closed = self.active_tab > ix;
        let removed = self.tabs.split_off(ix + 1);
        shutdown_removed_tabs(removed, cx);
        if active_closed {
            self.active_tab = ix;
            self.tabs[ix]
                .content
                .update(cx, |content, cx| content.set_active(true, cx));
            self.rebind_palettes(cx);
            self.project_active_tab(cx);
        }
        self.persist_tabs(cx);
        cx.notify();
    }

    /// Reorder: move the tab at `from` so it sits at `to` (drag & drop on the
    /// strip). The active index follows its tab.
    pub(super) fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active_tab = moved_active_index(self.active_tab, from, to);
        self.persist_tabs(cx);
        cx.notify();
    }

    /// Locate an open tab tracking `server_id`, preferring one holding active
    /// alerts, and report `(tab_index, live_db, already_loaded)`.
    fn find_server_tab_for_metrics(&self, server_id: &str, cx: &App) -> Option<(usize, usize, bool)> {
        let mut fallback: Option<(usize, usize, bool)> = None;
        for (ix, tab) in self.tabs.iter().enumerate() {
            let state = tab.content.read(cx).server_state().read(cx);
            let live_id = state.server_id();
            if live_id == server_id {
                let live_db = state.db();
                if !state.active_alerts().is_empty() {
                    return Some((ix, live_db, true));
                }
                if fallback.is_none() {
                    fallback = Some((ix, live_db, true));
                }
            } else if live_id.is_empty() && tab.server_id.as_str() == server_id && fallback.is_none() {
                fallback = Some((ix, tab.db, false));
            }
        }
        fallback
    }

    /// Activate an already-loaded tab and focus `ServerView::Metrics` without
    /// triggering a destructive `ZedisServerState::select` reset.
    pub(super) fn focus_open_server_metrics_on_tab(
        &mut self,
        ix: usize,
        server_id: SharedString,
        cx: &mut Context<Self>,
    ) {
        let live_db = self.tabs[ix].content.read(cx).server_state().read(cx).db();
        self.activate_tab(ix, None, cx);
        let tab = &mut self.tabs[ix];
        if tab.server_id != server_id.as_ref() || tab.db != live_db {
            tab.server_id = server_id.to_string();
            tab.db = live_db;
            self.persist_tabs(cx);
        }
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.focus_open_server_metrics(server_id, live_db, cx));
    }

    /// Focus an alerting server's Metrics Overview panel, preserving any open
    /// tab, its live database, and its active alerts.
    pub(super) fn open_server_metrics(&mut self, server_id: &SharedString, cx: &mut Context<Self>) {
        if let Some((ix, db, already_loaded)) = self.find_server_tab_for_metrics(server_id.as_ref(), cx) {
            if already_loaded {
                self.focus_open_server_metrics_on_tab(ix, server_id.clone(), cx);
            } else {
                self.activate_tab(ix, None, cx);
                let id = server_id.to_string();
                cx.global::<ZedisGlobalStore>()
                    .clone()
                    .update(cx, |state, cx| state.open_server_metrics_at(id, db, cx));
            }
            return;
        }

        let db = cx.global::<ZedisGlobalStore>().read(cx).open_db_for(server_id.as_ref());
        let active_tab_has_server = {
            let tab = &self.tabs[self.active_tab];
            !tab.server_id.is_empty() || !tab.content.read(cx).server_state().read(cx).server_id().is_empty()
        };
        if active_tab_has_server && self.tabs.len() < MAX_TABS {
            self.pending_new_tab = Some(PendingNewTab {
                server_id: server_id.to_string(),
                db,
                force: false,
                view: ServerView::Metrics,
            });
        } else {
            let id = server_id.to_string();
            cx.global::<ZedisGlobalStore>()
                .clone()
                .update(cx, |state, cx| state.open_server_metrics_at(id, db, cx));
        }
    }

    /// Evict cached metrics for servers no longer open in any workspace tab.
    pub(super) fn prune_closed_tab_metrics(&self, cx: &App) {
        let mut active = HashSet::with_capacity(self.tabs.len());
        for tab in &self.tabs {
            if !tab.server_id.is_empty() {
                active.insert(tab.server_id.clone());
            }
            let live_id = tab.content.read(cx).server_state().read(cx).server_id();
            if !live_id.is_empty() {
                active.insert(live_id.to_string());
            }
        }
        get_metrics_cache().retain_servers(&active);
    }

    /// Synchronize the shared per-server active alert counts across all open
    /// tabs so closing one tab on a server drops its alerts unless another tab
    /// still tracks the same server. Only reconciles servers tracked by this
    /// root instance so parallel test windows do not overwrite each other's
    /// entries in the process-wide snapshot.
    pub(super) fn sync_active_alerts(&mut self, cx: &mut Context<Self>) {
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut open_servers: HashSet<String> = HashSet::new();
        for tab in &self.tabs {
            if !tab.server_id.is_empty() {
                open_servers.insert(tab.server_id.clone());
            }
            let state = tab.content.read(cx).server_state().read(cx);
            let server_id = state.server_id();
            if server_id.is_empty() {
                continue;
            }
            open_servers.insert(server_id.to_string());
            let count = state.active_alerts().len();
            if count > 0 {
                counts
                    .entry(server_id.to_string())
                    .and_modify(|current| *current = (*current).max(count))
                    .or_insert(count);
            }
        }
        let snapshot = get_active_alerts_snapshot();
        let mut changed = false;
        for id in &self.synced_alert_servers {
            if !counts.contains_key(id) && snapshot.remove_server(id) {
                changed = true;
            }
        }
        for (id, count) in &counts {
            if snapshot.set_server_alerts(id, *count) {
                changed = true;
            }
        }
        self.synced_alert_servers = open_servers;
        if changed {
            cx.defer(|cx| {
                if let Some(store) = cx.try_global::<ZedisGlobalStore>().cloned() {
                    store.update(cx, |_, cx| cx.emit(GlobalEvent::AlertsUpdated));
                }
            });
        }
    }

    /// Persist the strip's `(server_id, db)` list so the next launch restores
    /// the same workspace tabs. Home tabs persist as an empty id — dropping
    /// them here made every Home tab vanish on restart.
    pub(super) fn persist_tabs(&mut self, cx: &mut Context<Self>) {
        if self.pending_session_restore.is_some()
            || cx.global::<ZedisGlobalStore>().read(cx).has_pending_server_restore()
        {
            return;
        }
        let tabs: Vec<(String, usize)> = self.tabs.iter().map(|tab| (tab.server_id.clone(), tab.db)).collect();
        update_session_and_save_quiet(cx, "save_open_tabs", move |state, _| state.set_open_tabs(tabs.clone()));
        // Every change to the set of tabs comes through here, and the
        // sidebar's dots are a view of that same set.
        self.sync_sidebar_health(cx);
        self.prune_closed_tab_metrics(cx);
        self.sync_active_alerts(cx);
    }

    /// The workspace tab strip — full-height connected IDE tabs instead of
    /// gpui-component's `TabBar`, whose `child(impl Into<Tab>)` API can't
    /// carry a context menu / drag-drop / middle-click. Hidden with a single
    /// tab; with more: click activates, × or middle-click closes, drag
    /// reorders, right-click offers close / close-others / close-right, and a
    /// pinned trailing `+` opens a fresh Home tab.
    /// Wider than the window, it scrolls sideways — a trackpad as it would,
    /// a plain mouse wheel through `ScrollableMask::vertical_wheel`, which a
    /// wheel with only a vertical axis needs to move a horizontal strip.
    pub(super) fn render_tab_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if self.tabs.len() <= 1 {
            return None;
        }
        let home_label = i18n_sidebar(cx, "home");
        let tab_bar_bg = workspace_tab_bar_background(cx);
        let theme = cx.theme();
        let border = theme.border;
        let active_bg = theme.background;
        let foreground = theme.foreground;
        let primary = theme.primary;
        let warning = theme.warning;
        let hover_bg = theme.list_hover;
        let drag_border = theme.drag_border;
        let muted = theme.muted_foreground;
        let mono: SharedString = get_mono_font_family().into();
        let at_limit = self.tabs.len() >= MAX_TABS;
        let new_tab_tooltip: SharedString = if at_limit {
            i18n_common(cx, "tab_limit_title")
        } else {
            with_hot_key("new_tab", &i18n_common(cx, "tab_new")).into()
        };

        let pills = h_flex()
            .id("workspace-tabs")
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .overflow_x_scroll()
            .lock_scroll_axis()
            .track_scroll(&self.tab_scroll)
            .children(self.tabs.iter().enumerate().map(|(ix, tab)| {
                let server = (!tab.server_id.is_empty())
                    .then(|| get_server(&tab.server_id).ok())
                    .flatten();
                let is_home = tab.server_id.is_empty();
                let title: SharedString = if is_home {
                    home_label.clone()
                } else {
                    server
                        .as_ref()
                        .map(|s| s.name.clone().into())
                        .unwrap_or_else(|| tab.server_id.clone().into())
                };
                let db_badge: Option<SharedString> = (tab.db > 0).then(|| format!("db {}", tab.db).into());
                let env_dot = server
                    .as_ref()
                    .and_then(|s| (!is_quiet_tag(s.tag_color.as_deref())).then_some(s.tag_color.as_deref()))
                    .flatten()
                    .and_then(|color| resolve_tag_color(Some(color)));
                let env_label: Option<SharedString> = server
                    .as_ref()
                    .and_then(|s| s.tag_label())
                    .filter(|t| !t.is_empty())
                    .map(|t| SharedString::from(t.to_string()));

                let is_active = ix == self.active_tab;
                // Per-tab jump shortcut (⌘1–8 / Ctrl+1–8): tabs are capped at
                // 8, so every pill gets a hint. Rendered per-platform via
                // `humanize_keystroke`, matching the ⌘/ overlay's symbols.
                let shortcut: SharedString = humanize_keystroke(&format!("secondary-{}", ix + 1)).into();
                let icon_color = if is_active { primary } else { muted.alpha(0.7) };
                let title_color = if is_active { foreground } else { muted.alpha(0.85) };
                let db_color = if is_active { muted } else { muted.alpha(0.65) };
                let tab_dirty = tab.content.read(cx).has_unsaved_edits(cx);
                let mut tip_parts = vec![title.to_string()];
                if let Some(db) = &db_badge {
                    tip_parts.push(db.to_string());
                }
                if let Some(env) = &env_label {
                    tip_parts.push(env.to_string());
                }
                if tab_dirty {
                    tip_parts.push(i18n_editor(cx, "unsaved_badge").to_string());
                }
                let tooltip_text: SharedString = format!("{} ({shortcut})", tip_parts.join(" · ")).into();
                let preview_title = title.clone();
                let tab_icon = if is_home {
                    Icon::new(IconName::LayoutDashboard).xsmall().text_color(icon_color)
                } else {
                    Icon::new(IconName::Database).xsmall().text_color(icon_color)
                };

                let tab_id = tab.content.entity_id().as_u64() as usize;
                let tab_focus_key: SharedString = format!("content-tab-{tab_id}-focus").into();
                let tab_focus = window
                    .use_keyed_state(tab_focus_key, cx, |_, cx| cx.focus_handle())
                    .read(cx)
                    .clone();
                let tab_focused = tab_focus.is_focused(window);

                div()
                    .id(("content-tab", tab_id))
                    .role(Role::Button)
                    .aria_label(title.clone())
                    .track_focus(&tab_focus.tab_index(0).tab_stop(true))
                    .when(tab_focused, |this| this.focus_ring_style(window, cx))
                    .flex_none()
                    .h_full()
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            this.activate_tab(ix, Some(window), cx);
                            this.project_active_tab(cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_drag(DraggedTab { from: ix }, move |_, _, _, cx| {
                        let title = preview_title.clone();
                        cx.new(|_| TabDragPreview { title })
                    })
                    .drag_over::<DraggedTab>(move |this, _, _, _| this.border_l_2().border_color(drag_border))
                    .on_drop(cx.listener(move |this, dragged: &DraggedTab, _window, cx| {
                        this.move_tab(dragged.from, ix, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            this.request_close_tab(ix, window, cx);
                        }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate_tab(ix, Some(window), cx);
                        this.project_active_tab(cx);
                    }))
                    .tooltip(move |window, cx| Tooltip::new(tooltip_text.clone()).build(window, cx))
                    .child(
                        h_flex()
                            .relative()
                            .h_full()
                            .items_center()
                            .gap_1p5()
                            .pl_3()
                            .pr_1p5()
                            .border_r_1()
                            .border_color(border)
                            // Active tab fills with workspace `background` and drops its
                            // bottom hairline so it flows seamlessly into the pane below;
                            // inactive tabs keep the 1px bottom boundary on the trough.
                            .when(is_active, |this| {
                                this.bg(active_bg).child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .right_0()
                                        .h(TAB_ACTIVE_ACCENT_HEIGHT)
                                        .bg(primary),
                                )
                            })
                            .when(!is_active, |this| {
                                this.border_b_1().border_color(border).hover(move |s| s.bg(hover_bg))
                            })
                            .child(tab_icon)
                            .when_some(env_dot, |this, dot_color| {
                                this.child(div().flex_none().size(TAB_ENV_DOT_SIZE).rounded_full().bg(dot_color))
                            })
                            .child(
                                Label::new(title)
                                    .max_w(TAB_TITLE_MAX_WIDTH)
                                    .text_sm()
                                    .when(is_active, |this| this.font_semibold())
                                    .text_color(title_color)
                                    .whitespace_nowrap()
                                    .text_ellipsis(),
                            )
                            .when_some(db_badge, |this, db| {
                                this.child(
                                    Label::new(db)
                                        .text_xs()
                                        .font_family(mono.clone())
                                        .text_color(db_color)
                                        .whitespace_nowrap(),
                                )
                            })
                            .when(tab_dirty, |this| {
                                this.child(
                                    div()
                                        .id(("content-tab-dirty", tab_id))
                                        .test_support()
                                        .flex_none()
                                        .size(TAB_ENV_DOT_SIZE)
                                        .rounded_full()
                                        .bg(warning),
                                )
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .when(!is_active, |this| this.opacity(0.45).hover(|s| s.opacity(1.0)))
                                    .child(
                                        Button::new(("content-tab-close", tab_id))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Close)
                                            .tooltip(i18n_common(cx, "tab_close"))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                // Closing is not activating — keep the
                                                // click off the pill underneath.
                                                cx.stop_propagation();
                                                this.request_close_tab(ix, window, cx);
                                            })),
                                    ),
                            ),
                    )
                    .context_menu(move |menu, _window, cx| {
                        menu.menu(i18n_common(cx, "tab_close"), Box::new(TabAction::Close(ix)))
                            .menu(
                                i18n_common(cx, "tab_close_others"),
                                Box::new(TabAction::CloseOthers(ix)),
                            )
                            .menu(i18n_common(cx, "tab_close_right"), Box::new(TabAction::CloseRight(ix)))
                    })
            }))
            // Continues the bottom 1px boundary across unused trough width.
            .child(div().flex_1().h_full().border_b_1().border_color(border));

        let strip = h_flex()
            .w_full()
            .flex_none()
            .h(editor_key_bar_height(window.rem_size()))
            .items_center()
            .bg(tab_bar_bg)
            .child(
                h_flex()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .child(pills)
                    // Outside the pills, so their indices are the tabs' own, and
                    // scoped inside the scrollable track so the pinned `+` button
                    // stays unmasked.
                    .child(ScrollableMask::vertical_wheel(&self.tab_scroll)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .h_full()
                    .items_center()
                    .px_1p5()
                    .border_l_1()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Button::new(WORKSPACE_NEW_TAB_ID)
                            .ghost()
                            .small()
                            .icon(IconName::Plus)
                            .disabled(at_limit)
                            .tooltip(new_tab_tooltip)
                            .on_click(|_, _window, cx| {
                                cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                                    store.update(cx, |state, cx| state.open_server_in_new_tab(String::new(), 0, cx));
                                });
                            }),
                    ),
            );
        Some(strip)
    }
}

fn populate_tabs_from_saved(
    first_content: Option<Entity<ZedisContent>>,
    saved_tabs: &[(String, usize)],
    selected: Option<&(String, usize)>,
    window: &mut Window,
    cx: &mut Context<Zedis>,
) -> (Vec<ContentTab>, usize) {
    let mut first_content = first_content;
    if saved_tabs.is_empty() {
        let content = first_content
            .take()
            .unwrap_or_else(|| cx.new(|cx| ZedisContent::new(window, cx)));
        content.update(cx, |content, cx| content.set_active(true, cx));
        return (vec![ContentTab::new(String::new(), 0, content, cx)], 0);
    }
    let active_tab = match selected {
        Some((id, db)) => saved_tabs.iter().position(|(tid, tdb)| tid == id && *tdb == *db),
        None => saved_tabs.iter().position(|(tid, _)| tid.is_empty()),
    }
    .unwrap_or(0);
    let tabs = saved_tabs
        .iter()
        .enumerate()
        .map(|(ix, (id, db))| {
            let is_active = ix == active_tab;
            let content = if is_active {
                first_content
                    .take()
                    .unwrap_or_else(|| cx.new(|cx| ZedisContent::new(window, cx)))
            } else {
                cx.new(|cx| ZedisContent::new(window, cx))
            };
            content.update(cx, |content, cx| content.set_active(is_active, cx));
            ContentTab::new(id.clone(), *db, content, cx)
        })
        .collect();
    (tabs, active_tab)
}

impl Zedis {
    /// Shared warning notification when opening a tab at `MAX_TABS`.
    pub(super) fn tab_limit_notification(cx: &App) -> Notification {
        let body = i18n_common(cx, "tab_limit_body").replace("%{max}", &MAX_TABS.to_string());
        Notification::warning(body).title(i18n_common(cx, "tab_limit_title"))
    }

    /// Route the active tab to `(server_id, db, view)`, clearing selection
    /// when `server_id` is empty.
    pub(super) fn open_target_in_active_tab(&self, server_id: String, db: usize, view: ServerView, cx: &mut App) {
        cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
            if server_id.is_empty() {
                state.clear_selected_server(cx);
            } else if view == ServerView::Metrics {
                state.open_server_metrics_at(server_id, db, cx);
            } else {
                state.connect_server(server_id, db, cx);
            }
        });
    }

    /// Materialize a deferred session restore prepared after initial server list load.
    pub(super) fn apply_restored_session(
        &mut self,
        plan: ReadySessionRestore,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let route = cx.global::<ZedisGlobalStore>().read(cx).route();
        let active_selected = if self.pending_new_tab.is_none() {
            route
                .server()
                .map(|(id, db)| (id.to_string(), db))
                .filter(|target| plan.open_tabs.contains(target))
                .or(plan.active_tab)
        } else {
            plan.active_tab
        };
        let first_content = self.tabs.drain(..).next().map(|tab| tab.content);
        let (tabs, active_tab) =
            populate_tabs_from_saved(first_content, &plan.open_tabs, active_selected.as_ref(), window, cx);
        self.tabs = tabs;
        self.active_tab = active_tab;
        self.rebind_palettes(cx);
        self.sync_sidebar_health(cx);
        if self.pending_new_tab.is_none() {
            cx.global::<ZedisGlobalStore>()
                .clone()
                .update(cx, |state, cx| state.activate(route, cx));
        }
    }

    /// Materialize a queued new-tab request now that a [`Window`] is available
    /// to construct [`ZedisContent`].
    pub(super) fn open_pending_new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_new_tab.take() else {
            return;
        };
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

/// Tear down live stream panels and connections for tabs being closed so
/// background Redis subscriptions stop immediately rather than waiting for
/// the next GPUI frame drop.
fn shutdown_removed_tabs(tabs: impl IntoIterator<Item = ContentTab>, cx: &mut App) {
    for tab in tabs {
        tab.content.update(cx, |content, cx| content.prepare_close(cx));
    }
}

/// The strip a session ended with, and which of its tabs to activate.
pub(super) fn restore_tabs(window: &mut Window, cx: &mut Context<Zedis>) -> (Vec<ContentTab>, usize) {
    let (deferred, saved_tabs, selected) = {
        let store = cx.global::<ZedisGlobalStore>().read(cx);
        if store.has_pending_server_restore() {
            (true, Vec::new(), None)
        } else {
            // An empty id is a persisted Home tab; server tabs are dropped
            // only when their server no longer exists.
            let saved: Vec<(String, usize)> = store
                .open_tabs()
                .iter()
                .filter(|(id, _)| id.is_empty() || get_server(id).is_ok())
                // Re-resolve each tab's DB so a pinned server restores onto
                // its pin, matching the connection the composer below
                // activates — otherwise the strip and the active connection
                // would disagree about the same server.
                .map(|(id, db)| {
                    let db = if id.is_empty() {
                        *db
                    } else {
                        store.open_db_from(id, *db)
                    };
                    (id.clone(), db)
                })
                .collect();
            (false, saved, store.selected_server().cloned())
        }
    };
    if deferred {
        return populate_tabs_from_saved(None, &[], None, window, cx);
    }
    populate_tabs_from_saved(None, &saved_tabs, selected.as_ref(), window, cx)
}

#[cfg(test)]
mod tests {
    use super::{moved_active_index, tabs_surviving_removal};

    /// Deleting a connection takes its tabs with it (#209); the strip keeps
    /// its active tab where it can, and is never left without one.
    #[test]
    fn tabs_on_a_removed_connection_close_and_the_active_one_moves_left() {
        let exists = |id: &str| id != "b";
        // Tab 1 (the active one) was on "b": tab 0 takes over.
        let left = tabs_surviving_removal(&["a", "b", "c"], 1, exists);
        assert_eq!((left.keep, left.active, left.home), (vec![0, 2], 0, false));
        // Another tab was: the active one stays active at its new index.
        let kept = tabs_surviving_removal(&["a", "b", "c"], 2, exists);
        assert_eq!((kept.keep, kept.active, kept.home), (vec![0, 2], 1, false));
        // Nothing left of it: the first that stays.
        let first = tabs_surviving_removal(&["b", "", "c"], 0, exists);
        assert_eq!((first.keep, first.active, first.home), (vec![1, 2], 0, false));
        // Home tabs are on no connection and always stay.
        let home = tabs_surviving_removal(&["", "b"], 1, exists);
        assert_eq!((home.keep, home.active, home.home), (vec![0], 0, false));
        // Every tab was on it: the active one stays and goes Home.
        let last = tabs_surviving_removal(&["b", "b"], 1, exists);
        assert_eq!((last.keep, last.active, last.home), (vec![1], 0, true));
        // Nothing was removed: nothing changes.
        let none = tabs_surviving_removal(&["a", "c"], 1, |_| true);
        assert_eq!((none.keep, none.active, none.home), (vec![0, 1], 1, false));
    }

    /// Reference model: perform the actual remove+insert on tab ids and
    /// locate where the active id ended up.
    fn model(len: usize, active: usize, from: usize, to: usize) -> usize {
        let mut v: Vec<usize> = (0..len).collect();
        let moved = v.remove(from);
        v.insert(to, moved);
        v.iter().position(|&id| id == active).expect("active id present")
    }

    #[test]
    fn active_index_follows_tab_moves_exhaustively() {
        // Exhaustive over every (len ≤ 6, active, from, to) combination,
        // checked against the reference model — locks the drag-reorder
        // index arithmetic in `Zedis::move_tab`.
        for len in 1..=6usize {
            for active in 0..len {
                for from in 0..len {
                    for to in 0..len {
                        assert_eq!(
                            moved_active_index(active, from, to),
                            model(len, active, from, to),
                            "len={len} active={active} from={from} to={to}"
                        );
                    }
                }
            }
        }
    }
}
