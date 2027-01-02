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

//! Command activation and dispatch for [`ZedisCommandPalette`].

use super::ZedisCommandPalette;
#[cfg(not(target_family = "wasm"))]
use super::items::AppChore;
use super::items::PaletteCommand;
use crate::helpers::ShortcutsAction;
#[cfg(not(target_family = "wasm"))]
use crate::helpers::{DiagnosticsAction, MemuAction, UpdateAction};
use crate::states::{Route, ServerView, SettingsAction, ZedisGlobalStore};
use crate::views::key_tree::db_select::open_switch_db_dialog;
use gpui::{Context, Window, prelude::*};

impl ZedisCommandPalette {
    pub(super) fn execute(
        &mut self,
        command: &PaletteCommand,
        secondary: bool,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                    if secondary && shift {
                        state.open_server_in_new_tab(id, db, cx);
                    } else if secondary {
                        state.reveal_or_open_server_tab(id, db, cx);
                    } else {
                        state.connect_server(id, db, cx);
                    }
                }
                PaletteCommand::NewTab => {
                    state.open_server_in_new_tab(String::new(), 0, cx);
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
                PaletteCommand::OpenSwitchDatabaseDialog => {}
            });
        });
        self.close(cx);
    }
}
