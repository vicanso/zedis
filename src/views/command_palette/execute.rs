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
use super::items::{PaletteCommand, WriteAccessCommand};
#[cfg(not(target_family = "wasm"))]
use crate::helpers::{DiagnosticsAction, MemuAction, UpdateAction};
use crate::helpers::{MultiSearchAction, ShortcutsAction};
use crate::states::{Route, ServerView, SettingsAction, ZedisGlobalStore, toggle_sidebar_collapsed_and_save};
use crate::views::key_tree::db_select::open_switch_db_dialog;
use crate::views::{activate_or_toggle_terminal, confirm_unlock_writes};
use gpui::{Action, Context, Window, prelude::*};

fn dispatched_action(command: &PaletteCommand) -> Option<Box<dyn Action>> {
    match command {
        PaletteCommand::ShowShortcuts => Some(Box::new(ShortcutsAction::Toggle)),
        PaletteCommand::OpenSettings => Some(Box::new(SettingsAction::Editor)),
        PaletteCommand::MultiSearch => Some(Box::new(MultiSearchAction::Toggle)),
        PaletteCommand::OpenProtos => Some(Box::new(SettingsAction::Protos)),
        PaletteCommand::OpenScripts => Some(Box::new(SettingsAction::Scripts)),
        PaletteCommand::Tool(action) => Some(Box::new(*action)),
        #[cfg(not(target_family = "wasm"))]
        PaletteCommand::AppChore(chore) => Some(match chore {
            AppChore::About => Box::new(MemuAction::About),
            AppChore::CheckUpdates => Box::new(UpdateAction::Check),
            AppChore::OpenLogs => Box::new(MemuAction::OpenLogs),
            AppChore::ExportDiagnostics => Box::new(DiagnosticsAction::Export),
        }),
        _ => None,
    }
}

impl ZedisCommandPalette {
    pub(super) fn execute(
        &mut self,
        command: &PaletteCommand,
        secondary: bool,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(action) = dispatched_action(command) {
            self.close(cx);
            window.dispatch_action(action, cx);
            return;
        }
        let command = command.clone();
        if let PaletteCommand::ToggleSidebar = command {
            toggle_sidebar_collapsed_and_save(cx);
            self.dismiss(cx);
            return;
        }
        if let PaletteCommand::ToggleTerminal = command {
            activate_or_toggle_terminal(Some(&self.server_state), cx);
            self.close(cx);
            return;
        }
        if let PaletteCommand::WriteAccess(access_cmd) = command {
            match access_cmd {
                WriteAccessCommand::LockWrites => {
                    self.server_state.update(cx, |state, cx| state.lock_writes(cx));
                    self.dismiss(cx);
                }
                WriteAccessCommand::UnlockWrites => {
                    self.close(cx);
                    confirm_unlock_writes(self.server_state.clone(), None, None, window, cx, |_, _| {});
                }
                WriteAccessCommand::EnableReadOnly | WriteAccessCommand::DisableReadOnly => {
                    self.server_state.update(cx, |state, cx| state.toggle_readonly(cx));
                    self.dismiss(cx);
                }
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
                PaletteCommand::NewConnection => {
                    state.new_server(cx);
                }
                PaletteCommand::EditConnection => {
                    if !active_server_id.is_empty() {
                        state.edit_server(&active_server_id, cx);
                    }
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
                PaletteCommand::ShowShortcuts
                | PaletteCommand::OpenSettings
                | PaletteCommand::MultiSearch
                | PaletteCommand::OpenProtos
                | PaletteCommand::OpenScripts
                | PaletteCommand::ToggleTerminal
                | PaletteCommand::ToggleSidebar
                | PaletteCommand::WriteAccess(_)
                | PaletteCommand::Tool(_)
                | PaletteCommand::Key(_)
                | PaletteCommand::OpenSwitchDatabaseDialog => {}
                #[cfg(not(target_family = "wasm"))]
                PaletteCommand::AppChore(_) => {}
            });
        });
        self.close(cx);
    }
}
