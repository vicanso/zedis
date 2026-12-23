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

//! Plan panel (`FT.EXPLAIN` / `FT.PROFILE`), empty state, spelling
//! suggestions, and `FT.SEARCH` result list rendering for
//! [`ZedisSearchManager`].

use super::*;

impl ZedisSearchManager {
    /// Inline FT.EXPLAIN / FT.PROFILE panel — `None` while no plan is
    /// held. Long output scrolls inside a fixed height (`max_h` would
    /// silently clip, see the CLAUDE.md gotcha).
    pub(super) fn render_plan_panel(&self, cx: &mut gpui::Context<Self>) -> Option<impl IntoElement + use<>> {
        let plan = self.plan.as_ref()?;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let title = if plan.profile {
            i18n_search(cx, "plan_profile_title")
        } else {
            i18n_search(cx, "plan_explain_title")
        };
        let long = plan.text.lines().count() > 8;
        let body = div()
            .px_3()
            .py_2()
            .child(Label::new(plan.text.clone()).text_xs().whitespace_normal());
        let body = if long {
            div().h(px(180.)).overflow_y_scrollbar().child(body).into_any_element()
        } else {
            body.into_any_element()
        };
        Some(
            v_flex()
                .w_full()
                .border_b_1()
                .border_color(border)
                .child(
                    h_flex()
                        .px_3()
                        .py_1()
                        .items_center()
                        .bg(cx.theme().muted.opacity(0.4))
                        .child(Label::new(title).text_xs().text_color(muted))
                        .child(div().flex_1())
                        .child(
                            Button::new("search-plan-close")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .tooltip(i18n_common(cx, "close"))
                                .on_click(cx.listener(|this, _, _w, cx| this.close_plan(cx))),
                        ),
                )
                .child(body),
        )
    }

    pub(super) fn render_results(&self, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        if let Some(err) = &self.error {
            return div()
                .p_4()
                .child(Label::new(err.clone()).text_color(cx.theme().red))
                .into_any_element();
        }
        if self.running_query && self.last_result.is_none() {
            // Spinner + text, matching the config editor's loading treatment —
            // a bare gray label is easy to miss during a slow FT.SEARCH.
            return div()
                .p_4()
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .child(Spinner::new().small().color(muted))
                        .child(Label::new(i18n_common(cx, "loading")).text_color(muted)),
                )
                .into_any_element();
        }
        match &self.last_result {
            Some(LastResult::Search(r)) => self.render_search_result(r.clone(), cx).into_any_element(),
            Some(LastResult::Aggregate(r)) => self.render_aggregate_result(r.clone(), cx).into_any_element(),
            None => self.render_empty_results(cx).into_any_element(),
        }
    }

    /// Empty state with example-query CTAs so the panel is not a dead end.
    pub(super) fn render_empty_results(&self, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let examples = self.example_queries();
        let mut chips: Vec<gpui::AnyElement> = Vec::new();
        for (i, (label, query)) in examples.into_iter().enumerate() {
            let q = query.clone();
            // A `$name` example needs its value first — insert it and let
            // the params editor appear instead of running into "No such
            // parameter".
            let run = param_names(&query).is_empty();
            chips.push(
                Button::new(SharedString::from(format!("search-example-{i}")))
                    .outline()
                    .xsmall()
                    .label(label)
                    .tooltip(SharedString::from(query))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.apply_example_query(&q, run, window, cx);
                    }))
                    .into_any_element(),
            );
        }
        v_flex()
            .p_4()
            .gap_3()
            .child(Label::new(i18n_search(cx, "run_hint")).text_color(muted))
            .when(!chips.is_empty(), |this| {
                this.child(
                    v_flex()
                        .gap_2()
                        .child(Label::new(i18n_search(cx, "example_hint")).text_xs().text_color(muted))
                        .child(h_flex().gap_2().flex_wrap().children(chips)),
                )
            })
    }

    pub(super) fn render_search_result(&self, r: SearchResult, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let mark_bg = cx.theme().yellow.opacity(0.35);
        let show_paging = self.last_result_mode != Some(SearchMode::Hybrid);
        let offset = parse_u32(&self.limit_offset_input.read(cx).value()).unwrap_or(0);
        let can_prev = offset > 0;
        let can_next = (u64::from(offset) + r.hits.len() as u64) < r.total;

        let mut rows: Vec<gpui::AnyElement> = Vec::with_capacity(r.hits.len());
        if r.hits.is_empty() {
            rows.push(
                Empty::new()
                    .flex_none()
                    .p_4()
                    .header(
                        EmptyHeader::new().title(
                            EmptyTitle::new().child(Label::new(i18n_search(cx, "no_results")).text_color(muted)),
                        ),
                    )
                    .into_any_element(),
            );
            // FT.SPELLCHECK's answer for the query: the closest terms the
            // index knows, best first, a click away from re-running.
            if !self.spelling.is_empty() {
                let mut chips: Vec<gpui::AnyElement> = Vec::new();
                for (ti, entry) in self.spelling.iter().enumerate() {
                    for (si, (suggestion, _)) in entry.suggestions.iter().take(3).enumerate() {
                        let term = entry.term.clone();
                        let suggestion = suggestion.clone();
                        let tooltip: SharedString = format!("{term} → {suggestion}").into();
                        chips.push(
                            Button::new(SharedString::from(format!("spell-{ti}-{si}")))
                                .outline()
                                .xsmall()
                                .label(suggestion.clone())
                                .tooltip(tooltip)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.apply_spelling(&term, &suggestion, window, cx);
                                }))
                                .into_any_element(),
                        );
                    }
                }
                rows.push(
                    h_flex()
                        .px_4()
                        .pb_4()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(Label::new(i18n_search(cx, "did_you_mean")).text_xs().text_color(muted))
                        .children(chips)
                        .into_any_element(),
                );
            }
        }
        for (hit_ix, hit) in r.hits.iter().enumerate() {
            let id = hit.doc_id.clone();
            let id_for_open = SharedString::from(id.clone());
            let mut field_lines: Vec<gpui::AnyElement> = Vec::new();
            for (field_ix, (k, v)) in hit.fields.iter().enumerate() {
                field_lines.push(
                    h_flex()
                        .id(("search-hit-field", field_ix))
                        .gap_2()
                        .items_start()
                        .child(Label::new(k.clone()).text_xs().text_color(muted))
                        .child(render_highlighted_value(v, mark_bg, cx.theme().foreground))
                        .into_any_element(),
                );
            }
            rows.push(
                v_flex()
                    .id(("search-hit", hit_ix))
                    .gap_1()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .when_else(
                                !id.is_empty(),
                                |this| {
                                    this.child(
                                        Button::new(("search-open-hit", hit_ix))
                                            .ghost()
                                            .xsmall()
                                            .label(SharedString::from(id))
                                            .tooltip(i18n_search(cx, "open_key"))
                                            .on_click(cx.listener(move |this, _, _w, cx| {
                                                this.open_hit_key(id_for_open.clone(), cx);
                                            })),
                                    )
                                },
                                |this| this.child(Label::new(format!("#{}", hit_ix + 1)).text_xs().text_color(muted)),
                            )
                            .child(div().flex_1()),
                    )
                    .child(v_flex().gap_1().children(field_lines))
                    .into_any_element(),
            );
        }
        v_flex()
            .w_full()
            .child(
                h_flex()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .items_center()
                    .bg(cx.theme().muted.opacity(0.4))
                    .child(
                        Label::new(format!("{} {}", i18n_search(cx, "total_label"), r.total))
                            .text_xs()
                            .text_color(muted),
                    )
                    .child(
                        Label::new(format!("{} {}", i18n_search(cx, "returned_label"), r.hits.len()))
                            .text_xs()
                            .text_color(muted),
                    )
                    .child(div().flex_1())
                    .when(show_paging, |this| {
                        this.child(
                            Button::new("search-page-prev")
                                .outline()
                                .xsmall()
                                .label(i18n_search(cx, "page_prev"))
                                .disabled(!can_prev || self.running_query)
                                .on_click(cx.listener(|this, _, window, cx| this.page_by(-1, window, cx))),
                        )
                        .child(
                            Button::new("search-page-next")
                                .outline()
                                .xsmall()
                                .label(i18n_search(cx, "page_next"))
                                .disabled(!can_next || self.running_query)
                                .on_click(cx.listener(|this, _, window, cx| this.page_by(1, window, cx))),
                        )
                    }),
            )
            .children(rows)
    }
}

/// Render a field value, highlighting segments wrapped in `<mark>…</mark>`
/// (or custom tags still containing the word `mark` from HIGHLIGHT TAGS).
fn render_highlighted_value(value: &str, mark_bg: gpui::Hsla, fg: gpui::Hsla) -> gpui::AnyElement {
    // Split on a simple mark pattern so HIGHLIGHT results read visually.
    // Supports default `<mark>` / `</mark>` and plain text without tags.
    let open = "<mark>";
    let close = "</mark>";
    if !value.contains(open) {
        return Label::new(value.to_string())
            .text_sm()
            .text_color(fg)
            .whitespace_normal()
            .into_any_element();
    }
    let mut parts: Vec<gpui::AnyElement> = Vec::new();
    let mut part_ix = 0usize;
    let mut rest = value;
    while let Some(start) = rest.find(open) {
        let before = &rest[..start];
        if !before.is_empty() {
            parts.push(
                Label::new(before.to_string())
                    .id(("hl-before", part_ix))
                    .text_sm()
                    .text_color(fg)
                    .into_any_element(),
            );
            part_ix += 1;
        }
        let after_open = &rest[start + open.len()..];
        if let Some(end) = after_open.find(close) {
            let marked = &after_open[..end];
            parts.push(
                div()
                    .id(("hl-mark", part_ix))
                    .px_0p5()
                    .rounded_sm()
                    .bg(mark_bg)
                    .child(
                        Label::new(marked.to_string())
                            .text_sm()
                            .text_color(fg)
                            .font_weight(gpui::FontWeight::SEMIBOLD),
                    )
                    .into_any_element(),
            );
            part_ix += 1;
            rest = &after_open[end + close.len()..];
        } else {
            parts.push(
                Label::new(after_open.to_string())
                    .id(("hl-tail", part_ix))
                    .text_sm()
                    .text_color(fg)
                    .into_any_element(),
            );
            rest = "";
            break;
        }
    }
    if !rest.is_empty() {
        parts.push(Label::new(rest.to_string()).text_sm().text_color(fg).into_any_element());
    }
    h_flex().gap_0().flex_wrap().children(parts).into_any_element()
}
