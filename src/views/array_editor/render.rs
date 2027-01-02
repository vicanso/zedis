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

use super::ZedisArrayEditor;
use crate::connection::WRITE_UNLOCK_SECS;
use crate::states::{i18n_array_editor, i18n_common, i18n_editor, i18n_status_bar};
use crate::views::confirm_unlock_writes;
use gpui::{Context, SharedString, Window, canvas, div, prelude::*, px, rems};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Icon, Sizable, StyledExt, WindowExt,
        alert::Alert,
        button::{Button, ButtonVariants},
        empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
        h_flex,
        input::Input,
        label::Label,
        select::Select,
        spinner::Spinner,
        table::DataTable,
        tag::Tag,
        v_flex,
    },
};
use zedis_ui::{ZedisSkeletonLoading, stat_chip};

impl ZedisArrayEditor {
    fn render_summary_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let readonly = self.readonly(cx);
        let is_write_locked = self.server_state.read(cx).is_write_locked();
        let mut chips = h_flex().flex_wrap().items_center().gap_2();
        if let Some(info) = self.info.as_ref() {
            chips = chips
                .child(stat_chip(i18n_array_editor(cx, "chip_len"), info.len.to_string()).id("array-chip-len"))
                .child(stat_chip(i18n_array_editor(cx, "chip_count"), info.count.to_string()).id("array-chip-count"));
            if let Some(pct) = info.sparsity_percent() {
                let label = i18n_array_editor(cx, "chip_sparsity").replace("%{pct}", &format!("{pct:.1}"));
                chips = chips.child(
                    div()
                        .id("array-chip-sparsity")
                        .child(Tag::secondary().small().child(Label::new(label).text_xs())),
                );
            }
            chips = chips.child(
                stat_chip(i18n_array_editor(cx, "chip_next"), info.next_insert_index.to_string()).id("array-chip-next"),
            );
            if let Some(cap) = self.ring_capacity.or(info.ring_capacity) {
                let label = i18n_array_editor(cx, "chip_ring").replace("%{size}", &cap.to_string());
                chips = chips.child(
                    div()
                        .id("array-chip-ring")
                        .child(Tag::secondary().small().child(Label::new(label).text_xs())),
                );
            }
            if let Some(note) = self.summary_note(info, cx) {
                chips = chips.child(Label::new(note).text_xs().text_color(cx.theme().muted_foreground));
            }
        }

        h_flex()
            .w_full()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(chips)
            .when(is_write_locked, |this| {
                let tooltip: SharedString = i18n_status_bar(cx, "write_locked_tooltip")
                    .replace("%{minutes}", &(WRITE_UNLOCK_SECS / 60).to_string())
                    .into();
                this.child(
                    Button::new("array-unlock-writes")
                        .warning()
                        .small()
                        .compact()
                        .icon(IconName::Lock)
                        .label(i18n_editor(cx, "unlock_writes"))
                        .tooltip(tooltip)
                        .on_click(cx.listener(|this, _, window, cx| {
                            confirm_unlock_writes(this.server_state.clone(), None, None, window, cx, |_, _| {});
                        })),
                )
            })
            .when(readonly && !is_write_locked, |this| {
                this.child(
                    div().id("array-readonly-badge").child(
                        Tag::secondary().small().child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(Icon::new(IconName::Lock).xsmall())
                                .child(Label::new(i18n_array_editor(cx, "readonly_badge")).text_xs()),
                        ),
                    ),
                )
            })
    }

    fn summary_note(&self, info: &crate::connection::ArrayInfo, cx: &Context<Self>) -> Option<String> {
        if self.active_query.is_some() {
            Some(i18n_array_editor(cx, "total_matching").replace("%{shown}", &self.rows.len().to_string()))
        } else if info.count > self.rows.len() {
            Some(
                i18n_array_editor(cx, "truncated_notice")
                    .replace("%{shown}", &self.rows.len().to_string())
                    .replace("%{count}", &info.count.to_string()),
            )
        } else {
            None
        }
    }

    fn render_write_actions(&self, busy: bool, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .child(
                Button::new("array-append-btn")
                    .outline()
                    .small()
                    .icon(IconName::Plus)
                    .label(i18n_array_editor(cx, "append_btn"))
                    .tooltip(i18n_array_editor(cx, "append_tooltip"))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.open_append_dialog(window, cx))),
            )
            .child(
                Button::new("array-set-btn")
                    .outline()
                    .small()
                    .label(i18n_array_editor(cx, "set_index_btn"))
                    .tooltip(i18n_array_editor(cx, "set_index_tooltip"))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.open_set_dialog(None, window, cx))),
            )
            .child(
                Button::new("array-seek-btn")
                    .outline()
                    .small()
                    .label(i18n_array_editor(cx, "seek_btn"))
                    .tooltip(i18n_array_editor(cx, "seek_tooltip"))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.open_seek_dialog(window, cx))),
            )
            .child(
                Button::new("array-ring-btn")
                    .outline()
                    .small()
                    .label(i18n_array_editor(cx, "ring_btn"))
                    .tooltip(i18n_array_editor(cx, "ring_tooltip"))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.open_ring_dialog(window, cx))),
            )
            .child(
                Button::new("array-del-range-btn")
                    .outline()
                    .small()
                    .icon(IconName::Delete)
                    .label(i18n_array_editor(cx, "del_range_btn"))
                    .tooltip(i18n_array_editor(cx, "del_range_tooltip"))
                    .disabled(busy || self.rows.is_empty())
                    .on_click(cx.listener(|this, _, window, cx| this.open_del_range_dialog(window, cx))),
            )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let readonly = self.readonly(cx);
        let has_query = self.active_query.is_some();
        let busy = self.loading || self.mutating;

        let filter_group = h_flex()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .child(
                div()
                    .w(rems(7.2))
                    .flex_none()
                    .child(Select::new(&self.filter_mode_select).id("array-filter-mode").small()),
            )
            .child(
                div()
                    .id("array-filter-input")
                    .child(Input::new(&self.filter_input).small().w(rems(16.)).cleanable(true)),
            )
            .child(
                Button::new("array-search-btn")
                    .outline()
                    .small()
                    .icon(IconName::Search)
                    .tooltip(i18n_array_editor(cx, "search_tooltip"))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.apply_filter(cx))),
            )
            .when(has_query, |this| {
                this.child(
                    Button::new("array-clear-filter-btn")
                        .ghost()
                        .small()
                        .icon(IconName::Close)
                        .tooltip(i18n_array_editor(cx, "clear_filter_tooltip"))
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.filter_input
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            this.clear_filter(cx);
                        })),
                )
            })
            .child(
                Button::new("array-refresh-btn")
                    .ghost()
                    .small()
                    .icon(IconName::RotateCw)
                    .tooltip(i18n_array_editor(cx, "refresh_tooltip"))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            );

        h_flex()
            .w_full()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(filter_group)
            .when(!readonly, |this| this.child(self.render_write_actions(busy, cx)))
    }

    fn render_empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let readonly = self.readonly(cx);
        let (title, desc, action) = if self.missing_after_delete {
            (
                i18n_array_editor(cx, "empty_deleted_title"),
                i18n_array_editor(cx, "empty_deleted_desc"),
                (!readonly).then(|| {
                    Button::new("array-empty-append-btn")
                        .outline()
                        .small()
                        .icon(IconName::Plus)
                        .label(i18n_array_editor(cx, "append_btn"))
                        .on_click(cx.listener(|this, _, window, cx| this.open_append_dialog(window, cx)))
                }),
            )
        } else if self.active_query.is_some() {
            (
                i18n_array_editor(cx, "empty_filter_title"),
                i18n_array_editor(cx, "empty_filter_desc"),
                Some(
                    Button::new("array-empty-clear-btn")
                        .outline()
                        .small()
                        .label(i18n_common(cx, "clear"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.filter_input
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            this.clear_filter(cx);
                        })),
                ),
            )
        } else {
            (
                i18n_array_editor(cx, "empty_title"),
                i18n_array_editor(cx, "empty_desc"),
                (!readonly).then(|| {
                    Button::new("array-empty-append-btn")
                        .outline()
                        .small()
                        .icon(IconName::Plus)
                        .label(i18n_array_editor(cx, "append_btn"))
                        .on_click(cx.listener(|this, _, window, cx| this.open_append_dialog(window, cx)))
                }),
            )
        };

        let mut empty = Empty::new().size_full().header(
            EmptyHeader::new()
                .media(
                    EmptyMedia::new()
                        .with_variant(EmptyMediaVariant::Icon)
                        .child(Icon::new(IconName::Inbox)),
                )
                .title(EmptyTitle::new().child(Label::new(title).font_semibold()))
                .description(EmptyDescription::new().child(Label::new(desc).text_sm())),
        );
        if let Some(button) = action {
            empty = empty.content(EmptyContent::new().child(button));
        }
        v_flex().id("array-empty-state").size_full().child(empty)
    }

    fn render_width_probe(&self, cx: &Context<Self>) -> impl IntoElement {
        let editor = cx.entity().downgrade();
        let current_width = self.table_width;
        div().w_full().h(px(0.)).child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| {
                    let w = bounds.size.width.as_f32();
                    if w > 0.0 && (w - current_width).abs() > 2.0 {
                        let editor = editor.clone();
                        window.defer(cx, move |_window, cx| {
                            let _ = editor.update(cx, |this, cx| {
                                this.table_width = w;
                                if !this.columns_sized_by_hand {
                                    this.table_state.update(cx, |table, cx| {
                                        table.delegate_mut().set_value_width(w);
                                        table.refresh(cx);
                                    });
                                }
                            });
                        });
                    }
                },
            )
            .size_full(),
        )
    }

    fn render_pagination_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .justify_center()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .when(self.loading_more, |row| {
                row.child(Spinner::new().small()).child(
                    Label::new(i18n_array_editor(cx, "loading_more"))
                        .text_xs()
                        .text_color(cx.theme().muted_foreground),
                )
            })
            .when(!self.loading_more && self.next_cursor.is_some(), |row| {
                row.child(
                    Button::new("array-load-more-btn")
                        .outline()
                        .small()
                        .label(i18n_array_editor(cx, "load_more"))
                        .on_click(cx.listener(|this, _, _, cx| this.load_more(cx))),
                )
            })
    }

    fn render_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if self.loading && self.rows.is_empty() {
            return v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .p_3()
                .child(ZedisSkeletonLoading::new().text(i18n_common(cx, "loading")))
                .into_any_element();
        }

        if self.rows.is_empty()
            && let Some(err) = self.error.as_ref()
        {
            return v_flex()
                .id("array-load-error")
                .flex_1()
                .min_h_0()
                .w_full()
                .p_3()
                .gap_3()
                .child(
                    Alert::error("array-load-error-banner", err.clone())
                        .small()
                        .title(i18n_array_editor(cx, "error_title")),
                )
                .child(
                    h_flex().child(
                        Button::new("array-retry-btn")
                            .outline()
                            .small()
                            .icon(IconName::RotateCw)
                            .label(i18n_array_editor(cx, "retry"))
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
                )
                .into_any_element();
        }

        if self.rows.is_empty() {
            return v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .p_3()
                .child(self.render_empty_state(cx))
                .into_any_element();
        }

        let show_footer = self.active_query.is_none() && (self.next_cursor.is_some() || self.loading_more);
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .when_some(self.error.clone(), |this, err| {
                this.child(
                    div()
                        .px_3()
                        .pt_2()
                        .child(Alert::error("array-inline-error", err).small()),
                )
            })
            .child(self.render_width_probe(cx))
            .child(
                v_flex().flex_1().min_h_0().w_full().child(
                    DataTable::new(&self.table_state)
                        .small()
                        .bordered(false)
                        .scrollbar_visible(true, true),
                ),
            )
            .when(show_footer, |this| this.child(self.render_pagination_footer(cx)))
            .into_any_element()
    }
}

impl Render for ZedisArrayEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(notification) = self.pending_notification.take() {
            window.push_notification(notification, cx);
        }
        self.flush_pending_row_action(window, cx);

        v_flex()
            .id("array-editor")
            .size_full()
            .child(self.render_summary_bar(cx))
            .child(self.render_toolbar(cx))
            .child(self.render_body(cx))
    }
}
