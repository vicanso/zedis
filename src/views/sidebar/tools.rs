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

use super::{ListLook, sidebar_focus_button};
use crate::connection::ServerFeatures;
use crate::states::{
    ServerView, SidebarShortcut, ZedisGlobalStore, ZedisServerState, i18n_acl, i18n_clients_manager,
    i18n_config_editor, i18n_functions, i18n_hotkeys, i18n_keyspace_notifications, i18n_lua_scripts,
    i18n_memory_analysis, i18n_metrics, i18n_monitor, i18n_persistence, i18n_search, i18n_sidebar, i18n_slowlog_editor,
    i18n_timeseries, i18n_topology, i18n_value_search, update_app_state_and_save,
};
use crate::views::ZedisStatusBar;
use gpui::{Anchor, AnyElement, App, ClickEvent, Entity, SharedString, Window, div, prelude::*};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    Icon, Side, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    h_flex,
    label::Label,
    menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
    tooltip::Tooltip,
    v_flex,
};
use std::sync::Arc;

const SIDEBAR_TOOLS_ID: &str = "sidebar-active-tools";
const SIDEBAR_TOOL_KEYS_ID: &str = "sidebar-tool-keys";
const SIDEBAR_TOOL_TERMINAL_ID: &str = "sidebar-tool-terminal";
const SIDEBAR_TOOL_METRICS_ID: &str = "sidebar-tool-metrics";
const SIDEBAR_TOOL_SLOWLOG_ID: &str = "sidebar-tool-slowlog";
const SIDEBAR_TOOL_MEMORY_ID: &str = "sidebar-tool-memory";
const SIDEBAR_TOOL_CLIENTS_ID: &str = "sidebar-tool-clients";
const SIDEBAR_TOOL_ALL_ID: &str = "sidebar-tool-all";

struct SidebarToolSpec {
    id: &'static str,
    icon: IconName,
    label: SharedString,
    shortcut: SidebarShortcut,
}

fn shortcut_spec(shortcut: SidebarShortcut, cx: &App) -> SidebarToolSpec {
    let (id, icon, label) = match shortcut {
        SidebarShortcut::Keys | SidebarShortcut::Panel(ServerView::Editor) => {
            (SIDEBAR_TOOL_KEYS_ID, IconName::KeyRound, i18n_sidebar(cx, "tool_keys"))
        }
        SidebarShortcut::Terminal => (
            SIDEBAR_TOOL_TERMINAL_ID,
            IconName::SquareTerminal,
            i18n_sidebar(cx, "tool_terminal"),
        ),
        SidebarShortcut::Panel(ServerView::Metrics) => {
            (SIDEBAR_TOOL_METRICS_ID, IconName::Activity, i18n_metrics(cx, "title"))
        }
        SidebarShortcut::Panel(ServerView::Slowlog) => (
            SIDEBAR_TOOL_SLOWLOG_ID,
            IconName::Snail,
            i18n_slowlog_editor(cx, "panel_title"),
        ),
        SidebarShortcut::Panel(ServerView::MemoryAnalysis) => (
            SIDEBAR_TOOL_MEMORY_ID,
            IconName::MemoryStick,
            i18n_memory_analysis(cx, "title"),
        ),
        SidebarShortcut::Panel(ServerView::Clients) => (
            SIDEBAR_TOOL_CLIENTS_ID,
            IconName::AudioWaveform,
            i18n_clients_manager(cx, "title"),
        ),
        SidebarShortcut::Panel(ServerView::Monitor) => {
            ("sidebar-tool-monitor", IconName::Radar, i18n_monitor(cx, "title"))
        }
        SidebarShortcut::Panel(ServerView::Config) => (
            "sidebar-tool-config",
            IconName::Settings,
            i18n_config_editor(cx, "title"),
        ),
        SidebarShortcut::Panel(ServerView::Acl) => ("sidebar-tool-acl", IconName::CircleUser, i18n_acl(cx, "title")),
        SidebarShortcut::Panel(ServerView::Search) => {
            ("sidebar-tool-search", IconName::Search, i18n_search(cx, "title"))
        }
        SidebarShortcut::Panel(ServerView::Functions) => (
            "sidebar-tool-functions",
            IconName::Asterisk,
            i18n_functions(cx, "title"),
        ),
        SidebarShortcut::Panel(ServerView::LuaScripts) => (
            "sidebar-tool-lua-scripts",
            IconName::SquareTerminal,
            i18n_lua_scripts(cx, "title"),
        ),
        SidebarShortcut::Panel(ServerView::Persistence) => (
            "sidebar-tool-persistence",
            IconName::HardDrive,
            i18n_persistence(cx, "title"),
        ),
        SidebarShortcut::Panel(ServerView::KeyspaceNotifications) => (
            "sidebar-tool-keyspace-notifications",
            IconName::AudioWaveform,
            i18n_keyspace_notifications(cx, "title"),
        ),
        SidebarShortcut::Panel(ServerView::Topology) => {
            ("sidebar-tool-topology", IconName::Network, i18n_topology(cx, "title"))
        }
        SidebarShortcut::Panel(ServerView::Hotkeys) => {
            ("sidebar-tool-hotkeys", IconName::Flame, i18n_hotkeys(cx, "title"))
        }
        SidebarShortcut::Panel(ServerView::ValueSearch) => (
            "sidebar-tool-value-search",
            IconName::Search,
            i18n_value_search(cx, "title"),
        ),
        SidebarShortcut::Panel(ServerView::TimeSeriesExplorer) => (
            "sidebar-tool-timeseries",
            IconName::Activity,
            i18n_timeseries(cx, "explorer_title"),
        ),
    };
    SidebarToolSpec {
        id,
        icon,
        label,
        shortcut,
    }
}

fn tool_specs(cx: &App) -> Vec<SidebarToolSpec> {
    cx.global::<ZedisGlobalStore>()
        .read(cx)
        .sidebar_shortcuts()
        .into_iter()
        .map(|shortcut| shortcut_spec(shortcut, cx))
        .collect()
}

fn go_to_server_view(view: ServerView, cx: &mut App) {
    cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
        store.update(cx, |state, cx| {
            if state.route().server_view() != Some(view) {
                state.toggle_view(view, cx);
            }
        });
    });
}

fn activate_tool(shortcut: SidebarShortcut, server_state: Option<Entity<ZedisServerState>>, cx: &mut App) {
    match shortcut {
        SidebarShortcut::Keys | SidebarShortcut::Panel(ServerView::Editor) => {
            if let Some(state) = server_state
                && state.read(cx).is_terminal()
            {
                state.update(cx, |state, cx| state.toggle_terminal(cx));
            }
            go_to_server_view(ServerView::Editor, cx);
        }
        SidebarShortcut::Terminal => {
            let on_editor = cx.global::<ZedisGlobalStore>().read(cx).route().server_view() == Some(ServerView::Editor);
            if let Some(state) = server_state {
                let is_terminal = state.read(cx).is_terminal();
                // Keep terminal open when returning from another panel; toggle only when
                // already on the editor view or opening from closed state.
                if on_editor || !is_terminal {
                    state.update(cx, |state, cx| state.toggle_terminal(cx));
                }
            }
            if !on_editor {
                go_to_server_view(ServerView::Editor, cx);
            }
        }
        SidebarShortcut::Panel(view) => {
            go_to_server_view(view, cx);
        }
    }
}

fn resolve_gate(
    shortcut: SidebarShortcut,
    state_ref: Option<&ZedisServerState>,
    test_features: Option<&Arc<ServerFeatures>>,
    cx: &App,
) -> Option<Result<(), SharedString>> {
    match shortcut {
        SidebarShortcut::Keys | SidebarShortcut::Panel(ServerView::Editor) => {
            ZedisStatusBar::server_view_gate(ServerView::Editor, state_ref, cx)
        }
        SidebarShortcut::Terminal => Some(Ok(())),
        SidebarShortcut::Panel(view) => {
            #[cfg(test)]
            if let Some(features) = test_features {
                let readonly = state_ref.is_some_and(ZedisServerState::readonly);
                return ZedisStatusBar::server_view_gate_for_features(view, features.clone(), readonly, cx);
            }
            let _ = test_features;
            ZedisStatusBar::server_view_gate(view, state_ref, cx)
        }
    }
}

fn is_tool_active(shortcut: SidebarShortcut, active_view: Option<ServerView>, is_terminal: bool) -> bool {
    match shortcut {
        SidebarShortcut::Keys | SidebarShortcut::Panel(ServerView::Editor) => {
            active_view == Some(ServerView::Editor) && !is_terminal
        }
        SidebarShortcut::Terminal => active_view == Some(ServerView::Editor) && is_terminal,
        SidebarShortcut::Panel(view) => active_view == Some(view),
    }
}

struct DestinationButtonInput<'a> {
    spec: &'a SidebarToolSpec,
    active: bool,
    disabled_reason: Option<&'a SharedString>,
    server_state: Option<Entity<ZedisServerState>>,
    look: &'a ListLook,
}

fn destination_button(input: DestinationButtonInput<'_>, window: &mut Window, cx: &mut App) -> BaseButton {
    let DestinationButtonInput {
        spec,
        active,
        disabled_reason,
        server_state,
        look,
    } = input;
    let disabled = disabled_reason.is_some();
    let tooltip_text = match disabled_reason {
        Some(reason) => Some(SharedString::from(format!("{} · {reason}", spec.label))),
        None if look.sidebar_collapsed => Some(spec.label.clone()),
        None => None,
    };

    let shortcut = spec.shortcut;
    sidebar_focus_button(spec.id, spec.label.clone(), active, false, look, window, cx)
        .aria_selected(active)
        .disabled(disabled)
        .when(!disabled, |this| {
            this.on_click(move |_: &ClickEvent, _window, cx| {
                activate_tool(shortcut, server_state.clone(), cx);
            })
        })
        .when_some(tooltip_text, |this, tip| {
            let hover_tip = tip.clone();
            this.aria_description(tip)
                .tooltip(move |window, cx| Tooltip::new(hover_tip.clone()).build(window, cx))
        })
}

#[derive(Clone)]
struct RowMenuContext {
    can_move_up: bool,
    can_move_down: bool,
    visible: Vec<SidebarShortcut>,
}

fn build_shortcut_context_menu(
    menu: PopupMenu,
    shortcut: SidebarShortcut,
    ctx: &RowMenuContext,
    cx: &App,
) -> PopupMenu {
    let can_unpin = shortcut != SidebarShortcut::Keys;
    let visible_up = ctx.visible.clone();
    let visible_down = ctx.visible.clone();
    let is_custom = cx.global::<ZedisGlobalStore>().read(cx).has_custom_sidebar_shortcuts();
    let mut menu = menu
        .item(
            PopupMenuItem::new(i18n_sidebar(cx, "shortcut_move_up"))
                .icon(IconName::ChevronUp)
                .disabled(!ctx.can_move_up)
                .on_click(move |_, _window, cx| {
                    let visible = visible_up.clone();
                    update_app_state_and_save(cx, "move_sidebar_shortcut_up", move |state, _| {
                        state.move_sidebar_shortcut_up_among(shortcut, &visible);
                    });
                }),
        )
        .item(
            PopupMenuItem::new(i18n_sidebar(cx, "shortcut_move_down"))
                .icon(IconName::ChevronDown)
                .disabled(!ctx.can_move_down)
                .on_click(move |_, _window, cx| {
                    let visible = visible_down.clone();
                    update_app_state_and_save(cx, "move_sidebar_shortcut_down", move |state, _| {
                        state.move_sidebar_shortcut_down_among(shortcut, &visible);
                    });
                }),
        )
        .separator()
        .item(
            PopupMenuItem::new(i18n_sidebar(cx, "shortcut_unpin"))
                .icon(IconName::X)
                .disabled(!can_unpin)
                .on_click(move |_, _window, cx| {
                    update_app_state_and_save(cx, "unpin_sidebar_shortcut", move |state, _| {
                        state.unpin_sidebar_shortcut(shortcut);
                    });
                }),
        );
    if is_custom {
        menu = menu.item(
            PopupMenuItem::new(i18n_sidebar(cx, "shortcuts_reset"))
                .icon(IconName::Undo2)
                .on_click(|_, _window, cx| {
                    update_app_state_and_save(cx, "reset_sidebar_shortcuts", |state, _| {
                        state.reset_sidebar_shortcuts();
                    });
                }),
        );
    }
    menu
}

struct DestinationRowInput<'a> {
    spec: SidebarToolSpec,
    active: bool,
    disabled_reason: Option<SharedString>,
    server_state: Option<Entity<ZedisServerState>>,
    menu_ctx: Option<RowMenuContext>,
    look: &'a ListLook,
}

fn render_destination_row(input: DestinationRowInput<'_>, window: &mut Window, cx: &mut App) -> AnyElement {
    let DestinationRowInput {
        spec,
        active,
        disabled_reason,
        server_state,
        menu_ctx,
        look,
    } = input;
    let disabled = disabled_reason.is_some();
    let (icon_color, text_color) = if disabled {
        let dim = look.muted_fg.opacity(0.5);
        (dim, dim)
    } else if active {
        (look.accent_color, look.list_active_fg)
    } else {
        (look.muted_fg, look.row_fg)
    };
    let shortcut = spec.shortcut;
    let wrap_id: SharedString = format!("{}-wrap", spec.id).into();
    let button = destination_button(
        DestinationButtonInput {
            spec: &spec,
            active,
            disabled_reason: disabled_reason.as_ref(),
            server_state,
            look,
        },
        window,
        cx,
    );

    let row = if look.sidebar_collapsed {
        h_flex().id(wrap_id).w_full().justify_center().child(
            button
                .size_7()
                .flex_none()
                .justify_center()
                .child(Icon::new(spec.icon).xsmall().text_color(icon_color)),
        )
    } else {
        div().id(wrap_id).w_full().min_w_0().child(
            button.w_full().h_7().px_2().justify_start().child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_none()
                            .child(Icon::new(spec.icon).xsmall().text_color(icon_color)),
                    )
                    .child(
                        Label::new(spec.label)
                            .text_xs()
                            .when(active, |label| label.font_semibold())
                            .text_color(text_color)
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .flex_1()
                            .min_w_0(),
                    ),
            ),
        )
    };
    if let Some(menu_ctx) = menu_ctx {
        row.context_menu(move |menu, _window, cx| build_shortcut_context_menu(menu, shortcut, &menu_ctx, cx))
            .into_any_element()
    } else {
        row.into_any_element()
    }
}

fn render_sidebar_shortcuts_submenu(
    menu: PopupMenu,
    server_state: Option<&Entity<ZedisServerState>>,
    test_features: Option<&Arc<ServerFeatures>>,
    window: &mut Window,
    cx: &mut gpui::Context<PopupMenu>,
) -> PopupMenu {
    let (pinned, has_custom) = {
        let store = cx.global::<ZedisGlobalStore>().read(cx);
        (store.sidebar_shortcuts(), store.has_custom_sidebar_shortcuts())
    };
    let items: Vec<(SidebarShortcut, SidebarToolSpec, bool)> = {
        let state_ref = server_state.map(|entity| entity.read(cx));
        SidebarShortcut::ALL_PINNABLE
            .iter()
            .copied()
            .filter_map(|shortcut| {
                let _ = resolve_gate(shortcut, state_ref, test_features, cx)?;
                let spec = shortcut_spec(shortcut, cx);
                let is_pinned = pinned.contains(&shortcut);
                Some((shortcut, spec, is_pinned))
            })
            .collect()
    };
    let reset_label = i18n_sidebar(cx, "shortcuts_reset");
    let submenu_label = i18n_sidebar(cx, "shortcuts_submenu");

    menu.separator().submenu_with_icon(
        Some(Icon::new(IconName::ListCheck)),
        submenu_label,
        window,
        cx,
        move |submenu, _, _| {
            let mut submenu = submenu.check_side(Side::Right);
            for (shortcut, spec, is_pinned) in &items {
                let shortcut = *shortcut;
                submenu = submenu.item(
                    PopupMenuItem::new(spec.label.clone())
                        .icon(spec.icon)
                        .checked(*is_pinned)
                        .on_click(move |_, _window, cx| {
                            update_app_state_and_save(cx, "toggle_sidebar_shortcut", move |state, _| {
                                state.toggle_sidebar_shortcut(shortcut);
                            });
                        }),
                );
            }
            submenu.separator().item(
                PopupMenuItem::new(reset_label.clone())
                    .icon(IconName::Undo2)
                    .disabled(!has_custom)
                    .on_click(|_, _window, cx| {
                        update_app_state_and_save(cx, "reset_sidebar_shortcuts", |state, _| {
                            state.reset_sidebar_shortcuts();
                        });
                    }),
            )
        },
    )
}

fn render_all_tools_trigger(
    server_state: Option<Entity<ZedisServerState>>,
    test_features: Option<Arc<ServerFeatures>>,
    look: &ListLook,
    cx: &App,
) -> AnyElement {
    let label = i18n_sidebar(cx, "all_tools");
    let anchor = if look.sidebar_collapsed {
        Anchor::LeftCenter
    } else {
        Anchor::TopLeft
    };
    let menu_state = server_state;

    let trigger = if look.sidebar_collapsed {
        Button::new(SIDEBAR_TOOL_ALL_ID)
            .ghost()
            .small()
            .rounded(look.radius)
            .size_7()
            .flex_none()
            .icon(Icon::new(IconName::Menu).xsmall().text_color(look.muted_fg))
            .tooltip(label)
    } else {
        Button::new(SIDEBAR_TOOL_ALL_ID)
            .ghost()
            .small()
            .rounded(look.radius)
            .w_full()
            .h_7()
            .px_2()
            .accessibility_label(label.clone())
            .child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_none()
                            .child(Icon::new(IconName::Menu).xsmall().text_color(look.muted_fg)),
                    )
                    .child(
                        Label::new(label)
                            .text_xs()
                            .text_color(look.muted_fg)
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .flex_1()
                            .min_w_0(),
                    ),
            )
    }
    .dropdown_menu_with_anchor(anchor, move |this, window, cx| {
        let menu = ZedisStatusBar::render_server_tools_menu(this, menu_state.as_ref(), window, cx);
        render_sidebar_shortcuts_submenu(menu, menu_state.as_ref(), test_features.as_ref(), window, cx)
    });

    if look.sidebar_collapsed {
        h_flex().w_full().justify_center().child(trigger).into_any_element()
    } else {
        div().w_full().min_w_0().child(trigger).into_any_element()
    }
}

/// Render the nested destination list (pinned shortcuts + `All tools…`) beneath
/// the active connected server row, or square icon triggers when the sidebar is
/// collapsed to the rail.
pub(super) fn render_active_server_tools(
    server_state: Option<Entity<ZedisServerState>>,
    test_features: Option<Arc<ServerFeatures>>,
    look: &ListLook,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let active_view = cx.global::<ZedisGlobalStore>().read(cx).route().server_view();
    let is_terminal = server_state
        .as_ref()
        .is_some_and(|entity| entity.read(cx).is_terminal());

    let visible: Vec<(SidebarToolSpec, Option<SharedString>)> = {
        let state_ref = server_state.as_ref().map(|entity| entity.read(cx));
        tool_specs(cx)
            .into_iter()
            .filter_map(|spec| {
                let gate = resolve_gate(spec.shortcut, state_ref, test_features.as_ref(), cx)?;
                Some((spec, gate.err()))
            })
            .collect()
    };
    let visible_shortcuts: Vec<SidebarShortcut> = visible.iter().map(|(spec, _)| spec.shortcut).collect();
    let total = visible.len();

    let mut rows = Vec::with_capacity(total + 2);
    for (idx, (spec, disabled_reason)) in visible.into_iter().enumerate() {
        let active = is_tool_active(spec.shortcut, active_view, is_terminal);
        let menu_ctx = RowMenuContext {
            can_move_up: idx > 0,
            can_move_down: idx + 1 < total,
            visible: visible_shortcuts.clone(),
        };
        rows.push(render_destination_row(
            DestinationRowInput {
                spec,
                active,
                disabled_reason,
                server_state: server_state.clone(),
                menu_ctx: Some(menu_ctx),
                look,
            },
            window,
            cx,
        ));
    }
    // An unpinned tool opened via `All tools…` or the command palette gets a
    // transient active row above `All tools…` so the user can see where they
    // are and click back to `Keys` (which dismisses it).
    if let Some(view) = active_view
        && view != ServerView::Editor
    {
        let active_shortcut = SidebarShortcut::Panel(view);
        if !visible_shortcuts.contains(&active_shortcut) {
            let spec = shortcut_spec(active_shortcut, cx);
            rows.push(render_destination_row(
                DestinationRowInput {
                    spec,
                    active: true,
                    disabled_reason: None,
                    server_state: server_state.clone(),
                    menu_ctx: None,
                    look,
                },
                window,
                cx,
            ));
        }
    }
    rows.push(render_all_tools_trigger(server_state, test_features, look, cx));

    let container = v_flex().id(SIDEBAR_TOOLS_ID).test_support().gap_0p5();
    if look.sidebar_collapsed {
        container.w_full().items_center().children(rows).into_any_element()
    } else {
        container
            .ml_3p5()
            .pl_1p5()
            .border_l_1()
            .border_color(look.divider_color)
            .min_w_0()
            .children(rows)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::{CommandStatus, ServerCommand};
    use crate::constants::{SIDEBAR_COLLAPSED_WIDTH, SIDEBAR_WIDTH};
    use crate::states::{ConnectionHealth, ZedisGlobalStore, update_app_state_and_save};
    use crate::test_support::{init_ui, reload_persisted_app_state};
    use crate::views::sidebar::{SIDEBAR_CONTAINER_ID, SidebarSection, SidebarServerEntry, ZedisSidebar, list_look};
    use gpui::{AnyWindowHandle, Context, Entity, Fill, MouseButton, Pixels, Render, TestAppContext, px, size};
    use gpui_kit::component::{ActiveTheme, Root, Theme, ThemeMode};
    use gpui_kit::test::{TestEventExt, TestWindowExt};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    const TOOL_IDS: [&str; 7] = [
        SIDEBAR_TOOL_KEYS_ID,
        SIDEBAR_TOOL_TERMINAL_ID,
        SIDEBAR_TOOL_METRICS_ID,
        SIDEBAR_TOOL_SLOWLOG_ID,
        SIDEBAR_TOOL_MEMORY_ID,
        SIDEBAR_TOOL_CLIENTS_ID,
        SIDEBAR_TOOL_ALL_ID,
    ];

    fn open_tools_sidebar(
        cx: &mut TestAppContext,
        width: Pixels,
        height: Pixels,
    ) -> (AnyWindowHandle, Entity<ZedisSidebar>, Entity<ZedisServerState>) {
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut sidebar = None;
        let handle = cx.open_window(size(width, height), |window, cx| {
            let view = cx.new(|cx| ZedisSidebar::new(window, cx));
            sidebar = Some(view.clone());
            Root::new(view, window, cx)
        });
        let sidebar = sidebar.expect("sidebar view created");
        sidebar.update(cx, |sidebar, cx| {
            sidebar.bind_to_tab(server_state.clone(), cx);
            sidebar.set_sections_for_test(
                vec![SidebarSection {
                    key: "__none__".into(),
                    group: None,
                    servers: vec![
                        SidebarServerEntry {
                            id: "a".into(),
                            name: "Alpha".into(),
                            endpoint: "127.0.0.1:6379".into(),
                            tag: String::new().into(),
                            tag_color_key: None,
                        },
                        SidebarServerEntry {
                            id: "b".into(),
                            name: "Beta".into(),
                            endpoint: "127.0.0.1:6380".into(),
                            tag: String::new().into(),
                            tag_color_key: None,
                        },
                    ],
                }],
                cx,
            );
        });
        server_state.update(cx, |state, cx| state.select("a".into(), 0, cx));
        cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
            store.update(cx, |state, cx| state.connect_server("a".to_string(), 0, cx));
        });
        cx.run_until_parked();
        (handle.into(), sidebar, server_state)
    }

    fn set_health(cx: &mut TestAppContext, sidebar: &Entity<ZedisSidebar>, id: &str, health: ConnectionHealth) {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.set_health(HashMap::from([(id.to_string(), health)]), cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn active_connected_server_renders_tools_and_switches_server_view(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, sidebar, server_state) = open_tools_sidebar(cx, SIDEBAR_WIDTH, px(700.));

        // Unknown/offline connections do not show nested tools.
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(SIDEBAR_TOOLS_ID).is_none());
        })
        .expect("window is open");

        set_health(cx, &sidebar, "a", ConnectionHealth::Offline);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(SIDEBAR_TOOLS_ID).is_none());
        })
        .expect("window is open");

        // Connected active server renders all 6 destinations + All tools…, with Keys active.
        set_health(cx, &sidebar, "a", ConnectionHealth::Connected);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(SIDEBAR_TOOLS_ID).is_some());
            for id in TOOL_IDS {
                assert!(window.try_find(id).is_some(), "expected {id} to render");
            }
            assert_eq!(window.find(SIDEBAR_TOOL_KEYS_ID).selected(), Some(true));
            assert_ne!(window.find(SIDEBAR_TOOL_TERMINAL_ID).selected(), Some(true));

            window.click(SIDEBAR_TOOL_METRICS_ID, cx);
        })
        .expect("window is open");
        cx.run_until_parked();

        cx.read(|cx| {
            assert_eq!(
                cx.global::<ZedisGlobalStore>().read(cx).route().server_view(),
                Some(ServerView::Metrics)
            );
        });

        // Verify remaining panels and Terminal toggle/restore.
        for (id, expected) in [
            (SIDEBAR_TOOL_SLOWLOG_ID, ServerView::Slowlog),
            (SIDEBAR_TOOL_MEMORY_ID, ServerView::MemoryAnalysis),
            (SIDEBAR_TOOL_CLIENTS_ID, ServerView::Clients),
        ] {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(
                    window.find(id).selected(),
                    Some(false),
                    "{id} should start unselected before click"
                );
                window.click(id, cx);
            })
            .expect("window is open");
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find(id).selected(), Some(true));
                assert_eq!(
                    cx.global::<ZedisGlobalStore>().read(cx).route().server_view(),
                    Some(expected)
                );
            })
            .expect("window is open");
        }

        // Terminal switches from Clients to Editor + opens terminal; Keys returns to Key editor.
        cx.update_window(handle, |_, window, cx| {
            window.click(SIDEBAR_TOOL_TERMINAL_ID, cx);
        })
        .expect("window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(server_state.read(cx).is_terminal());
            assert_eq!(
                cx.global::<ZedisGlobalStore>().read(cx).route().server_view(),
                Some(ServerView::Editor)
            );
            assert_eq!(window.find(SIDEBAR_TOOL_TERMINAL_ID).selected(), Some(true));
            assert_eq!(window.find(SIDEBAR_TOOL_KEYS_ID).selected(), Some(false));

            // Clicking Terminal again while already on Editor toggles terminal off.
            window.click(SIDEBAR_TOOL_TERMINAL_ID, cx);
        })
        .expect("window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(!server_state.read(cx).is_terminal());
            assert_eq!(window.find(SIDEBAR_TOOL_KEYS_ID).selected(), Some(true));
        })
        .expect("window is open");

        // All tools… opens the shared PopupMenu anchored there.
        cx.update_window(handle, |_, window, cx| {
            window.click(SIDEBAR_TOOL_ALL_ID, cx);
        })
        .expect("window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(!window.find_all("popup-menu").is_empty());
            window.press("escape", cx);
        })
        .expect("window is open");
        cx.run_until_parked();

        // Keyboard Tab traversal + Enter activation across nested tools.
        cx.update_window(handle, |_, window, cx| {
            window.click(SIDEBAR_TOOL_KEYS_ID, cx);
            window.render_frame(cx);
            assert_eq!(window.find(SIDEBAR_TOOL_KEYS_ID).focused(), Some(true));
        })
        .expect("window is open");
        cx.run_until_parked();

        for _ in 0..4 {
            let reached = cx
                .update_window(handle, |_, window, cx| {
                    window.press("tab", cx);
                    window.find(SIDEBAR_TOOL_METRICS_ID).focused() == Some(true)
                })
                .expect("window is open");
            cx.run_until_parked();
            if reached {
                break;
            }
        }
        cx.update_window(handle, |_, window, cx| {
            assert_eq!(window.find(SIDEBAR_TOOL_METRICS_ID).focused(), Some(true));
            window.press("enter", cx);
        })
        .expect("window is open");
        cx.run_until_parked();
        cx.read(|cx| {
            assert_eq!(
                cx.global::<ZedisGlobalStore>().read(cx).route().server_view(),
                Some(ServerView::Metrics)
            );
        });
    }

    #[gpui::test]
    fn gates_hide_missing_commands_disable_denied_and_fit_collapsed_and_enlarged(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, sidebar, _server_state) = open_tools_sidebar(cx, SIDEBAR_WIDTH, px(700.));
        set_health(cx, &sidebar, "a", ConnectionHealth::Connected);

        // Missing SLOWLOG GET hides Slow log; NOPERM CLIENT LIST disables Clients with reason tooltip.
        sidebar.update(cx, |sidebar, cx| {
            let mut features = ServerFeatures::default();
            features.set(ServerCommand::SlowlogGet, CommandStatus::Missing);
            features.set(ServerCommand::ClientList, CommandStatus::Denied);
            sidebar.set_features_for_test(features, cx);
        });
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(SIDEBAR_TOOL_SLOWLOG_ID).is_none());
            assert!(window.try_find(SIDEBAR_TOOL_CLIENTS_ID).is_some());
            assert_eq!(window.find(SIDEBAR_TOOL_CLIENTS_ID).disabled(), Some(true));
            assert!(window.find(SIDEBAR_TOOL_CLIENTS_ID).description().is_some());

            // Verify 180 px width layout does not exceed sidebar container bounds.
            let container = window.find(SIDEBAR_CONTAINER_ID).bounds();
            for id in [
                SIDEBAR_TOOL_KEYS_ID,
                SIDEBAR_TOOL_TERMINAL_ID,
                SIDEBAR_TOOL_METRICS_ID,
                SIDEBAR_TOOL_MEMORY_ID,
                SIDEBAR_TOOL_CLIENTS_ID,
                SIDEBAR_TOOL_ALL_ID,
            ] {
                let bounds = window.find(id).bounds();
                assert!(bounds.left() - container.left() >= px(3.));
                assert!(container.right() - bounds.right() >= px(3.));
                assert!(bounds.size.width > px(100.), "{id} should fill row width");
            }
        })
        .expect("window is open");

        // Enlarged 18 px UI font at 180 px width must remain clipped safely inside container.
        cx.update_window(handle, |_, window, cx| {
            window.set_rem_size(px(18.));
            window.render_frame(cx);
            let container = window.find(SIDEBAR_CONTAINER_ID).bounds();
            for id in [
                SIDEBAR_TOOL_KEYS_ID,
                SIDEBAR_TOOL_METRICS_ID,
                SIDEBAR_TOOL_MEMORY_ID,
                SIDEBAR_TOOL_ALL_ID,
            ] {
                let bounds = window.find(id).bounds();
                assert!(bounds.right() <= container.right());
                assert!(bounds.left() >= container.left());
            }
            window.set_rem_size(px(14.));
        })
        .expect("window is open");

        // Collapsed 52 px rail renders compact square icon buttons with tooltips and focus clearance,
        // and renders cleanly under dark theme too.
        cx.update(|cx| {
            Theme::change(ThemeMode::Dark, None, cx);
            update_app_state_and_save(cx, "collapse_sidebar_for_test", |state, _| {
                state.toggle_sidebar_collapsed();
            });
        });
        let (rail_handle, rail_sidebar, _) = open_tools_sidebar(cx, SIDEBAR_COLLAPSED_WIDTH, px(700.));
        set_health(cx, &rail_sidebar, "a", ConnectionHealth::Connected);

        cx.update_window(rail_handle, |_, window, cx| {
            window.render_frame(cx);
            let container = window.find(SIDEBAR_CONTAINER_ID).bounds();
            for id in [
                SIDEBAR_TOOL_KEYS_ID,
                SIDEBAR_TOOL_TERMINAL_ID,
                SIDEBAR_TOOL_METRICS_ID,
                SIDEBAR_TOOL_MEMORY_ID,
                SIDEBAR_TOOL_CLIENTS_ID,
            ] {
                let element = window.find(id);
                assert!(element.description().is_some(), "{id} needs rail tooltip");
                let bounds = element.bounds();
                assert!(bounds.left() - container.left() >= px(3.));
                assert!(container.right() - bounds.right() >= px(3.));
                assert!(
                    (bounds.size.width - bounds.size.height).abs() < px(1.5),
                    "{id} should be square in rail: {bounds:?}"
                );
            }
            let all_element = window.find(SIDEBAR_TOOL_ALL_ID);
            assert_eq!(
                all_element.label(),
                Some(i18n_sidebar(cx, "all_tools").as_ref()),
                "All tools needs rail tooltip"
            );
            let all_bounds = all_element.bounds();
            assert!(all_bounds.left() - container.left() >= px(3.));
            assert!(container.right() - all_bounds.right() >= px(3.));
            assert!(
                (all_bounds.size.width - all_bounds.size.height).abs() < px(1.5),
                "All tools should be square in rail: {all_bounds:?}"
            );
            window.click(SIDEBAR_TOOL_ALL_ID, cx);
        })
        .expect("window is open");
        cx.run_until_parked();
        cx.update_window(rail_handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(!window.find_all("popup-menu").is_empty());
        })
        .expect("window is open");
    }

    #[derive(Clone, Debug, Default)]
    struct CapturedToolBackgrounds {
        active: Option<Fill>,
        inactive: Option<Fill>,
    }

    struct ToolsStyleProbe {
        server_state: Entity<ZedisServerState>,
        captured: Rc<RefCell<CapturedToolBackgrounds>>,
    }

    impl Render for ToolsStyleProbe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let look = list_look(cx);
            let specs = tool_specs(cx);
            let mut active_btn = destination_button(
                DestinationButtonInput {
                    spec: &specs[0],
                    active: true,
                    disabled_reason: None,
                    server_state: Some(self.server_state.clone()),
                    look: &look,
                },
                window,
                cx,
            );
            let mut inactive_btn = destination_button(
                DestinationButtonInput {
                    spec: &specs[2],
                    active: false,
                    disabled_reason: None,
                    server_state: Some(self.server_state.clone()),
                    look: &look,
                },
                window,
                cx,
            );
            *self.captured.borrow_mut() = CapturedToolBackgrounds {
                active: active_btn.style().background.clone(),
                inactive: inactive_btn.style().background.clone(),
            };
            v_flex().child(active_btn).child(inactive_btn)
        }
    }

    #[gpui::test]
    fn active_destination_row_uses_list_active_fill_in_light_and_dark_themes(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let captured = Rc::new(RefCell::new(CapturedToolBackgrounds::default()));
        let handle = cx.open_window(size(SIDEBAR_WIDTH, px(700.)), {
            let captured = captured.clone();
            let server_state = server_state.clone();
            move |window, cx| {
                let probe = cx.new(|_| ToolsStyleProbe { server_state, captured });
                Root::new(probe, window, cx)
            }
        });

        for collapsed in [false, true] {
            if collapsed {
                cx.update(|cx| {
                    update_app_state_and_save(cx, "collapse_for_tools_fill_test", |state, _| {
                        state.toggle_sidebar_collapsed();
                    });
                });
            }
            for mode in [ThemeMode::Light, ThemeMode::Dark] {
                cx.update(|cx| Theme::change(mode, None, cx));
                cx.update_window(handle.into(), |_, window, cx| {
                    window.render_frame(cx);
                    let active_fill: Fill = cx.theme().list_active.into();
                    let rows = captured.borrow();
                    assert_eq!(
                        rows.active,
                        Some(active_fill),
                        "active destination must use theme.list_active in {mode:?} (collapsed={collapsed})"
                    );
                    assert_eq!(
                        rows.inactive, None,
                        "inactive destination must have no background fill in {mode:?} (collapsed={collapsed})"
                    );
                })
                .expect("window is open");
            }
        }
    }

    fn click_menu_item_by_label(cx: &mut TestAppContext, handle: AnyWindowHandle, scope: &'static str, label: &str) {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let center = window.within(scope).find_by_label(label).bounds().center();
            window.pointer_down(center, MouseButton::Left, cx);
            window.pointer_up(center, MouseButton::Left, cx);
        })
        .expect("window is open");
        cx.run_until_parked();
    }

    #[gpui::test]
    fn pin_unpin_reorder_and_persist_sidebar_shortcuts(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, sidebar, _server_state) = open_tools_sidebar(cx, SIDEBAR_WIDTH, px(700.));
        set_health(cx, &sidebar, "a", ConnectionHealth::Connected);

        let shortcuts_label = cx.read(|cx| i18n_sidebar(cx, "shortcuts_submenu").to_string());
        let monitor_label = cx.read(|cx| i18n_monitor(cx, "title").to_string());
        let reset_label = cx.read(|cx| i18n_sidebar(cx, "shortcuts_reset").to_string());
        let move_up_label = cx.read(|cx| i18n_sidebar(cx, "shortcut_move_up").to_string());
        let unpin_label = cx.read(|cx| i18n_sidebar(cx, "shortcut_unpin").to_string());

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("sidebar-tool-monitor").is_none());
            window.click(SIDEBAR_TOOL_ALL_ID, cx);
        })
        .expect("window is open");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let sub_center = window
                .within("popup-menu")
                .find_by_label(&shortcuts_label)
                .bounds()
                .center();
            window.pointer_move(sub_center, None, cx);
            window.render_frame(cx);
            assert!(window.within("submenu").try_find_by_label(&monitor_label).is_some());
        })
        .expect("window is open");

        click_menu_item_by_label(cx, handle, "submenu", &monitor_label);

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("sidebar-tool-monitor").is_some(),
                "Monitor should now be pinned in the sidebar"
            );
        })
        .expect("window is open");

        // Right-click Keys: Move up and Unpin from sidebar must both be disabled.
        cx.update_window(handle, |_, window, cx| {
            window.right_click(SIDEBAR_TOOL_KEYS_ID, cx);
        })
        .expect("window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.within("popup-menu").find_by_label(&move_up_label).disabled(),
                Some(true)
            );
            assert_eq!(
                window.within("popup-menu").find_by_label(&unpin_label).disabled(),
                Some(true)
            );
            window.press("escape", cx);
        })
        .expect("window is open");
        cx.run_until_parked();

        // Right-click Metrics -> Move up swaps it above Terminal.
        let (terminal_y_before, metrics_y_before) = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                (
                    window.find(SIDEBAR_TOOL_TERMINAL_ID).bounds().origin.y,
                    window.find(SIDEBAR_TOOL_METRICS_ID).bounds().origin.y,
                )
            })
            .expect("window is open");
        assert!(terminal_y_before < metrics_y_before);

        cx.update_window(handle, |_, window, cx| {
            window.right_click(SIDEBAR_TOOL_METRICS_ID, cx);
        })
        .expect("window is open");
        cx.run_until_parked();
        click_menu_item_by_label(cx, handle, "popup-menu", &move_up_label);

        let (terminal_y_after, metrics_y_after) = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                (
                    window.find(SIDEBAR_TOOL_TERMINAL_ID).bounds().origin.y,
                    window.find(SIDEBAR_TOOL_METRICS_ID).bounds().origin.y,
                )
            })
            .expect("window is open");
        assert!(
            metrics_y_after < terminal_y_after,
            "Metrics should now render above Terminal"
        );

        // Right-click Clients -> Unpin removes it from the sidebar.
        cx.update_window(handle, |_, window, cx| {
            window.right_click(SIDEBAR_TOOL_CLIENTS_ID, cx);
        })
        .expect("window is open");
        cx.run_until_parked();
        click_menu_item_by_label(cx, handle, "popup-menu", &unpin_label);

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(SIDEBAR_TOOL_CLIENTS_ID).is_none());
        })
        .expect("window is open");

        // Persisted config reloads the customized order & pins.
        let persisted = reload_persisted_app_state(cx);
        assert_eq!(
            persisted.sidebar_shortcuts(),
            vec![
                SidebarShortcut::Keys,
                SidebarShortcut::Panel(ServerView::Metrics),
                SidebarShortcut::Terminal,
                SidebarShortcut::Panel(ServerView::Slowlog),
                SidebarShortcut::Panel(ServerView::MemoryAnalysis),
                SidebarShortcut::Panel(ServerView::Monitor),
            ]
        );

        // Reset via context menu restores the default 6 shortcuts.
        cx.update_window(handle, |_, window, cx| {
            window.right_click(SIDEBAR_TOOL_METRICS_ID, cx);
        })
        .expect("window is open");
        cx.run_until_parked();
        click_menu_item_by_label(cx, handle, "popup-menu", &reset_label);

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("sidebar-tool-monitor").is_none());
            assert!(window.try_find(SIDEBAR_TOOL_CLIENTS_ID).is_some());
        })
        .expect("window is open");
        cx.read(|cx| {
            assert_eq!(
                cx.global::<ZedisGlobalStore>().read(cx).sidebar_shortcuts(),
                SidebarShortcut::DEFAULT_SHORTCUTS.to_vec()
            );
        });
    }

    #[gpui::test]
    fn unpinned_tool_shows_transient_active_row_and_returns_to_keys(cx: &mut TestAppContext) {
        init_ui(cx);

        for (collapsed, width) in [(false, SIDEBAR_WIDTH), (true, SIDEBAR_COLLAPSED_WIDTH)] {
            cx.update(|cx| {
                let current = cx.global::<ZedisGlobalStore>().read(cx).sidebar_collapsed();
                if current != collapsed {
                    update_app_state_and_save(cx, "toggle_for_unpinned_tool_test", |state, _| {
                        state.toggle_sidebar_collapsed();
                    });
                }
            });

            let (handle, sidebar, _server_state) = open_tools_sidebar(cx, width, px(700.));
            set_health(cx, &sidebar, "a", ConnectionHealth::Connected);

            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert!(
                    window.try_find("sidebar-tool-config").is_none(),
                    "unpinned Config starts hidden (collapsed={collapsed})"
                );
                assert_eq!(window.find(SIDEBAR_TOOL_KEYS_ID).selected(), Some(true));
            })
            .expect("window is open");

            // Open unpinned Config (simulating All tools… or Command Palette).
            cx.update(|cx| {
                cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                    store.update(cx, |state, cx| state.toggle_view(ServerView::Config, cx));
                });
            });
            cx.run_until_parked();

            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let config = window.find("sidebar-tool-config");
                let all_tools = window.find(SIDEBAR_TOOL_ALL_ID);
                assert_eq!(config.selected(), Some(true));
                assert_eq!(window.find(SIDEBAR_TOOL_KEYS_ID).selected(), Some(false));
                assert!(
                    config.bounds().origin.y < all_tools.bounds().origin.y,
                    "transient Config row must appear above All tools (collapsed={collapsed})"
                );
                if collapsed {
                    let bounds = config.bounds();
                    assert!(
                        (bounds.size.width - bounds.size.height).abs() < px(1.5),
                        "transient rail row must be square: {bounds:?}"
                    );
                    assert!(config.description().is_some(), "transient rail row needs tooltip");
                }
                window.click(SIDEBAR_TOOL_KEYS_ID, cx);
            })
            .expect("window is open");
            cx.run_until_parked();

            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find(SIDEBAR_TOOL_KEYS_ID).selected(), Some(true));
                assert!(
                    window.try_find("sidebar-tool-config").is_none(),
                    "returning to Keys must dismiss the transient Config row (collapsed={collapsed})"
                );
            })
            .expect("window is open");
        }
    }
}
