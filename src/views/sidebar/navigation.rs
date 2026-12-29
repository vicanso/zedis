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

//! Route navigation and rail collapse/expand controls for [`super::ZedisSidebar`].

use super::SIDEBAR_RAIL_TOGGLE_ID;
use crate::constants::{sidebar_collapsed_width, status_bar_height};
use crate::states::{Route, ZedisGlobalStore, i18n_sidebar, update_session_and_save};
use gpui::{App, Modifiers, SharedString, Window, prelude::*};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Sizable,
    button::{Button, ButtonVariants},
    h_flex,
};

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

pub(super) fn toggle_sidebar_collapsed(cx: &mut App) {
    update_session_and_save(cx, "toggle_sidebar_collapsed", |state, _| {
        state.toggle_sidebar_collapsed();
    });
}

/// The bottom band's collapse / expand toggle, centred in a leading slot as
/// wide as the rail: the button sits at the same place in both states.
pub(super) fn collapse_toggle(sidebar_collapsed: bool, window: &Window, cx: &App) -> impl IntoElement {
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
