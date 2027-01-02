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

//! Route navigation helpers for [`super::ZedisSidebar`].

use crate::states::{Route, ZedisGlobalStore};
use gpui::{App, BorrowAppContext, Modifiers, SharedString};

/// Whether the Home control belongs to the sidebar's top band.
#[cfg(not(target_family = "wasm"))]
pub(super) fn home_lives_in_the_sidebar() -> bool {
    true
}

#[cfg(target_family = "wasm")]
pub(super) fn home_lives_in_the_sidebar() -> bool {
    false
}

pub(super) fn navigate_home(is_home_current: bool, mods: Modifiers, cx: &mut App) {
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

pub(super) fn navigate_server(server_id: &SharedString, is_current: bool, mods: Modifiers, cx: &mut App) {
    let secondary = mods.secondary(cx);
    let force_new = secondary && mods.shift;
    let default_new_tab = cx.global::<ZedisGlobalStore>().read(cx).sidebar_click_new_tab();
    let want_new_tab = force_new || (default_new_tab != secondary);
    let is_server_route = cx.global::<ZedisGlobalStore>().read(cx).route().is_server();
    if is_current && is_server_route && !want_new_tab {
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
