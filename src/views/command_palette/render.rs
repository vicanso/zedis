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

//! Rendering for [`ZedisCommandPalette`]: adaptive overlay panel, cached row
//! projection with section headers, keyboard navigation, and scope legend.

use super::{COMMAND_PALETTE_BACKDROP_ID, PaletteCommand, PaletteItem, PaletteSection, Scope, ZedisCommandPalette};
use crate::helpers::{get_mono_font_family, hot_key_label};
use crate::states::i18n_command_palette;
use crate::views::OverlayLayout;
use crate::views::overlay_handoff::{
    OverlayEntrance, finish_overlay_backdrop, overlay_backdrop, overlay_dismiss_button, style_overlay_panel,
};
use gpui::{
    App, ClickEvent, Context, Div, Hsla, KeyDownEvent, Pixels, SharedString, Stateful, Window, div, prelude::*,
};
use gpui_kit::TestSupportExt;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{ActiveTheme, StyledExt, h_flex, kbd::Kbd, label::Label, v_flex};
use std::mem::take;

/// One `<sigil> label` segment of the palette footer's scope legend.
fn scope_hint(sigil: &str, label: SharedString, text: Hsla) -> impl IntoElement {
    h_flex()
        .id(SharedString::from(format!("palette-scope-{sigil}")))
        .gap_1p5()
        .items_center()
        .child(Kbd::label(sigil.to_string()))
        .child(Label::new(label).text_xs().text_color(text))
}

struct RowPaletteTheme {
    radius: Pixels,
    hover: Hsla,
    active: Hsla,
    muted: Hsla,
}

impl ZedisCommandPalette {
    /// Rebuild and rank cached items only when `(scope, query, key_tree_id)` changed.
    fn sync_cached_items(&mut self, cx: &Context<Self>) -> (Scope, String) {
        let (scope, query_str) = self.parse_query(cx);
        let key_tree_id = self.server_state.read(cx).key_tree_id().to_string();
        let signature_current = self
            .items_signature
            .as_ref()
            .is_some_and(|(s, q, id)| *s == scope && q == &query_str && id == &key_tree_id);
        if !signature_current {
            // A new query (or scope) is a new list: the best match is the
            // one to highlight, not whatever row the old list had selected.
            // A scan page landing under the same query keeps the selection.
            let query_changed = self
                .items_signature
                .as_ref()
                .is_none_or(|(s, q, _)| *s != scope || q != &query_str);
            if query_changed {
                self.selected = 0;
                self.scroll_handle.scroll_to_item(0);
            }
            self.cached_items = self.build_items(scope, &query_str, cx);
            self.cached_order = Self::ranked(&self.cached_items, &query_str);
            self.items_signature = Some((scope, query_str.clone(), key_tree_id));
        }
        (scope, query_str)
    }

    fn render_palette_row(
        row: usize,
        it: &PaletteItem,
        is_sel: bool,
        colors: &RowPaletteTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let hover = colors.hover;
        let active = colors.active;
        let muted = colors.muted;
        let cmd = it.command.clone();
        let is_key = matches!(it.command, PaletteCommand::Key(_));
        let mut r = h_flex()
            .id(("zedis-palette-row", row))
            .test_support()
            .w_full()
            .items_center()
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded(colors.radius)
            .when(!is_sel, |this| this.hover(move |this| this.bg(hover)))
            .child(
                div().flex_1().min_w_0().overflow_hidden().child(
                    Label::new(it.label.clone())
                        .text_sm()
                        .when(is_key, |label| label.font_family(get_mono_font_family()))
                        .truncate(),
                ),
            )
            .when(!it.hint.is_empty(), |this| {
                this.child(
                    div()
                        .flex_none()
                        .child(Label::new(it.hint.clone()).text_xs().text_color(muted)),
                )
            })
            .when_some(it.shortcut.and_then(hot_key_label), |this, label| {
                this.child(Kbd::label(label).outline().flex_none())
            })
            // Pressed shows on mouse-down; the command runs on a
            // click (down and up on this row), so dragging off
            // cancels. stop_propagation keeps the click from
            // reaching the backdrop's close handler.
            .active(move |this| this.bg(active))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                let mods = e.modifiers();
                this.execute(&cmd, mods.secondary(cx), mods.shift, window, cx);
                cx.stop_propagation();
            }));
        if is_sel {
            r = r.bg(active);
        }
        r
    }

    fn build_results_list(
        &self,
        query_str: &str,
        selected: usize,
        list_max_h: Pixels,
        colors: &RowPaletteTheme,
        cx: &mut Context<Self>,
    ) -> (Stateful<Div>, Vec<usize>) {
        let items = &self.cached_items;
        let order = &self.cached_order;
        let count = order.len();
        let muted = colors.muted;
        // Rows are direct children of this tracked, scrollable
        // container so `scroll_handle.scroll_to_item(ix)` lines up with
        // the row index. `max_h` caps the list and triggers scrolling;
        // because the panel is no longer stretched (backdrop uses
        // `items_start`), the list sizes to its content below the cap,
        // so the popup is adaptive on Home.
        let mut list = v_flex()
            .id("zedis-palette-list")
            .w_full()
            .gap_0p5()
            .p_1()
            .max_h(list_max_h)
            .overflow_y_scroll()
            .track_scroll(&self.scroll_handle);
        let mut row_to_child: Vec<usize> = Vec::with_capacity(count);
        if count == 0 {
            list = list.child(
                h_flex().w_full().justify_center().py_3().child(
                    Label::new(i18n_command_palette(cx, "empty"))
                        .text_sm()
                        .text_color(muted),
                ),
            );
            return (list, row_to_child);
        }
        let mut last_section: Option<PaletteSection> = None;
        let mut child_idx: usize = 0;
        for (row, &item_idx) in order.iter().enumerate() {
            let it = &items[item_idx];
            if query_str.is_empty()
                && let Some(section) = it.section
                && last_section != Some(section)
            {
                last_section = Some(section);
                let header_idx = child_idx;
                child_idx += 1;
                list = list.child(
                    div()
                        .id(("zedis-palette-section", header_idx))
                        .test_support()
                        .px_2()
                        .when(row > 0, |this| this.pt_2())
                        .when(row == 0, |this| this.pt_0p5())
                        .pb_0p5()
                        .child(
                            Label::new(i18n_command_palette(cx, section.i18n_key()))
                                .text_xs()
                                .font_medium()
                                .text_color(muted),
                        ),
                );
            }
            row_to_child.push(child_idx);
            child_idx += 1;
            list = list.child(Self::render_palette_row(row, it, row == selected, colors, cx));
        }
        (list, row_to_child)
    }

    fn render_backdrop(
        &self,
        count: usize,
        selected: usize,
        row_to_child: Vec<usize>,
        chosen: Option<PaletteCommand>,
        entrance: OverlayEntrance,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        overlay_backdrop(COMMAND_PALETTE_BACKDROP_ID, &self.focus_handle, entrance)
            // Wheel events stay on the palette instead of scrolling the page.
            // A click (down and up) on the dim backdrop closes. The panel
            // swallows its own mouse-downs, so a drag that starts inside
            // the panel and ends out here is not a click.
            .on_click(cx.listener(|this, _, _window, cx| this.dismiss(cx)))
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        this.dismiss(cx);
                        cx.stop_propagation();
                    }
                    "down" => {
                        if count > 0 {
                            this.selected = (selected + 1).min(count - 1);
                            let child_ix = row_to_child.get(this.selected).copied().unwrap_or(this.selected);
                            this.scroll_handle.scroll_to_item(child_ix);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "up" => {
                        this.selected = selected.saturating_sub(1);
                        let child_ix = if this.selected == 0 {
                            0
                        } else {
                            row_to_child.get(this.selected).copied().unwrap_or(this.selected)
                        };
                        this.scroll_handle.scroll_to_item(child_ix);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "enter" => {
                        if let Some(cmd) = &chosen {
                            let mods = &event.keystroke.modifiers;
                            this.execute(cmd, mods.secondary(cx), mods.shift, window, cx);
                        }
                        cx.stop_propagation();
                    }
                    // Everything else (typing) falls through to the input.
                    _ => {}
                }
            }))
    }

    fn render_general_footer(query_str: &str, border: Hsla, muted: Hsla, cx: &App) -> Div {
        // Footer: the `>` / `*` scope legend, plus (while typing)
        // a note that ⌘K key results are the *loaded* subset and
        // ⌘F searches the whole database — drawing the ⌘K/⌘F line.
        v_flex()
            .w_full()
            .border_t_1()
            .border_color(border)
            .child(
                h_flex()
                    .gap_4()
                    .px_3()
                    .py_1p5()
                    .child(scope_hint(">", i18n_command_palette(cx, "scope_commands"), muted))
                    .child(scope_hint("*", i18n_command_palette(cx, "scope_favorites"), muted)),
            )
            .when(!query_str.is_empty(), |this| {
                this.child(
                    Label::new(i18n_command_palette(cx, "keys_hint"))
                        .text_xs()
                        .text_color(muted)
                        .px_3()
                        .pb_1p5(),
                )
            })
    }
}

impl Render for ZedisCommandPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            self.handoff.sync_open(false);
            // Zero-footprint when closed; hand back (or on) the focus the
            // palette took, deferred here from the window-less close paths.
            if take(&mut self.pending_restore) {
                self.hand_focus_on(window, cx);
            }
            return div().into_any_element();
        }
        let entrance_epoch = self.handoff.sync_open(true);

        // Long-lived (the root keeps it), so the placeholder follows a
        // language change made since it was built (#222).
        self.placeholders.follow(window, cx);

        // Deferred from `toggle` (global action handler has no Window):
        // reset and focus the search input on the first render after open.
        if self.pending_focus {
            self.pending_focus = false;
            self.prev_focus = self.handoff.opener_focus(|| window.focused(cx));
            self.query.update(cx, |state, cx| {
                state.set_value(SharedString::default(), window, cx);
                state.focus(window, cx);
            });
        }

        let (scope, query_str) = self.sync_cached_items(cx);
        let count = self.cached_order.len();
        let selected = if count == 0 { 0 } else { self.selected.min(count - 1) };
        let chosen = self
            .cached_order
            .get(selected)
            .map(|&i| self.cached_items[i].command.clone());

        let theme = cx.theme();
        let border = theme.border;
        let colors = RowPaletteTheme {
            radius: theme.radius,
            hover: theme.list_hover,
            active: theme.list_active,
            muted: theme.muted_foreground,
        };
        let muted = colors.muted;

        let layout = OverlayLayout::for_viewport(window, 40.0, 31.5);
        let entrance = OverlayEntrance::sample("command-palette-entrance", entrance_epoch, window, cx);
        let (list, row_to_child) = self.build_results_list(&query_str, selected, layout.list_max_h(6.0), &colors, cx);
        let backdrop = self.render_backdrop(count, selected, row_to_child, chosen, entrance, cx);

        let entity = cx.entity();
        let panel = style_overlay_panel(v_flex(), layout, entrance, cx)
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(div().flex_1().min_w_0().child(Input::new(&self.query)))
                    .child(overlay_dismiss_button(
                        "command-palette-esc-dismiss",
                        move |_, cx| {
                            entity.update(cx, |this, cx| this.dismiss(cx));
                        },
                        cx,
                    )),
            )
            .child(
                div().relative().child(list).child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .child(Scrollbar::vertical(&self.scroll_handle).mode(ScrollbarMode::Always)),
                ),
            )
            .when(scope == Scope::General, |this| {
                this.child(Self::render_general_footer(&query_str, border, muted, cx))
            });
        finish_overlay_backdrop(backdrop, "command-palette-focus-trap", &self.focus_handle, panel)
    }
}
