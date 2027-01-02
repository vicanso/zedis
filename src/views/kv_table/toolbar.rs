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

//! Footer toolbar for [`ZedisKvTable`]: add / bulk paste, keyword filter,
//! CSV export, sorted-set score filter, type-native key ops, batch selection
//! actions, and pagination status.

use super::*;
use gpui::{Anchor, rems};
use gpui_kit::TestSupportExt;

/// Width of the keyword search input field in rems
const KEYWORD_INPUT_WIDTH_REMS: f32 = 12.5;
/// Element ID of the client-side "loaded only" filter label in the toolbar.
pub(super) const KV_TABLE_LOADED_ONLY_ID: &str = "kv-table-filter-loaded-only";

impl ZedisKvTable {
    pub(super) fn filter_loaded_only_label(&self, cx: &App) -> SharedString {
        t!(
            "kv_table.filter_loaded_only",
            count = self.projection.loaded_count(),
            locale = cx.global::<ZedisGlobalStore>().read(cx).locale()
        )
        .into()
    }
    pub(super) fn render_footer(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text_color = cx.theme().muted_foreground;

        // Determine if operations are allowed based on mode
        let selected_count = self.table_state.read(cx).delegate().selected_count();
        let key_ops = self.key_ops();
        let score_range = self.server_state.read(cx).zset_score_range();
        let is_write_locked = self.server_state.read(cx).is_write_locked();
        let can_add =
            self.mode.contains(KvTableMode::ADD) || (is_write_locked && self.base_mode.contains(KvTableMode::ADD));
        let can_filter = self.mode.contains(KvTableMode::FILTER);
        let show_export = saves_files() && self.items_count > 0 && Capability::ExportCsv.allowed(self.readonly);
        let has_key_ops = !key_ops.is_empty();
        let more_menu_factory = self.more_menu_factory.clone();
        let has_extra_more = more_menu_factory
            .as_ref()
            .is_some_and(|factory| !factory(window, cx).is_empty());
        let has_more_menu = has_extra_more || has_key_ops || show_export;

        // Search button with loading state
        let search_btn = Button::new("kv-table-search-btn")
            .ghost()
            .small()
            .icon(IconName::Search)
            .tooltip(i18n_kv_table(cx, "search_tooltip"))
            .loading(self.loading)
            .disabled(self.loading || !can_filter)
            .on_click(cx.listener(|this, _, window, cx| {
                this.request_filter(window, cx);
            }));

        // Completion indicator icon
        let status_icon = if self.done {
            Icon::new(IconName::CircleCheckBig) // All data loaded
        } else {
            Icon::new(IconName::CircleDotDashed) // More data available
        };

        h_flex()
            .flex_none()
            .w_full()
            .px_3()
            .py_1p5()
            // Left side: Add button and search input. It wraps:
            // beside an open entry panel the table is a third of its
            // usual width, and a second line of controls is better
            // than a filter box cut to "Fi".
            .child(
                h_flex()
                    .flex_wrap()
                    .min_w_0()
                    .gap_2()
                    .when(can_add, |this| {
                        let tooltip = if is_write_locked {
                            i18n_common(cx, "unlock_to_continue")
                        } else {
                            i18n_kv_table(cx, "add_value_tooltip")
                        };
                        this.child(
                            Button::new("add-value-btn")
                                .outline()
                                .icon(IconName::FilePlusCorner)
                                .label(i18n_common(cx, "add"))
                                .tooltip(tooltip)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.handle_add_row(window, cx);
                                })),
                        )
                    })
                    .when(can_filter, |this| {
                        // Its own box, so that the line wraps around
                        // it rather than squeezing it.
                        this.child(
                            div()
                                .flex_none()
                                .w(rems(KEYWORD_INPUT_WIDTH_REMS))
                                .child(Input::new(&self.keyword_state).suffix(search_btn).cleanable(true)),
                        )
                    })
                    // List and Stream have no server-side scan, so
                    // their filter only sees the loaded rows. Say so
                    // next to the box: a result that looks like a
                    // whole-key search but is not would be worse than
                    // no filter at all.
                    .when(can_filter && self.projection.spec().filters_client_side, |this| {
                        this.child(
                            div().id(KV_TABLE_LOADED_ONLY_ID).test_support().child(
                                Label::new(self.filter_loaded_only_label(cx))
                                    .text_xs()
                                    .text_color(text_color),
                            ),
                        )
                    })
                    .when_some(self.action_button_factory.as_ref(), |this, factory| {
                        this.children(factory(window, cx))
                    })
                    // A sorted set's own query: members are ordered
                    // by score, so a score window is what the type is
                    // for — the keyword box can only match names.
                    .when(can_filter && self.projection.key_type() == KeyType::Zset, |this| {
                        let active = score_range.is_some();
                        this.child(
                            Button::new("kv-table-score-filter")
                                .outline()
                                .selected(active)
                                .icon(IconName::Equal)
                                .label(i18n_zset_editor(cx, "score_filter_short"))
                                .tooltip(i18n_zset_editor(cx, "score_filter"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    open_score_filter_dialog(this.server_state.clone(), window, cx);
                                })),
                        )
                    })
                    .when_some(score_range, |this, (min, max)| {
                        this.child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    Label::new(format!("{min} … {max}"))
                                        .text_xs()
                                        .font_family(get_mono_font_family())
                                        .text_color(text_color),
                                )
                                .child(
                                    Button::new("kv-table-score-filter-clear")
                                        .ghost()
                                        .icon(IconName::X)
                                        .tooltip(i18n_zset_editor(cx, "score_filter_clear"))
                                        .on_click(cx.listener(|this, _, _window, cx| {
                                            this.server_state
                                                .update(cx, |state, cx| state.clear_zset_score_filter(cx));
                                        })),
                                ),
                        )
                    })
                    .when(self.can_batch_select(), |this| {
                        let active = self.multi_select_mode || selected_count > 0;
                        this.child(
                            Button::new("kv-table-multi-select-toggle")
                                .outline()
                                .selected(active)
                                .toggled(active)
                                .icon(IconName::SquareCheck)
                                .label(i18n_kv_table(cx, "select"))
                                .tooltip(i18n_key_tree(cx, "toggle_multi_select_mode"))
                                .on_click(cx.listener(|this, _, _window, cx| {
                                    this.multi_select_mode = !this.multi_select_mode;
                                    if !this.multi_select_mode {
                                        this.table_state
                                            .update(cx, |state, _| state.delegate_mut().clear_selection());
                                    }
                                    this.columns_dirty = true;
                                    cx.notify();
                                })),
                        )
                    })
                    .when(has_more_menu, |this| {
                        let weak_table = cx.weak_entity();
                        let more_menu_factory = more_menu_factory.clone();
                        this.child(
                            Button::new("kv-table-more-btn")
                                .ghost()
                                .icon(IconName::Ellipsis)
                                .tooltip(i18n_common(cx, "more"))
                                .dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, window, cx| {
                                    let mut has_prev = false;
                                    if let Some(factory) = more_menu_factory.as_ref() {
                                        let items = factory(window, cx);
                                        if !items.is_empty() {
                                            for item in items {
                                                menu = menu.item(item);
                                            }
                                            has_prev = true;
                                        }
                                    }
                                    if !key_ops.is_empty() {
                                        if has_prev {
                                            menu = menu.separator();
                                        }
                                        menu = menu.item(PopupMenuItem::label(i18n_key_ops(cx, "menu_tooltip")));
                                        for action in key_ops {
                                            let label_key = key_op_title_key(*action);
                                            menu = menu.item(
                                                PopupMenuItem::new(i18n_key_ops(cx, label_key))
                                                    .icon(IconName::Zap)
                                                    .action(Box::new(*action)),
                                            );
                                        }
                                        has_prev = true;
                                    }
                                    if show_export {
                                        if has_prev {
                                            menu = menu.separator();
                                        }
                                        let export_table = weak_table.clone();
                                        menu = menu.item(
                                            PopupMenuItem::new(i18n_common(cx, "export_csv"))
                                                .icon(IconName::Download)
                                                .on_click(move |_, _, cx| {
                                                    let _ = export_table.update(cx, |this, cx| {
                                                        this.export_csv(cx);
                                                    });
                                                }),
                                        );
                                    }
                                    menu
                                }),
                        )
                    })
                    // The selection chip only exists while something
                    // is ticked, so the toolbar keeps its usual shape
                    // until there is a batch to act on.
                    .when(selected_count > 0, |this| {
                        this.child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    Label::new(t!(
                                        "kv_table.selected_count",
                                        count = selected_count,
                                        locale = cx.global::<ZedisGlobalStore>().read(cx).locale()
                                    ))
                                    .text_xs()
                                    .text_color(text_color),
                                )
                                .child(
                                    Button::new("kv-table-remove-selected")
                                        .danger()
                                        .icon(IconName::FileXCorner)
                                        .tooltip(i18n_kv_table(cx, "remove_selected_tooltip"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.handle_remove_selected(window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("kv-table-clear-selection")
                                        .ghost()
                                        .icon(IconName::X)
                                        .tooltip(i18n_kv_table(cx, "clear_selection_tooltip"))
                                        .on_click(cx.listener(|this, _, _window, cx| {
                                            this.table_state
                                                .update(cx, |state, _| state.delegate_mut().clear_selection());
                                            if !this.multi_select_mode {
                                                this.columns_dirty = true;
                                            }
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    // Status icon, optional Load more trigger, and count, at the
                    // right end of whichever line they land on: part of the
                    // wrapping group, or a narrow footer drew them
                    // over the end of the filter box.
                    .child(
                        h_flex()
                            .flex_none()
                            .ml_auto()
                            .items_center()
                            .gap_2()
                            .when(!self.done, |this| {
                                this.child(
                                    Button::new("kv-table-load-more-btn")
                                        .outline()
                                        .icon(IconName::ChevronsDown)
                                        .label(i18n_key_tree(cx, "load_more"))
                                        .tooltip(i18n_kv_table(cx, "load_more_tooltip"))
                                        .loading(self.loading)
                                        .disabled(self.loading)
                                        .on_click(cx.listener(|this, _, _window, cx| {
                                            this.request_load_more(cx);
                                        })),
                                )
                            })
                            .child(status_icon.text_color(text_color))
                            .child(
                                Label::new(format!("{} / {}", self.items_count, self.total_count))
                                    .text_sm()
                                    .text_color(text_color),
                            ),
                    )
                    .flex_1(),
            )
    }
}
