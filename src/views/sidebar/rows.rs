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

//! Server section, connection row, group header, and Home band rendering for [`ZedisSidebar`].

use super::look::{ListLook, sidebar_focus_button};
use super::menu::ServerMenu;
use super::navigation::{navigate_home, navigate_server};
use super::{
    SIDEBAR_ACTIVE_GROUP_ID, SIDEBAR_ADD_SERVER_ID, SIDEBAR_EMPTY_ADD_ID, SIDEBAR_EMPTY_ID, SIDEBAR_HOME_ITEM_ID,
    SIDEBAR_HOME_ROW_ID, SIDEBAR_LIST_ID, SidebarSection, SidebarServerEntry, ZedisSidebar, tools,
};
use crate::constants::editor_key_bar_height;
use crate::helpers::{get_mono_font_family, is_quiet_tag, resolve_tag_chip, resolve_tag_color, unique_monograms};
use crate::states::{
    ConnectionHealth, ZedisGlobalStore, account_is_read_only, i18n_servers, i18n_sidebar, i18n_status_bar,
    update_session_and_save,
};
use gpui::{
    AnyElement, App, ClickEvent, Context, FontWeight, Hsla, SharedString, Window, div, img, prelude::*, relative, rems,
};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable, StyledExt, ThemeStyled,
    button::{Button, ButtonVariants},
    empty::{Empty, EmptyContent, EmptyHeader, EmptyTitle},
    h_flex,
    label::Label,
    menu::ContextMenuExt,
    separator::Separator,
    tag::Tag,
    v_flex,
};
use std::collections::HashSet;

struct VisibleSection<'a> {
    section: &'a SidebarSection,
    entries: Vec<&'a SidebarServerEntry>,
    is_collapsed: bool,
}

struct SectionRowsRenderCtx<'a> {
    is_match_route: bool,
    named_groups: &'a [String],
    ungrouped_label: &'a SharedString,
    monograms: &'a mut std::vec::IntoIter<String>,
    rows: &'a mut Vec<AnyElement>,
    look: &'a ListLook,
}

impl ZedisSidebar {
    fn render_section_server_rows(
        &self,
        section: &SidebarSection,
        entries: &[&SidebarServerEntry],
        ctx: &mut SectionRowsRenderCtx<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sidebar = cx.entity().downgrade();
        for &server in entries {
            let entry = server.clone();
            let is_current = ctx.is_match_route && entry.id == self.state.server_id;
            let health = self.state.health.get(entry.id.as_ref()).copied().unwrap_or_default();
            let shows_tools =
                is_current && matches!(health, ConnectionHealth::Connected | ConnectionHealth::Reconnecting);
            let monogram: SharedString = if ctx.look.sidebar_collapsed {
                ctx.monograms.next().unwrap_or_else(|| "?".to_string()).into()
            } else {
                SharedString::default()
            };
            let server_id = entry.id.clone();
            let is_menu_open = self.state.menu_open.as_ref() == Some(&server_id);
            let menu = ServerMenu {
                sidebar: sidebar.clone(),
                id: server_id,
                group: section.group.clone(),
                groups: ctx.named_groups.to_vec(),
                ungrouped: ctx.ungrouped_label.clone(),
                link: match health {
                    ConnectionHealth::Connected | ConnectionHealth::Reconnecting => Some(true),
                    ConnectionHealth::Offline => Some(false),
                    ConnectionHealth::Unknown => None,
                },
            };

            let row = server_row(
                ServerRowInput {
                    entry,
                    is_current,
                    shows_tools,
                    is_menu_open,
                    health,
                    monogram,
                    menu,
                    look: ctx.look,
                },
                window,
                cx,
            );

            if shows_tools {
                let active_server_state = self
                    .server_state
                    .clone()
                    .filter(|state| server.id == state.read(cx).server_id());
                #[cfg(test)]
                let test_features = self.test_features_override.clone();
                #[cfg(not(test))]
                let test_features = None;
                let tools_list =
                    tools::render_active_server_tools(active_server_state, test_features, ctx.look, window, cx);
                ctx.rows.push(active_server_group(row, tools_list, ctx.look));
            } else {
                ctx.rows.push(row);
            }
        }
    }

    fn render_empty_server_list(look: &ListLook, cx: &App) -> AnyElement {
        let can_add = !account_is_read_only();
        div()
            .id(SIDEBAR_EMPTY_ID)
            .test_support()
            .mx_2()
            .mt_3()
            .px_2()
            .child(
                Empty::new()
                    .p_2()
                    .header(
                        EmptyHeader::new().title(
                            EmptyTitle::new().child(
                                Label::new(i18n_servers(cx, "empty_title"))
                                    .text_xs()
                                    .text_color(look.muted_fg),
                            ),
                        ),
                    )
                    .when(can_add, |this| {
                        this.content(
                            EmptyContent::new().child(
                                Button::new(SIDEBAR_EMPTY_ADD_ID)
                                    .outline()
                                    .small()
                                    .max_w_full()
                                    .icon(IconName::Plus)
                                    .label(i18n_sidebar(cx, "add_connection"))
                                    .on_click(|_, _window, cx| {
                                        cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                                            store.update(cx, |state, cx| state.new_server(cx));
                                        });
                                    }),
                            ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn visible_sections<'a>(&'a self, filter_query: &str, cx: &App) -> (Vec<VisibleSection<'a>>, bool) {
        let hide_single_ungrouped = self.state.sections.len() == 1 && self.state.sections[0].group.is_none();
        let allow_collapse = !hide_single_ungrouped && filter_query.is_empty();
        let global_store_ref = cx.global::<ZedisGlobalStore>().read(cx);
        let collapsed_keys: HashSet<&str> = self
            .state
            .sections
            .iter()
            .filter(|s| global_store_ref.is_server_group_collapsed(&s.key))
            .map(|s| s.key.as_str())
            .collect();

        let visible = self
            .state
            .sections
            .iter()
            .filter_map(|section| {
                let entries: Vec<&SidebarServerEntry> = section
                    .servers
                    .iter()
                    .filter(|entry| entry.matches_filter(section.group.as_deref(), filter_query))
                    .collect();
                if entries.is_empty() && !filter_query.is_empty() {
                    return None;
                }
                let is_collapsed = allow_collapse && collapsed_keys.contains(section.key.as_str());
                Some(VisibleSection {
                    section,
                    entries,
                    is_collapsed,
                })
            })
            .collect();
        (visible, hide_single_ungrouped)
    }

    fn render_no_filter_matches(look: &ListLook, cx: &App) -> AnyElement {
        h_flex()
            .mx_2()
            .mt_3()
            .px_2()
            .justify_center()
            .child(
                Label::new(i18n_servers(cx, "no_matching_connections"))
                    .text_xs()
                    .text_color(look.muted_fg),
            )
            .into_any_element()
    }

    /// Render the scrollable server list including grouped connection rows.
    pub(super) fn render_server_list(
        &self,
        is_match_route: bool,
        filter_query: &str,
        look: &ListLook,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ungrouped_label = i18n_servers(cx, "ungrouped_label");
        let sidebar_collapsed = look.sidebar_collapsed;

        let mut named_groups: Vec<String> = Vec::new();
        for group in self.state.sections.iter().filter_map(|section| section.group.clone()) {
            if !named_groups.contains(&group) {
                named_groups.push(group);
            }
        }

        let (visible_sections, hide_single_ungrouped) = self.visible_sections(filter_query, cx);
        let mut monograms = if sidebar_collapsed {
            unique_monograms(
                visible_sections
                    .iter()
                    .filter(|vs| !vs.is_collapsed)
                    .flat_map(|vs| vs.entries.iter().map(|entry| entry.name.as_ref())),
            )
            .into_iter()
        } else {
            Vec::new().into_iter()
        };

        let mut rows: Vec<AnyElement> = Vec::new();
        let mut render_ctx = SectionRowsRenderCtx {
            is_match_route,
            named_groups: &named_groups,
            ungrouped_label: &ungrouped_label,
            monograms: &mut monograms,
            rows: &mut rows,
            look,
        };
        for (section_idx, vs) in visible_sections.iter().enumerate() {
            let show_header = !sidebar_collapsed && !hide_single_ungrouped;
            if show_header {
                render_ctx.rows.push(group_header(
                    vs.section,
                    vs.entries.len(),
                    vs.is_collapsed,
                    &ungrouped_label,
                    look,
                    window,
                    cx,
                ));
            } else if sidebar_collapsed && section_idx > 0 {
                render_ctx.rows.push(
                    Separator::horizontal()
                        .mx_2()
                        .my_1()
                        .color(look.divider_color)
                        .into_any_element(),
                );
            }

            if vs.is_collapsed {
                if sidebar_collapsed {
                    let has_active = is_match_route && vs.entries.iter().any(|entry| entry.id == self.state.server_id);
                    render_ctx.rows.push(rail_collapsed_group_button(
                        vs.section,
                        vs.entries.len(),
                        &ungrouped_label,
                        has_active,
                        look,
                        window,
                        cx,
                    ));
                }
            } else {
                self.render_section_server_rows(vs.section, &vs.entries, &mut render_ctx, window, cx);
            }
        }

        if self.state.sections.is_empty() && !sidebar_collapsed {
            rows.push(Self::render_empty_server_list(look, cx));
        } else if visible_sections.is_empty() && !filter_query.is_empty() && !sidebar_collapsed {
            rows.push(Self::render_no_filter_matches(look, cx));
        }

        v_flex()
            .id(SIDEBAR_LIST_ID)
            .size_full()
            .pb_2()
            .overflow_y_scrollbar()
            .children(rows)
    }

    /// Fixed-height top band aligned with the editor key bar containing Home.
    pub(super) fn home_band(
        &self,
        is_home_current: bool,
        look: &ListLook,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let sidebar_collapsed = look.sidebar_collapsed;
        let home_tooltip = i18n_sidebar(cx, "home");
        let mark = if cx.theme().is_dark() {
            self.logo_light.clone()
        } else {
            self.logo.clone()
        };
        let label_color = if is_home_current {
            look.list_active_fg
        } else {
            look.row_fg
        };

        let home_button = sidebar_focus_button(
            SIDEBAR_HOME_ITEM_ID,
            home_tooltip.clone(),
            is_home_current,
            false,
            look,
            window,
            cx,
        )
        .aria_selected(is_home_current)
        .on_click(move |e: &ClickEvent, _window, cx| navigate_home(is_home_current, e.modifiers(), cx));

        let home_control = if sidebar_collapsed {
            let tip = home_tooltip.clone();
            div().flex_1().flex().items_center().justify_center().child(
                home_button
                    .size_7()
                    .justify_center()
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(img(mark).flex_none().size(rems(1.125))),
            )
        } else {
            div().flex_1().min_w_0().flex().items_center().child(
                home_button.w_full().h_7().px_2().justify_start().child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .child(img(mark).flex_none().size(rems(1.125)))
                        .child(
                            Label::new(SharedString::from("ZEDIS"))
                                .text_sm()
                                .font_semibold()
                                .text_color(label_color)
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .flex_1()
                                .min_w_0(),
                        ),
                ),
            )
        };

        let show_add_button = !sidebar_collapsed && !account_is_read_only();
        let add_tooltip = i18n_sidebar(cx, "add_connection");

        h_flex()
            .id(SIDEBAR_HOME_ROW_ID)
            .mx_2()
            .h(editor_key_bar_height(window.rem_size()))
            .items_center()
            .gap_1()
            .child(home_control)
            .when(show_add_button, |this| {
                this.child(
                    Button::new(SIDEBAR_ADD_SERVER_ID)
                        .ghost()
                        .small()
                        .flex_none()
                        .icon(IconName::Plus)
                        .tooltip(add_tooltip)
                        .on_click(|_, _window, cx| {
                            cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                                store.update(cx, |state, cx| state.new_server(cx));
                            });
                        }),
                )
            })
            .border_b_1()
            .border_color(look.divider_color)
            .into_any_element()
    }
}

struct ServerRowInput<'a> {
    entry: SidebarServerEntry,
    is_current: bool,
    shows_tools: bool,
    is_menu_open: bool,
    health: ConnectionHealth,
    monogram: SharedString,
    menu: ServerMenu,
    look: &'a ListLook,
}

pub(super) struct ResolvedServerRow<'a> {
    pub(super) item_id: SharedString,
    pub(super) server_id: SharedString,
    pub(super) name: SharedString,
    pub(super) tag: SharedString,
    pub(super) tooltip_text: SharedString,
    pub(super) monogram: SharedString,
    pub(super) is_current: bool,
    pub(super) shows_tools: bool,
    pub(super) is_menu_open: bool,
    pub(super) tag_chip: Option<(Hsla, Hsla)>,
    pub(super) tag_dot: Option<Hsla>,
    pub(super) health_color: Option<Hsla>,
    pub(super) look: &'a ListLook,
}

/// Render a single connection row (expanded pill or collapsed monogram + status dot).
fn server_row(input: ServerRowInput<'_>, window: &mut Window, cx: &mut App) -> AnyElement {
    let ServerRowInput {
        entry,
        is_current,
        shows_tools,
        is_menu_open,
        health,
        monogram,
        menu,
        look,
    } = input;
    let tooltip_text: SharedString = if entry.tag.is_empty() {
        entry.name.clone()
    } else {
        SharedString::from(format!("{} · {}", entry.name, entry.tag))
    };
    let quiet = is_quiet_tag(entry.tag_color_key.as_deref());
    let tag_chip = (!quiet && !entry.tag.is_empty())
        .then(|| resolve_tag_chip(entry.tag_color_key.as_deref(), look.dark))
        .flatten();
    let tag_dot = (!quiet)
        .then(|| resolve_tag_color(entry.tag_color_key.as_deref()))
        .flatten();
    let health_color = match health {
        ConnectionHealth::Connected => Some(look.connected_color),
        ConnectionHealth::Reconnecting => Some(look.reconnecting_color),
        ConnectionHealth::Offline => Some(look.offline_color),
        ConnectionHealth::Unknown => None,
    };

    let health_label = match health {
        ConnectionHealth::Connected => Some(i18n_status_bar(cx, "conn_connected")),
        ConnectionHealth::Reconnecting => Some(i18n_status_bar(cx, "conn_reconnecting")),
        ConnectionHealth::Offline => Some(i18n_status_bar(cx, "conn_offline")),
        ConnectionHealth::Unknown => None,
    };
    let endpoint = entry.endpoint.clone();
    let status_line: Option<SharedString> = match (endpoint.is_empty(), health_label) {
        (false, Some(status)) => Some(format!("{endpoint} · {status}").into()),
        (false, None) => Some(endpoint),
        (true, Some(status)) => Some(status),
        (true, None) => None,
    };

    let item_id = SharedString::from(format!("sidebar-srv-{}", entry.id));
    let wrap_id = SharedString::from(format!("sidebar-srv-w-{}", entry.id));
    let resolved = ResolvedServerRow {
        item_id,
        server_id: entry.id,
        name: entry.name,
        tag: entry.tag,
        tooltip_text: tooltip_text.clone(),
        monogram,
        is_current,
        shows_tools,
        is_menu_open,
        tag_chip,
        tag_dot,
        health_color,
        look,
    };
    let server_id = resolved.server_id.clone();
    let button = if look.sidebar_collapsed {
        rail_monogram_button(&resolved, window, cx)
    } else {
        expanded_server_button(&resolved, window, cx)
    }
    .on_click(move |e: &ClickEvent, _window, cx| navigate_server(&server_id, is_current, e.modifiers(), cx));

    let wrap = if look.sidebar_collapsed {
        h_flex()
            .id(wrap_id)
            .w_full()
            .when(!shows_tools, |this| this.my_0p5())
            .justify_center()
    } else if shows_tools {
        div().id(wrap_id).w_full().min_w_0()
    } else {
        div().id(wrap_id).mx_2()
    };

    wrap.child(button)
        .when(!is_menu_open, |this| {
            let name = tooltip_text;
            let hint = look.new_tab_hint.clone();
            let dup_hint = look.dup_tab_hint.clone();
            let status_line = status_line.clone();
            this.tooltip(move |window, cx| {
                let name = name.clone();
                let hint = hint.clone();
                let dup_hint = dup_hint.clone();
                let status_line = status_line.clone();
                Tooltip::element(move |_window, cx| {
                    let muted = cx.theme().muted_foreground;
                    v_flex()
                        .gap_0p5()
                        .child(name.clone())
                        .when_some(status_line.clone(), |this, line| {
                            this.child(div().text_xs().text_color(muted).child(line))
                        })
                        .child(div().text_xs().text_color(muted).child(hint.clone()))
                        .child(div().text_xs().text_color(muted).child(dup_hint.clone()))
                })
                .build(window, cx)
            })
        })
        .context_menu(move |popup, window, cx| menu.build(popup, window, cx))
        .into_any_element()
}

fn active_server_group(header_row: AnyElement, tools_list: AnyElement, look: &ListLook) -> AnyElement {
    let card = v_flex()
        .id(SIDEBAR_ACTIVE_GROUP_ID)
        .test_support()
        .mx_2()
        .my_1p5()
        .min_w_0()
        .rounded(look.group_radius)
        .bg(look.active_group_bg)
        .border_1()
        .border_color(look.active_group_border);

    if look.sidebar_collapsed {
        card.py_1p5()
            .items_center()
            .child(header_row)
            .child(Separator::horizontal().mx_1p5().my_1().color(look.divider_color))
            .child(tools_list)
            .into_any_element()
    } else {
        card.p_1()
            .gap_0p5()
            .child(header_row)
            .child(tools_list)
            .into_any_element()
    }
}

pub(super) fn rail_monogram_button(row: &ResolvedServerRow<'_>, window: &mut Window, cx: &mut App) -> BaseButton {
    let look = row.look;
    let icon_color = if row.is_current {
        look.accent_color
    } else {
        look.muted_fg
    };
    let show_selected_fill = row.is_current && !row.shows_tools;
    let dot_ring = if row.shows_tools {
        look.active_group_bg
    } else {
        look.dot_ring_color
    };

    sidebar_focus_button(
        row.item_id.clone(),
        row.tooltip_text.clone(),
        show_selected_fill,
        row.is_menu_open,
        look,
        window,
        cx,
    )
    .aria_selected(row.is_current)
    .size_7()
    .flex_none()
    .justify_center()
    .child(
        Label::new(row.monogram.clone())
            .text_xs()
            .font_family(get_mono_font_family())
            .font_weight(FontWeight::BOLD)
            .text_color(icon_color),
    )
    .when_some(row.tag_dot, |this, color| {
        this.child(
            div()
                .absolute()
                .top_0()
                .right_0()
                .size(rems(0.5))
                .rounded_full_style(cx)
                .bg(color)
                .border_2()
                .border_color(dot_ring),
        )
    })
    .when_some(row.health_color, |this, color| {
        this.child(
            div()
                .absolute()
                .bottom_0()
                .right_0()
                .size(rems(0.5))
                .rounded_full_style(cx)
                .bg(color)
                .border_2()
                .border_color(dot_ring),
        )
    })
}

pub(super) fn expanded_server_button(row: &ResolvedServerRow<'_>, window: &mut Window, cx: &mut App) -> BaseButton {
    let look = row.look;
    let icon_color = if row.is_current {
        look.accent_color
    } else {
        look.muted_fg
    };
    let name_color = if row.is_current {
        look.list_active_fg
    } else {
        look.row_fg
    };
    let show_selected_fill = row.is_current && !row.shows_tools;

    sidebar_focus_button(
        row.item_id.clone(),
        row.tooltip_text.clone(),
        show_selected_fill,
        row.is_menu_open,
        look,
        window,
        cx,
    )
    .aria_selected(row.is_current)
    .w_full()
    .h_8()
    .when(row.shows_tools, |this| this.pl_2p5().pr_1())
    .when(!row.shows_tools, |this| this.pl_3p5().pr_2())
    .justify_start()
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
                    .child(Icon::new(IconName::Database).small().text_color(icon_color)),
            )
            .child(
                Label::new(row.name.clone())
                    .text_xs()
                    .when(row.is_current, |l| l.font_semibold())
                    .text_color(name_color)
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .flex_1()
                    .min_w_0(),
            )
            .when_some(row.tag_chip, |this, (bg, fg)| {
                this.child(
                    Tag::custom(bg, fg, bg)
                        .small()
                        .flex_none()
                        .px_1()
                        .py_px()
                        .rounded(look.radius * 0.5)
                        .child(
                            Label::new(row.tag.clone())
                                .text_xs()
                                .font_semibold()
                                .line_height(relative(1.15))
                                .text_color(fg),
                        ),
                )
            })
            .when_some(row.health_color, |this, color| {
                this.child(div().flex_none().size(rems(0.4375)).rounded_full_style(cx).bg(color))
            }),
    )
}

/// Group section header aligned with the Home brand spine, keyboard-accessible.
fn group_header(
    section: &SidebarSection,
    count: usize,
    is_collapsed: bool,
    ungrouped_label: &SharedString,
    look: &ListLook,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let header_label = match &section.group {
        Some(g) => SharedString::from(g.clone()),
        None => ungrouped_label.clone(),
    };
    let count_label = SharedString::from(count.to_string());
    let chevron = if is_collapsed {
        IconName::ChevronRight
    } else {
        IconName::ChevronDown
    };
    let toggle_key = section.key.clone();
    let header_id = SharedString::from(format!("sidebar-grp-h-{}", section.key));
    let mono: SharedString = get_mono_font_family().into();

    sidebar_focus_button(header_id, header_label.clone(), false, false, look, window, cx)
        .aria_expanded(!is_collapsed)
        .mx_2()
        .mt_1()
        .px_2()
        .h_6()
        .gap_1p5()
        .justify_start()
        .child(Icon::new(chevron).xsmall().text_color(look.muted_fg))
        .child(
            Label::new(header_label)
                .text_xs()
                .text_color(look.muted_fg)
                .whitespace_nowrap()
                .text_ellipsis()
                .flex_1()
                .min_w_0(),
        )
        .when(is_collapsed, |this| {
            this.child(
                Label::new(count_label)
                    .text_xs()
                    .font_family(mono)
                    .text_color(look.muted_fg),
            )
        })
        .on_click(move |_, _window, cx| {
            let key = toggle_key.clone();
            update_session_and_save(cx, "toggle_server_group_collapsed", move |state, _| {
                state.toggle_server_group_collapsed(&key);
            });
        })
        .into_any_element()
}

/// Compact group toggle rendered in the 52px rail for a collapsed server group.
fn rail_collapsed_group_button(
    section: &SidebarSection,
    count: usize,
    ungrouped_label: &SharedString,
    has_active_server: bool,
    look: &ListLook,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let group_label = section.group.as_deref().unwrap_or(ungrouped_label.as_ref());
    let tooltip_text: SharedString = format!("{group_label} ({count})").into();
    let count_label = SharedString::from(count.to_string());
    let toggle_key = section.key.clone();
    let header_id = SharedString::from(format!("sidebar-grp-h-{}", section.key));
    let wrap_id = SharedString::from(format!("sidebar-grp-w-{}", section.key));
    let mono: SharedString = get_mono_font_family().into();
    let fg_color = if has_active_server {
        look.accent_color
    } else {
        look.muted_fg
    };
    let tip = tooltip_text.clone();

    let button = sidebar_focus_button(header_id, tooltip_text, false, false, look, window, cx)
        .aria_expanded(false)
        .min_w_7()
        .h_7()
        .px_1()
        .justify_center()
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(
            h_flex()
                .items_center()
                .justify_center()
                .gap_0p5()
                .child(Icon::new(IconName::ChevronRight).xsmall().text_color(fg_color))
                .child(Label::new(count_label).text_xs().font_family(mono).text_color(fg_color)),
        )
        .on_click(move |_, _window, cx| {
            let key = toggle_key.clone();
            update_session_and_save(cx, "toggle_server_group_collapsed", move |state, _| {
                state.toggle_server_group_collapsed(&key);
            });
        });

    h_flex()
        .id(wrap_id)
        .w_full()
        .my_0p5()
        .justify_center()
        .child(button)
        .into_any_element()
}
