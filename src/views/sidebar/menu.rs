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

use super::ZedisSidebar;
use crate::helpers::SidebarServerAction;
use crate::states::{ZedisGlobalStore, account_is_read_only, i18n_common, i18n_servers, i18n_sidebar};
use gpui::{Action, App, Context, DismissEvent, Pixels, SharedString, WeakEntity, Window, px};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use zedis_ui::{ZedisFormField, ZedisFormOptions};

/// The new group dialog's one field.
const NEW_GROUP_FIELD: &str = "group";

/// Audited fixed modal width for the Move-to-New-Group prompt.
const NEW_GROUP_DIALOG_WIDTH: Pixels = px(420.);

/// Context inputs describing a saved connection for building its context menu.
pub(crate) struct ServerMenuOptions<'a> {
    pub id: SharedString,
    /// The group it is in; `None` for none.
    pub group: Option<String>,
    /// Every named group the list shows.
    pub groups: &'a [String],
    pub ungrouped: SharedString,
    /// Whether write operations (`Edit`, `Clone`, `Move to group`, `Delete`)
    /// are permitted on this account.
    pub may_change: bool,
    /// Optional workspace link toggle (`Some(true)` = Disconnect,
    /// `Some(false)` = Reconnect, `None` = omitted).
    pub link: Option<bool>,
}

/// Action constructors decoupling the shared menu layout from the dispatching
/// view (`SidebarServerAction` on the sidebar, `ServersCardAction` on Home cards).
#[derive(Clone, Copy)]
pub(crate) struct ServerMenuActionBuilders {
    pub open: fn(SharedString) -> Box<dyn Action>,
    pub open_in_new_tab: fn(SharedString) -> Box<dyn Action>,
    pub edit: fn(SharedString) -> Box<dyn Action>,
    pub clone: fn(SharedString) -> Box<dyn Action>,
    pub diagnose: fn(SharedString) -> Box<dyn Action>,
    pub export: fn(SharedString) -> Box<dyn Action>,
    pub move_to_group: fn(SharedString, SharedString) -> Box<dyn Action>,
    pub move_to_new_group: fn(SharedString) -> Box<dyn Action>,
    pub disconnect: Option<fn(SharedString) -> Box<dyn Action>>,
    pub reconnect: Option<fn(SharedString) -> Box<dyn Action>>,
    pub delete: fn(SharedString) -> Box<dyn Action>,
}

/// Populate a connection's right-click context menu cleanly for both the
/// sidebar list and Home connection cards.
pub(crate) fn populate_server_context_menu(
    menu: PopupMenu,
    opts: &ServerMenuOptions<'_>,
    actions: ServerMenuActionBuilders,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let id = opts.id.clone();
    let act = |make: fn(SharedString) -> Box<dyn Action>| make(id.clone());
    let mut menu = menu
        .menu(i18n_sidebar(cx, "server_open"), act(actions.open))
        .menu(i18n_sidebar(cx, "server_open_new_tab"), act(actions.open_in_new_tab))
        .separator();
    if opts.may_change {
        menu = menu
            .menu(i18n_sidebar(cx, "server_edit"), act(actions.edit))
            .menu(i18n_sidebar(cx, "server_clone"), act(actions.clone));
    }
    menu = menu
        .menu(i18n_sidebar(cx, "server_diagnose"), act(actions.diagnose))
        .menu(i18n_sidebar(cx, "server_export"), act(actions.export));

    if opts.may_change {
        let (group_id, current, groups, ungrouped, new_group, move_to_group, move_to_new_group) = (
            opts.id.clone(),
            opts.group.clone(),
            opts.groups.to_vec(),
            opts.ungrouped.clone(),
            i18n_sidebar(cx, "server_new_group"),
            actions.move_to_group,
            actions.move_to_new_group,
        );
        menu = menu.submenu(
            i18n_sidebar(cx, "server_move_to_group"),
            window,
            cx,
            move |submenu, _, _| {
                let to = |group: &str| move_to_group(group_id.clone(), group.to_string().into());
                let submenu = groups.iter().fold(submenu, |submenu, group| {
                    submenu.menu_with_check(group.clone(), current.as_ref() == Some(group), to(group))
                });
                submenu
                    .menu_with_check(ungrouped.clone(), current.is_none(), to(""))
                    .separator()
                    .menu(new_group.clone(), move_to_new_group(group_id.clone()))
            },
        );
    }

    if opts.link.is_some() || opts.may_change {
        menu = menu.separator();
    }
    menu = match opts.link {
        Some(true) => {
            if let Some(disconnect) = actions.disconnect {
                menu.menu(i18n_sidebar(cx, "server_disconnect"), act(disconnect))
            } else {
                menu
            }
        }
        Some(false) => {
            if let Some(reconnect) = actions.reconnect {
                menu.menu(i18n_sidebar(cx, "server_reconnect"), act(reconnect))
            } else {
                menu
            }
        }
        None => menu,
    };
    if opts.may_change {
        menu = menu.item(
            PopupMenuItem::new(i18n_sidebar(cx, "server_delete"))
                .action(act(actions.delete))
                .danger(),
        );
    }
    menu
}

/// What a connection's menu in the list offers, and about which connection.
pub(super) struct ServerMenu {
    pub(super) sidebar: WeakEntity<ZedisSidebar>,
    pub(super) id: SharedString,
    /// The group it is in; `None` for none.
    pub(super) group: Option<String>,
    /// Every named group the list shows.
    pub(super) groups: Vec<String>,
    pub(super) ungrouped: SharedString,
    /// The link toggle: `Some(true)` offers Disconnect, `Some(false)`
    /// Reconnect, `None` (no workspace tab on it) neither.
    pub(super) link: Option<bool>,
}

const SIDEBAR_MENU_ACTIONS: ServerMenuActionBuilders = ServerMenuActionBuilders {
    open: |id| Box::new(SidebarServerAction::Open(id)),
    open_in_new_tab: |id| Box::new(SidebarServerAction::OpenInNewTab(id)),
    edit: |id| Box::new(SidebarServerAction::Edit(id)),
    clone: |id| Box::new(SidebarServerAction::Clone(id)),
    diagnose: |id| Box::new(SidebarServerAction::Diagnose(id)),
    export: |id| Box::new(SidebarServerAction::Export(id)),
    move_to_group: |id, group| Box::new(SidebarServerAction::MoveToGroup { id, group }),
    move_to_new_group: |id| Box::new(SidebarServerAction::MoveToNewGroup(id)),
    disconnect: Some(|id| Box::new(SidebarServerAction::Disconnect(id))),
    reconnect: Some(|id| Box::new(SidebarServerAction::Reconnect(id))),
    delete: |id| Box::new(SidebarServerAction::Delete(id)),
};

impl ServerMenu {
    /// Populate the right-click context menu for a connection entry and keep
    /// the sidebar aware of which row currently owns an open popup.
    pub(super) fn build(&self, menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
        // Built as it opens: the row drops its tooltip and holds its open wash until dismiss.
        let sidebar = self.sidebar.clone();
        let _ = sidebar.update(cx, |sidebar, cx| {
            sidebar.set_menu_open(Some(self.id.clone()), cx);
        });
        cx.subscribe_self(move |_, _: &DismissEvent, cx| {
            let _ = sidebar.update(cx, |sidebar, cx| {
                sidebar.set_menu_open(None, cx);
            });
        })
        .detach();
        let opts = ServerMenuOptions {
            id: self.id.clone(),
            group: self.group.clone(),
            groups: &self.groups,
            ungrouped: self.ungrouped.clone(),
            may_change: !account_is_read_only(),
            link: self.link,
        };
        populate_server_context_menu(menu, &opts, SIDEBAR_MENU_ACTIONS, window, cx)
    }
}

/// Name a group and move `server_id` into it — the sidebar menu's
/// Move to Group › New Group… (#219). One field, the connection form's own
/// wording for it; a name that is already a group simply moves there, and
/// surrounding spaces are not part of a name (`set_server_group` trims).
pub(crate) fn open_new_group_dialog(server_id: SharedString, window: &mut Window, cx: &mut App) {
    ZedisFormOptions::new(vec![
        ZedisFormField::new(NEW_GROUP_FIELD, i18n_servers(cx, "group"))
            .placeholder(i18n_servers(cx, "group_placeholder"))
            .required()
            .focus(),
    ])
    .title(i18n_sidebar(cx, "new_group_title"))
    .confirm_label(i18n_sidebar(cx, "new_group_confirm"))
    .cancel_label(i18n_common(cx, "cancel"))
    .on_dialog_submit(move |values, _window, cx| {
        let name = values
            .get(NEW_GROUP_FIELD)
            .map(|name| name.trim().to_string())
            .unwrap_or_default();
        if name.is_empty() {
            return false;
        }
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.set_server_group(&server_id, Some(name), cx));
        true
    })
    .dialog_width(NEW_GROUP_DIALOG_WIDTH)
    .open_dialog(window, cx);
}
