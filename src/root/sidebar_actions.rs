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

//! Sidebar server context-menu actions and cross-tab link-health projection.

use super::Zedis;
use crate::connection::get_server;
use crate::helpers::SidebarServerAction;
use crate::states::{ConnectionHealth, ZedisGlobalStore};
use crate::views::{
    confirm_remove_server, open_connection_diagnostics, open_new_group_dialog, open_server_export_dialog,
};
use gpui::{App, Context, Window};
use std::collections::HashMap;

/// The connection diagnostics window for a saved connection — the
/// sidebar's Diagnose Connection.
fn diagnose_connection(server_id: &str, window: &mut Window, cx: &mut App) {
    if let Ok(server) = get_server(server_id) {
        open_connection_diagnostics(server, window, cx);
    }
}

impl Zedis {
    /// The sidebar's menu on a connection (#204): each item is what the app
    /// already does from elsewhere — the row's click, the card's Edit, Clone
    /// and Delete, the status bar's link toggle — reached from the list.
    pub(super) fn on_sidebar_server_action(
        &mut self,
        action: &SidebarServerAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
            SidebarServerAction::Export(id) => {
                if let Ok(server) = get_server(id) {
                    open_server_export_dialog(&server, window, cx);
                }
            }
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
    pub(super) fn sync_sidebar_health(&self, cx: &mut Context<Self>) {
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
}
