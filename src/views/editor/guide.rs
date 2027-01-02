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

//! No-key empty state and paired-row shortcut guide card for [`ZedisEditor`].

use super::*;
use crate::connection::Capability;
use crate::helpers::has_file_dialogs;
use gpui::{App, Bounds, Hsla, Pixels, canvas, rems};
use rust_i18n::t;

/// The no-key screen's shortcut list, by hot key id — only actions that work
/// with nothing selected (key-bound ones like save / TTL / rename / delete
/// would be misleading there), find/browse on the left, act on the right.
/// Each id is also its description key in the `shortcuts.` section, as in
/// the ⌘/ overlay. A shortcut that does not work here drops out through
/// [`hot_key_label`]: in the browser, ⌘N (a browser window).
pub(super) const FIND_HINTS: [&str; 4] = ["search", "command_palette", "recent_keys", "multi_search"];
pub(super) const ACT_HINTS: [&str; 4] = ["new_key", "reload_keys", "terminal", "keyboard_shortcuts"];
/// The empty editor's *New key* button.
pub(super) const EMPTY_NEW_KEY_ID: &str = "empty-new-key";

/// Maximum width of the guide card in rems.
const GUIDE_CARD_MAX_REMS: f32 = 30.0;
/// Minimum editor pane width (card max width + outer `px_6` horizontal padding)
/// needed to keep the two-column shortcut grid side by side without squeezing
/// keycaps or localized labels. Narrower panes (e.g. `960×600` or enlarged
/// `18px` UI font) stack into a single column cleanly.
const GUIDE_TWO_COL_MIN_PANE_REMS: f32 = GUIDE_CARD_MAX_REMS + 3.0;

/// Returns `true` when the editor pane is narrower than the two-column
/// shortcut grid comfortably fits at the active `rem_size`.
pub(super) fn is_single_column(pane_width: Pixels, rem_size: Pixels) -> bool {
    let rem_px = rem_size.as_f32().max(1.0);
    pane_width.as_f32() < GUIDE_TWO_COL_MIN_PANE_REMS * rem_px
}

/// One shortcut hint cell: outline keycap badge on the left, wrapped label on the right.
fn hint_cell(
    id: &str,
    shortcut: String,
    label: SharedString,
    muted: Hsla,
    mono: SharedString,
    two_column: bool,
) -> impl IntoElement {
    h_flex()
        .id(SharedString::from(format!("empty-guide-hint-{id}")))
        .test_support()
        .when(two_column, |this| this.flex_1())
        .when(!two_column, |this| this.w_full())
        .min_w_0()
        .items_start()
        .gap_2()
        .child(Kbd::label(shortcut).outline().min_w(rems(3.75)).font_family(mono))
        .child(
            Label::new(label)
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(muted)
                .whitespace_normal(),
        )
}

/// Shortcut hints rendered either as paired rows (shared row track so wrapped
/// labels keep peer cells aligned) or as a single stacked column in narrow panes.
fn render_shortcut_grid(cx: &App, single_column: bool, muted: Hsla, mono: SharedString) -> impl IntoElement {
    let find_items: Vec<(&'static str, String)> = FIND_HINTS
        .iter()
        .filter_map(|&id| hot_key_label(id).map(|shortcut| (id, shortcut)))
        .collect();
    let act_items: Vec<(&'static str, String)> = ACT_HINTS
        .iter()
        .filter_map(|&id| hot_key_label(id).map(|shortcut| (id, shortcut)))
        .collect();

    if single_column {
        return v_flex()
            .w_full()
            .gap_1p5()
            .children(
                find_items
                    .into_iter()
                    .chain(act_items)
                    .map(|(id, shortcut)| hint_cell(id, shortcut, i18n_shortcuts(cx, id), muted, mono.clone(), false)),
            )
            .into_any_element();
    }

    let row_count = find_items.len().max(act_items.len());
    let mut rows = v_flex().w_full().gap_1p5();
    for row_idx in 0..row_count {
        let left = find_items.get(row_idx).map(|(id, shortcut)| {
            hint_cell(id, shortcut.clone(), i18n_shortcuts(cx, id), muted, mono.clone(), true).into_any_element()
        });
        let right = act_items.get(row_idx).map(|(id, shortcut)| {
            hint_cell(id, shortcut.clone(), i18n_shortcuts(cx, id), muted, mono.clone(), true).into_any_element()
        });
        rows = rows.child(
            h_flex()
                .w_full()
                .items_start()
                .gap_x_6()
                .child(left.unwrap_or_else(|| div().flex_1().min_w_0().into_any_element()))
                .child(right.unwrap_or_else(|| div().flex_1().min_w_0().into_any_element())),
        );
    }
    rows.into_any_element()
}

/// One tree tip row inside the guide card footer.
fn tip_row(id: &'static str, icon: Icon, text: SharedString, muted: Hsla) -> impl IntoElement {
    h_flex()
        .id(SharedString::from(format!("empty-guide-tip-{id}")))
        .test_support()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_2()
        .child(
            div()
                .w_4()
                .flex_none()
                .pt_0p5()
                .flex()
                .justify_center()
                .child(icon.small().text_color(muted.alpha(0.85))),
        )
        .child(
            Label::new(text)
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(muted)
                .whitespace_normal(),
        )
}

impl ZedisEditor {
    /// Empty editor view shown while connected with no key selected.
    pub(super) fn render_no_key_selected(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let show_guide = !cx
            .global::<ZedisGlobalStore>()
            .read(cx)
            .hint_dismissed(HINT_EDITOR_GUIDE);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let fg = theme.foreground;
        let border = theme.border;
        let card_bg = card_background(cx);
        let mono: SharedString = get_mono_font_family().into();

        let pane_width = self
            .guide_pane_width
            .get()
            .or_else(|| cx.global::<ZedisGlobalStore>().read(cx).content_width())
            .unwrap_or_else(|| window.viewport_size().width);
        let single_column = is_single_column(pane_width, window.rem_size());
        let slot = self.guide_pane_width.clone();
        let view = cx.entity().downgrade();
        let width_probe = canvas(
            move |bounds: Bounds<Pixels>, window: &mut Window, _cx: &mut App| {
                let width = bounds.size.width;
                if slot.get() == Some(width) {
                    return;
                }
                slot.set(Some(width));
                if is_single_column(width, window.rem_size()) != single_column {
                    window.on_next_frame(move |_, cx| {
                        let _ = view.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        // The one action that is not already on the tree or a shortcut
        // the guide lists: create a key. Search / terminal / multi-search
        // live in the card below (and ⌘F / ⌘J / ⌘⇧F). Only where a key can
        // be created: on a read-only connection or account the press did
        // nothing at all (`emit_editor_action` refuses it), while the tree's
        // own button says why it is grey.
        let (can_create, is_write_locked) = {
            let state = self.server_state.read(cx);
            (state.can(Capability::CreateKey), state.is_write_locked())
        };
        let write_locked_tooltip: SharedString = i18n_status_bar(cx, "write_locked_tooltip")
            .replace("%{minutes}", &(WRITE_UNLOCK_SECS / 60).to_string())
            .into();
        let quick_actions = h_flex()
            .mt_3()
            .gap_2()
            .flex_wrap()
            .justify_center()
            .when(is_write_locked, |row| {
                row.child(
                    Button::new("zedis-editor-unlock-writes")
                        .warning()
                        .small()
                        .compact()
                        .icon(IconName::Lock)
                        .label(i18n_editor(cx, "unlock_writes"))
                        .tooltip(write_locked_tooltip)
                        .on_click(cx.listener(|this, _, window, cx| {
                            confirm_unlock_writes(this.server_state.clone(), None, None, window, cx, |_, _| {});
                        })),
                )
            })
            .when(can_create || is_write_locked, |row| {
                let tooltip = if is_write_locked {
                    Some(i18n_common(cx, "unlock_to_continue"))
                } else {
                    hot_key_label("new_key").map(SharedString::from)
                };
                row.child(
                    Button::new(EMPTY_NEW_KEY_ID)
                        .outline()
                        .small()
                        .icon(IconName::Plus)
                        .label(i18n_shortcuts(cx, "new_key"))
                        .when_some(tooltip, |button, tip| button.tooltip(tip))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.server_state.read(cx).is_write_locked() {
                                let server_state = this.server_state.clone();
                                confirm_unlock_writes(server_state.clone(), None, None, window, cx, move |_, cx| {
                                    server_state.update(cx, |state, cx| {
                                        state.emit_editor_action(EditorAction::Create, cx);
                                    });
                                });
                                return;
                            }
                            this.server_state
                                .update(cx, |state, cx| state.emit_editor_action(EditorAction::Create, cx));
                        })),
                )
            });

        let shortcut = hot_key_label("command_palette")
            .unwrap_or_default()
            .replace(' ', "\u{00A0}");
        let panels_tip: SharedString = t!(
            "editor.guide_panels",
            shortcut = shortcut,
            locale = cx.global::<ZedisGlobalStore>().read(cx).locale()
        )
        .to_string()
        .into();

        // One card for discoverability blocks — shared width, border, and
        // hairline dividers keep hierarchy without floating sections.
        let guide = v_flex()
            .mt_4()
            .w_full()
            .min_w_0()
            .max_w(rems(GUIDE_CARD_MAX_REMS))
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(border)
            .bg(card_bg)
            .overflow_hidden()
            .child(
                v_flex()
                    .px_4()
                    .py_3()
                    .gap_2p5()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                Label::new(i18n_shortcuts(cx, "title"))
                                    .text_xs()
                                    .font_medium()
                                    .text_color(muted),
                            )
                            // The card is for the first visits; after that it
                            // is the same two lists every time no key is
                            // open. Closing it is remembered (⌘/ still has
                            // the shortcuts).
                            .child(
                                Button::new("empty-guide-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .tooltip(i18n_editor(cx, "hide_guide"))
                                    .on_click(cx.listener(|_this, _, _window, cx| {
                                        update_app_state_and_save_quiet(cx, "dismiss_hint_editor_guide", |state, _| {
                                            state.dismiss_hint(HINT_EDITOR_GUIDE)
                                        });
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(render_shortcut_grid(cx, single_column, muted, mono)),
            )
            .child(
                v_flex()
                    .px_4()
                    .py_3()
                    .gap_1p5()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        Label::new(i18n_editor(cx, "tree_tips_title"))
                            .text_xs()
                            .font_medium()
                            .text_color(muted),
                    )
                    .child(tip_row(
                        "select",
                        Icon::new(IconName::FolderOpen),
                        i18n_editor(cx, "tree_tip_select"),
                        muted,
                    ))
                    // The two tips that mention export have a wording without
                    // it for the build that has none (`has_file_dialogs`).
                    .child(tip_row(
                        "context",
                        Icon::new(IconName::Menu),
                        i18n_editor(
                            cx,
                            if has_file_dialogs() {
                                "tree_tip_context"
                            } else {
                                "tree_tip_context_web"
                            },
                        ),
                        muted,
                    ))
                    .child(tip_row(
                        "filters",
                        Icon::new(IconName::Settings2),
                        i18n_editor(cx, "tree_tip_filters"),
                        muted,
                    ))
                    .child(tip_row(
                        "multi",
                        Icon::new(IconName::SquareCheck),
                        i18n_editor(
                            cx,
                            if has_file_dialogs() {
                                "tree_tip_multi"
                            } else {
                                "tree_tip_multi_web"
                            },
                        ),
                        muted,
                    ))
                    .child(tip_row(
                        "panels",
                        Icon::new(IconName::LayoutDashboard),
                        panels_tip,
                        muted,
                    )),
            );

        div()
            .id("editor-no-key-scroll")
            .test_support()
            .relative()
            .size_full()
            .child(
                v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    // Optical centering: with the taller card the geometric
                    // center reads a little low — bias the whole block upward.
                    .pt_4()
                    .pb_8()
                    .px_6()
                    .gap_2()
                    .child(Icon::new(IconName::Inbox).size(rems(2.85)).text_color(muted.alpha(0.5)))
                    .child(
                        Label::new(i18n_editor(cx, "no_key_selected_title"))
                            .font_medium()
                            .text_color(fg),
                    )
                    .child(
                        Label::new(i18n_editor(cx, "no_key_selected_hint"))
                            .text_sm()
                            .text_color(muted)
                            .text_center(),
                    )
                    .child(quick_actions)
                    .when(show_guide, |this| this.child(guide))
                    .overflow_y_scrollbar(),
            )
            .child(width_probe)
    }
}
