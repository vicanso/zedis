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

//! The Tools menu: renders grouped server panels and actions supplied by
//! [`ToolCatalog`].

use super::*;

impl ZedisStatusBar {
    /// Renders the server Tools popup menu for `server_state`, reusing
    /// [`Self::render_tools_menu`] as the single source of truth.
    pub(crate) fn render_server_tools_menu(
        this: PopupMenu,
        server_state: Option<&Entity<ZedisServerState>>,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let gates = server_state
            .map(|entity| ToolGateSnapshot::from_server_state(entity.read(cx)))
            .unwrap_or_default();
        Self::render_tools_menu(this, &gates, window, cx)
    }

    /// Build the "Tools" dropdown from [`ToolCatalog`]: four submenus by
    /// purpose — observability, query & scripting, keys & data, administration
    /// — then top-level items (Topology, Server capabilities, Troubleshooting).
    pub(super) fn render_tools_menu(
        this: PopupMenu,
        gates: &ToolGateSnapshot,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let groups = ToolCatalog::menu_groups(gates, cx);
        let top_level = ToolCatalog::menu_top_level(gates, cx);

        let mut menu = this;
        for (group, entries) in groups {
            menu = menu.submenu_with_icon(
                Some(Icon::new(group.icon())),
                group.label(cx),
                window,
                cx,
                move |mut submenu, _, _| {
                    for (index, entry) in entries.iter().enumerate() {
                        if index > 0 && entry.separator_before {
                            submenu = submenu.separator();
                        }
                        if entry.danger {
                            submenu = submenu.item(
                                PopupMenuItem::new(entry.label.clone())
                                    .icon(entry.icon)
                                    .action(Box::new(entry.action))
                                    .disabled(entry.disabled)
                                    .danger(),
                            );
                        } else {
                            submenu = submenu.menu_with_icon_and_disabled(
                                entry.label.clone(),
                                entry.icon,
                                Box::new(entry.action),
                                entry.disabled,
                            );
                        }
                    }
                    submenu
                },
            );
        }

        for entry in top_level {
            menu = menu.menu_with_icon(entry.label, Icon::new(entry.icon), Box::new(entry.action));
        }
        menu
    }
}
