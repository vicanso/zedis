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

//! Render half of the RediSearch browser: header/index picker and
//! schema inspector. Split out of `search_manager.rs` to keep the
//! data/ops half readable.

use super::*;

impl ZedisSearchManager {
    pub(super) fn render_header(&self, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let title = i18n_search(cx, "title");
        let index_count_label = if self.indexes.is_empty() {
            SharedString::default()
        } else {
            SharedString::from(format!("({})", self.indexes.len()))
        };
        let current_label = self
            .selected_index
            .clone()
            .unwrap_or_else(|| i18n_search(cx, "pick_index"));
        let indexes = self.indexes.clone();

        div()
            .w_full()
            .on_action(cx.listener(|this, action: &SearchManagerAction, _w, cx| match action {
                SearchManagerAction::SelectIndex(idx) => {
                    if let Some(name) = this.indexes.get(*idx as usize).cloned() {
                        this.select_index(name, cx);
                    }
                }
            }))
            .child(
                panel_header()
                    .justify_between()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("search-back")
                                    .ghost()
                                    .small()
                                    .icon(IconName::ArrowLeft)
                                    .tooltip(back_to_editor_tooltip(cx))
                                    .on_click(|_, _w, cx| {
                                        cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                                            store.update(cx, |state, cx| state.go_to_view(ServerView::Editor, cx));
                                        });
                                    }),
                            )
                            .child(Icon::new(IconName::Search))
                            .child(Label::new(title).font_semibold().text_color(cx.theme().foreground))
                            .child(Label::new(index_count_label).text_color(muted).text_sm()),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                // Index picker — DropdownButton's main button shows
                                // the current selection (or a placeholder), and the
                                // chevron opens the list of indexes from FT._LIST.
                                // Actions carry the index into `indexes` rather
                                // than the name itself so the derived Action enum
                                // stays Copy.
                                DropdownButton::new("search-index-picker")
                                    .button(
                                        Button::new("search-index-current")
                                            .outline()
                                            .small()
                                            .label(current_label),
                                    )
                                    .dropdown_menu(move |menu, _w, _cx| {
                                        let mut menu = menu;
                                        for (idx, name) in indexes.iter().enumerate() {
                                            let label = name.clone();
                                            menu = menu.menu_element(
                                                Box::new(SearchManagerAction::SelectIndex(idx as u32)),
                                                move |_w, _cx| Label::new(label.clone()),
                                            );
                                        }
                                        menu
                                    }),
                            )
                            .when(self.can_write_index(cx), |this| {
                                // + New Index — opens the structured create form.
                                // Available wherever writes are (also with zero
                                // indexes) so the empty-state isn't a dead end.
                                this.child(
                                    Button::new("search-new-index")
                                        .outline()
                                        .small()
                                        .icon(IconName::Plus)
                                        .tooltip(i18n_search(cx, "create_tooltip"))
                                        .disabled(self.creating_index)
                                        .on_click(cx.listener(|this, _, w, cx| this.open_create_dialog(w, cx))),
                                )
                            })
                            .child(
                                Button::new("search-refresh")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(IconName::RotateCw))
                                    .tooltip(i18n_search(cx, "refresh_tooltip"))
                                    .on_click(cx.listener(|this, _, _w, cx| this.refresh_indexes(cx))),
                            ),
                    ),
            )
    }

    /// Compact schema panel: one row per indexed field with type chip
    /// + flags. Becomes a "no schema" hint when no index is selected yet.
    pub(super) fn render_schema_panel(&self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let body = if let Some(info) = &self.index_info {
            let key_type = info.key_type.clone();
            let prefixes = info.prefixes.clone();
            let num_docs = info.num_docs;
            let is_indexing = info.indexing;
            let failures = info.indexing_failures;
            // What the index costs, from FT.INFO's `*_mb` fields: the total
            // in the header, the parts in its tooltip.
            let index_size = info.index_bytes().map(|total| {
                let parts: Vec<String> = [
                    ("size_inverted", info.inverted_index_bytes),
                    ("size_doc_table", info.doc_table_bytes),
                    ("size_sortable", info.sortable_values_bytes),
                    ("size_key_table", info.key_table_bytes),
                    ("size_vectors", info.vector_index_bytes),
                    ("size_offsets", info.offset_vectors_bytes),
                ]
                .into_iter()
                .filter_map(|(key, bytes)| {
                    bytes.map(|bytes| format!("{}: {}", i18n_search(cx, key), format_size(bytes, DECIMAL)))
                })
                .collect();
                (
                    SharedString::from(format_size(total, DECIMAL)),
                    SharedString::from(parts.join(" · ")),
                )
            });
            // While backfilling, FT.INFO also says how far along it is.
            let indexing_label: SharedString = match info.percent_indexed {
                Some(share) if is_indexing && share < 1. => {
                    format!("{} {:.0}%", i18n_search(cx, "indexing_chip"), share * 100.).into()
                }
                _ => i18n_search(cx, "indexing_chip"),
            };
            let theme_yellow = cx.theme().yellow;
            let theme_red = cx.theme().red;
            let mut rows: Vec<gpui::AnyElement> = Vec::with_capacity(info.fields.len());
            for f in &info.fields {
                rows.push(self.render_schema_row(f.clone(), window, cx).into_any_element());
            }
            let dropping = self.dropping_index;
            let altering = self.altering_index;
            v_flex()
                .gap_1()
                .p_2()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(Label::new(i18n_search(cx, "schema_label")).text_sm().text_color(muted))
                        .when(!key_type.is_empty(), |this| {
                            this.child(
                                self.chip(key_type.into(), cx.theme().muted_foreground, cx)
                                    .into_any_element(),
                            )
                        })
                        .when(!prefixes.is_empty(), |this| {
                            // Quote each prefix so the trailing colon
                            // doesn't visually merge with the next label
                            // ("prefix: user: 0 docs" → "prefix: \"user:\"").
                            let joined = prefixes
                                .iter()
                                .map(|s| format!("\"{}\"", s.as_str()))
                                .collect::<Vec<_>>()
                                .join(", ");
                            this.child(
                                Label::new(format!("{}: {joined}", i18n_search(cx, "prefix_label")))
                                    .text_xs()
                                    .text_color(muted),
                            )
                        })
                        .child(
                            Label::new(format!("{num_docs} {}", i18n_search(cx, "docs_unit")))
                                .text_xs()
                                .text_color(muted),
                        )
                        .when_some(index_size, |this, (total, breakdown)| {
                            this.child(
                                div()
                                    .id("search-index-size")
                                    .tooltip(move |window, cx| Tooltip::new(breakdown.clone()).build(window, cx))
                                    .child(
                                        Label::new(format!("{}: {total}", i18n_search(cx, "size_label")))
                                            .text_xs()
                                            .text_color(muted),
                                    ),
                            )
                        })
                        // While RediSearch is backfilling, num_docs lags
                        // reality — surface that state so the user
                        // doesn't think the index is broken.
                        .when(is_indexing, |this| {
                            this.child(self.chip(indexing_label.clone(), theme_yellow, cx).into_any_element())
                        })
                        // hash_indexing_failures is the direct signal
                        // for "keys matched the prefix but were the
                        // wrong storage type". Show count + tooltip.
                        .when(failures > 0, |this| {
                            this.child(
                                self.chip(
                                    SharedString::from(format!("{} {}", failures, i18n_search(cx, "failures_chip"))),
                                    theme_red,
                                    cx,
                                )
                                .into_any_element(),
                            )
                        })
                        // Schema actions pinned to the right: ALTER ADD
                        // (incremental) and DROPINDEX (destructive).
                        // Disabled while the corresponding task is
                        // running so users can't double-click their
                        // way into races.
                        .child(div().flex_1())
                        .child(
                            Button::new("search-schema-toggle")
                                .ghost()
                                .xsmall()
                                .aria_expanded(!self.schema_collapsed)
                                .label(if self.schema_collapsed {
                                    i18n_search(cx, "schema_expand")
                                } else {
                                    i18n_search(cx, "schema_collapse")
                                })
                                .on_click(cx.listener(|this, _, _w, cx| this.toggle_schema_collapsed(cx))),
                        )
                        .when(self.can_write_index(cx), |this| {
                            this.child(
                                Button::new("search-alter-add-field")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Plus)
                                    .tooltip(i18n_search(cx, "alter_add_tooltip"))
                                    .disabled(altering)
                                    .on_click(cx.listener(|this, _, w, cx| this.open_add_field_form(w, cx))),
                            )
                            .child(
                                Button::new("search-drop-index")
                                    .ghost()
                                    .small()
                                    .icon(IconName::CircleX)
                                    .tooltip(i18n_search(cx, "drop_tooltip"))
                                    .disabled(dropping)
                                    .on_click(cx.listener(|this, _, w, cx| this.confirm_drop_index(w, cx))),
                            )
                        }),
                )
                .child(v_flex().gap_1().children(rows))
                .when_some(self.tag_values.as_ref(), |this, open| {
                    this.child(self.render_tag_values(open, cx))
                })
                .into_any_element()
        } else if self.loading_info {
            div()
                .p_4()
                .child(Label::new(i18n_common(cx, "loading")).text_color(muted))
                .into_any_element()
        } else {
            div()
                .p_4()
                .child(Label::new(i18n_search(cx, "pick_index")).text_color(muted))
                .into_any_element()
        };

        let panel_h = if self.schema_collapsed {
            px(40.0)
        } else {
            px(SCHEMA_PANEL_HEIGHT)
        };
        let content: gpui::AnyElement = if self.schema_collapsed {
            self.render_schema_collapsed_strip(cx).into_any_element()
        } else {
            body
        };
        div()
            .h(panel_h)
            .w_full()
            .border_b_1()
            .border_color(cx.theme().border)
            .overflow_y_scrollbar()
            .child(content)
    }

    /// One-line strip when the schema panel is collapsed.
    pub(super) fn render_schema_collapsed_strip(&self, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let summary = if let Some(info) = &self.index_info {
            format!(
                "{} · {} {} · {} fields",
                info.key_type,
                info.num_docs,
                i18n_search(cx, "docs_unit"),
                info.fields.len()
            )
        } else {
            i18n_search(cx, "schema_label").to_string()
        };
        h_flex()
            .items_center()
            .gap_2()
            .px_2()
            .h_full()
            .child(Label::new(i18n_search(cx, "schema_label")).text_sm().text_color(muted))
            .child(Label::new(summary).text_xs().text_color(muted))
            .child(div().flex_1())
            .child(
                Button::new("search-schema-expand")
                    .ghost()
                    .xsmall()
                    .aria_expanded(false)
                    .label(i18n_search(cx, "schema_expand"))
                    .on_click(cx.listener(|this, _, _w, cx| this.toggle_schema_collapsed(cx))),
            )
    }

    pub(super) fn render_schema_row(
        &self,
        field: FieldSchema,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl IntoElement {
        let kind = field.kind();
        let kind_color = match kind {
            FieldKind::Text => cx.theme().blue,
            FieldKind::Numeric => cx.theme().green,
            FieldKind::Tag => cx.theme().yellow,
            FieldKind::Geo | FieldKind::GeoShape => cx.theme().cyan,
            FieldKind::Vector => cx.theme().magenta,
            FieldKind::Unknown(_) => cx.theme().muted_foreground,
        };
        let mut flag_chips: Vec<gpui::AnyElement> = Vec::new();
        if field.sortable {
            flag_chips.push(
                self.chip("SORTABLE".into(), cx.theme().muted_foreground, cx)
                    .into_any_element(),
            );
        }
        if field.no_stem {
            flag_chips.push(
                self.chip("NOSTEM".into(), cx.theme().muted_foreground, cx)
                    .into_any_element(),
            );
        }
        if field.no_index {
            flag_chips.push(
                self.chip("NOINDEX".into(), cx.theme().muted_foreground, cx)
                    .into_any_element(),
            );
        }
        // Attribute text (weight= / sep=) reads as secondary but must stay
        // legible on the dark schema panel — `muted_foreground` was too faint.
        let attr_color = cx.theme().foreground.opacity(0.7);
        if let Some(w) = field.weight {
            flag_chips.push(
                Label::new(format!("weight={w}"))
                    .text_xs()
                    .text_color(attr_color)
                    .into_any_element(),
            );
        }
        if let Some(sep) = field.separator.clone() {
            flag_chips.push(
                Label::new(format!("sep={sep}"))
                    .text_xs()
                    .text_color(attr_color)
                    .into_any_element(),
            );
        }
        let field_for_click = field.clone();
        let hover = cx.theme().table_hover;
        let radius = cx.theme().radius;
        let row_button = focus_button(
            SharedString::from(format!("schema-row-{}", field.name)),
            SharedString::from(field.name.clone()),
            window,
            cx,
        )
        .flex_1()
        .min_w_0()
        .justify_start()
        .gap_2()
        .px_2()
        .py_0p5()
        .rounded(radius)
        .hover(move |s| s.bg(hover))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.insert_field_query(&field_for_click, window, cx);
        }))
        .child(
            self.chip(field.kind_str.clone().into(), kind_color, cx)
                .into_any_element(),
        )
        .child(Label::new(field.name.clone()).text_sm())
        .children(flag_chips);

        h_flex()
            .w_full()
            .items_center()
            .gap_1()
            .child(row_button)
            // A TAG field's values are a finite list worth seeing: the
            // button opens them under the schema (FT.TAGVALS) as a sibling
            // button so interactive controls are never nested.
            .when(matches!(field.kind(), FieldKind::Tag), |this| {
                let name = field.name.clone();
                let open = self.tag_values.as_ref().is_some_and(|open| open.field == name);
                this.child(
                    Button::new(SharedString::from(format!("schema-tagvals-{}", field.name)))
                        .ghost()
                        .xsmall()
                        .icon(IconName::List)
                        .selected(open)
                        .aria_expanded(open)
                        .tooltip(i18n_search(cx, "tag_values_tooltip"))
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.toggle_tag_values(name.clone(), cx);
                        })),
                )
            })
    }

    /// The values of one TAG field under the schema rows, each a chip that
    /// puts `@field:{value}` into the query. FT.TAGVALS is not paginated,
    /// so a wide field is clipped and said to be.
    pub(super) fn render_tag_values(&self, open: &TagValues, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        const SHOWN: usize = 200;
        let muted = cx.theme().muted_foreground;
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let field = open.field.clone();
        let title: SharedString = t!("search.tag_values_label", field = field.as_str(), locale = &locale)
            .to_string()
            .into();
        let mut chips: Vec<gpui::AnyElement> = Vec::with_capacity(open.values.len().min(SHOWN));
        for (i, value) in open.values.iter().take(SHOWN).enumerate() {
            let field = field.clone();
            let value = value.clone();
            chips.push(
                Button::new(SharedString::from(format!("tagval-{i}")))
                    .outline()
                    .xsmall()
                    .label(value.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.insert_tag_value(&field, &value, window, cx);
                    }))
                    .into_any_element(),
            );
        }
        let omitted = open.values.len().saturating_sub(SHOWN);
        let omitted_label: SharedString = t!("search.tag_values_more", count = omitted, locale = &locale)
            .to_string()
            .into();
        v_flex()
            .gap_2()
            .px_2()
            .py_2()
            .mt_1()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(Label::new(title).text_xs().text_color(muted))
                    .when(open.loading, |this| this.child(Spinner::new().xsmall().color(muted)))
                    .child(div().flex_1())
                    .child(
                        Button::new("search-tagvals-close")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip(i18n_common(cx, "close"))
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.tag_values = None;
                                cx.notify();
                            })),
                    ),
            )
            .when(!open.loading && open.values.is_empty(), |this| {
                this.child(
                    Label::new(i18n_search(cx, "tag_values_empty"))
                        .text_xs()
                        .text_color(muted),
                )
            })
            .when(!chips.is_empty(), |this| {
                this.child(h_flex().gap_1().flex_wrap().children(chips))
            })
            .when(omitted > 0, |this| {
                this.child(Label::new(omitted_label).text_xs().text_color(muted))
            })
    }

    /// Generic colored "pill" used for type chips and key-type chips.
    /// Kept inline because the rest of the codebase doesn't have a
    /// reusable chip component yet.
    pub(super) fn chip(&self, text: SharedString, color: gpui::Hsla, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let bg = color.opacity(0.18);
        let id = SharedString::from(format!("search-chip-{text}"));
        let _ = cx;
        div()
            .id(id)
            .px_2()
            .rounded_sm()
            .bg(bg)
            .child(Label::new(text).text_xs().text_color(color))
    }
}

/// View-private action enum for dropdown items. Variants carry indices
/// (not strings) so the derive macro doesn't need to handle non-Copy
/// payloads — easier and dodges schemars surface-area issues.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
enum SearchManagerAction {
    SelectIndex(u32),
}
