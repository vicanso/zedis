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

mod look;
mod menu;
mod navigation;
mod rows;
mod tools;

pub(crate) use menu::{
    ServerMenuActionBuilders, ServerMenuOptions, open_new_group_dialog, populate_server_context_menu,
};

use crate::{
    assets::Assets,
    connection::get_servers,
    states::{ConnectionHealth, GlobalEvent, Route, ServerEvent, ZedisGlobalStore, ZedisServerState, i18n_sidebar},
    views::placeholders::Placeholders,
};
use gpui::{Context, Entity, Image, ImageFormat, SharedString, Subscription, Window, div, prelude::*};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use look::{ListLook, list_look, sidebar_focus_button};
use navigation::home_lives_in_the_sidebar;
use std::collections::HashMap;
use std::sync::Arc;
use tracing::info;

pub(super) const SIDEBAR_CONTAINER_ID: &str = "sidebar-container";
pub(super) const SIDEBAR_ACTIVE_GROUP_ID: &str = "sidebar-active-group";
pub(super) const SIDEBAR_FILTER_ID: &str = "sidebar-server-filter";
const SIDEBAR_FILTER_THRESHOLD: usize = 8;
const SIDEBAR_LIST_ID: &str = "sidebar-redis-servers";
const SIDEBAR_HOME_ROW_ID: &str = "sidebar-home-row";
const SIDEBAR_HOME_ITEM_ID: &str = "sidebar-home-item";
pub(crate) const SIDEBAR_ADD_SERVER_ID: &str = "sidebar-add-server";
const SIDEBAR_EMPTY_ID: &str = "sidebar-empty";
const SIDEBAR_EMPTY_ADD_ID: &str = "sidebar-empty-add";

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

impl SidebarServerEntry {
    pub(super) fn matches_filter(&self, group: Option<&str>, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        self.name.to_lowercase().contains(query)
            || self.endpoint.to_lowercase().contains(query)
            || self.tag.to_lowercase().contains(query)
            || group.unwrap_or_default().to_lowercase().contains(query)
    }
}

/// Sidebar navigation component providing quick access to Home and configured Redis servers.
pub struct ZedisSidebar {
    /// Internal state with cached server list.
    state: SidebarState,

    /// Compact server filter active when expanded with many connections.
    filter_state: Entity<InputState>,

    /// Localized placeholders updated on UI language change.
    placeholders: Placeholders,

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

impl ZedisSidebar {
    /// Create a new sidebar component with event subscriptions.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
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
                GlobalEvent::RouteChanged(Route::Home) => {
                    this.state.server_id = SharedString::default();
                }
                _ => {}
            }
            cx.notify();
        }));

        let filter_state = cx.new(|cx| InputState::new(window, cx).clean_on_escape());
        let mut placeholders = Placeholders::new(cx);
        placeholders.add(&filter_state, |cx| i18n_sidebar(cx, "filter_placeholder"), window, cx);
        subscriptions.push(cx.subscribe(&filter_state, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        }));

        let load_logo = |name: &str| {
            let bytes = Assets::get(name).map(|item| item.data).unwrap_or_default();
            Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()))
        };
        let mut this = Self {
            state: SidebarState::default(),
            filter_state,
            placeholders,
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
    pub(crate) fn set_servers_for_test(&mut self, entries: &[(&str, &str)], cx: &mut Context<Self>) {
        let servers = entries
            .iter()
            .map(|(id, name)| SidebarServerEntry {
                id: (*id).to_string().into(),
                name: (*name).to_string().into(),
                endpoint: "127.0.0.1:6379".into(),
                tag: String::new().into(),
                tag_color_key: None,
            })
            .collect();
        self.state.sections = vec![SidebarSection {
            key: "__none__".into(),
            group: None,
            servers,
        }];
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
}

impl Render for ZedisSidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.placeholders.follow(window, cx);
        let look = list_look(cx);
        let sidebar_collapsed = look.sidebar_collapsed;
        let is_match_route = !matches!(
            cx.global::<ZedisGlobalStore>().read(cx).route(),
            Route::Protos | Route::Scripts,
        );
        let is_home_current = is_match_route && self.state.server_id.is_empty();
        let show_pinned_home = home_lives_in_the_sidebar();
        let total_servers: usize = self.state.sections.iter().map(|s| s.servers.len()).sum();
        let show_filter = !sidebar_collapsed && total_servers >= SIDEBAR_FILTER_THRESHOLD;
        let filter_query = if show_filter {
            self.filter_state.read(cx).value().trim().to_lowercase()
        } else {
            String::new()
        };
        let theme = cx.theme();
        let sidebar_bg = theme.sidebar;
        let sidebar_border = theme.sidebar_border;
        let muted_fg = theme.muted_foreground;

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
            .when(show_filter, |this| {
                this.child(
                    div().flex_none().mx_2().mt_2().mb_1().child(
                        Input::new(&self.filter_state)
                            .id(SIDEBAR_FILTER_ID)
                            .small()
                            .cleanable(true)
                            .prefix(Icon::new(IconName::Search).text_color(muted_fg)),
                    ),
                )
            })
            .child(div().flex_1().size_full().min_h_0().child(self.render_server_list(
                is_match_route,
                &filter_query,
                &look,
                window,
                cx,
            )))
    }
}

#[cfg(test)]
mod tests;
