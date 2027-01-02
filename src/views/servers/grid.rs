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

//! Toolbar, group sections, and connection cards for `ZedisServers`.

use super::*;
use crate::states::{get_metrics_cache, update_session_and_save};
use crate::views::{ServerMenuActionBuilders, ServerMenuOptions, populate_server_context_menu};
use gpui::{ClickEvent, rems};

/// Width of the toolbar search input in `rems` so it scales with UI font size.
const SEARCH_INPUT_WIDTH_REMS: f32 = 17.5;

/// What every card on the page is drawn with, worked out once a render.
pub(super) struct PageLook {
    /// Whether this account may change an entry: a read-only bridge
    /// account may not.
    pub(super) may_change: bool,
    /// Hide the section header when every visible server is in a single ungrouped bucket.
    pub(super) hide_ungrouped_header: bool,
    pub(super) sort: ServerSort,
    pub(super) cols: u16,
    pub(super) bg: Hsla,
    pub(super) dark: bool,
    pub(super) locale: String,
    pub(super) subtitle_font: String,
    pub(super) update_tooltip: SharedString,
    pub(super) move_up_tooltip: SharedString,
    pub(super) move_down_tooltip: SharedString,
    pub(super) ungrouped_label: SharedString,
    pub(super) named_groups: Vec<String>,
}

const CARD_MENU_ACTIONS: ServerMenuActionBuilders = ServerMenuActionBuilders {
    open: |id| Box::new(ServersCardAction::Open(id)),
    open_in_new_tab: |id| Box::new(ServersCardAction::OpenInNewTab(id)),
    edit: |id| Box::new(ServersCardAction::Edit(id)),
    clone: |id| Box::new(ServersCardAction::Clone(id)),
    diagnose: |id| Box::new(ServersCardAction::Diagnose(id)),
    export: |id| Box::new(ServersCardAction::Export(id)),
    move_to_group: |id, group| Box::new(ServersCardAction::MoveToGroup { id, group }),
    move_to_new_group: |id| Box::new(ServersCardAction::MoveToNewGroup(id)),
    disconnect: None,
    reconnect: None,
    delete: |id| Box::new(ServersCardAction::Delete(id)),
};

impl ZedisServers {
    /// The toolbar: "Connections" and how many, the search box, the
    /// order, and New / Import / Export.
    pub(super) fn toolbar(
        &self,
        all_servers: &[RedisServer],
        sort: ServerSort,
        may_change: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let muted_fg = cx.theme().muted_foreground;
        h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .pt_1()
            .px_1()
            .pb_3()
            // Full-width divider under the toolbar (design).
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .flex_none()
                    .child(
                        Label::new(i18n_servers(cx, "connections"))
                            .font_semibold()
                            .text_color(cx.theme().foreground),
                    )
                    .child(
                        Tag::secondary().small().rounded_full().px_1p5().py_0().child(
                            Label::new(SharedString::from(all_servers.len().to_string()))
                                .text_xs()
                                .text_color(muted_fg),
                        ),
                    ),
            )
            .child(
                Input::new(&self.search_state)
                    .w(rems(SEARCH_INPUT_WIDTH_REMS))
                    .min_w(rems(11.0))
                    .flex_shrink(1.0)
                    .prefix(Icon::new(IconName::Search).text_color(muted_fg)),
            )
            // Order selector — sorts the cards inside each group. Sits with the
            // search box because both narrow/arrange the same list.
            .child({
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                let sort_mode = i18n_servers(cx, sort.i18n_key());
                let sort_label: SharedString =
                    t!("servers.sort_button", mode = sort_mode.as_ref(), locale = &locale).into();
                Button::new("servers-toolbar-sort")
                    .outline()
                    .icon(IconName::SortAscending)
                    .tooltip(i18n_servers(cx, "sort_tooltip"))
                    .label(sort_label)
                    .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _window, _cx| {
                        let mut menu = menu;
                        for option in ServerSort::ALL {
                            let id: SharedString = option.as_str().into();
                            let label_key = option.i18n_key();
                            menu = menu.menu_element_with_check(
                                sort == option,
                                Box::new(ServersToolbarAction::SetSort(id)),
                                move |_, cx| Label::new(i18n_servers(cx, label_key)),
                            );
                        }
                        menu
                    })
            })
            // Spacer pushes the action buttons to the right edge while the
            // search box keeps a consistent rem-scaled width.
            .child(div().flex_1())
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .flex_none()
                    .when(may_change, |actions| {
                        actions
                            .child(
                                Button::new(SERVERS_TOOLBAR_ADD_ID)
                                    .primary()
                                    .icon(IconName::Plus)
                                    .label(i18n_servers(cx, "toolbar_new"))
                                    .on_click(cx.listener(move |_this, _, window, cx| {
                                        open_server_form_dialog(
                                            &RedisServer {
                                                port: DEFAULT_REDIS_PORT,
                                                ..Default::default()
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("servers-toolbar-import")
                                    .outline()
                                    .icon(IconName::Upload)
                                    .label(i18n_servers(cx, "toolbar_import"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.import_server_dialog(window, cx);
                                    })),
                            )
                    })
                    .child(
                        Button::new("servers-toolbar-export")
                            .outline()
                            .icon(IconName::ExternalLink)
                            .label(i18n_servers(cx, "toolbar_export"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.export_servers_dialog(window, cx);
                            })),
                    ),
            )
    }
}

/// One group's section: its header, which opens and closes it, and the
/// grid of its cards.
pub(super) fn group_section(
    look: &PageLook,
    group_label: &Option<String>,
    group_servers: &[RedisServer],
    last_used: &HashMap<String, i64>,
    window: &mut Window,
    cx: &mut Context<ZedisServers>,
) -> AnyElement {
    let &PageLook {
        cols,
        hide_ungrouped_header,
        ref ungrouped_label,
        ..
    } = look;
    let group_name = match group_label {
        Some(g) => SharedString::from(g.clone()),
        None => ungrouped_label.clone(),
    };
    let group_count = SharedString::from(group_servers.len().to_string());
    let group_key = group_label.as_deref().unwrap_or("__none__").to_string();
    let show_header = !(hide_ungrouped_header && group_label.is_none());
    let is_collapsed = show_header
        && cx
            .global::<ZedisGlobalStore>()
            .read(cx)
            .is_server_group_collapsed(&group_key);
    let toggle_key = group_key.clone();
    let section_id = SharedString::from(format!("servers-group-{group_key}"));
    // Skip building the (listener-heavy) cards entirely when the group is
    // collapsed — card element IDs track each server's domain ID directly.
    let cards: Vec<gpui::AnyElement> = if is_collapsed {
        Vec::new()
    } else {
        group_servers
            .iter()
            .enumerate()
            .map(|(in_group_index, server)| server_card(look, group_servers, in_group_index, server, last_used, cx))
            .collect()
    };
    let chevron = if is_collapsed {
        IconName::ChevronRight
    } else {
        IconName::ChevronDown
    };
    let hover_bg = cx.theme().list_hover;
    let radius = cx.theme().radius;
    v_flex()
        .id(section_id)
        .gap_2()
        .w_full()
        .when(show_header, |this| {
            this.child(
                // Group header lines up flush with the grid's left edge.
                // Whole header row toggles collapse on click / Enter / Space.
                focus_button(
                    SharedString::from(format!("group-header-{group_key}")),
                    group_name.clone(),
                    window,
                    cx,
                )
                .aria_expanded(!is_collapsed)
                .w_full()
                .justify_start()
                .gap_2()
                .h(rems(1.5))
                .rounded(radius)
                .hover(move |s| s.bg(hover_bg))
                .child(Icon::new(chevron).text_color(cx.theme().muted_foreground))
                .child(Label::new(group_name).text_sm().text_color(cx.theme().muted_foreground))
                // Count as a theme-colored pill badge —
                // same chip language as the sidebar tag
                // chips, adapts to light/dark via theme
                // tokens.
                .child(
                    Tag::secondary().small().rounded_full().px_1p5().py_0().child(
                        Label::new(group_count)
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    ),
                )
                // Divider line trailing the group label out to the
                // right edge (design).
                .child(Separator::horizontal().flex_1())
                .on_click(cx.listener(move |_this, _, _window, cx| {
                    let key = toggle_key.clone();
                    update_session_and_save(cx, "toggle_server_group_collapsed", move |state, _| {
                        state.toggle_server_group_collapsed(&key);
                    });
                })),
            )
        })
        .when(!is_collapsed, |this| {
            this.child(div().grid().grid_cols(cols).gap_2().w_full().children(cards))
        })
        .into_any_element()
}

/// Reorder ↑/↓ ghost buttons when Manual sort is active within a multi-server group.
fn build_reorder_actions(
    look: &PageLook,
    group_servers: &[RedisServer],
    in_group_index: usize,
    server_id: &str,
    cx: &Context<ZedisServers>,
) -> Vec<Button> {
    if !look.may_change || group_servers.len() <= 1 || look.sort != ServerSort::Manual {
        return Vec::new();
    }
    let is_first = in_group_index == 0;
    let is_last = in_group_index + 1 == group_servers.len();
    let move_up = in_group_index
        .checked_sub(1)
        .and_then(|above| group_servers.get(above))
        .map(|above| (server_id.to_string(), above.id.clone()));
    let move_down = group_servers
        .get(in_group_index + 1)
        .map(|below| (server_id.to_string(), below.id.clone()));

    vec![
        Button::new(SharedString::from(format!("servers-card-action-up-{server_id}")))
            .ghost()
            .xsmall()
            .tooltip(look.move_up_tooltip.clone())
            .icon(IconName::ChevronUp)
            .disabled(is_first)
            .on_click(cx.listener(move |_this, _, _window, cx| {
                cx.stop_propagation();
                let Some((id, neighbor)) = move_up.clone() else {
                    return;
                };
                cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                    store.update(cx, |state, cx| {
                        state.reorder_server(&id, &neighbor, cx);
                    });
                });
            })),
        Button::new(SharedString::from(format!("servers-card-action-down-{server_id}")))
            .ghost()
            .xsmall()
            .tooltip(look.move_down_tooltip.clone())
            .icon(IconName::ChevronDown)
            .disabled(is_last)
            .on_click(cx.listener(move |_this, _, _window, cx| {
                cx.stop_propagation();
                let Some((id, neighbor)) = move_down.clone() else {
                    return;
                };
                cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                    store.update(cx, |state, cx| {
                        state.reorder_server(&id, &neighbor, cx);
                    });
                });
            })),
    ]
}

/// Status latency dot, TLS/SSH/Read-only flags, and relative usage/edit timestamp.
fn build_card_meta(look: &PageLook, server: &RedisServer, last_used_at: Option<i64>, cx: &App) -> Option<AnyElement> {
    let muted = cx.theme().muted_foreground;
    let green = cx.theme().green;
    let live_metrics = get_metrics_cache().latest_metrics(&server.id);
    let updated_at = server
        .updated_at
        .as_deref()
        .map(|s| s.substring(0, UPDATED_AT_SUBSTRING_LENGTH).to_string())
        .unwrap_or_default();
    let time_part: Option<(SharedString, SharedString)> = match last_used_at {
        Some(at) => Some((
            SharedString::from(format_last_used(at, &look.locale)),
            SharedString::from(format_unix_secs(at).unwrap_or_default()),
        )),
        None if !updated_at.is_empty() => Some((
            format_updated_relative(server.updated_at.as_deref().unwrap_or_default(), &look.locale).into(),
            t!("servers.updated_at_label", date = updated_at, locale = &look.locale)
                .to_string()
                .into(),
        )),
        None if live_metrics.is_none() => Some((i18n_servers(cx, "never_connected"), SharedString::default())),
        None => None,
    };

    let mut flags: Vec<SharedString> = Vec::new();
    if server.tls.unwrap_or(false) {
        flags.push(i18n_common(cx, "tls"));
    }
    if server.is_ssh_tunnel() {
        flags.push(SharedString::from("SSH"));
    }
    if server.readonly.unwrap_or(false) {
        flags.push(i18n_servers(cx, "writes_readonly"));
    }

    let mut meta_row = h_flex().items_center().gap_1p5();
    let mut has_leading = false;
    if let Some(metrics) = live_metrics {
        meta_row = meta_row
            .child(div().size(px(6.)).rounded_full().bg(green).flex_none())
            .child(
                Label::new(format!("{}ms", metrics.latency_ms))
                    .text_xs()
                    .font_family(look.subtitle_font.clone())
                    .text_color(muted),
            );
        has_leading = true;
    }
    for (flag_ix, flag) in flags.into_iter().enumerate() {
        if has_leading {
            meta_row = meta_row.child(
                Label::new("·")
                    .id(("servers-card-flag-sep", flag_ix))
                    .text_xs()
                    .text_color(muted),
            );
        }
        meta_row = meta_row.child(
            Label::new(flag)
                .id(("servers-card-flag", flag_ix))
                .text_xs()
                .text_color(muted),
        );
        has_leading = true;
    }
    if let Some((relative, tip)) = time_part {
        if has_leading {
            meta_row = meta_row.child(Label::new("·").text_xs().text_color(muted));
        }
        let updated_node = div()
            .id(SharedString::from(format!("servers-card-updated-{}", server.id)))
            .child(Label::new(relative).text_xs().text_color(muted))
            .when(!tip.is_empty(), |this| {
                this.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            });
        meta_row = meta_row.child(updated_node);
    }
    Some(meta_row.into_any_element())
}

/// Trailing Edit button + "⋯" dropdown actions on a server card.
fn build_card_footer_actions(look: &PageLook, server: &RedisServer, cx: &Context<ZedisServers>) -> impl IntoElement {
    let server_key = &server.id;
    let may_change = look.may_change;
    let edit_server = server.clone();
    let more_id: SharedString = server.id.clone().into();
    h_flex()
        .id(SharedString::from(format!("servers-card-footer-actions-{server_key}")))
        .items_center()
        .gap_1()
        .on_click(|_, _, cx| cx.stop_propagation())
        .when(may_change, |actions| {
            actions.child(
                Button::new(SharedString::from(format!("servers-card-edit-{server_key}")))
                    .ghost()
                    .xsmall()
                    .tooltip(look.update_tooltip.clone())
                    .icon(IconName::FilePenLine)
                    .on_click(cx.listener(move |_this, _, window, cx| {
                        cx.stop_propagation();
                        open_server_form_dialog(&edit_server, window, cx);
                    })),
            )
        })
        .child(
            Button::new(SharedString::from(format!("servers-card-more-{server_key}")))
                .ghost()
                .xsmall()
                .tooltip(i18n_key_tree(cx, "more_tooltip"))
                .icon(IconName::Ellipsis)
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _window, cx| {
                    let clone_id = more_id.clone();
                    let exp_id = more_id.clone();
                    let del_id = more_id.clone();
                    menu.when(may_change, |menu| {
                        menu.menu_element_with_icon(
                            Icon::new(IconName::Copy),
                            Box::new(ServersCardAction::Clone(clone_id)),
                            |_, cx| Label::new(i18n_servers(cx, "clone_tooltip")),
                        )
                    })
                    .menu_element_with_icon(
                        Icon::new(IconName::ExternalLink),
                        Box::new(ServersCardAction::Export(exp_id)),
                        |_, cx| Label::new(i18n_servers(cx, "export_tooltip")),
                    )
                    .when(may_change, |menu| {
                        menu.item(
                            PopupMenuItem::new(i18n_servers(cx, "remove_tooltip"))
                                .icon(IconName::FileXCorner)
                                .action(Box::new(ServersCardAction::Delete(del_id)))
                                .danger(),
                        )
                    })
                }),
        )
}

/// One connection's card: its name, address, environment and note, when
/// it was last used, the arrows that reorder it within its group, edit and
/// a "…" menu; a click on it connects it (`secondary` opens a new tab).
fn server_card(
    look: &PageLook,
    group_servers: &[RedisServer],
    in_group_index: usize,
    server: &RedisServer,
    last_used: &HashMap<String, i64>,
    cx: &Context<ZedisServers>,
) -> AnyElement {
    let server_key = &server.id;
    let select_server_id = server.id.clone();
    let description = server.description.as_deref().unwrap_or_default();
    let title = server.name.clone();
    let tag_label = server.tag_label().unwrap_or_default().to_string();
    let tag_chip = resolve_tag_chip(server.tag_color.as_deref(), look.dark);
    let subtitle = format!("{}:{}", server.host, server.port);
    let last_used_at = last_used.get(&server.id).copied();

    let reorder_actions = build_reorder_actions(look, group_servers, in_group_index, server_key, cx);
    let meta = build_card_meta(look, server, last_used_at, cx);
    let card_actions = build_card_footer_actions(look, server, cx);

    let handle_select_server = cx.listener(move |_this, e: &ClickEvent, _window, cx| {
        let select_server_id = select_server_id.clone();
        let mods = e.modifiers();
        let secondary = mods.secondary(cx);
        let force_new = secondary && mods.shift;
        cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
            store.update(cx, |state, cx| {
                let db = state.open_db_for(&select_server_id);
                if force_new {
                    state.open_server_in_new_tab(select_server_id.clone(), db, cx);
                } else if secondary {
                    state.reveal_or_open_server_tab(select_server_id.clone(), db, cx);
                } else {
                    state.connect_server(select_server_id.clone(), db, cx);
                }
            });
        });
    });

    let menu_id: SharedString = server.id.clone().into();
    let menu_group = server
        .group
        .as_deref()
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .map(String::from);
    let menu_groups = look.named_groups.clone();
    let menu_ungrouped = look.ungrouped_label.clone();
    let may_change = look.may_change;

    ZedisCard::new(SharedString::from(format!("servers-card-{server_key}")))
        .icon(Icon::new(IconName::Database))
        .title(title)
        .subtitle(subtitle)
        .subtitle_font(look.subtitle_font.clone())
        .tag(tag_label, tag_chip)
        .bg(look.bg)
        .when(!description.is_empty(), |this| {
            this.description(description.to_string())
        })
        .when(!reorder_actions.is_empty(), |this| this.actions(reorder_actions))
        .when_some(meta, |this, meta| this.meta(meta))
        .trailing(card_actions)
        .on_click(Box::new(handle_select_server))
        .context_menu(move |menu, window, cx| {
            let opts = ServerMenuOptions {
                id: menu_id.clone(),
                group: menu_group.clone(),
                groups: &menu_groups,
                ungrouped: menu_ungrouped.clone(),
                may_change,
                link: None,
            };
            populate_server_context_menu(menu, &opts, CARD_MENU_ACTIONS, window, cx)
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::set_servers_cache;
    use crate::test_support::{hold_the_server_list, init_ui};
    use gpui::{TestAppContext, VisualTestContext, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::{TestQueryExt, TestWindowExt};
    use std::collections::HashSet;

    #[gpui::test]
    fn server_cards_with_multiple_flags_expose_unique_a11y_nodes(cx: &mut TestAppContext) {
        init_ui(cx);
        let _list = hold_the_server_list();
        set_servers_cache(vec![
            RedisServer {
                id: "srv-all-flags".to_string(),
                name: "Prod Bastion".to_string(),
                host: "10.0.0.10".to_string(),
                port: 6380,
                tls: Some(true),
                ssh_tunnel: Some(true),
                ssh_addr: Some("bastion.internal:22".to_string()),
                readonly: Some(true),
                updated_at: Some("2026-12-19T12:00:00Z".to_string()),
                ..Default::default()
            },
            RedisServer {
                id: "srv-two-flags".to_string(),
                name: "Staging TLS".to_string(),
                host: "10.0.0.11".to_string(),
                port: 6380,
                tls: Some(true),
                readonly: Some(true),
                ..Default::default()
            },
        ]);

        let handle = cx.open_window(size(px(1000.), px(720.)), |window, cx| {
            let view = cx.new(|cx| ZedisServers::new(window, cx));
            Root::new(view, window, cx)
        });
        cx.run_until_parked();

        let mut vcx = VisualTestContext::from_window(handle.into(), cx);
        vcx.simulate_accessibility_activation();
        vcx.update(|window, cx| {
            window.render_frame(cx);
            let tree = window.debug_a11y_tree_json().expect("a11y tree");
            assert!(tree.contains("SSH"), "expected SSH flag in a11y tree: {tree}");
            let labels = window.find_all_by_role(Role::Label);
            let unique: HashSet<_> = labels.iter().map(|n| n.path().to_vec()).collect();
            assert_eq!(
                unique.len(),
                labels.len(),
                "every label on server cards must have a unique path"
            );
        });
    }
}
