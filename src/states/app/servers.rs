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

//! The server list as the app state sees it: which entry is selected, and
//! connecting, adding, editing, reordering and removing entries — including
//! the `redis://` link path. Split out of `app.rs`; the methods are
//! `ZedisAppState`'s as before.

use super::*;
use crate::helpers::DeepLink;
use crate::states::get_active_alerts_snapshot;
use rust_i18n::t;
use zedis_core::string::format_host_port;
use zedis_db::get_alert_rules_manager;

/// Default display name for a connection when the user leaves Name blank:
/// `host:port` (or the Unix socket path, or the primary seed endpoint).
pub fn default_server_name(server: &RedisServer) -> String {
    if server.is_unix_socket() {
        return server.host.trim().to_string();
    }
    let (host, port) = server.primary_endpoint();
    let host = host.trim();
    if host.is_empty() {
        return String::new();
    }
    format_host_port(host, port)
}

impl ZedisAppState {
    pub fn selected_server(&self) -> Option<&(String, usize)> {
        self.session.selected_server.as_ref()
    }

    /// Drop the active connection (Home click): clear the snapshot, announce
    /// the empty selection, and route to Home.
    /// Open a server entry's form: the connections page, asked through the
    /// route to bring the form up for `server_id` (`EDIT_SERVER_QUERY`). The
    /// selection is kept — the workspace is still that server's.
    pub fn edit_server(&mut self, server_id: &str, cx: &mut Context<Self>) {
        let mut query = HashMap::new();
        query.insert(EDIT_SERVER_QUERY.to_string(), server_id.to_string());
        self.go_with_query(Route::Home, query, cx);
    }

    /// Open the add form pre-filled from `server_id` — the TLS material,
    /// tunnel and credentials copied, a new entry once saved — through
    /// the route, as [`Self::edit_server`] does (`CLONE_SERVER_QUERY`).
    pub fn clone_server(&mut self, server_id: &str, cx: &mut Context<Self>) {
        let mut query = HashMap::new();
        query.insert(CLONE_SERVER_QUERY.to_string(), server_id.to_string());
        self.go_with_query(Route::Home, query, cx);
    }

    /// Move a connection into `group` (`None`: no group), at the end of
    /// it — the sidebar's Move to Group. The entry is otherwise saved as it
    /// was; moving it where it already is changes nothing.
    pub fn set_server_group(&mut self, server_id: &str, group: Option<String>, cx: &mut Context<Self>) {
        let server_id = server_id.to_string();
        cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let mut servers = get_servers()?;
                if move_to_group(&mut servers, &server_id, group) {
                    save_servers(servers).await?;
                }
                Ok::<(), Error>(())
            });
            let result: Result<()> = task.await;
            if let Err(e) = &result {
                error!(error = %e, "Failed to move server to another group");
            }
            handle.update(cx, |_this, cx| {
                cx.emit(GlobalEvent::ServerListUpdated);
                cx.notify();
            })
        })
        .detach();
    }

    /// Open a blank server form: the connections page, asked through the
    /// route (`new`). The selection is kept, as for [`Self::edit_server`].
    pub fn new_server(&mut self, cx: &mut Context<Self>) {
        let mut query = HashMap::new();
        query.insert("new".to_string(), "true".to_string());
        self.go_with_query(Route::Home, query, cx);
    }

    pub fn clear_selected_server(&mut self, cx: &mut Context<Self>) {
        self.supersede_pending_restore_route();
        self.ready_restore = None;
        self.session.selected_server = None;
        cx.emit(GlobalEvent::ServerSelected(SharedString::default(), 0));
        self.go_to(Route::Home, cx);
    }

    /// Connect to a server, landing on the editor — the sidebar / server-card
    /// / palette / tray entry points. The status-bar DB switch, which keeps
    /// the current view, goes through `set_selected_server` instead.
    ///
    /// These entry points mean "(re)connect", not just "navigate", so the
    /// selection is announced *unconditionally* before routing. `apply_route`'s
    /// dedupe compares against the persisted `selected_server` snapshot, which
    /// after a restart can point at this server while nothing is loaded in the
    /// session yet — relying on it alone would skip the `ServerSelected` that
    /// actually loads the connection (the "tray click does nothing" bug).
    pub fn connect_server(&mut self, id: String, db: usize, cx: &mut Context<Self>) {
        self.cancel_pending_restore();
        self.session.last_db.insert(id.clone(), db);
        self.session.selected_server = Some((id.clone(), db));
        cx.emit(GlobalEvent::ServerSelected(id.clone().into(), db));
        self.go_to(
            Route::Server {
                id: id.into(),
                db,
                view: ServerView::Editor,
            },
            cx,
        );
    }

    /// Reveal the tab already bound to `(id, db)`, or open a new one when none
    /// exists (sidebar ⌘/Ctrl+click). The root (`Zedis` in main.rs) owns the
    /// tab list, so this only broadcasts the request; the root re-activates or
    /// creates the tab and then projects the selection back through
    /// `connect_server`.
    pub fn reveal_or_open_server_tab(&mut self, id: String, db: usize, cx: &mut Context<Self>) {
        self.cancel_pending_restore();
        cx.emit(GlobalEvent::ServerOpenInNewTab(id.into(), db, false));
    }

    /// Always open `(id, db)` in a fresh workspace tab, even when one is already
    /// bound to it (sidebar ⌘/Ctrl+Shift+click) — lets the user run two
    /// workspaces on the same connection. Same broadcast path as
    /// [`Self::reveal_or_open_server_tab`], with dedup skipped by the root.
    pub fn open_server_in_new_tab(&mut self, id: String, db: usize, cx: &mut Context<Self>) {
        self.cancel_pending_restore();
        cx.emit(GlobalEvent::ServerOpenInNewTab(id.into(), db, true));
    }

    /// Activate a connection: routes to it, keeping the current server view
    /// when one is active (the status-bar DB switch) and falling back to the
    /// editor otherwise (sidebar / server-card / tray connects). Route
    /// transition, snapshot, `last_db` and persistence all flow through
    /// `apply_route`.
    pub fn set_selected_server(&mut self, selected_server: (String, usize), cx: &mut Context<Self>) {
        let (server_id, db) = selected_server;
        if server_id.is_empty() {
            return self.clear_selected_server(cx);
        }
        let view = self.route.server_view().unwrap_or(ServerView::Editor);
        self.go_to(
            Route::Server {
                id: server_id.into(),
                db,
                view,
            },
            cx,
        );
    }

    /// Bring an alerting server into focus on its Metrics Overview panel
    /// (used by the system tray active-alerts action).
    pub fn open_server_metrics(&mut self, id: String, cx: &mut Context<Self>) {
        self.cancel_pending_restore();
        cx.emit(GlobalEvent::OpenServerMetrics(id.into()));
    }

    /// Focus an already-loaded workspace tab on `ServerView::Metrics`
    /// (`MetricsTab::Overview`) without emitting `GlobalEvent::ServerSelected`
    /// (so `ZedisServerState::select` never resets a `Failed` / `LinkOffline`
    /// tab's active alerts and readings).
    pub fn focus_open_server_metrics(&mut self, id: SharedString, db: usize, cx: &mut Context<Self>) {
        self.cancel_pending_restore();
        self.session.last_db.insert(id.to_string(), db);
        self.session.selected_server = Some((id.to_string(), db));
        self.pending_metrics_tab = Some(MetricsTab::Overview);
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

    /// Connect the active tab to `(id, db)` and land on `ServerView::Metrics`
    /// (`MetricsTab::Overview`), emitting `GlobalEvent::ServerSelected` so an
    /// unloaded tab initiates its connection.
    pub fn open_server_metrics_at(&mut self, id: String, db: usize, cx: &mut Context<Self>) {
        self.cancel_pending_restore();
        self.session.last_db.insert(id.clone(), db);
        self.session.selected_server = Some((id.clone(), db));
        self.pending_metrics_tab = Some(MetricsTab::Overview);
        self.query = None;
        cx.emit(GlobalEvent::ServerSelected(id.clone().into(), db));
        self.apply_route(
            Route::Server {
                id: id.into(),
                db,
                view: ServerView::Metrics,
            },
            cx,
        );
        cx.notify();
        self.persist_nav(cx);
    }

    pub fn remove_server(&mut self, id: &str, cx: &mut Context<Self>) {
        let id = id.to_string();
        let alerts_removed = get_active_alerts_snapshot().remove_server(&id);
        cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let mut servers = get_servers()?;
                servers.retain(|s| s.id != id);
                save_servers(servers.clone()).await?;
                Ok(())
            });
            let result: Result<()> = task.await;
            if let Err(e) = &result {
                error!(error = %e, "Failed to remove server");
            }
            handle.update(cx, |_this, cx| {
                cx.emit(GlobalEvent::ServerListUpdated);
                if alerts_removed {
                    cx.emit(GlobalEvent::AlertsUpdated);
                }
                cx.notify();
            })
        })
        .detach();
    }

    /// Swap the `sort_order` of `server_id` with the adjacent neighbor
    /// in the same `group`, in the requested direction. No-op at the
    /// edge of the group. Persists and broadcasts `ServerListUpdated`
    /// so the grid re-renders in the new order.
    ///
    /// Implementation note: instead of swapping just two sort_order
    /// values, we (a) collect the in-group entries in their current
    /// sorted-on-display order, (b) renumber the entire group as
    /// `0..n` so legacy entries with `sort_order: None` get real
    /// values, then (c) perform the index swap. This guarantees the
    /// operation is observable even on data saved before this field
    /// existed (everyone tied at `None` would otherwise no-op).
    ///
    /// `neighbor_id` is the card the view shows beside it, which the move
    /// swaps with: the next entry of the whole group was a hidden one while
    /// a search filtered the list, and the click moved nothing visible.
    pub fn reorder_server(&mut self, server_id: &str, neighbor_id: &str, cx: &mut Context<Self>) {
        let server_id = server_id.to_string();
        let neighbor_id = neighbor_id.to_string();
        cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let mut servers = get_servers()?;
                let Some(target_idx) = servers.iter().position(|s| s.id == server_id) else {
                    return Ok::<(), Error>(());
                };
                let group_key = servers[target_idx]
                    .group
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let in_same_group = |s: &RedisServer| {
                    s.group
                        .as_deref()
                        .map(str::trim)
                        .filter(|g| !g.is_empty())
                        .map(String::from)
                        == group_key
                };

                // (a) Collect indices belonging to the target's group,
                // in current display order. `get_servers()` already
                // returns canonical sort order, so this list is
                // monotonic.
                let group_indices: Vec<usize> = servers
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| in_same_group(s))
                    .map(|(i, _)| i)
                    .collect();
                let Some(pos_in_group) = group_indices.iter().position(|&i| i == target_idx) else {
                    return Ok(());
                };

                // (c) The swap partner's position in-group — it has to be in
                // the same group, or there is nothing to swap.
                let Some(swap_pos) = group_indices.iter().position(|&i| servers[i].id == neighbor_id) else {
                    return Ok(());
                };

                // (b) Renumber 0..n in current order, then write the
                // swapped positions back. This means even legacy data
                // (`sort_order: None`) ends up with a stable, distinct
                // sort_order after the first reorder click.
                let mut new_order: Vec<i64> = (0..group_indices.len() as i64).collect();
                new_order.swap(pos_in_group, swap_pos);
                for (slot, &server_idx) in group_indices.iter().enumerate() {
                    servers[server_idx].sort_order = Some(new_order[slot]);
                }

                save_servers(servers).await?;
                Ok(())
            });
            let _: Result<()> = task.await;
            handle.update(cx, |_this, cx| {
                cx.emit(GlobalEvent::ServerListUpdated);
                cx.notify();
            })
        })
        .detach();
    }

    /// Deep link (`redis://…` from the OS or a second launch). The saved
    /// connection with the same host / port / TLS / user wins — a link
    /// carries no name, so that is its identity — otherwise the link is
    /// saved as a new connection; either way the editor opens on it, in the
    /// link's `/db` when it names one.
    pub fn open_server_from_uri(&mut self, server: RedisServer, cx: &mut Context<Self>) {
        let db = server.default_db.map(usize::from);
        let existing = get_servers().ok().and_then(|servers| {
            servers.into_iter().find(|saved| {
                saved.host == server.host
                    && saved.port == server.port
                    && saved.tls.unwrap_or(false) == server.tls.unwrap_or(false)
                    && saved.username == server.username
            })
        });
        if let Some(found) = existing {
            let db = db.unwrap_or_else(|| self.open_db_for(&found.id));
            self.go_to(
                Route::Server {
                    id: found.id.into(),
                    db,
                    view: ServerView::Editor,
                },
                cx,
            );
            return;
        }
        let id = server.id.clone();
        self.upsert_server_then(server, cx, move |state, cx| {
            let db = db.unwrap_or_else(|| state.open_db_for(&id));
            state.go_to(
                Route::Server {
                    id: id.into(),
                    db,
                    view: ServerView::Editor,
                },
                cx,
            );
        });
    }

    /// Navigate to a `zedis://open?...` deep link (or browser query link).
    ///
    /// Resolves `link.server` against saved connections by exact ID first,
    /// then exact name, then case-insensitive name. If no server matches,
    /// shows a localized warning notification instead of failing silently.
    pub fn open_deep_link(&mut self, link: DeepLink, cx: &mut Context<Self>) {
        let target = link.server.trim();
        let found = get_servers().ok().and_then(|servers| {
            servers
                .iter()
                .find(|s| s.id == target)
                .or_else(|| servers.iter().find(|s| s.name == target))
                .or_else(|| servers.iter().find(|s| s.name.eq_ignore_ascii_case(target)))
                .cloned()
        });
        let Some(found) = found else {
            let locale = self.locale().to_string();
            let message = t!("common.deep_link_unknown_server", server = target, locale = &locale).to_string();
            cx.emit(GlobalEvent::Notification(NotificationAction::new_warning(
                message.into(),
            )));
            return;
        };

        let db = link.db.unwrap_or_else(|| self.open_db_for(&found.id));
        let resolved = link
            .view
            .as_deref()
            .and_then(ServerView::from_name_with_metrics_tab)
            .filter(|(v, _)| v.in_this_build());
        let (view, pending_tab) = match resolved {
            Some((view, tab)) => (view, tab),
            None => (ServerView::Editor, None),
        };
        if let Some(tab) = pending_tab {
            self.set_pending_metrics_tab(Some(tab));
        }

        if let Some(key) = link.key.filter(|k| !k.is_empty()) {
            self.set_multi_search_pending_key(found.id.clone(), db, key);
        }

        let same_as_active = self
            .selected_server()
            .is_some_and(|(id, active_db)| id == &found.id && *active_db == db);
        let multi_tab = self.open_tabs().len() > 1;
        if multi_tab && !same_as_active && view == ServerView::Editor {
            self.reveal_or_open_server_tab(found.id, db, cx);
        } else {
            self.cancel_pending_restore();
            self.session.last_db.insert(found.id.clone(), db);
            self.session.selected_server = Some((found.id.clone(), db));
            cx.emit(GlobalEvent::ServerSelected(found.id.clone().into(), db));
            self.go_to(
                Route::Server {
                    id: found.id.into(),
                    db,
                    view,
                },
                cx,
            );
        }
    }

    pub fn upsert_server(&mut self, server: RedisServer, cx: &mut Context<Self>) {
        self.upsert_server_then(server, cx, |_, _| {});
    }

    /// Persist a server and immediately open and connect its workspace.
    pub fn upsert_server_and_connect(&mut self, mut server: RedisServer, cx: &mut Context<Self>) {
        if server.id.is_empty() {
            server.id = Uuid::now_v7().to_string();
        }
        let id = server.id.clone();
        let db = server.default_db.map(usize::from);
        self.upsert_server_then(server, cx, move |state, cx| {
            let db = db.unwrap_or_else(|| state.open_db_for(&id));
            state.connect_server(id, db, cx);
        });
    }

    /// [`Self::upsert_server`] plus a continuation that runs once the list
    /// is saved — the moment a freshly added server can be selected.
    pub(super) fn upsert_server_then(
        &mut self,
        mut server: RedisServer,
        cx: &mut Context<Self>,
        after: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        if server.id.is_empty() {
            server.id = Uuid::now_v7().to_string();
        }
        server.updated_at = Some(jiff::ZonedDateTime::now().to_string());
        let missing_host_message = t!("servers.import_err_missing_host", locale = self.locale()).to_string();
        cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let host = server.host.trim().to_string();
                if host.is_empty() {
                    return Err(Error::Invalid {
                        message: missing_host_message,
                    });
                }
                server.host = host;
                if server.name.trim().is_empty() {
                    server.name = default_server_name(&server);
                } else {
                    server.name = server.name.trim().to_string();
                }
                let _ = get_alert_rules_manager().set_enabled(&server.id, server.alerts_enabled.unwrap_or(false));
                let mut servers = get_servers()?;
                if let Some(existing_server) = servers.iter_mut().find(|s| s.id == server.id) {
                    // Preserve the existing sort_order on update unless
                    // the caller explicitly supplied one (reorder
                    // buttons set it; the edit form leaves it None).
                    if server.sort_order.is_none() {
                        server.sort_order = existing_server.sort_order;
                    }
                    // The desktop form has no notion of an owner, so its
                    // entry arrives without one; a bridge's file edited here
                    // must not turn someone's private entry into everyone's.
                    // In the browser the form does say, and the bridge decides.
                    #[cfg(not(target_family = "wasm"))]
                    if server.owner.is_none() {
                        server.owner = existing_server.owner.clone();
                    }
                    *existing_server = server;
                } else {
                    // New server: append to the tail of its group by
                    // assigning max(sort_order)+1 within that group.
                    if server.sort_order.is_none() {
                        let new_group = server.group.as_deref().map(str::trim).filter(|s| !s.is_empty());
                        let next = servers
                            .iter()
                            .filter(|s| s.group.as_deref().map(str::trim).filter(|g| !g.is_empty()) == new_group)
                            .filter_map(|s| s.sort_order)
                            .max()
                            .map(|m| m + 1)
                            .unwrap_or(0);
                        server.sort_order = Some(next);
                    }
                    servers.push(server);
                }
                save_servers(servers.clone()).await?;
                Ok(())
            });
            let result: Result<()> = task.await;

            handle.update(cx, |this, cx| {
                if let Err(e) = &result {
                    error!(error = %e, "Failed to upsert server");
                    cx.emit(GlobalEvent::ServerListUpdated);
                    cx.emit(GlobalEvent::Notification(NotificationAction::new_error(
                        e.to_string().into(),
                    )));
                    cx.notify();
                    return;
                }
                cx.emit(GlobalEvent::ServerListUpdated);
                cx.notify();
                after(this, cx);
            })
        })
        .detach();
    }

    /// Insert or update **multiple** servers in one atomic read-modify-save.
    ///
    /// Calling [`Self::upsert_server`] in a loop races: each call is an
    /// independent detached task that reads the whole list, appends one entry,
    /// and writes the list back — so concurrent saves clobber each other and
    /// only one entry survives. Batching reads the list once and saves once.
    pub fn upsert_servers(&mut self, servers: Vec<RedisServer>, cx: &mut Context<Self>) {
        if servers.is_empty() {
            return;
        }
        cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let mut current = get_servers()?;
                for mut server in servers {
                    // Skip hostless entries rather than abort the whole batch.
                    if server.host.trim().is_empty() {
                        continue;
                    }
                    if server.name.trim().is_empty() {
                        server.name = default_server_name(&server);
                    }
                    if server.id.is_empty() {
                        server.id = Uuid::now_v7().to_string();
                    }
                    server.updated_at = Some(jiff::ZonedDateTime::now().to_string());
                    if let Some(existing) = current.iter_mut().find(|s| s.id == server.id) {
                        if server.sort_order.is_none() {
                            server.sort_order = existing.sort_order;
                        }
                        *existing = server;
                    } else {
                        // Append to the tail of its group; `sort_order` is
                        // computed against the in-progress list so a batch
                        // gets sequential indices.
                        if server.sort_order.is_none() {
                            let new_group = server.group.as_deref().map(str::trim).filter(|s| !s.is_empty());
                            let next = current
                                .iter()
                                .filter(|s| s.group.as_deref().map(str::trim).filter(|g| !g.is_empty()) == new_group)
                                .filter_map(|s| s.sort_order)
                                .max()
                                .map(|m| m + 1)
                                .unwrap_or(0);
                            server.sort_order = Some(next);
                        }
                        current.push(server);
                    }
                }
                save_servers(current.clone()).await?;
                Ok(())
            });
            let result: Result<()> = task.await;

            handle.update(cx, |_this, cx| {
                if let Err(e) = &result {
                    error!(error = %e, "Failed to upsert servers");
                    cx.emit(GlobalEvent::ServerListUpdated);
                    cx.emit(GlobalEvent::Notification(NotificationAction::new_error(
                        e.to_string().into(),
                    )));
                    cx.notify();
                    return;
                }
                cx.emit(GlobalEvent::ServerListUpdated);
                cx.notify();
            })
        })
        .detach();
    }
}

/// Put `server_id` in `group` (`None`, or only spaces: no group), at the end
/// of it, the way an import lands. `false` when there is no such entry or it
/// is in that group already: nothing to save.
fn move_to_group(servers: &mut [RedisServer], server_id: &str, group: Option<String>) -> bool {
    let named = |group: Option<&str>| group.map(str::trim).filter(|group| !group.is_empty()).map(String::from);
    let group = named(group.as_deref());
    let Some(server) = servers.iter_mut().find(|server| server.id == server_id) else {
        return false;
    };
    if named(server.group.as_deref()) == group {
        return false;
    }
    server.group = group;
    server.sort_order = None;
    true
}

#[cfg(test)]
mod tests {
    use super::{default_server_name, move_to_group};
    use crate::connection::RedisServer;

    #[test]
    fn default_server_name_formats_endpoints() {
        assert_eq!(
            default_server_name(&RedisServer {
                host: "127.0.0.1".to_string(),
                port: 6379,
                ..Default::default()
            }),
            "127.0.0.1:6379"
        );
        assert_eq!(
            default_server_name(&RedisServer {
                host: "::1".to_string(),
                port: 6380,
                ..Default::default()
            }),
            "[::1]:6380"
        );
        assert_eq!(
            default_server_name(&RedisServer {
                host: "/var/run/redis.sock".to_string(),
                ..Default::default()
            }),
            "/var/run/redis.sock"
        );
        assert_eq!(
            default_server_name(&RedisServer {
                host: "node-a:7000, node-b:7001".to_string(),
                port: 6379,
                ..Default::default()
            }),
            "node-a:7000"
        );
    }

    fn entry(id: &str, group: Option<&str>) -> RedisServer {
        RedisServer {
            id: id.to_string(),
            group: group.map(String::from),
            sort_order: Some(3),
            ..Default::default()
        }
    }

    /// The sidebar's Move to Group (#204): into a group or out of every one,
    /// to the end of it, and nothing to save where it already is.
    #[test]
    fn a_connection_moves_to_the_end_of_another_group() {
        let mut servers = vec![entry("a", Some("prod")), entry("b", None)];

        assert!(move_to_group(&mut servers, "b", Some("prod".into())));
        assert_eq!(servers[1].group.as_deref(), Some("prod"));
        assert_eq!(servers[1].sort_order, None, "at the end of its new group");

        assert!(move_to_group(&mut servers, "a", Some("  ".into())), "blank is no group");
        assert_eq!(servers[0].group, None);

        assert!(
            !move_to_group(&mut servers, "b", Some(" prod ".into())),
            "already there"
        );
        assert!(!move_to_group(&mut servers, "gone", None), "no such entry");
    }
}
