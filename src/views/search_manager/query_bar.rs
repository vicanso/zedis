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

//! Query bar, `PARAMS` binder, and mode-specific options bar rendering for
//! [`ZedisSearchManager`].

use super::*;
use gpui_kit::TestSupportExt;

impl ZedisSearchManager {
    pub(super) fn render_query_bar(&self, _window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        // Clickable field chips: insert type-aware query fragments.
        let mut hint_chips: Vec<gpui::AnyElement> = Vec::new();
        if let Some(info) = &self.index_info {
            for field in info.fields.iter().take(8) {
                let field_click = field.clone();
                let name = field.name.clone();
                hint_chips.push(
                    Button::new(SharedString::from(format!("hint-field-{name}")))
                        .ghost()
                        .xsmall()
                        .label(SharedString::from(format!("@{name}")))
                        .tooltip(SharedString::from(field_query_snippet(field)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.insert_field_query(&field_click, window, cx);
                        }))
                        .into_any_element(),
                );
            }
        }
        let params_editor = self.render_params_editor(cx);
        let muted = cx.theme().muted_foreground;
        let supports_hybrid = self.supports_hybrid(cx);
        let supports_profile_hybrid = self.supports_profile_hybrid(cx);
        let modes: Vec<SearchMode> = if supports_hybrid {
            vec![SearchMode::Search, SearchMode::Aggregate, SearchMode::Hybrid]
        } else {
            vec![SearchMode::Search, SearchMode::Aggregate]
        };
        let modes_for_click = modes.clone();
        let is_hybrid = self.mode == SearchMode::Hybrid;
        let exec_disabled = self.running_query || self.selected_index.is_none();
        let explain_disabled = exec_disabled || is_hybrid;
        let explain_tooltip = if is_hybrid {
            i18n_search(cx, "hybrid_explain_unsupported")
        } else {
            i18n_search(cx, "explain_tooltip")
        };
        let profile_disabled = exec_disabled || (is_hybrid && !supports_profile_hybrid);
        let profile_tooltip = if is_hybrid && !supports_profile_hybrid {
            i18n_search(cx, "profile_hybrid_requires_88")
        } else {
            i18n_search(cx, "profile_tooltip")
        };
        let query_input_id = if is_hybrid {
            "search-hybrid-query-input"
        } else {
            "search-query-input"
        };
        h_flex()
            .w_full()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .items_start()
            .child(
                ButtonGroup::new("search-mode-switch")
                    .compact()
                    .outline()
                    .children(modes.into_iter().map(|mode| {
                        let (id, key) = match mode {
                            SearchMode::Search => ("search-mode-search", "mode_search"),
                            SearchMode::Aggregate => ("search-mode-aggregate", "mode_aggregate"),
                            SearchMode::Hybrid => ("search-mode-hybrid", "mode_hybrid"),
                        };
                        let selected = self.mode == mode;
                        Button::new(id)
                            .label(i18n_search(cx, key))
                            .selected(selected)
                            .aria_selected(selected)
                    }))
                    .on_click(cx.listener(move |this, clicks: &Vec<usize>, window, cx| {
                        if let Some(&mode) = clicks.first().and_then(|ix| modes_for_click.get(*ix)) {
                            this.mode = mode;
                            this.error = None;
                            this.sync_params(window, cx);
                            cx.notify();
                        }
                    })),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(self.active_query_input()).id(query_input_id)),
                            )
                            .child(
                                Button::new("search-explain")
                                    .outline()
                                    .label(i18n_search(cx, "explain_btn"))
                                    .tooltip(explain_tooltip)
                                    .disabled(explain_disabled)
                                    .on_click(cx.listener(|this, _, _w, cx| this.run_plan(false, cx))),
                            )
                            .child(
                                Button::new("search-profile")
                                    .outline()
                                    .label(i18n_search(cx, "profile_btn"))
                                    .tooltip(profile_tooltip)
                                    .disabled(profile_disabled)
                                    .on_click(cx.listener(|this, _, _w, cx| this.run_plan(true, cx))),
                            )
                            .child(
                                Button::new("search-run")
                                    .primary()
                                    .icon(IconName::Search)
                                    .label(i18n_search(cx, "run"))
                                    .disabled(exec_disabled)
                                    .on_click(cx.listener(|this, _, w, cx| this.run(w, cx))),
                            ),
                    )
                    .when(!hint_chips.is_empty(), |this| {
                        this.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_wrap()
                                .child(Label::new(i18n_search(cx, "fields_hint")).text_xs().text_color(muted))
                                .children(hint_chips),
                        )
                    })
                    .children(params_editor),
            )
    }

    /// One row per `$name` the query references: the placeholder, an
    /// encoding toggle (TEXT, or a vector float type matching the field's
    /// TYPE) and the value input. `None` while the query has no
    /// placeholders, so the bar stays as compact as before.
    pub(super) fn render_params_editor(&self, cx: &mut gpui::Context<Self>) -> Option<gpui::AnyElement> {
        let query = self.active_query_input().read(cx).value().to_string();
        if self.mode == SearchMode::Hybrid
            && shlex::split(&query).is_some_and(|args| args.iter().any(|arg| arg.eq_ignore_ascii_case("PARAMS")))
        {
            return None;
        }
        let rows: Vec<(String, ParamKind, Entity<InputState>)> = self
            .active_params(&query)
            .into_iter()
            .map(|row| (row.name.clone(), row.kind, row.value.clone()))
            .collect();
        if rows.is_empty() {
            return None;
        }
        let muted = cx.theme().muted_foreground;
        let mut elements: Vec<gpui::AnyElement> = Vec::new();
        for (name, current, value) in rows {
            let mut kinds = h_flex().gap_1();
            for kind in ParamKind::ALL {
                let active = current == kind;
                let row_name = name.clone();
                kinds = kinds.child(
                    Button::new(SharedString::from(format!("search-param-{name}-{}", kind.label())))
                        .outline()
                        .selected(active)
                        .aria_selected(active)
                        .label(kind.label())
                        .tooltip(i18n_search(cx, "params_kind_tooltip"))
                        .on_click(cx.listener(move |this, _, _w, cx| this.set_param_kind(&row_name, kind, cx))),
                );
            }
            elements.push(
                h_flex()
                    .id(SharedString::from(format!("search-param-row-{name}")))
                    .test_support()
                    .gap_2()
                    .items_center()
                    .child(
                        Label::new(SharedString::from(format!("${name}")))
                            .text_xs()
                            .w(px(110.0)),
                    )
                    .child(kinds)
                    .child(Input::new(&value).flex_1())
                    .into_any_element(),
            );
        }
        Some(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(Label::new(i18n_search(cx, "params_label")).text_xs().text_color(muted))
                        .child(Label::new(i18n_search(cx, "params_hint")).text_xs().text_color(muted)),
                )
                .children(elements)
                .into_any_element(),
        )
    }

    pub(super) fn render_options_bar(&self, cx: &mut gpui::Context<Self>) -> gpui::AnyElement {
        let muted = cx.theme().muted_foreground;
        let mode = self.mode;
        if mode == SearchMode::Hybrid {
            let supports_profile_hybrid = self.supports_profile_hybrid(cx);
            return v_flex()
                .px_3()
                .py_2()
                .gap_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .flex_wrap()
                        .child(Label::new(i18n_search(cx, "hybrid_hint")).text_xs().text_color(muted))
                        .when(supports_profile_hybrid, |this| {
                            this.child(
                                Checkbox::new("search-hybrid-profile-limited")
                                    .checked(self.hybrid_profile_limited)
                                    .label(i18n_search(cx, "profile_limited"))
                                    .tooltip(i18n_search(cx, "profile_limited_tooltip"))
                                    .on_click(cx.listener(|this, checked: &bool, _w, cx| {
                                        this.hybrid_profile_limited = *checked;
                                        cx.notify();
                                    })),
                            )
                        }),
                )
                .into_any_element();
        }
        // Shared LIMIT row used by Search and Aggregate modes.
        let limit_row = h_flex()
            .gap_2()
            .items_center()
            .child(Label::new(i18n_search(cx, "limit_label")).text_xs().text_color(muted))
            .child(Input::new(&self.limit_offset_input).w(px(70.0)))
            .child(Label::new("/").text_color(muted))
            .child(Input::new(&self.limit_count_input).w(px(70.0)));

        let mode_specific = match mode {
            SearchMode::Search => {
                let sort_desc = self.sort_desc;
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Label::new(i18n_search(cx, "return_label")).text_xs().text_color(muted))
                            .child(Input::new(&self.return_input).flex_1()),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Label::new(i18n_search(cx, "highlight_label"))
                                    .text_xs()
                                    .text_color(muted),
                            )
                            .child(Input::new(&self.highlight_fields_input).flex_1())
                            .child(Label::new(i18n_search(cx, "tags_label")).text_xs().text_color(muted))
                            .child(Input::new(&self.highlight_open_input).w(px(72.0)))
                            .child(Input::new(&self.highlight_close_input).w(px(72.0))),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Label::new(i18n_search(cx, "sortby_label")).text_xs().text_color(muted))
                            .child(Input::new(&self.sort_by_input).w(px(140.0)))
                            .child(
                                Button::new("search-sort-dir")
                                    .outline()
                                    .label(if sort_desc {
                                        i18n_search(cx, "sort_desc")
                                    } else {
                                        i18n_search(cx, "sort_asc")
                                    })
                                    .on_click(cx.listener(|this, _, _w, cx| this.toggle_sort_desc(cx))),
                            )
                            .child(Label::new(i18n_search(cx, "dialect_label")).text_xs().text_color(muted))
                            .child(Input::new(&self.dialect_input).w(px(48.0))),
                    )
                    .into_any_element()
            }
            SearchMode::Aggregate => {
                // The menu calls back into the view directly: an action it
                // dispatched went to the focused element, and the handler
                // sat on the toolbar — focus in any field outside it (the
                // GROUP BY box beside this picker) and the pick was lost.
                let picker = cx.entity().downgrade();
                let reducer_label = i18n_search(cx, "reducer_label");
                let current_reducer_label: SharedString = self.reducer_fn.as_str().to_string().into();
                let arity = self.reducer_fn.arity();
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Label::new(i18n_search(cx, "groupby_label")).text_xs().text_color(muted))
                            .child(Input::new(&self.groupby_input).flex_1()),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Label::new(reducer_label).text_xs().text_color(muted))
                            .child(
                                DropdownButton::new("search-reducer-picker")
                                    .button(
                                        Button::new("search-reducer-current")
                                            .outline()
                                            .label(current_reducer_label),
                                    )
                                    .dropdown_menu(move |menu, _w, _cx| {
                                        let mut menu = menu;
                                        for reducer in ReducerFn::all() {
                                            let picker = picker.clone();
                                            let label: SharedString = reducer.as_str().to_string().into();
                                            menu =
                                                menu.item(PopupMenuItem::new(label).on_click(move |_, _window, cx| {
                                                    if let Some(view) = picker.upgrade() {
                                                        view.update(cx, |this, cx| {
                                                            this.reducer_fn = reducer.clone();
                                                            cx.notify();
                                                        });
                                                    }
                                                }));
                                        }
                                        menu
                                    }),
                            )
                            .when(arity > 0, |this| {
                                this.child(Input::new(&self.reducer_args_input).flex_1())
                            })
                            .child(Label::new(i18n_search(cx, "alias_label")).text_xs().text_color(muted))
                            .child(Input::new(&self.reducer_alias_input).w(px(120.0)))
                            .child(self.render_cursor_checkbox(cx)),
                    )
                    .into_any_element()
            }
            SearchMode::Hybrid => unreachable!("handled above"),
        };

        v_flex()
            .px_2()
            .py_2()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(limit_row)
            .child(mode_specific)
            .into_any_element()
    }
}
