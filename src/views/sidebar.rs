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

mod menu;
mod tools;

pub(crate) use menu::open_new_group_dialog;

use crate::{
    assets::Assets,
    connection::get_servers,
    constants::{editor_key_bar_height, sidebar_collapsed_width, status_bar_height},
    helpers::{
        get_mono_font_family, healthy_color, humanize_keystroke, is_quiet_tag, resolve_tag_chip, resolve_tag_color,
        sidebar_accent_color, sidebar_active_group_surface, unique_monograms,
    },
    states::{
        ConnectionHealth, GlobalEvent, Route, ServerEvent, ZedisGlobalStore, ZedisServerState, i18n_servers,
        i18n_sidebar, i18n_status_bar, update_session_and_save,
    },
};
use gpui::{
    AnyElement, App, ClickEvent, Context, ElementId, Entity, FontWeight, Hsla, Image, ImageFormat, Modifiers, Pixels,
    SharedString, Subscription, Window, div, img, prelude::*, relative, rems,
};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable, StyledExt, ThemeStyled,
    button::{Button, ButtonVariants},
    empty::{Empty, EmptyHeader, EmptyTitle},
    h_flex,
    label::Label,
    menu::ContextMenuExt,
    separator::Separator,
    tag::Tag,
    v_flex,
};
use menu::ServerMenu;
use rust_i18n::t;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tracing::info;

pub(super) const SIDEBAR_CONTAINER_ID: &str = "sidebar-container";
pub(super) const SIDEBAR_ACTIVE_GROUP_ID: &str = "sidebar-active-group";
const SIDEBAR_LIST_ID: &str = "sidebar-redis-servers";
const SIDEBAR_HOME_ROW_ID: &str = "sidebar-home-row";
const SIDEBAR_HOME_ITEM_ID: &str = "sidebar-home-item";
/// The one collapse / expand control. It sits in the same slot whether the
/// sidebar is expanded or a rail, so it leaves and returns along one path.
const SIDEBAR_RAIL_TOGGLE_ID: &str = "sidebar-rail-toggle";
const SIDEBAR_EMPTY_ID: &str = "sidebar-empty";

/// Internal state for sidebar component.
///
/// Caches server list bucketed by group, so the render pass only has
/// to read collapse state and lay out rows. The home row is rendered
/// separately and is not stored here.
#[derive(Default)]
struct SidebarState {
    /// Server sections in canonical sort order — same partitioning
    /// the servers page uses (`servers.rs`'s group loop), so the
    /// collapse state stored in `ZedisGlobalStore::collapsed_server_groups`
    /// applies consistently across both views.
    sections: Vec<SidebarSection>,

    /// Currently selected server ID (empty string means home page).
    server_id: SharedString,

    /// The link health of every server that has a workspace tab, by id —
    /// what the row's dot shows. Pushed by the root, which owns the tabs
    /// (`Zedis::sync_sidebar_health`); a server without a tab is absent
    /// and gets no dot.
    health: HashMap<String, ConnectionHealth>,

    /// The connection whose menu is open. Its row drops its tooltip
    /// and holds a quiet open highlight until the menu closes.
    menu_open: Option<SharedString>,
}

#[derive(Clone, Default)]
pub(super) struct SidebarSection {
    /// Stable collapse key — the trimmed group name, or `"__none__"`
    /// for ungrouped. Matches the key the servers page passes to
    /// `is_server_group_collapsed` / `toggle_server_group_collapsed`.
    key: String,
    /// Raw group string. `None` means ungrouped; resolved to the
    /// localized "Ungrouped" label at render time.
    group: Option<String>,
    servers: Vec<SidebarServerEntry>,
}

#[derive(Clone, Default)]
pub(super) struct SidebarServerEntry {
    id: SharedString,
    name: SharedString,
    /// Host / port summary shown in row tooltips.
    endpoint: SharedString,
    /// The environment label (`Prod`, `UAT`, …), empty when untagged.
    tag: SharedString,
    /// The stored colour key the label maps to; `None` when untagged.
    tag_color_key: Option<String>,
}

/// Sidebar navigation component providing quick access to Home and configured Redis servers.
pub struct ZedisSidebar {
    /// Internal state with cached server list.
    state: SidebarState,

    /// Active tab's live server state used to track terminal state and tool gates.
    server_state: Option<Entity<ZedisServerState>>,

    /// Subscription to the bound tab's [`ZedisServerState`].
    _server_subscription: Option<Subscription>,

    /// App logo (`icon.png`), decoded lazily by gpui's image cache.
    logo: Arc<Image>,

    /// Light variant (`icon-light.png`) shown on dark themes.
    logo_light: Arc<Image>,

    /// Event subscriptions for reactive updates.
    _subscriptions: Vec<Subscription>,

    #[cfg(test)]
    test_features_override: Option<Arc<crate::connection::ServerFeatures>>,
}

/// Whether the Home control belongs to the sidebar's top band.
#[cfg(not(target_family = "wasm"))]
fn home_lives_in_the_sidebar() -> bool {
    true
}

#[cfg(target_family = "wasm")]
fn home_lives_in_the_sidebar() -> bool {
    false
}

impl ZedisSidebar {
    /// Create a new sidebar component with event subscriptions.
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![];

        let global_state = cx.global::<ZedisGlobalStore>().state();
        subscriptions.push(cx.subscribe(&global_state, |this, _global_state, event, cx| {
            match event {
                GlobalEvent::ServerListUpdated => {
                    this.update_server_names(cx);
                }
                GlobalEvent::ServerSelected(server_id, _) => {
                    this.state.server_id = server_id.clone();
                }
                GlobalEvent::RouteChanged(Route::Server { id, .. }) => {
                    this.state.server_id = id.clone();
                }
                _ => {}
            }
            cx.notify();
        }));

        let load_logo = |name: &str| {
            let bytes = Assets::get(name).map(|item| item.data).unwrap_or_default();
            Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()))
        };
        let mut this = Self {
            state: SidebarState::default(),
            server_state: None,
            _server_subscription: None,
            logo: load_logo("icon.png"),
            logo_light: load_logo("icon-light.png"),
            _subscriptions: subscriptions,
            #[cfg(test)]
            test_features_override: None,
        };

        info!("Creating new sidebar view");

        this.update_server_names(cx);
        this
    }

    /// Bind the sidebar to the active tab's [`ZedisServerState`] so nested tool
    /// availability and terminal active state track the live connection.
    pub fn bind_to_tab(&mut self, server_state: Entity<ZedisServerState>, cx: &mut Context<Self>) {
        if self
            .server_state
            .as_ref()
            .is_some_and(|current| current.entity_id() == server_state.entity_id())
        {
            return;
        }
        self._server_subscription = Some(cx.subscribe(&server_state, |_, _, event, cx| {
            if matches!(
                event,
                ServerEvent::TerminalToggled(_)
                    | ServerEvent::ServerInfoUpdated
                    | ServerEvent::FeaturesProbed
                    | ServerEvent::ServerSelected(_)
                    | ServerEvent::ConnectionHealthChanged
            ) {
                cx.notify();
            }
        }));
        self.server_state = Some(server_state);
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn set_sections_for_test(&mut self, sections: Vec<SidebarSection>, cx: &mut Context<Self>) {
        self.state.sections = sections;
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn set_features_for_test(
        &mut self,
        features: crate::connection::ServerFeatures,
        cx: &mut Context<Self>,
    ) {
        self.test_features_override = Some(Arc::new(features));
        cx.notify();
    }

    /// Replace the link health map for all open tabs, keyed by server id.
    pub fn set_health(&mut self, health: HashMap<String, ConnectionHealth>, cx: &mut Context<Self>) {
        if self.state.health != health {
            self.state.health = health;
            cx.notify();
        }
    }

    /// Track which server row currently owns an open right-click context menu.
    pub(super) fn set_menu_open(&mut self, menu_open: Option<SharedString>, cx: &mut Context<Self>) {
        if self.state.menu_open != menu_open {
            self.state.menu_open = menu_open;
            cx.notify();
        }
    }

    /// Rebuild the cached `sections` from the current server config.
    fn update_server_names(&mut self, _cx: &mut Context<Self>) {
        let Ok(servers) = get_servers() else { return };

        let mut sections: Vec<SidebarSection> = Vec::new();
        for server in servers.iter() {
            let group = server
                .group
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let key = group.as_deref().unwrap_or("__none__").to_string();

            let endpoint: SharedString = if server.host.is_empty() {
                SharedString::default()
            } else if server.port > 0 {
                format!("{}:{}", server.host, server.port).into()
            } else {
                server.host.clone().into()
            };
            let entry = SidebarServerEntry {
                id: server.id.clone().into(),
                name: server.name.clone().into(),
                endpoint,
                tag: server.tag_label().unwrap_or_default().to_string().into(),
                tag_color_key: server.tag_color.clone(),
            };

            match sections.last_mut() {
                Some(s) if s.key == key => s.servers.push(entry),
                _ => sections.push(SidebarSection {
                    key,
                    group,
                    servers: vec![entry],
                }),
            }
        }

        self.state.sections = sections;
    }

    /// Render the scrollable server list including grouped connection rows.
    fn render_server_list(
        &self,
        is_match_route: bool,
        look: &ListLook,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let current_server_id = self.state.server_id.clone();

        let ungrouped_label = i18n_servers(cx, "ungrouped_label");
        let sidebar_collapsed = look.sidebar_collapsed;

        let global_store_ref = cx.global::<ZedisGlobalStore>().read(cx);
        let collapsed_keys: HashSet<String> = self
            .state
            .sections
            .iter()
            .filter(|s| global_store_ref.is_server_group_collapsed(&s.key))
            .map(|s| s.key.clone())
            .collect();

        let mut rows: Vec<AnyElement> = Vec::new();

        let mut monograms = if sidebar_collapsed {
            unique_monograms(
                self.state
                    .sections
                    .iter()
                    .flat_map(|section| section.servers.iter().map(|entry| entry.name.as_ref())),
            )
            .into_iter()
        } else {
            Vec::new().into_iter()
        };

        let sidebar = cx.entity().downgrade();
        let mut named_groups: Vec<String> = Vec::new();
        for group in self.state.sections.iter().filter_map(|section| section.group.clone()) {
            if !named_groups.contains(&group) {
                named_groups.push(group);
            }
        }

        let hide_single_ungrouped = self.state.sections.len() == 1 && self.state.sections[0].group.is_none();
        for (section_idx, section) in self.state.sections.iter().enumerate() {
            let show_header = !sidebar_collapsed && !hide_single_ungrouped;
            let is_collapsed = show_header && collapsed_keys.contains(&section.key);
            if show_header {
                rows.push(group_header(section, is_collapsed, &ungrouped_label, look, window, cx));
            } else if sidebar_collapsed && section_idx > 0 {
                rows.push(
                    Separator::horizontal()
                        .mx_2()
                        .my_1()
                        .color(look.divider_color)
                        .into_any_element(),
                );
            }

            if is_collapsed {
                continue;
            }

            for server in &section.servers {
                let entry = server.clone();
                let is_current = is_match_route && entry.id == current_server_id;
                let health = self.state.health.get(entry.id.as_ref()).copied().unwrap_or_default();
                let shows_tools =
                    is_current && matches!(health, ConnectionHealth::Connected | ConnectionHealth::Reconnecting);
                let monogram: SharedString = if sidebar_collapsed {
                    monograms.next().unwrap_or_else(|| "?".to_string()).into()
                } else {
                    SharedString::default()
                };
                let server_id = entry.id.clone();
                let is_menu_open = self.state.menu_open.as_ref() == Some(&server_id);
                let menu = ServerMenu {
                    sidebar: sidebar.clone(),
                    id: server_id.clone(),
                    group: section.group.clone(),
                    groups: named_groups.clone(),
                    ungrouped: ungrouped_label.clone(),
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
                        look,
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
                        tools::render_active_server_tools(active_server_state, test_features, look, window, cx);
                    rows.push(active_server_group(row, tools_list, look));
                } else {
                    rows.push(row);
                }
            }
        }

        if self.state.sections.is_empty() && !sidebar_collapsed {
            rows.push(
                div()
                    .id(SIDEBAR_EMPTY_ID)
                    .test_support()
                    .mx_2()
                    .mt_3()
                    .px_2()
                    .child(
                        Empty::new().p_2().header(
                            EmptyHeader::new().title(
                                EmptyTitle::new().child(
                                    Label::new(i18n_servers(cx, "empty_title"))
                                        .text_xs()
                                        .text_color(look.muted_fg),
                                ),
                            ),
                        ),
                    )
                    .into_any_element(),
            );
        }

        v_flex()
            .id(SIDEBAR_LIST_ID)
            .size_full()
            .pb_2()
            .overflow_y_scrollbar()
            .children(rows)
    }

    /// Fixed-height top band aligned with the editor key bar containing Home.
    fn home_band(&self, is_home_current: bool, look: &ListLook, window: &mut Window, cx: &mut App) -> AnyElement {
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

        h_flex()
            .id(SIDEBAR_HOME_ROW_ID)
            .mx_2()
            .h(editor_key_bar_height(window.rem_size()))
            .items_center()
            .gap_1()
            .child(home_control)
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

struct ResolvedServerRow<'a> {
    item_id: SharedString,
    server_id: SharedString,
    name: SharedString,
    tag: SharedString,
    tooltip_text: SharedString,
    monogram: SharedString,
    is_current: bool,
    shows_tools: bool,
    is_menu_open: bool,
    tag_chip: Option<(Hsla, Hsla)>,
    tag_dot: Option<Hsla>,
    health_color: Option<Hsla>,
    look: &'a ListLook,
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

/// Build a focusable sidebar row button with concentric radius, surface states, and focus ring.
pub(super) fn sidebar_focus_button(
    id: impl Into<ElementId>,
    label: SharedString,
    selected: bool,
    open: bool,
    look: &ListLook,
    window: &mut Window,
    cx: &mut App,
) -> BaseButton {
    let id: ElementId = id.into();
    let focus_key: SharedString = format!("{id}-focus").into();
    let focus_handle = window
        .use_keyed_state(focus_key, cx, |_, cx| cx.focus_handle())
        .read(cx)
        .clone();
    let is_focused = focus_handle.is_focused(window);
    let ListLook {
        list_active_bg,
        hover_bg,
        pressed_bg,
        radius,
        ..
    } = *look;

    BaseButton::new(id)
        .accessibility_label(label)
        .track_focus(&focus_handle)
        .relative()
        .rounded(radius)
        .when(selected, |this| this.bg(list_active_bg))
        .when(!selected && open, |this| this.bg(hover_bg))
        // Register hover/active unconditionally so state transitions never leave stale hover fills.
        .hover(move |s| if selected { s } else { s.bg(hover_bg) })
        .active(move |s| if selected { s } else { s.bg(pressed_bg) })
        .when(is_focused, |this| this.focus_ring_style(window, cx))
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

fn rail_monogram_button(row: &ResolvedServerRow<'_>, window: &mut Window, cx: &mut App) -> BaseButton {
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

fn expanded_server_button(row: &ResolvedServerRow<'_>, window: &mut Window, cx: &mut App) -> BaseButton {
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

fn navigate_home(is_home_current: bool, mods: Modifiers, cx: &mut App) {
    let secondary = mods.secondary(cx);
    let force_new = secondary && mods.shift;
    let default_new_tab = cx.global::<ZedisGlobalStore>().read(cx).sidebar_click_new_tab();
    let want_new_tab = force_new || (default_new_tab != secondary);
    if is_home_current && !want_new_tab {
        return;
    }
    cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
        store.update(cx, |state, cx| {
            if force_new {
                state.open_server_in_new_tab(String::new(), 0, cx);
            } else if want_new_tab {
                state.reveal_or_open_server_tab(String::new(), 0, cx);
            } else {
                state.go_to(Route::Home, cx);
                state.clear_selected_server(cx);
            }
        });
    });
}

fn navigate_server(server_id: &SharedString, is_current: bool, mods: Modifiers, cx: &mut App) {
    let secondary = mods.secondary(cx);
    let force_new = secondary && mods.shift;
    let default_new_tab = cx.global::<ZedisGlobalStore>().read(cx).sidebar_click_new_tab();
    let want_new_tab = force_new || (default_new_tab != secondary);
    if is_current && !want_new_tab {
        return;
    }
    cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
        store.update(cx, |state, cx| {
            let id = server_id.to_string();
            let db = state.open_db_for(&id);
            if force_new {
                state.open_server_in_new_tab(id, db, cx);
            } else if want_new_tab {
                state.reveal_or_open_server_tab(id, db, cx);
            } else {
                state.connect_server(id, db, cx);
            }
        });
    });
}

fn toggle_sidebar_collapsed(cx: &mut App) {
    update_session_and_save(cx, "toggle_sidebar_collapsed", |state, _| {
        state.toggle_sidebar_collapsed();
    });
}

/// Shared visual tokens computed once per sidebar render pass.
pub(super) struct ListLook {
    pub(super) sidebar_collapsed: bool,
    new_tab_hint: SharedString,
    dup_tab_hint: SharedString,
    pub(super) list_active_bg: Hsla,
    pub(super) list_active_fg: Hsla,
    hover_bg: Hsla,
    pressed_bg: Hsla,
    pub(super) row_fg: Hsla,
    pub(super) muted_fg: Hsla,
    pub(super) divider_color: Hsla,
    pub(super) accent_color: Hsla,
    connected_color: Hsla,
    reconnecting_color: Hsla,
    offline_color: Hsla,
    dot_ring_color: Hsla,
    pub(super) active_group_bg: Hsla,
    pub(super) active_group_border: Hsla,
    dark: bool,
    pub(super) radius: Pixels,
    pub(super) group_radius: Pixels,
}

pub(super) fn list_look(cx: &App) -> ListLook {
    let store = cx.global::<ZedisGlobalStore>().read(cx);
    let locale = store.locale().to_string();
    let new_tab_hint: SharedString = if store.sidebar_click_new_tab() {
        t!(
            "sidebar.open_in_current_tab_hint",
            key = humanize_keystroke("secondary"),
            locale = locale
        )
    } else {
        t!(
            "sidebar.open_in_new_tab_hint",
            key = humanize_keystroke("secondary"),
            locale = locale
        )
    }
    .to_string()
    .into();
    let dup_tab_hint: SharedString = t!(
        "sidebar.open_in_new_tab_dup_hint",
        key = humanize_keystroke("secondary-shift"),
        locale = locale
    )
    .to_string()
    .into();

    let theme = cx.theme();
    let dark = theme.is_dark();
    let (active_group_bg, active_group_border) = sidebar_active_group_surface(cx);
    ListLook {
        sidebar_collapsed: store.sidebar_collapsed(),
        new_tab_hint,
        dup_tab_hint,
        list_active_bg: theme.list_active,
        list_active_fg: theme.foreground,
        hover_bg: theme.list_hover,
        pressed_bg: theme.sidebar_accent.opacity(0.8),
        row_fg: theme.sidebar_foreground,
        muted_fg: theme.muted_foreground,
        divider_color: theme.sidebar_border,
        accent_color: sidebar_accent_color(dark),
        connected_color: healthy_color(dark),
        reconnecting_color: theme.warning,
        offline_color: theme.danger,
        dot_ring_color: theme.sidebar,
        active_group_bg,
        active_group_border,
        dark,
        radius: theme.radius,
        group_radius: theme.radius_lg,
    }
}

/// Group section header aligned with the Home brand spine, keyboard-accessible.
fn group_header(
    section: &SidebarSection,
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
    let count_label = SharedString::from(section.servers.len().to_string());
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

impl Render for ZedisSidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = list_look(cx);
        let sidebar_collapsed = look.sidebar_collapsed;
        let is_match_route = !matches!(
            cx.global::<ZedisGlobalStore>().read(cx).route(),
            Route::Protos | Route::Scripts,
        );
        let is_home_current = is_match_route && self.state.server_id.is_empty();
        let show_pinned_home = home_lives_in_the_sidebar();
        let theme = cx.theme();
        let sidebar_bg = theme.sidebar;
        let sidebar_border = theme.sidebar_border;

        v_flex()
            .size_full()
            .id(SIDEBAR_CONTAINER_ID)
            .test_support()
            .justify_start()
            .bg(sidebar_bg)
            .when(sidebar_collapsed, |this| this.border_r_1().border_color(sidebar_border))
            .when(show_pinned_home, |this| {
                this.child(
                    div()
                        .flex_none()
                        .child(self.home_band(is_home_current, &look, window, cx)),
                )
            })
            .child(div().flex_1().size_full().min_h_0().child(self.render_server_list(
                is_match_route,
                &look,
                window,
                cx,
            )))
            .child(collapse_toggle(sidebar_collapsed, window, cx))
    }
}

/// The bottom band's collapse / expand toggle, centred in a leading slot as
/// wide as the rail: the button sits at the same place in both states.
fn collapse_toggle(sidebar_collapsed: bool, window: &Window, cx: &App) -> impl IntoElement {
    let tooltip = if sidebar_collapsed {
        i18n_sidebar(cx, "expand")
    } else {
        i18n_sidebar(cx, "collapse")
    };
    h_flex()
        .flex_none()
        .w_full()
        .h(status_bar_height(window.rem_size()))
        .items_center()
        .child(
            h_flex()
                .flex_none()
                .w(sidebar_collapsed_width(window.rem_size()))
                .justify_center()
                .child(
                    Button::new(SIDEBAR_RAIL_TOGGLE_ID)
                        .ghost()
                        .small()
                        .aria_expanded(!sidebar_collapsed)
                        .icon(if sidebar_collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronLeft
                        })
                        .tooltip(tooltip)
                        .on_click(move |_, _window, cx| toggle_sidebar_collapsed(cx)),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::states::ServerView;
    use crate::test_support::init_ui;
    use gpui::{AnyWindowHandle, Entity, Fill, MouseButton, TestAppContext, point, px, size};
    use gpui_kit::component::{Root, Theme, ThemeMode};
    use gpui_kit::test::{TestEventExt, TestWindowExt};
    use std::cell::RefCell;
    use std::rc::Rc;

    type Sent = Rc<RefCell<Vec<crate::helpers::SidebarServerAction>>>;

    /// The sidebar inside a view that captures every `SidebarServerAction` so
    /// menu dispatch is verified without mutating real server configs.
    struct SidebarHarness {
        sidebar: Entity<ZedisSidebar>,
        sent: Sent,
    }

    impl Render for SidebarHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let sent = self.sent.clone();
            div()
                .size_full()
                .capture_action(move |action: &crate::helpers::SidebarServerAction, _, cx| {
                    sent.borrow_mut().push(action.clone());
                    cx.stop_propagation();
                })
                .child(self.sidebar.clone())
        }
    }

    fn entry(id: &str, tag: &str, color: Option<&str>) -> SidebarServerEntry {
        SidebarServerEntry {
            id: id.into(),
            name: id.into(),
            endpoint: format!("{id}:6379").into(),
            tag: tag.into(),
            tag_color_key: color.map(str::to_string),
        }
    }

    fn sections() -> Vec<SidebarSection> {
        vec![
            SidebarSection {
                key: "prod".into(),
                group: Some("prod".into()),
                servers: vec![entry("a", "Prod", Some("red")), entry("b", "", None)],
            },
            SidebarSection {
                key: "__none__".into(),
                group: None,
                servers: vec![entry("c", "", None)],
            },
        ]
    }

    fn open_sidebar(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<ZedisSidebar>, Sent) {
        open_sidebar_with_size(cx, px(280.), px(640.))
    }

    fn open_sidebar_with_size(
        cx: &mut TestAppContext,
        width: Pixels,
        height: Pixels,
    ) -> (AnyWindowHandle, Entity<ZedisSidebar>, Sent) {
        let sent = Sent::default();
        let mut sidebar = None;
        let handle = cx.open_window(size(width, height), |window, cx| {
            let view = cx.new(|cx| ZedisSidebar::new(window, cx));
            sidebar = Some(view.clone());
            let harness = cx.new(|_| SidebarHarness {
                sidebar: view,
                sent: sent.clone(),
            });
            Root::new(harness, window, cx)
        });
        let sidebar = sidebar.expect("the window built the sidebar");
        sidebar.update(cx, |sidebar, cx| {
            sidebar.state.sections = sections();
            cx.notify();
        });
        (handle.into(), sidebar, sent)
    }

    fn menu_items(
        cx: &mut TestAppContext,
        handle: AnyWindowHandle,
        sent: &Sent,
        row: &'static str,
    ) -> Vec<Option<crate::helpers::SidebarServerAction>> {
        let mut items = Vec::new();
        for item in 0usize..30 {
            sent.borrow_mut().clear();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.right_click(row, cx);
            })
            .expect("the window is open");
            cx.run_until_parked();
            let offered = cx
                .update_window(handle, |_, window, cx| {
                    window.render_frame(cx);
                    let offered = window.within("popup-menu").try_find(item).is_some();
                    if offered {
                        window.within("popup-menu").click(item, cx);
                    }
                    offered
                })
                .expect("the window is open");
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let empty = point(px(140.), px(600.));
                window.pointer_down(empty, MouseButton::Left, cx);
                window.pointer_up(empty, MouseButton::Left, cx);
            })
            .expect("the window is open");
            cx.run_until_parked();
            if !offered {
                return items;
            }
            let sent = sent.borrow();
            assert!(sent.len() <= 1, "item {item} sent {sent:?}");
            items.push(sent.first().cloned());
        }
        panic!("{row}'s menu kept offering items");
    }

    fn assert_inset_for_focus_ring(window: &gpui::Window, id: &'static str, container: gpui::Bounds<Pixels>) {
        let bounds = window.find(id).bounds();
        let ring = px(3.);
        assert!(
            bounds.left() - container.left() >= ring,
            "{id} left edge clips focus ring: {bounds:?} vs {container:?}"
        );
        assert!(
            container.right() - bounds.right() >= ring,
            "{id} right edge clips focus ring: {bounds:?} vs {container:?}"
        );
        assert!(
            bounds.top() - container.top() >= ring,
            "{id} top edge clips focus ring: {bounds:?} vs {container:?}"
        );
        assert!(
            container.bottom() - bounds.bottom() >= ring,
            "{id} bottom edge clips focus ring: {bounds:?} vs {container:?}"
        );
    }

    #[gpui::test]
    fn the_list_draws_home_its_rows_and_closes_a_group(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, sidebar, _) = open_sidebar(cx);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for id in [
                SIDEBAR_HOME_ITEM_ID,
                SIDEBAR_RAIL_TOGGLE_ID,
                "sidebar-srv-a",
                "sidebar-srv-b",
                "sidebar-srv-c",
            ] {
                assert!(window.try_find(id).is_some(), "{id}");
            }
            let first = window.find("sidebar-srv-a").bounds();
            let header = point(first.center().x, first.top() - px(12.));
            window.pointer_down(header, MouseButton::Left, cx);
            window.pointer_up(header, MouseButton::Left, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        sidebar.update(cx, |_, cx| cx.notify());
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("sidebar-srv-a").is_none(), "a closed group's row");
            assert!(window.try_find("sidebar-srv-b").is_none(), "a closed group's row");
            assert!(window.try_find("sidebar-srv-c").is_some());
        })
        .expect("the window is open");

        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
                state.toggle_sidebar_collapsed();
                cx.notify();
            })
        });
        sidebar.update(cx, |_, cx| cx.notify());
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find(SIDEBAR_RAIL_TOGGLE_ID).expanded(), Some(false));
            for id in [SIDEBAR_HOME_ITEM_ID, "sidebar-srv-a", "sidebar-srv-b", "sidebar-srv-c"] {
                assert!(window.try_find(id).is_some(), "{id} in the rail");
            }
        })
        .expect("the window is open");
    }

    #[gpui::test]
    fn single_ungrouped_section_hides_header_and_shows_row(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, sidebar, _) = open_sidebar(cx);
        sidebar.update(cx, |sidebar, cx| {
            sidebar.state.sections = vec![SidebarSection {
                key: "__none__".into(),
                group: None,
                servers: vec![entry("solo", "", None)],
            }];
            cx.notify();
        });
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>().clone().update(cx, |state, _| {
                if !state.is_server_group_collapsed("__none__") {
                    state.toggle_server_group_collapsed("__none__");
                }
            });
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("sidebar-grp-h-__none__").is_none());
            assert!(window.try_find("sidebar-srv-solo").is_some());
        })
        .expect("the window is open");
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>().clone().update(cx, |state, _| {
                if state.is_server_group_collapsed("__none__") {
                    state.toggle_server_group_collapsed("__none__");
                }
            });
        });
    }

    #[gpui::test]
    fn a_row_opens_its_connection_and_its_menu_follows_the_link(cx: &mut TestAppContext) {
        use crate::helpers::SidebarServerAction as A;
        init_ui(cx);
        let (handle, sidebar, sent) = open_sidebar(cx);
        let opened: Rc<RefCell<Vec<(String, bool)>>> = Rc::default();
        cx.update(|cx| {
            let global = cx.global::<ZedisGlobalStore>().state();
            let opened = opened.clone();
            cx.subscribe(&global, move |_, event, _| {
                if let GlobalEvent::ServerOpenInNewTab(id, _, duplicate) = event {
                    opened.borrow_mut().push((id.to_string(), *duplicate));
                }
            })
            .detach();
        });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("sidebar-srv-b", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        cx.read(|cx| {
            let state = cx.global::<ZedisGlobalStore>().read(cx);
            assert_eq!(state.selected_server(), Some(&("b".to_string(), 0)));
            assert!(matches!(
                state.route(),
                Route::Server { id, db: 0, view: ServerView::Editor } if id.as_ref() == "b"
            ));
        });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let secondary = Modifiers::secondary_key(cx);
            let shift_secondary = Modifiers {
                shift: true,
                ..secondary
            };
            window.click_with_modifiers("sidebar-srv-c", secondary, cx);
            window.click_with_modifiers("sidebar-srv-c", shift_secondary, cx);
            window.click_with_modifiers(SIDEBAR_HOME_ITEM_ID, secondary, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert_eq!(
            *opened.borrow(),
            [
                ("c".to_string(), false),
                ("c".to_string(), true),
                (String::new(), false)
            ]
        );

        let id = |id: &str| SharedString::from(id);
        let menu = |link: Option<A>| {
            let mut items = vec![
                Some(A::Open(id("a"))),
                Some(A::OpenInNewTab(id("a"))),
                None,
                Some(A::Edit(id("a"))),
                Some(A::Clone(id("a"))),
                Some(A::Diagnose(id("a"))),
                None,
                None,
            ];
            items.extend(link.map(Some));
            items.push(Some(A::Delete(id("a"))));
            items
        };
        assert_eq!(menu_items(cx, handle, &sent, "sidebar-srv-a"), menu(None));
        for (health, link) in [
            (ConnectionHealth::Connected, A::Disconnect(id("a"))),
            (ConnectionHealth::Reconnecting, A::Disconnect(id("a"))),
            (ConnectionHealth::Offline, A::Reconnect(id("a"))),
        ] {
            sidebar.update(cx, |sidebar, cx| {
                sidebar.set_health(HashMap::from([("a".to_string(), health)]), cx);
            });
            assert_eq!(menu_items(cx, handle, &sent, "sidebar-srv-a"), menu(Some(link)));
        }
    }

    #[gpui::test]
    fn home_and_server_rows_reflect_selection_and_group_expanded_state(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _, _) = open_sidebar(cx);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find(SIDEBAR_HOME_ITEM_ID).selected(), Some(true));
            assert_ne!(window.find("sidebar-srv-a").selected(), Some(true));
            assert_eq!(window.find("sidebar-grp-h-prod").expanded(), Some(true));
            window.click("sidebar-srv-a", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find(SIDEBAR_HOME_ITEM_ID).selected(), Some(false));
            assert_eq!(window.find("sidebar-srv-a").selected(), Some(true));
            window.click("sidebar-grp-h-prod", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("sidebar-grp-h-prod").expanded(), Some(false));
            assert!(window.try_find("sidebar-srv-a").is_none());
        })
        .expect("the window is open");
    }

    /// Collapse and expand are one control at one anchor: the toggle that
    /// collapses the sidebar is where the rail's expand toggle appears, so
    /// the pointer that collapsed it can expand it again without moving.
    #[gpui::test]
    fn the_collapse_toggle_keeps_one_anchor_in_both_states(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, sidebar, _) = open_sidebar(cx);
        let anchor = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let container = window.find(SIDEBAR_CONTAINER_ID).bounds();
                let toggle = window.find(SIDEBAR_RAIL_TOGGLE_ID);
                let bounds = toggle.bounds();
                (
                    bounds.center().x - container.left(),
                    container.bottom() - bounds.center().y,
                    toggle.expanded(),
                    toggle.label().map(str::to_string),
                )
            })
            .expect("the window is open")
        };

        let (expanded_x, expanded_y, expanded_state, expanded_label) = anchor(cx);
        assert_eq!(expanded_state, Some(true));
        assert_eq!(
            expanded_label.as_deref(),
            Some(cx.read(|cx| i18n_sidebar(cx, "collapse")).as_ref())
        );

        cx.update_window(handle, |_, window, cx| {
            window.click(SIDEBAR_RAIL_TOGGLE_ID, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        sidebar.update(cx, |_, cx| cx.notify());
        assert!(cx.read(|cx| cx.global::<ZedisGlobalStore>().read(cx).sidebar_collapsed()));

        let (rail_x, rail_y, rail_state, rail_label) = anchor(cx);
        assert_eq!(rail_state, Some(false));
        assert_eq!(
            rail_label.as_deref(),
            Some(cx.read(|cx| i18n_sidebar(cx, "expand")).as_ref())
        );
        assert!(
            (expanded_x - rail_x).abs() <= px(0.5) && (expanded_y - rail_y).abs() <= px(0.5),
            "expanded ({expanded_x:?}, {expanded_y:?}) vs rail ({rail_x:?}, {rail_y:?})"
        );

        // The same click, from the same place, expands it again.
        cx.update_window(handle, |_, window, cx| {
            window.click(SIDEBAR_RAIL_TOGGLE_ID, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(!cx.read(|cx| cx.global::<ZedisGlobalStore>().read(cx).sidebar_collapsed()));
    }

    #[gpui::test]
    fn rail_toggle_carries_expand_tooltip_and_focus_rings_fit_unclipped(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _, _) = open_sidebar_with_size(cx, px(180.), px(640.));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let container = window.find(SIDEBAR_CONTAINER_ID).bounds();
            for id in [
                SIDEBAR_HOME_ITEM_ID,
                SIDEBAR_RAIL_TOGGLE_ID,
                "sidebar-grp-h-prod",
                "sidebar-srv-a",
                "sidebar-srv-b",
                "sidebar-srv-c",
            ] {
                assert_inset_for_focus_ring(window, id, container);
            }
        })
        .expect("the window is open");

        let (rail_handle, rail_sidebar, _) = open_sidebar_with_size(cx, px(52.), px(640.));
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
                state.toggle_sidebar_collapsed();
                cx.notify();
            });
        });
        rail_sidebar.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        cx.update_window(rail_handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find(SIDEBAR_RAIL_TOGGLE_ID).label(),
                Some(i18n_sidebar(cx, "expand").as_ref()),
                "collapsed rail expand button must expose an expand tooltip"
            );
            let container = window.find(SIDEBAR_CONTAINER_ID).bounds();
            for id in [
                SIDEBAR_HOME_ITEM_ID,
                "sidebar-srv-a",
                "sidebar-srv-b",
                "sidebar-srv-c",
                SIDEBAR_RAIL_TOGGLE_ID,
            ] {
                assert_inset_for_focus_ring(window, id, container);
            }
        })
        .expect("the window is open");
    }

    #[gpui::test]
    fn keyboard_activation_and_empty_state(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, sidebar, _) = open_sidebar(cx);

        // Empty list renders quiet empty hint only when expanded.
        sidebar.update(cx, |sidebar, cx| {
            sidebar.state.sections.clear();
            cx.notify();
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find(SIDEBAR_EMPTY_ID).visible());
        })
        .expect("the window is open");

        sidebar.update(cx, |sidebar, cx| {
            sidebar.state.sections = sections();
            cx.notify();
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(SIDEBAR_EMPTY_ID).is_none());
            // Focus the first control inside `Root` so `Tab` traversal starts from the focus chain.
            window.click(SIDEBAR_HOME_ITEM_ID, cx);
            window.render_frame(cx);
            assert_eq!(window.find(SIDEBAR_HOME_ITEM_ID).focused(), Some(true));
        })
        .expect("the window is open");
        cx.run_until_parked();

        for _ in 0..8 {
            let hit = cx
                .update_window(handle, |_, window, cx| {
                    window.press("tab", cx);
                    window.find("sidebar-srv-b").focused() == Some(true)
                })
                .expect("the window is open");
            cx.run_until_parked();
            if hit {
                break;
            }
        }
        cx.update_window(handle, |_, window, cx| {
            assert_eq!(window.find("sidebar-srv-b").focused(), Some(true));
            window.press("enter", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        cx.read(|cx| {
            let state = cx.global::<ZedisGlobalStore>().read(cx);
            assert_eq!(state.selected_server(), Some(&("b".to_string(), 0)));
        });
    }

    #[derive(Clone, Debug, Default, PartialEq)]
    struct CapturedRowBackgrounds {
        home_active: Option<Fill>,
        offline_expanded: Option<Fill>,
        offline_rail: Option<Fill>,
        connected_expanded: Option<Fill>,
        connected_rail: Option<Fill>,
        inactive_expanded: Option<Fill>,
        inactive_rail: Option<Fill>,
    }

    struct RowStyleProbe {
        captured: Rc<RefCell<CapturedRowBackgrounds>>,
    }

    impl Render for RowStyleProbe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let look = list_look(cx);
            let row_base =
                |id: &str, is_current: bool, shows_tools: bool, health_color: Option<Hsla>| ResolvedServerRow {
                    item_id: id.into(),
                    server_id: "a".into(),
                    name: "Alpha".into(),
                    tag: SharedString::default(),
                    tooltip_text: "Alpha".into(),
                    monogram: "A".into(),
                    is_current,
                    shows_tools,
                    is_menu_open: false,
                    tag_chip: None,
                    tag_dot: None,
                    health_color,
                    look: &look,
                };

            let mut home_active = sidebar_focus_button("probe-home", "Home".into(), true, false, &look, window, cx);
            let mut offline_expanded = expanded_server_button(
                &row_base("probe-off-exp", true, false, Some(look.offline_color)),
                window,
                cx,
            );
            let mut offline_rail = rail_monogram_button(
                &row_base("probe-off-rail", true, false, Some(look.offline_color)),
                window,
                cx,
            );
            let mut connected_expanded = expanded_server_button(
                &row_base("probe-conn-exp", true, true, Some(look.connected_color)),
                window,
                cx,
            );
            let mut connected_rail = rail_monogram_button(
                &row_base("probe-conn-rail", true, true, Some(look.connected_color)),
                window,
                cx,
            );
            let mut inactive_expanded =
                expanded_server_button(&row_base("probe-inact-exp", false, false, None), window, cx);
            let mut inactive_rail = rail_monogram_button(&row_base("probe-inact-rail", false, false, None), window, cx);

            *self.captured.borrow_mut() = CapturedRowBackgrounds {
                home_active: home_active.style().background.clone(),
                offline_expanded: offline_expanded.style().background.clone(),
                offline_rail: offline_rail.style().background.clone(),
                connected_expanded: connected_expanded.style().background.clone(),
                connected_rail: connected_rail.style().background.clone(),
                inactive_expanded: inactive_expanded.style().background.clone(),
                inactive_rail: inactive_rail.style().background.clone(),
            };

            v_flex()
                .child(home_active)
                .child(offline_expanded)
                .child(offline_rail)
                .child(connected_expanded)
                .child(connected_rail)
                .child(inactive_expanded)
                .child(inactive_rail)
        }
    }

    #[gpui::test]
    fn unified_selection_fill_moves_from_connection_row_when_tools_are_shown(cx: &mut TestAppContext) {
        init_ui(cx);
        let captured = Rc::new(RefCell::new(CapturedRowBackgrounds::default()));
        let probe_handle = cx.open_window(size(px(280.), px(640.)), {
            let captured = captured.clone();
            move |window, cx| {
                let probe = cx.new(|_| RowStyleProbe { captured });
                Root::new(probe, window, cx)
            }
        });

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            cx.update(|cx| Theme::change(mode, None, cx));
            cx.update_window(probe_handle.into(), |_, window, cx| {
                window.render_frame(cx);
                let look = list_look(cx);
                let active_fill: Fill = cx.theme().list_active.into();
                assert_eq!(look.list_active_bg, cx.theme().list_active);
                assert_eq!(look.list_active_fg, cx.theme().foreground);

                let rows = captured.borrow();
                assert_eq!(rows.home_active, Some(active_fill.clone()));
                assert_eq!(rows.offline_expanded, Some(active_fill.clone()));
                assert_eq!(rows.offline_rail, Some(active_fill));
                assert_eq!(
                    rows.connected_expanded, None,
                    "connected server with nested tools must not paint a competing selection fill in {mode:?}"
                );
                assert_eq!(rows.connected_rail, None);
                assert_eq!(rows.inactive_expanded, None);
                assert_eq!(rows.inactive_rail, None);
            })
            .expect("the probe window is open");
        }

        // End-to-end window state: selecting a server preserves aria_selected on the connection row
        // while showing nested tools when Connected.
        let (handle, sidebar, _) = open_sidebar(cx);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("sidebar-srv-a", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("sidebar-srv-a").selected(), Some(true));
            assert!(window.try_find("sidebar-active-tools").is_none());
        })
        .expect("the window is open");

        sidebar.update(cx, |sidebar, cx| {
            sidebar.set_health(HashMap::from([("a".to_string(), ConnectionHealth::Connected)]), cx);
        });
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("sidebar-srv-a").selected(), Some(true));
            assert!(window.try_find("sidebar-active-tools").is_some());
            assert_eq!(window.find("sidebar-tool-keys").selected(), Some(true));
        })
        .expect("the window is open");
    }

    #[gpui::test]
    fn active_server_group_encloses_tools_and_separates_siblings_in_both_modes(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, sidebar, _) = open_sidebar_with_size(cx, px(180.), px(640.));

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("sidebar-srv-a", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(SIDEBAR_ACTIVE_GROUP_ID).is_none());
        })
        .expect("the window is open");

        sidebar.update(cx, |sidebar, cx| {
            sidebar.set_health(HashMap::from([("a".to_string(), ConnectionHealth::Connected)]), cx);
        });
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let container = window.find(SIDEBAR_CONTAINER_ID).bounds();
            let group_bounds = window.find(SIDEBAR_ACTIVE_GROUP_ID).bounds();
            let header_bounds = window.find("sidebar-srv-a").bounds();
            let tools_bounds = window.find("sidebar-active-tools").bounds();
            let keys_bounds = window.find("sidebar-tool-keys").bounds();
            let term_bounds = window.find("sidebar-tool-terminal").bounds();
            let all_bounds = window.find("sidebar-tool-all").bounds();
            let sibling_bounds = window.find("sidebar-srv-b").bounds();

            assert!(group_bounds.left() <= header_bounds.left());
            assert!(group_bounds.right() >= header_bounds.right());
            assert!(group_bounds.top() <= header_bounds.top());
            assert!(group_bounds.bottom() >= header_bounds.bottom());

            assert!(group_bounds.left() <= tools_bounds.left());
            assert!(group_bounds.right() >= tools_bounds.right());
            assert!(group_bounds.top() <= tools_bounds.top());
            assert!(group_bounds.bottom() >= tools_bounds.bottom());

            assert!(sibling_bounds.top() > group_bounds.bottom());
            let inner_gap = term_bounds.top() - keys_bounds.bottom();
            let outer_gap = sibling_bounds.top() - all_bounds.bottom();
            assert!(
                outer_gap > inner_gap,
                "outer sibling separation ({outer_gap:?}) must exceed internal tool gap ({inner_gap:?})"
            );
            assert!(
                keys_bounds.left() > header_bounds.left(),
                "tool rows must indent right of parent server row ({keys_bounds:?} vs {header_bounds:?})"
            );

            for id in [
                "sidebar-srv-a",
                "sidebar-tool-keys",
                "sidebar-tool-all",
                "sidebar-srv-b",
            ] {
                assert_inset_for_focus_ring(window, id, container);
            }
        })
        .expect("the window is open");

        cx.update(|cx| {
            update_session_and_save(cx, "collapse_for_active_group_rail_test", |state, _| {
                if !state.sidebar_collapsed() {
                    state.toggle_sidebar_collapsed();
                }
            });
        });
        let (rail_handle, rail_sidebar, _) = open_sidebar_with_size(cx, px(52.), px(640.));
        cx.update_window(rail_handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("sidebar-srv-a", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        rail_sidebar.update(cx, |sidebar, cx| {
            sidebar.set_health(HashMap::from([("a".to_string(), ConnectionHealth::Connected)]), cx);
        });
        cx.run_until_parked();

        cx.update_window(rail_handle, |_, window, cx| {
            window.render_frame(cx);
            let container = window.find(SIDEBAR_CONTAINER_ID).bounds();
            let group_bounds = window.find(SIDEBAR_ACTIVE_GROUP_ID).bounds();
            let header_bounds = window.find("sidebar-srv-a").bounds();
            let tools_bounds = window.find("sidebar-active-tools").bounds();
            let keys_bounds = window.find("sidebar-tool-keys").bounds();
            let term_bounds = window.find("sidebar-tool-terminal").bounds();
            let sibling_bounds = window.find("sidebar-srv-b").bounds();

            assert!(group_bounds.left() <= header_bounds.left());
            assert!(group_bounds.right() >= header_bounds.right());
            assert!(group_bounds.top() <= header_bounds.top());
            assert!(group_bounds.bottom() >= header_bounds.bottom());

            assert!(group_bounds.left() <= tools_bounds.left());
            assert!(group_bounds.right() >= tools_bounds.right());
            assert!(group_bounds.top() <= tools_bounds.top());
            assert!(group_bounds.bottom() >= tools_bounds.bottom());

            assert!(sibling_bounds.top() > group_bounds.bottom());
            let header_to_tools_gap = keys_bounds.top() - header_bounds.bottom();
            let tool_to_tool_gap = term_bounds.top() - keys_bounds.bottom();
            assert!(
                header_to_tools_gap > tool_to_tool_gap,
                "rail inner separator gap ({header_to_tools_gap:?}) must exceed tool-to-tool gap ({tool_to_tool_gap:?})"
            );

            for id in [
                "sidebar-srv-a",
                "sidebar-tool-keys",
                "sidebar-tool-all",
                "sidebar-srv-b",
            ] {
                assert_inset_for_focus_ring(window, id, container);
            }
        })
        .expect("the window is open");
    }
}
