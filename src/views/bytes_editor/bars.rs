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

//! Compact value sub-bar for `ZedisBytesEditor` (Format, Viewer, Soft Wrap,
//! Hex Dump/Edit switcher, JSON Format/Minify + Text/Tree + JSONPath) plus the
//! expanded JSONPath query bar + result pane.

use super::*;
use gpui::relative;
use gpui_kit::{TestSupportExt, component::Icon, component::v_flex};
use view_as_rules::{build_view_as_rule_context, render_view_as_controls};

const VIEWER_MODES: [ViewMode; 3] = [ViewMode::Auto, ViewMode::Plain, ViewMode::Hex];
pub(super) const WRAPPER_EDIT_NOTICE_ID: &str = "bytes-wrapper-edit-notice";

impl ZedisBytesEditor {
    /// Unified single-row value controls shown above every bytes/string value.
    pub(super) fn render_value_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let tree_view = self.is_json_value && self.json_tree_mode && !self.hex_mode;
        let show_wrap = !tree_view && !matches!(self.data, ByteEditorData::Image(_) | ByteEditorData::Hex(_));
        let format_tooltip = i18n_status_bar(cx, "data_format_tooltip");

        let mut left = h_flex().items_center().flex_wrap().gap_2().flex_none();
        if let Some(format) = self.data_format.clone() {
            left = left.child(
                h_flex()
                    .id("bytes-editor-data-format")
                    .test_support()
                    .items_center()
                    .gap_1()
                    .text_color(muted)
                    .tooltip(move |window, cx| Tooltip::new(format_tooltip.clone()).build(window, cx))
                    .child(Icon::new(IconName::Binary).xsmall().text_color(muted))
                    .child(Label::new(format).text_xs().text_color(muted)),
            );
        }

        if !tree_view {
            let viewer_tooltip = i18n_status_bar(cx, "viewer");
            let viewer_switch = VIEWER_MODES
                .into_iter()
                .fold(
                    ButtonGroup::new("bytes-viewer-switch").compact().small().outline(),
                    |group, mode| {
                        let (id, label) = match mode {
                            ViewMode::Auto => ("bytes-viewer-auto", i18n_editor(cx, "view_mode_auto")),
                            ViewMode::Plain => ("bytes-viewer-plain", i18n_editor(cx, "view_mode_plain")),
                            ViewMode::Hex => ("bytes-viewer-hex", i18n_editor(cx, "view_mode_hex")),
                        };
                        group.child(
                            Button::new(id)
                                .label(label)
                                .selected(self.view_mode == mode)
                                .tooltip(viewer_tooltip.clone()),
                        )
                    },
                )
                .on_click(cx.listener(|this, clicks: &Vec<usize>, _window, cx| {
                    if let Some(&ix) = clicks.first()
                        && let Some(mode) = VIEWER_MODES.get(ix)
                    {
                        this.set_view_mode(mode.clone(), cx);
                    }
                }));
            left = left.child(viewer_switch);
        }
        let supports_view_as = self
            .server_state
            .read(cx)
            .value()
            .is_some_and(|v| v.supports_view_as_rules());
        if supports_view_as {
            let bytes_format = self
                .server_state
                .read(cx)
                .value()
                .and_then(|v| v.bytes_value())
                .map(|b| b.format);
            let rule_ctx = build_view_as_rule_context(&self.server_state, None, self.view_as, bytes_format, cx);
            left = left.child(render_view_as_controls(
                "bytes-view-as-select",
                "bytes-view-as-rules",
                &self.view_as_select,
                rule_ctx,
                false,
                cx,
            ));
        }

        if show_wrap {
            let wrap_tip = if self.wrap_fits {
                i18n_status_bar(cx, "soft_wrap_tooltip")
            } else {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                t!(
                    "status_bar.soft_wrap_capped_tooltip",
                    size = humansize::format_size(SOFT_WRAP_MAX_BYTES, humansize::DECIMAL),
                    locale = locale
                )
                .to_string()
                .into()
            };
            left = left.child(
                Button::new("bytes-soft-wrap")
                    .ghost()
                    .small()
                    .compact()
                    .text_color(muted)
                    .when(self.soft_wrap && self.wrap_fits, |this| this.icon(IconName::Check))
                    .disabled(!self.wrap_fits)
                    .tooltip(wrap_tip)
                    .label(i18n_status_bar(cx, "soft_wrap"))
                    .on_click(cx.listener(|this, _, _window, cx| this.toggle_soft_wrap(cx))),
            );
        }

        let mut right = h_flex().items_center().gap_1p5().flex_none();
        let can_fold_text =
            !self.hex_mode && !self.json_tree_mode && !self.editor.read(cx).fold_candidates().is_empty();
        let can_fold_tree = tree_view && self.json_tree.read(cx).can_fold();
        if can_fold_text || can_fold_tree {
            right = right
                .child(
                    Button::new("bytes-fold-all")
                        .ghost()
                        .small()
                        .compact()
                        .icon(IconName::FoldVertical)
                        .accessibility_label(i18n_editor(cx, "fold_all"))
                        .tooltip(i18n_editor(cx, "fold_all"))
                        .on_click(cx.listener(move |this, _, _w, cx| {
                            if tree_view {
                                this.json_tree.update(cx, |tree, cx| tree.collapse_all(cx));
                            } else {
                                this.editor.update(cx, |state, cx| state.fold_all(cx));
                            }
                        })),
                )
                .child(
                    Button::new("bytes-unfold-all")
                        .ghost()
                        .small()
                        .compact()
                        .icon(IconName::UnfoldVertical)
                        .accessibility_label(i18n_editor(cx, "unfold_all"))
                        .tooltip(i18n_editor(cx, "unfold_all"))
                        .on_click(cx.listener(move |this, _, _w, cx| {
                            if tree_view {
                                this.json_tree.update(cx, |tree, cx| tree.expand_all(cx));
                            } else {
                                this.editor.update(cx, |state, cx| state.unfold_all(cx));
                            }
                        })),
                );
        }
        if self.hex_mode {
            let editing = self.hex_editing;
            let unsaved = editing && self.value_modified;
            right = right.child(
                ButtonGroup::new("hex-view-switch")
                    .compact()
                    .small()
                    .outline()
                    .child(
                        Button::new("hex-view-dump")
                            .label(i18n_editor(cx, "hex_view_dump"))
                            .selected(!editing)
                            .disabled(unsaved)
                            .when(unsaved, |button| button.tooltip(i18n_editor(cx, "hex_view_unsaved"))),
                    )
                    .child(
                        Button::new("hex-view-edit")
                            .label(i18n_editor(cx, "hex_view_edit"))
                            .selected(editing)
                            .disabled(!self.hex_editable)
                            .when(!self.hex_editable, |button| {
                                button.when_some(self.hex_disabled_reason.clone(), |button, reason| {
                                    button.tooltip(reason)
                                })
                            }),
                    )
                    .on_click(cx.listener(|this, clicks: &Vec<usize>, _window, cx| {
                        if let Some(ix) = clicks.first() {
                            this.set_hex_editing(*ix == 1, cx);
                        }
                    })),
            );
        } else if self.is_json_value {
            if !self.readonly && !self.json_tree_mode {
                right = right
                    .child(
                        Button::new("bytes-json-format")
                            .ghost()
                            .small()
                            .compact()
                            .icon(IconName::Braces)
                            .accessibility_label(i18n_editor(cx, "format_json"))
                            .tooltip(i18n_editor(cx, "format_json"))
                            .on_click(cx.listener(|this, _, window, cx| this.reformat_json(true, window, cx))),
                    )
                    .child(
                        Button::new("bytes-json-minify")
                            .ghost()
                            .small()
                            .compact()
                            .icon(IconName::ListChevronsDownUp)
                            .accessibility_label(i18n_editor(cx, "minify_json"))
                            .tooltip(i18n_editor(cx, "minify_json"))
                            .on_click(cx.listener(|this, _, window, cx| this.reformat_json(false, window, cx))),
                    );
            }
            let open = self.jsonpath_open;
            let jp_id = if open { "jsonpath-collapse" } else { "jsonpath-expand" };
            let jp_icon = if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            };
            right = right
                .child(
                    Button::new(jp_id)
                        .ghost()
                        .small()
                        .compact()
                        .selected(open)
                        .aria_expanded(open)
                        .icon(jp_icon)
                        .label(i18n_editor(cx, "jsonpath_label"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.jsonpath_open = !open;
                            if !open {
                                this.jsonpath_input.update(cx, |state, cx| state.focus(window, cx));
                            }
                            cx.notify();
                        })),
                )
                .child(self.render_json_view_switch(cx));
        }
        if self.copy_value_text(cx).is_some() {
            let copy_tip = i18n_editor(cx, "copy_value_tooltip");
            right = right.child(
                Button::new("bytes-copy-value")
                    .ghost()
                    .small()
                    .compact()
                    .icon(IconName::Copy)
                    .accessibility_label(copy_tip.clone())
                    .tooltip(copy_tip)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.copy_value_to_clipboard(window, cx);
                    })),
            );
        }

        if self.bitmap_candidate {
            right = right.child(bitmap_view_switch(
                "bytes-bitmap-switch",
                "bytes-view-raw",
                "bytes-view-bitmap",
                false,
                cx,
                cx.listener(|_this, select_bitmap: &bool, _window, cx| {
                    if *select_bitmap {
                        cx.emit(BytesEditorEvent::ViewBitmap);
                    }
                }),
            ));
        }

        h_flex()
            .w_full()
            .flex_wrap()
            .justify_between()
            .px_3()
            .py_1()
            .gap_x_2()
            .gap_y_1()
            .items_center()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(left)
            .child(right)
    }

    /// Quiet single-line notice shown while editing an auto-detected wrapped
    /// value, informing the user that re-encoded bytes in Redis will differ.
    pub(super) fn render_wrapper_save_notice(&self, chain: &str, cx: &Context<Self>) -> impl IntoElement {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let message: SharedString = t!("editor.wrapper_save_notice", chain = chain, locale = locale)
            .to_string()
            .into();
        v_flex()
            .id(WRAPPER_EDIT_NOTICE_ID)
            .test_support()
            .w_full()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Label::new(message)
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .whitespace_normal(),
            )
    }

    pub(super) fn render_json_view_switch(&self, cx: &Context<Self>) -> impl IntoElement {
        let tree_mode = self.json_tree_mode;
        ButtonGroup::new("json-view-switch")
            .compact()
            .small()
            .outline()
            .child(
                Button::new("json-view-text")
                    .label(i18n_editor(cx, "json_view_text"))
                    .selected(!tree_mode),
            )
            .child(
                Button::new("json-view-tree")
                    .label(i18n_editor(cx, "json_view_tree"))
                    .selected(tree_mode),
            )
            .when(tree_mode, |group| {
                group.child(
                    Button::new("json-view-hex")
                        .label(i18n_editor(cx, "view_mode_hex"))
                        .selected(false),
                )
            })
            .on_click(cx.listener(|this, clicks: &Vec<usize>, _window, cx| {
                if let Some(&ix) = clicks.first() {
                    if ix == 2 {
                        this.set_view_mode(ViewMode::Hex, cx);
                    } else {
                        this.set_json_tree_mode(ix == 1, cx);
                    }
                }
            }))
    }

    pub(super) fn render_jsonpath_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .items_center()
            .key_context("JsonPathBar")
            .on_action(cx.listener(|this, _: &JsonPathAction, window, cx| {
                let accepted = this.jsonpath_input.update(cx, |state, cx| {
                    EditorMode::handle_context_menu_action(
                        state,
                        Box::new(Enter {
                            secondary: false,
                            shift: false,
                        }),
                        window,
                        cx,
                    )
                });
                if accepted {
                    cx.stop_propagation();
                }
            }))
            .child(
                Editor::new(&self.jsonpath_input)
                    .h(rems(2.))
                    .flex_1()
                    .text_sm()
                    .line_height(relative(1.))
                    .font_family(get_mono_font_family()),
            )
            .child(
                Button::new("jsonpath-run")
                    .small()
                    .outline()
                    .label(i18n_editor(cx, "jsonpath_run"))
                    .on_click(cx.listener(|this, _, window, cx| this.run_jsonpath_query(window, cx))),
            )
    }

    /// Render the JSONPath result. Two shapes:
    ///  * For Single/Multiple ⇒ embed the read-only code editor so the user
    ///    can scroll, search and copy from large JSON payloads.
    ///  * For status outcomes (NoMatch / errors) ⇒ a single-line label is
    ///    plenty.
    pub(super) fn render_jsonpath_result(&self, outcome: JsonPathOutcome, cx: &Context<Self>) -> gpui::AnyElement {
        let container = div()
            .w_full()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border);

        match outcome {
            JsonPathOutcome::Single(_) | JsonPathOutcome::Multiple(_) => {
                let state = self.jsonpath_result_editor.read(cx);
                let rows = state
                    .text()
                    .lines_len()
                    .clamp(JSONPATH_RESULT_MIN_ROWS, JSONPATH_RESULT_MAX_ROWS);
                let row_height = state.line_height().unwrap_or(px(DEFAULT_EDITOR_ROW_HEIGHT));
                container
                    .child(
                        Editor::new(&self.jsonpath_result_editor)
                            .h(row_height * rows as f32)
                            .bordered(false)
                            .appearance(false)
                            .p_0()
                            .w_full()
                            .font_family(get_mono_font_family()),
                    )
                    .into_any_element()
            }
            other => {
                let (text, color) = match other {
                    JsonPathOutcome::NotJson => (i18n_editor(cx, "jsonpath_not_json"), cx.theme().red),
                    JsonPathOutcome::InvalidPath(msg) => {
                        (SharedString::from(format!("Path error: {msg}")), cx.theme().red)
                    }
                    JsonPathOutcome::NoMatch => (i18n_editor(cx, "jsonpath_no_match"), cx.theme().muted_foreground),
                    _ => unreachable!("Single/Multiple handled in the matching arm above"),
                };
                container
                    .bg(cx.theme().muted.opacity(0.4))
                    .child(
                        Label::new(text)
                            .font_family(get_mono_font_family())
                            .text_xs()
                            .text_color(color)
                            .whitespace_normal(),
                    )
                    .into_any_element()
            }
        }
    }
}
