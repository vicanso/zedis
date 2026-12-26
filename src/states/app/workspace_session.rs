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

//! Per-device / per-browser workspace session state (active route, selected
//! connection, open workspace tabs, pane widths, sidebar state) plus two-phase
//! deferred session restoration for targets whose server list loads asynchronously.

use super::*;

/// Upper bound on workspace tabs — each tab holds its own `ZedisServerState`,
/// so keeping the cap here lets session reconciliation enforce the same limit.
pub const MAX_WORKSPACE_TABS: usize = 8;

/// Device- or browser-local workspace state persisted outside shared
/// preferences in the web build and flattened into desktop `zedis.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceSession {
    /// Persisted flat route name (`"metrics"`, `"home"`, …). Kept in lockstep
    /// with `ZedisAppState::route` once the server list is ready.
    #[serde(rename = "route", default)]
    pub(super) route_token: String,
    pub(super) key_tree_width: Pixels,
    #[serde(default)]
    pub(super) kv_edit_panel_width: Option<Pixels>,
    /// Last-active connection snapshot.
    pub(super) selected_server: Option<(String, usize)>,
    /// Workspace tabs from the last session — every tab's `(server_id, db)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) open_tabs: Vec<(String, usize)>,
    /// Server-page group section keys whose card grid is collapsed.
    pub(super) collapsed_server_groups: Option<Vec<String>>,
    /// Whether the navigation sidebar is collapsed to an icon-only rail.
    #[serde(default)]
    pub(super) sidebar_collapsed: Option<bool>,
    /// Preferred expanded width of the navigation sidebar.
    #[serde(default)]
    pub(super) sidebar_width: Option<Pixels>,
    // Keep TOML-table fields at the end so direct `toml::to_string` on
    // `WorkspaceSession` emits tables after scalars.
    #[serde(default)]
    pub(super) multi_search_scope: MultiSearchScope,
    #[serde(default)]
    pub(super) last_db: HashMap<String, usize>,
}

impl WorkspaceSession {
    pub(super) fn needs_deferred_restore(&self) -> bool {
        !self.open_tabs.is_empty()
            || self.selected_server.is_some()
            || (!self.route_token.trim().is_empty() && Route::app_from_name(&self.route_token).is_none())
    }

    #[cfg(test)]
    pub(crate) fn set_route_and_selection_for_test(
        &mut self,
        route_token: &str,
        selected_server: Option<(String, usize)>,
        open_tabs: Vec<(String, usize)>,
    ) {
        self.route_token = route_token.to_string();
        self.selected_server = selected_server;
        self.open_tabs = open_tabs;
    }
}

/// Captured pre-server-list session snapshot waiting for initial server list load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingSessionRestore {
    pub(super) open_tabs: Vec<(String, usize)>,
    pub(super) selected_server: Option<(String, usize)>,
    pub(super) route_token: String,
    pub(super) route_superseded: bool,
}

/// Reconciled tab strip ready to be materialized by the root view on the next frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadySessionRestore {
    pub open_tabs: Vec<(String, usize)>,
    pub active_tab: Option<(String, usize)>,
}

/// Resolve a flat persisted route token plus validated `(id, db)` selection into
/// the initial runtime [`Route`], effective selection, and optional Metrics tab.
pub(super) fn resolve_restored_route(
    route_token: &str,
    selected_server: Option<&(String, usize)>,
    open_db_from: impl Fn(&str, usize) -> usize,
    prune_invalid_selection: bool,
) -> (Route, Option<(String, usize)>, Option<MetricsTab>) {
    match Route::app_from_name(route_token) {
        Some(route) => {
            let selected = if route == Route::Home && prune_invalid_selection {
                None
            } else if prune_invalid_selection {
                selected_server
                    .filter(|(id, _)| get_server(id).is_ok())
                    .map(|(id, db)| (id.clone(), open_db_from(id, *db)))
            } else {
                selected_server.cloned()
            };
            (route, selected, None)
        }
        None => {
            let parsed = ServerView::from_name_with_metrics_tab(route_token);
            let conn = selected_server
                .filter(|(id, _)| get_server(id).is_ok())
                .map(|(id, db)| (id.clone(), open_db_from(id, *db)));
            match (parsed, conn) {
                (Some((view, tab)), Some((id, db))) => (
                    Route::Server {
                        id: SharedString::from(id.clone()),
                        db,
                        view,
                    },
                    Some((id, db)),
                    tab,
                ),
                (None, Some((id, db))) if prune_invalid_selection => (
                    Route::Server {
                        id: SharedString::from(id.clone()),
                        db,
                        view: ServerView::Editor,
                    },
                    Some((id, db)),
                    None,
                ),
                _ => (
                    Route::Home,
                    if prune_invalid_selection {
                        None
                    } else {
                        selected_server.cloned()
                    },
                    None,
                ),
            }
        }
    }
}

impl ZedisAppState {
    pub fn key_tree_width(&self) -> Pixels {
        self.session.key_tree_width
    }

    pub fn set_key_tree_width(&mut self, width: Pixels) {
        self.session.key_tree_width = width;
    }

    pub fn kv_edit_panel_width(&self) -> Option<Pixels> {
        self.session.kv_edit_panel_width
    }

    pub fn set_kv_edit_panel_width(&mut self, width: Pixels) {
        self.session.kv_edit_panel_width = Some(width);
    }

    pub fn sidebar_width(&self) -> Option<Pixels> {
        self.session.sidebar_width
    }

    pub fn set_sidebar_width(&mut self, width: Option<Pixels>) {
        self.session.sidebar_width = width;
    }

    /// Whether the navigation sidebar is collapsed to an icon-only rail.
    pub fn sidebar_collapsed(&self) -> bool {
        self.session.sidebar_collapsed.unwrap_or(self.sidebar_auto_collapsed)
    }

    pub fn set_sidebar_collapsed(&mut self, collapsed: bool) {
        self.session.sidebar_collapsed = Some(collapsed);
    }

    pub fn toggle_sidebar_collapsed(&mut self) {
        self.session.sidebar_collapsed = Some(!self.sidebar_collapsed());
    }

    pub fn multi_search_scope(&self) -> MultiSearchScope {
        self.session.multi_search_scope.clone()
    }

    pub fn set_multi_search_scope(&mut self, scope: MultiSearchScope) {
        self.session.multi_search_scope = scope;
    }

    /// Whether the given server-page group section is collapsed.
    pub fn is_server_group_collapsed(&self, key: &str) -> bool {
        self.session
            .collapsed_server_groups
            .as_ref()
            .is_some_and(|groups| groups.iter().any(|g| g == key))
    }

    /// Flip the collapsed state of a server-page group section.
    pub fn toggle_server_group_collapsed(&mut self, key: &str) {
        let groups = self.session.collapsed_server_groups.get_or_insert_with(Vec::new);
        if let Some(pos) = groups.iter().position(|g| g == key) {
            groups.swap_remove(pos);
        } else {
            groups.push(key.to_string());
        }
    }

    /// The DB to open this server on when the caller has no DB of its own:
    /// the server's pinned `default_db` when configured, else the DB it was
    /// last viewed on (0 if never).
    pub fn open_db_for(&self, server_id: &str) -> usize {
        self.open_db_from(server_id, self.session.last_db.get(server_id).copied().unwrap_or(0))
    }

    /// [`Self::open_db_for`] for a caller that already holds a remembered DB.
    pub fn open_db_from(&self, server_id: &str, remembered: usize) -> usize {
        get_server(server_id)
            .map(|server| server.resolve_default_db(remembered))
            .unwrap_or(remembered)
    }

    /// The persisted workspace-tab list.
    pub fn open_tabs(&self) -> &[(String, usize)] {
        &self.session.open_tabs
    }

    pub fn set_open_tabs(&mut self, open_tabs: Vec<(String, usize)>) {
        self.session.open_tabs = open_tabs;
    }

    /// True while a remembered server session/tab strip is waiting for the
    /// initial server list before it can be validated and materialized.
    pub fn has_pending_server_restore(&self) -> bool {
        self.pending_restore.is_some()
    }

    /// Mark only the remembered startup route/selection superseded while
    /// preserving deferred `open_tabs` restoration until the server list loads.
    /// Returns `true` when an unsuperseded pending startup route was flipped.
    pub(super) fn supersede_pending_restore_route(&mut self) -> bool {
        let Some(pending) = self.pending_restore.as_mut() else {
            return false;
        };
        let changed = !pending.route_superseded;
        pending.route_superseded = true;
        changed
    }

    /// Clear any deferred or ready restore once an explicit user navigation or
    /// deep link supersedes the remembered startup state.
    pub(super) fn cancel_pending_restore(&mut self) {
        self.pending_restore = None;
        self.ready_restore = None;
    }

    /// Consume the reconciled tab-strip plan prepared by [`Self::on_initial_server_list_loaded`].
    pub fn take_ready_session_restore(&mut self) -> Option<ReadySessionRestore> {
        self.ready_restore.take()
    }

    /// Deferred startup activation when the server list is not loaded yet:
    /// broadcast the temporary boot route without validating missing servers
    /// or overwriting the persisted `WorkspaceSession`.
    pub fn activate_deferred_boot(&mut self, cx: &mut Context<Self>) {
        cx.emit(GlobalEvent::RouteChanged(self.route.clone()));
        cx.notify();
    }

    /// Reconcile any deferred session restore once the initial server list has
    /// been populated in `get_servers()`, and always emit [`GlobalEvent::ServerListUpdated`].
    pub fn on_initial_server_list_loaded(&mut self, cx: &mut Context<Self>) {
        self.servers_ready = true;
        if let Some(pending) = self.pending_restore.take() {
            let valid_tabs: Vec<(String, usize)> = pending
                .open_tabs
                .iter()
                .filter(|(id, _)| id.is_empty() || get_server(id).is_ok())
                .map(|(id, db)| {
                    let db = if id.is_empty() { *db } else { self.open_db_from(id, *db) };
                    (id.clone(), db)
                })
                .take(MAX_WORKSPACE_TABS)
                .collect();

            let active_tab = if pending.route_superseded {
                let valid_selected = if self.route == Route::Home {
                    None
                } else {
                    pending
                        .selected_server
                        .as_ref()
                        .filter(|(id, _)| get_server(id).is_ok())
                        .map(|(id, db)| (id.clone(), self.open_db_from(id, *db)))
                };
                self.session.open_tabs = valid_tabs.clone();
                self.session.selected_server = valid_selected.clone();
                if let Some((id, db)) = &self.session.selected_server {
                    self.session.last_db.insert(id.clone(), *db);
                }
                self.session.route_token = self.route.as_str().to_string();
                valid_selected
            } else {
                let (route, valid_selected, metrics_tab) = resolve_restored_route(
                    &pending.route_token,
                    pending.selected_server.as_ref(),
                    |id, db| self.open_db_from(id, db),
                    true,
                );
                self.session.open_tabs = valid_tabs.clone();
                self.session.selected_server = valid_selected.clone();
                if let Some((id, db)) = &self.session.selected_server {
                    self.session.last_db.insert(id.clone(), *db);
                }
                self.route = route;
                self.session.route_token = self.route.as_str().to_string();
                self.pending_metrics_tab = metrics_tab;
                valid_selected
            };
            self.ready_restore = Some(ReadySessionRestore {
                open_tabs: valid_tabs,
                active_tab,
            });
            self.persist_nav(cx);
        }
        cx.emit(GlobalEvent::ServerListUpdated);
        cx.notify();
    }
}
