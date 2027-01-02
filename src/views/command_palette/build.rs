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

//! Query parsing, candidate generation, and fuzzy ranking for [`ZedisCommandPalette`].

use super::ZedisCommandPalette;
use super::defaults::{build_empty_general_items, push_new_tab_item, push_servers};
#[cfg(not(target_family = "wasm"))]
use super::items::AppChore;
use super::items::{CMD_SIGIL, FAV_SIGIL, PaletteCommand, PaletteItem, Scope, WriteAccessCommand, top_matching_keys};
use crate::helpers::{fuzzy_score_prepared, has_script_decoders, prepare_fuzzy_query};
use crate::states::{
    MetricsTab, RedisKeySpaceStats, Route, ServerView, ToolCatalog, ToolGateSnapshot, ZedisGlobalStore,
    account_is_read_only, i18n_command_palette, i18n_shortcuts,
};
use crate::views::key_tree::db_select::{selectable_db_indices, should_show_db_switcher};
#[cfg(not(target_family = "wasm"))]
use crate::{helpers::is_app_store_build, states::i18n_sidebar};
use gpui::{App, Context, SharedString};
use rust_i18n::t;
use std::cmp::Reverse;
use std::collections::HashMap;

/// Source parameters for populating database switch commands.
pub(super) struct DbCommandSource<'a> {
    pub(super) databases: usize,
    pub(super) databases_known: bool,
    pub(super) is_cluster: bool,
    pub(super) current_db: usize,
    pub(super) keyspace: Option<&'a HashMap<String, RedisKeySpaceStats>>,
}

/// Push `"Switch to database N"` and `"Switch database…"` commands for the active server.
pub(super) fn push_database_commands(items: &mut Vec<PaletteItem>, src: &DbCommandSource<'_>, locale: &str, cx: &App) {
    if !should_show_db_switcher(src.databases, src.databases_known, src.is_cluster) {
        return;
    }
    for db in selectable_db_indices(src.databases, src.databases_known, src.current_db, src.keyspace) {
        let label: SharedString = t!("command_palette.cmd_switch_db_n", db = db, locale = locale).into();
        let search = format!("{label} db{db} database select switch");
        items.push(PaletteItem {
            label,
            hint: SharedString::default(),
            shortcut: None,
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
        shortcut: None,
        search: switch_search,
        prescore: None,
        section: None,
        command: PaletteCommand::OpenSwitchDatabaseDialog,
    });
}

impl ZedisCommandPalette {
    /// Split the raw input into (scope, effective query). A leading `>` or `*`
    /// sigil selects the scope; the remaining text is what actually gets
    /// matched. With no sigil the trimmed input searches the General scope.
    pub(super) fn parse_query(&self, cx: &Context<Self>) -> (Scope, String) {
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
    pub(super) fn build_items(&self, scope: Scope, query: &str, cx: &Context<Self>) -> Vec<PaletteItem> {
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
                            hint: SharedString::default(),
                            shortcut: None,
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
                            shortcut: None,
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
        let gates = ToolGateSnapshot::from_server_state(self.server_state.read(cx));

        let home_label = i18n_command_palette(cx, "cmd_home");
        if *current_route != Route::Home {
            items.push(PaletteItem {
                label: home_label.clone(),
                hint: SharedString::default(),
                shortcut: None,
                search: home_label.to_string(),
                prescore: None,
                section: None,
                command: PaletteCommand::Route(Route::Home),
            });
        }

        if let Some((id, db)) = conn.clone() {
            Self::push_server_route_commands(items, id, db, current_route, &gates, cx);
        }
        push_new_tab_item(items, None, cx);
        self.push_workspace_and_settings_commands(items, conn.is_some(), cx);
        #[cfg(not(target_family = "wasm"))]
        self.push_app_chores(items, cx);
        // Pub/Sub mode and non-route Tools menu actions share the catalog's gates.
        if conn.is_some() {
            self.push_server_action_commands(items, &gates, cx);
        }
        let shortcuts_label = i18n_shortcuts(cx, "title");
        items.push(PaletteItem {
            label: shortcuts_label.clone(),
            hint: SharedString::default(),
            shortcut: Some("keyboard_shortcuts"),
            search: shortcuts_label.to_string(),
            prescore: None,
            section: None,
            command: PaletteCommand::ShowShortcuts,
        });
    }

    fn push_workspace_and_settings_commands(
        &self,
        items: &mut Vec<PaletteItem>,
        has_connection: bool,
        cx: &Context<Self>,
    ) {
        let mut push =
            |label: SharedString, shortcut: Option<&'static str>, keywords: &str, command: PaletteCommand| {
                let search = if keywords.is_empty() {
                    label.to_string()
                } else {
                    format!("{label} {keywords}")
                };
                items.push(PaletteItem {
                    label,
                    hint: SharedString::default(),
                    shortcut,
                    search,
                    prescore: None,
                    section: None,
                    command,
                });
            };

        let can_manage_connections = !account_is_read_only();
        if has_connection {
            push(
                i18n_command_palette(cx, "cmd_toggle_terminal"),
                Some("terminal"),
                "terminal console cli shell cmd",
                PaletteCommand::ToggleTerminal,
            );
        }
        push(
            i18n_command_palette(cx, "cmd_toggle_sidebar"),
            Some("toggle_sidebar"),
            "sidebar collapse expand panel navigation",
            PaletteCommand::ToggleSidebar,
        );
        if can_manage_connections {
            push(
                i18n_command_palette(cx, "cmd_new_connection"),
                None,
                "new add server connection",
                PaletteCommand::NewConnection,
            );
        }
        if has_connection && can_manage_connections {
            push(
                i18n_command_palette(cx, "cmd_edit_connection"),
                None,
                "edit current connection server settings",
                PaletteCommand::EditConnection,
            );
        }
        if has_connection {
            let s = self.server_state.read(cx);
            if !s.is_strict_readonly() {
                let (cmd, key, keywords) = if s.write_locked() && !s.strict_readonly() && s.unlock_remaining().is_some()
                {
                    (
                        WriteAccessCommand::LockWrites,
                        "cmd_lock_writes",
                        "lock writes safe mode readonly",
                    )
                } else if s.is_write_locked() {
                    (
                        WriteAccessCommand::UnlockWrites,
                        "cmd_unlock_writes",
                        "unlock writes safe mode readonly",
                    )
                } else if s.readonly() {
                    (
                        WriteAccessCommand::DisableReadOnly,
                        "cmd_disable_readonly",
                        "readonly read-only writable disable enable writes",
                    )
                } else {
                    (
                        WriteAccessCommand::EnableReadOnly,
                        "cmd_enable_readonly",
                        "readonly read-only enable lock writes",
                    )
                };
                push(
                    i18n_command_palette(cx, key),
                    None,
                    keywords,
                    PaletteCommand::WriteAccess(cmd),
                );
            }
        }
        push(
            i18n_shortcuts(cx, "multi_search"),
            Some("multi_search"),
            "multi database search find all everywhere",
            PaletteCommand::MultiSearch,
        );
        push(
            i18n_command_palette(cx, "cmd_settings"),
            Some("settings"),
            "settings preferences",
            PaletteCommand::OpenSettings,
        );
        push(
            i18n_command_palette(cx, "cmd_protos"),
            None,
            "protobuf proto schema",
            PaletteCommand::OpenProtos,
        );
        if has_script_decoders() {
            push(
                i18n_command_palette(cx, "cmd_scripts"),
                None,
                "custom decoders script lua",
                PaletteCommand::OpenScripts,
            );
        }
    }

    fn push_server_route_commands(
        items: &mut Vec<PaletteItem>,
        id: SharedString,
        db: usize,
        current_route: &Route,
        gates: &ToolGateSnapshot,
        cx: &App,
    ) {
        for entry in ToolCatalog::palette_views() {
            let route = Route::Server {
                id: id.clone(),
                db,
                view: entry.view,
            };
            if route == *current_route {
                continue;
            }
            let Some(hint) = ToolCatalog::view_verdict(entry.view, gates, cx).palette_hint(cx) else {
                continue;
            };
            let label = i18n_command_palette(cx, entry.cmd_key);
            items.push(PaletteItem {
                label: label.clone(),
                hint,
                shortcut: None,
                search: label.to_string(),
                prescore: None,
                section: None,
                command: PaletteCommand::Route(route),
            });
        }

        if let Some(hint) = ToolCatalog::view_verdict(ServerView::Metrics, gates, cx).palette_hint(cx) {
            for (key, tab) in [
                ("cmd_server_load", MetricsTab::CommandStats),
                ("cmd_server_info", MetricsTab::RawInfo),
            ] {
                let label = i18n_command_palette(cx, key);
                items.push(PaletteItem {
                    label: label.clone(),
                    hint: hint.clone(),
                    shortcut: None,
                    search: label.to_string(),
                    prescore: None,
                    section: None,
                    command: PaletteCommand::MetricsTab(tab),
                });
            }
        }
    }

    fn push_server_action_commands(&self, items: &mut Vec<PaletteItem>, gates: &ToolGateSnapshot, cx: &Context<Self>) {
        for tool in ToolCatalog::palette_actions(gates, cx) {
            items.push(PaletteItem {
                label: tool.label,
                hint: SharedString::default(),
                shortcut: None,
                search: tool.search,
                prescore: None,
                section: None,
                command: PaletteCommand::Tool(tool.action),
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

    /// About, Check for Updates, Open Logs Folder and Export Diagnostics,
    /// on the title-bar menu's terms: an App Store build updates through the
    /// store and is not offered the check. About is the quickest way to read
    /// which build is running — what a nightly tester asks the palette for
    /// — and "about" used to answer "No matches" (#240).
    #[cfg(not(target_family = "wasm"))]
    fn push_app_chores(&self, items: &mut Vec<PaletteItem>, cx: &Context<Self>) {
        let mut chores: Vec<(SharedString, Option<SharedString>, AppChore)> = vec![(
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
                hint: SharedString::default(),
                shortcut: None,
                search,
                prescore: None,
                section: None,
                command: PaletteCommand::AppChore(chore),
            });
        }
    }

    /// Filter+rank `items` by `query`. Returns indices into `items`, best
    /// match first. Empty query keeps the natural (insertion) order.
    pub(super) fn ranked(items: &[PaletteItem], query: &str) -> Vec<usize> {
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
        scored.sort_by_key(|b| Reverse(b.0));
        scored.into_iter().map(|(_, i)| i).collect()
    }
}
