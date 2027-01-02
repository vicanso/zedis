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

//! Empty-query defaults shown when `⌘K` opens before the user types.

#[cfg(not(target_family = "wasm"))]
use super::AppChore;
use super::{PaletteCommand, PaletteItem, PaletteSection, ZedisCommandPalette};
use crate::connection::get_servers;
use crate::states::{
    Route, ServerView, ToolCatalog, ToolGateSnapshot, i18n_command_palette, i18n_common, i18n_shortcuts,
};
use gpui::{App, Context, SharedString};
use tracing::warn;

/// Maximum number of recently opened keys surfaced in the empty `⌘K` view.
pub(super) const RECENT_KEYS_DEFAULT_LIMIT: usize = 5;

/// Append `"New tab"` command item tagged with `section`.
pub(super) fn push_new_tab_item(items: &mut Vec<PaletteItem>, section: Option<PaletteSection>, cx: &App) {
    let label = i18n_common(cx, "tab_new");
    let search = format!("{label} new tab workspace");
    items.push(PaletteItem {
        label,
        hint: SharedString::default(),
        shortcut: Some("new_tab"),
        search,
        prescore: None,
        section,
        command: PaletteCommand::NewTab,
    });
}

/// Append configured servers into `items` tagged with `section`.
pub(super) fn push_servers(items: &mut Vec<PaletteItem>, section: Option<PaletteSection>) {
    let servers = get_servers().unwrap_or_else(|e| {
        warn!(error = %e, "command palette: server list unavailable");
        Vec::new()
    });
    for server in servers {
        let hint = format!("{}:{}", server.host, server.port);
        // Match against name + address so "10.0" finds a server too.
        let search = format!("{} {hint}", server.name);
        items.push(PaletteItem {
            label: server.name.clone().into(),
            hint: hint.into(),
            shortcut: None,
            search,
            prescore: None,
            section,
            command: PaletteCommand::Server(server.id.clone()),
        });
    }
}

/// Build sectioned default candidates for `Scope::General` when the query is empty.
pub(super) fn build_empty_general_items(
    palette: &ZedisCommandPalette,
    in_server_context: bool,
    current_route: &Route,
    cx: &Context<ZedisCommandPalette>,
) -> Vec<PaletteItem> {
    let mut items: Vec<PaletteItem> = Vec::new();

    if in_server_context {
        {
            let server_state = palette.server_state.read(cx);
            let loaded_keys = server_state.keys();
            for key in palette.recent_keys.iter().take(RECENT_KEYS_DEFAULT_LIMIT) {
                let hint: SharedString = loaded_keys.get(key).map(|kt| kt.as_str()).unwrap_or_default().into();
                items.push(PaletteItem {
                    label: key.clone(),
                    hint,
                    shortcut: None,
                    search: key.to_string(),
                    prescore: None,
                    section: Some(PaletteSection::RecentKeys),
                    command: PaletteCommand::Key(key.clone()),
                });
            }
        }

        if let Some((id, db)) = current_route.server() {
            let quick_views = [
                ("cmd_editor", ServerView::Editor),
                ("cmd_metrics", ServerView::Metrics),
                ("cmd_performance", ServerView::Slowlog),
                ("cmd_memory", ServerView::MemoryAnalysis),
                ("cmd_clients", ServerView::Clients),
                ("cmd_pubsub", ServerView::Pubsub),
            ];
            let gates = ToolGateSnapshot::from_server_state(palette.server_state.read(cx));
            for (key, view) in quick_views {
                let route = Route::Server {
                    id: id.clone(),
                    db,
                    view,
                };
                if route == *current_route {
                    continue;
                }
                let Some(hint) = ToolCatalog::view_verdict(view, &gates, cx).palette_hint(cx) else {
                    continue;
                };
                let label = i18n_command_palette(cx, key);
                items.push(PaletteItem {
                    label: label.clone(),
                    hint,
                    shortcut: None,
                    search: label.to_string(),
                    prescore: None,
                    section: Some(PaletteSection::QuickActions),
                    command: PaletteCommand::Route(route),
                });
            }
        }

        let settings_label = i18n_command_palette(cx, "cmd_settings");
        items.push(PaletteItem {
            label: settings_label.clone(),
            hint: SharedString::default(),
            shortcut: Some("settings"),
            search: settings_label.to_string(),
            prescore: None,
            section: Some(PaletteSection::QuickActions),
            command: PaletteCommand::OpenSettings,
        });
        push_new_tab_item(&mut items, Some(PaletteSection::QuickActions), cx);

        push_servers(&mut items, Some(PaletteSection::Servers));
        return items;
    }

    push_servers(&mut items, Some(PaletteSection::Servers));

    push_new_tab_item(&mut items, Some(PaletteSection::QuickActions), cx);
    let settings_label = i18n_command_palette(cx, "cmd_settings");
    items.push(PaletteItem {
        label: settings_label.clone(),
        hint: SharedString::default(),
        shortcut: Some("settings"),
        search: settings_label.to_string(),
        prescore: None,
        section: Some(PaletteSection::QuickActions),
        command: PaletteCommand::OpenSettings,
    });
    let shortcuts_label = i18n_shortcuts(cx, "title");
    items.push(PaletteItem {
        label: shortcuts_label.clone(),
        hint: SharedString::default(),
        shortcut: Some("keyboard_shortcuts"),
        search: shortcuts_label.to_string(),
        prescore: None,
        section: Some(PaletteSection::QuickActions),
        command: PaletteCommand::ShowShortcuts,
    });
    #[cfg(not(target_family = "wasm"))]
    {
        let about_label = i18n_command_palette(cx, "cmd_about");
        let about_keywords = i18n_command_palette(cx, "about_keywords");
        items.push(PaletteItem {
            label: about_label.clone(),
            hint: SharedString::default(),
            shortcut: None,
            search: format!("{about_label} {about_keywords}"),
            prescore: None,
            section: Some(PaletteSection::QuickActions),
            command: PaletteCommand::AppChore(AppChore::About),
        });
    }

    items
}
