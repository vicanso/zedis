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

//! Visual tokens and focusable row button primitive for [`super::ZedisSidebar`].

use crate::helpers::{healthy_color, humanize_keystroke, sidebar_accent_color, sidebar_active_group_surface};
use crate::states::ZedisGlobalStore;
use gpui::{App, ElementId, Hsla, Pixels, SharedString, Window, prelude::*};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{ActiveTheme, ThemeStyled};
use rust_i18n::t;

/// Shared visual tokens computed once per sidebar render pass.
pub(super) struct ListLook {
    pub(super) sidebar_collapsed: bool,
    pub(super) new_tab_hint: SharedString,
    pub(super) dup_tab_hint: SharedString,
    pub(super) list_active_bg: Hsla,
    pub(super) list_active_fg: Hsla,
    pub(super) hover_bg: Hsla,
    pub(super) pressed_bg: Hsla,
    pub(super) row_fg: Hsla,
    pub(super) muted_fg: Hsla,
    pub(super) divider_color: Hsla,
    pub(super) accent_color: Hsla,
    pub(super) connected_color: Hsla,
    pub(super) reconnecting_color: Hsla,
    pub(super) offline_color: Hsla,
    pub(super) dot_ring_color: Hsla,
    pub(super) active_group_bg: Hsla,
    pub(super) active_group_border: Hsla,
    pub(super) dark: bool,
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
