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

//! Redis SET editor table configuration atop [`ZedisKvTable`].

use crate::{
    components::single_value_columns,
    states::{ZedisServerState, i18n_set_editor},
    views::{ZedisKvTable, open_set_ismember_dialog},
};
use gpui::{App, Entity, Window, prelude::*};
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::PopupMenuItem;
use std::rc::Rc;
use tracing::info;

/// Creates a [`ZedisKvTable`] configured for a Redis SET key.
pub fn new_set_kv_table(
    server_state: Entity<ZedisServerState>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ZedisKvTable> {
    let action_server_state = server_state.clone();
    info!("Creating new SET table view");
    cx.new(|cx| {
        let mut table = ZedisKvTable::new(single_value_columns(cx), server_state, window, cx);
        table.set_more_menu_factory(Rc::new(move |_window, cx| {
            let state_for_click = action_server_state.clone();
            vec![
                PopupMenuItem::new(i18n_set_editor(cx, "check_members_tooltip"))
                    .icon(IconName::ListCheck)
                    .on_click(move |_, window, cx| {
                        open_set_ismember_dialog(state_for_click.clone(), window, cx);
                    }),
            ]
        }));
        table
    })
}
