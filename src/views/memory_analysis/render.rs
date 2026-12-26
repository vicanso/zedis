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

//! Render half of the memory analysis view: toolbar, type breakdown,
//! table sections, and the root `Render` impl. Split out of
//! `memory_analysis.rs` to keep the scan/analysis half readable.

use super::*;
use crate::helpers::{opens_files, saves_files};
use crate::views::unavailable_chip;

impl ZedisMemoryAnalysis {
    /// The read-only figures of the toolbar: what is being analyzed and how
    /// far the run is.
    pub(super) fn render_toolbar_stats(&self, cx: &mut gpui::Context<Self>) -> gpui::Div {
        let is_idle = self.status == AnalysisStatus::Idle;
        let stat_item = |cx: &mut gpui::Context<Self>, key: &'static str, value: SharedString| {
            h_flex()
                .id(SharedString::from(format!("memory-stat-{key}")))
                .gap_1()
                .child(
                    Label::new(i18n_memory_analysis(cx, key))
                        .text_color(cx.theme().muted_foreground)
                        .text_sm(),
                )
                .child(Label::new(value).text_sm().font_weight(gpui::FontWeight::MEDIUM))
        };

        let offline = self.rdb_file.is_some();
        h_flex()
            .gap_4()
            .items_center()
            // Offline source: name the analyzed dump instead of the
            // live-connection chips, which don't describe the file.
            .when_some(self.rdb_file.clone(), |this, name| {
                this.child(stat_item(cx, "rdb_file", name))
            })
            // DB Size
            .when_some(self.dbsize.filter(|_| !offline), |this, dbsize| {
                this.child(stat_item(cx, "dbsize", format_thousands(dbsize).into()))
            })
            // Estimated commands
            .when(self.est_commands > 0 && !offline, |this| {
                this.child(stat_item(
                    cx,
                    "est_commands",
                    format!("~{}", format_thousands(self.est_commands)).into(),
                ))
            })
            // Active maxmemory-policy chip — explains which heat
            // metric the Heat column is showing.
            .when(!self.policy.is_empty(), |this| {
                this.child(stat_item(cx, "policy", self.policy.clone()))
            })
            // Live sampling needs SCAN + MEMORY USAGE; without them only
            // the offline RDB analysis is on offer (the Analyze button
            // is disabled for the same reason).
            .when_some(
                self.live_scan_block(cx).filter(|_| !offline),
                |this, (command, status)| this.child(unavailable_chip(cx, command, status)),
            )
            // Progress
            .when(!is_idle, |this| {
                this.child(stat_item(cx, "progress", self.progress.clone()))
            })
    }

    /// The toolbar's controls: the ranking, the sampling parameters and the
    /// actions. Kept apart from the figures so the two wrap as two groups.
    pub(super) fn render_toolbar_controls(&self, cx: &mut gpui::Context<Self>) -> ZedisDivider {
        let is_running = self.status == AnalysisStatus::Running;
        ZedisDivider::new()
            .gap_4()
            // Ranking for the single-key TopN table. A dropdown rather than one
            // button per mode: the toolbar is already crowded, and this is a
            // single-valued choice — exactly what a select is for.
            //
            // Wrapped in a fixed-width box: `Select`'s outer element is
            // `size_full`, so on its own it stretches to fill the row (its own
            // `.w()` only refines the inner input).
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Label::new(i18n_memory_analysis(cx, "rank_by"))
                            .text_color(cx.theme().muted_foreground)
                            .text_sm(),
                    )
                    .child(
                        div()
                            .w(rems(RANK_SELECT_WIDTH_REMS))
                            .flex_none()
                            .child(Select::new(&self.sort_state)),
                    ),
            )
            // ─── User interaction operation area ───
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    // Advanced sampling parameters inside a popover so Start Analysis
                    // stays prominent and the main toolbar stays compact.
                    .child({
                        let has_dbsize = self.dbsize.is_some();
                        let scan_count_input = self.scan_count_input_state.clone();
                        let ratio_input = self.ratio_input_state.clone();
                        Popover::new("memory-analysis-options-popover")
                            .anchor(Anchor::TopRight)
                            .trigger(
                                Button::new("memory-analysis-options")
                                    .outline()
                                    .icon(IconName::Settings2)
                                    .label(i18n_memory_analysis(cx, "options_button"))
                                    .disabled(is_running),
                            )
                            .content(move |_state, _window, cx| {
                                let muted = cx.theme().muted_foreground;
                                v_flex()
                                    .w(rems(16.))
                                    .gap_3()
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                Label::new(i18n_memory_analysis(cx, "scan_count"))
                                                    .text_sm()
                                                    .text_color(muted),
                                            )
                                            .child(Input::new(&scan_count_input).w(rems(6.)).disabled(is_running)),
                                    )
                                    .when(has_dbsize, |this| {
                                        this.child(
                                            h_flex()
                                                .w_full()
                                                .items_center()
                                                .justify_between()
                                                .gap_2()
                                                .child(
                                                    Label::new(i18n_memory_analysis(cx, "sample_ratio"))
                                                        .text_sm()
                                                        .text_color(muted),
                                                )
                                                .child(Input::new(&ratio_input).w(rems(6.)).disabled(is_running)),
                                        )
                                    })
                            })
                    })
                    // Start / Stop Button
                    .child(if is_running {
                        Button::new("stop-analysis")
                            .danger()
                            .label(i18n_memory_analysis(cx, "stop"))
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.stop_analysis(cx);
                            }))
                    } else {
                        Button::new("start-analysis")
                            .primary()
                            .disabled(self.dbsize.is_none() || self.live_scan_block(cx).is_some())
                            .label(i18n_memory_analysis(cx, "start"))
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.start_analysis(cx);
                            }))
                    })
                    // Offline source: pick a local RDB dump and analyze it
                    // without touching the live server.
                    .when(opens_files() && !is_running, |this| {
                        this.child(
                            Button::new("analyze-rdb")
                                .outline()
                                .label(i18n_memory_analysis(cx, "analyze_rdb"))
                                .tooltip(i18n_memory_analysis(cx, "analyze_rdb_tooltip"))
                                .on_click(cx.listener(|this, _, _window, cx| {
                                    this.handle_pick_rdb(cx);
                                })),
                        )
                    })
                    // Inferred Data Dictionary modal (pattern collapsing + field schema).
                    .child(
                        Button::new(SCHEMA_BTN_ID)
                            .outline()
                            .icon(IconName::BookOpen)
                            .disabled(is_running || !self.has_schema_data())
                            .label(i18n_memory_analysis(cx, "schema_button"))
                            .tooltip(i18n_memory_analysis(cx, "schema_button_tooltip"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_schema_dialog(window, cx);
                            })),
                    )
                    // Export the finished tables (prefix groups / top keys / data dictionary).
                    .when(
                        saves_files() && !is_running && (self.prefix_count > 0 || self.single_count > 0),
                        |this| {
                            this.child(
                                Button::new("memory-analysis-export")
                                    .outline()
                                    .icon(Icon::new(IconName::Download))
                                    .label(i18n_common(cx, "export"))
                                    .dropdown_menu(move |menu, _window, cx| {
                                        menu.menu(
                                            i18n_memory_analysis(cx, "export_prefixes"),
                                            Box::new(MemoryAnalysisAction::ExportPrefixesCsv),
                                        )
                                        .menu(
                                            i18n_memory_analysis(cx, "export_top_keys"),
                                            Box::new(MemoryAnalysisAction::ExportKeysCsv),
                                        )
                                        .separator()
                                        .menu(
                                            i18n_memory_analysis(cx, "export_data_dictionary_md"),
                                            Box::new(MemoryAnalysisAction::ExportDataDictionaryMd),
                                        )
                                        .menu(
                                            i18n_memory_analysis(cx, "export_data_dictionary_json"),
                                            Box::new(MemoryAnalysisAction::ExportDataDictionaryJson),
                                        )
                                    }),
                            )
                        },
                    ),
            )
    }

    /// Where the prefix table currently is — `All keys › user › session`,
    /// each step going back to that level. Hidden at the top level, where
    /// there is nothing to go back to.
    pub(super) fn render_prefix_breadcrumb(&self, cx: &mut gpui::Context<Self>) -> Option<gpui::AnyElement> {
        let steps = self.prefix_breadcrumb(cx);
        if steps.is_empty() {
            return None;
        }
        let muted = cx.theme().muted_foreground;
        let last = steps.len() - 1;
        let mut bar = h_flex().w_full().px_3().gap_1().items_center().flex_wrap().child(
            Button::new("memory-prefix-root")
                .ghost()
                .xsmall()
                .label(i18n_memory_analysis(cx, "prefix_root_all"))
                .on_click(cx.listener(|this, _, _w, cx| this.set_prefix_root(SharedString::default(), cx))),
        );
        for (ix, (segment, path)) in steps.into_iter().enumerate() {
            bar = bar.child(Label::new("›").id(("memory-crumb-sep", ix)).text_xs().text_color(muted));
            if ix == last {
                // Where we are: a label, not a button back to here.
                bar = bar.child(Label::new(segment).id(("memory-crumb-last", ix)).text_sm());
            } else {
                bar = bar.child(
                    Button::new(SharedString::from(format!("memory-prefix-step-{ix}")))
                        .ghost()
                        .xsmall()
                        .label(segment)
                        .on_click(cx.listener(move |this, _, _w, cx| this.set_prefix_root(path.clone(), cx))),
                );
            }
        }
        Some(bar.into_any_element())
    }

    /// Where the sampled memory sits by value type, or by `(type, encoding)`
    /// pair — the cut that says whether the compact encodings are still in
    /// play. Both the live scan (`OBJECT ENCODING`) and an RDB file (the
    /// value's type byte) feed it.
    pub(super) fn render_type_breakdown_body(&self, cx: &mut gpui::Context<Self>) -> gpui::AnyElement {
        // Theme colours out of the borrow first: the mode buttons below take
        // `cx` mutably (see CLAUDE.md).
        let (muted, bar_color, border, radius) = {
            let theme = cx.theme();
            (theme.muted_foreground, theme.chart_3, theme.border, theme.radius_lg)
        };
        // Nothing to split by on a server that would not answer
        // `OBJECT ENCODING`: the card stays a single list of types.
        let has_encodings = self.has_encodings();
        let by_encoding = self.type_by_encoding && has_encodings;

        let mode_button =
            |id: &'static str, key: &'static str, active: bool, wanted: bool, cx: &mut gpui::Context<Self>| {
                Button::new(id)
                    .outline()
                    .xsmall()
                    .selected(active)
                    .label(i18n_memory_analysis(cx, key))
                    .on_click(cx.listener(move |this, _, _w, cx| this.set_type_by_encoding(wanted, cx)))
            };
        let toggle = has_encodings.then(|| {
            h_flex()
                .gap_1()
                .items_center()
                .child(mode_button(
                    "memory-types-by-type",
                    "types_by_type",
                    !by_encoding,
                    false,
                    cx,
                ))
                .child(mode_button(
                    "memory-types-by-encoding",
                    "types_by_encoding",
                    by_encoding,
                    true,
                    cx,
                ))
        });

        let column = |width_rems: f32| div().w(rems(width_rems)).flex_none();
        let header = h_flex()
            .px_3()
            .py_1()
            .gap_4()
            .items_center()
            .border_b_1()
            .border_color(border)
            .child(
                column(15.0).min_w_0().overflow_hidden().child(
                    Label::new(i18n_memory_analysis(cx, "types_column"))
                        .text_xs()
                        .text_color(muted)
                        .truncate(),
                ),
            )
            .child(
                column(6.875).child(
                    Label::new(i18n_memory_analysis(cx, "key_count"))
                        .text_xs()
                        .text_color(muted),
                ),
            )
            .child(
                column(6.875).child(
                    Label::new(i18n_memory_analysis(cx, "memory"))
                        .text_xs()
                        .text_color(muted),
                ),
            )
            .child(
                div().flex_1().child(
                    Label::new(i18n_memory_analysis(cx, "types_share"))
                        .text_xs()
                        .text_color(muted),
                ),
            );

        let rows: Vec<gpui::AnyElement> =
            self.type_rows
                .iter()
                .enumerate()
                .map(|(ix, row)| {
                    h_flex()
                        .id(("memory-type-row", ix))
                        .px_3()
                        .py_1()
                        .gap_4()
                        .items_center()
                        .child(
                            column(15.0)
                                .min_w_0()
                                .overflow_hidden()
                                .child(Label::new(row.label.clone()).text_sm().text_ellipsis()),
                        )
                        .child(column(6.875).child(Label::new(format_thousands(row.key_count)).text_sm()))
                        .child(column(6.875).child(Label::new(format_memory(row.memory_bytes)).text_sm()))
                        .child(
                            h_flex()
                                .flex_1()
                                .gap_2()
                                .items_center()
                                .child(
                                    div().w(rems(3.5)).flex_none().child(
                                        Label::new(format!("{:.1}%", row.share_pct)).text_xs().text_color(muted),
                                    ),
                                )
                                .child(
                                    div().flex_1().child(
                                        Progress::new(("type-share-bar", ix))
                                            .small()
                                            .color(bar_color)
                                            .value((row.share_pct as f32).clamp(0.0, 100.0)),
                                    ),
                                ),
                        )
                        .into_any_element()
                })
                .collect();

        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let types: std::collections::HashSet<&String> = self.type_map.keys().map(|(t, _)| t).collect();
        let encodings: std::collections::HashSet<&String> = self.type_map.keys().map(|(_, e)| e).collect();
        let summary: SharedString = rust_i18n::t!(
            "memory_analysis.types_summary",
            types = types.len(),
            encodings = encodings.len(),
            locale = locale
        )
        .to_string()
        .into();

        v_flex()
            .w_full()
            .flex_none()
            .gap_2()
            .child(
                v_flex()
                    .w_full()
                    .flex_none()
                    .border_1()
                    .border_color(border)
                    .rounded(radius)
                    .p_3()
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .mb_2()
                            .child(div().font_semibold().child(i18n_memory_analysis(cx, "types_title")))
                            .children(toggle),
                    )
                    .child(header)
                    .child(v_flex().w_full().children(rows)),
            )
            .child(div().px_2().child(Label::new(summary).text_sm().text_color(muted)))
            .into_any_element()
    }

    pub(super) fn render_table_section(
        &mut self,
        title_key: &'static str,
        count: usize,
        table_view: impl IntoElement,
        _window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl IntoElement {
        v_flex()
            .id(SharedString::from(format!("memory-table-sec-{title_key}")))
            .w_full()
            .child(
                h_flex()
                    .w_full()
                    .px_3()
                    .h(rems(SECTION_TITLE_HEIGHT_REMS))
                    .gap_2()
                    .items_center()
                    .child(
                        Label::new(i18n_memory_analysis(cx, title_key))
                            .text_color(cx.theme().foreground)
                            .text_sm(),
                    )
                    .child(
                        Label::new(format!("(Top {})", count))
                            .text_color(cx.theme().muted_foreground)
                            .text_sm(),
                    ),
            )
            .child(div().w_full().h(table_height(count)).child(table_view))
    }
}

impl gpui::Render for ZedisMemoryAnalysis {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        // Sync ratio InputState when changed programmatically
        if self.ratio_dirty {
            self.ratio_dirty = false;
            let ratio_text = format!("{:.4}", self.ratio);
            self.ratio_input_state
                .update(cx, |s, cx| s.set_value(ratio_text, window, cx));
        }

        // The heat probe resolved (or the server changed): Hot/Cold appear or
        // disappear from the "rank by" dropdown. Rebuilding drops the selection,
        // so re-select the active mode — which `start_analysis` has already
        // reset to Size when the probe came back empty.
        if self.should_rebuild_sort_items.take().is_some() {
            let options = sort_options(self.heat != HeatProbe::None, cx);
            let selected = options.iter().position(|o| o.mode == self.sort_mode).unwrap_or(0);
            self.sort_state.update(cx, |state, cx| {
                state.set_items(options, window, cx);
                state.set_selected_index(Some(IndexPath::new(selected)), window, cx);
            });
        }

        let is_running = self.status == AnalysisStatus::Running;
        let has_prefix = self.prefix_count > 0;
        let has_single = self.single_count > 0;
        let has_data = has_prefix || has_single;
        let has_ttl_data = self.ttl_histogram.total() > 0;
        let has_type_data = !self.type_rows.is_empty();

        let nav = h_flex()
            .gap_2()
            .items_center()
            .child(Icon::new(IconName::MemoryStick))
            .child(
                Label::new(i18n_memory_analysis(cx, "title"))
                    .font_semibold()
                    .text_color(cx.theme().foreground),
            )
            .child(help_popover(
                "memory-analysis-help",
                i18n_common(cx, "help_tooltip"),
                i18n_memory_analysis(cx, "help"),
            ));
        let stats = self.render_toolbar_stats(cx);
        let controls = self.render_toolbar_controls(cx);

        v_flex()
            .size_full()
            .overflow_hidden()
            .gap_2()
            // ── Toolbar: one row where it fits, two where it does not ──
            // Everything on one line needs about 1750px, which no default
            // window has: as a single scrolling row it kept Start Analysis off
            // screen with nothing to say it was there. So the row wraps — the
            // title and the figures first, the controls on a line of their own
            // — and scrolls only as a last resort, when a window is too narrow
            // for the controls alone. All three groups are `flex_none`: they
            // keep their width and move to the next line instead of being
            // squeezed. The `flex_1` spacer takes what is left of the first
            // line, which puts the controls at the right edge when all fits.
            .child(
                panel_header()
                    .id("memory-analysis-toolbar")
                    .scroll_x(true)
                    .child(nav.flex_none())
                    .child(stats.flex_none())
                    .child(div().flex_1())
                    .child(controls.flex_none()),
            )
            .children(self.show_first_visit_hint.then(|| {
                div().w_full().flex_none().px_3().child(
                    Alert::info("memory-analysis-first-visit", i18n_hints(cx, "memory_banner"))
                        .small()
                        .on_close(cx.listener(|this, _, _window, cx| {
                            this.show_first_visit_hint = false;
                            update_app_state_and_save_quiet(cx, "dismiss_hint_memory_analysis", |state, _| {
                                state.dismiss_hint(HINT_MEMORY_ANALYSIS)
                            });
                            cx.notify();
                        })),
                )
            }))
            // Progress bar for a running scan / RDB parse — the toolbar's
            // percentage chip stays for the exact figure; this strip makes
            // long runs (large dumps, low-ratio scans) visibly alive.
            .when(is_running, |this| {
                this.child(
                    div()
                        .w_full()
                        .flex_none()
                        .px_4()
                        .child(Progress::new("memory-analysis-progress").value(self.progress_value as f32)),
                )
            })
            // ── Body ──
            .child({
                let mut body = v_flex()
                    .flex_1()
                    .w_full()
                    .p_2()
                    .min_h_0()
                    .gap_2()
                    .id("memory-analysis-body")
                    .overflow_y_scroll();

                // Offline recommendations — the local rule engine's verdict,
                // shown automatically once a scan finishes (no AI, no config).
                if let Some(panel) = self.render_recommendations_panel(cx) {
                    body = body.child(panel);
                }

                // AI advice panel — pinned to the top so the result is
                // visible immediately after the request completes.
                if let Some(panel) = self.render_ai_panel(cx) {
                    body = body.child(panel);
                }

                // Scan-failure banner — surfaces a SCAN error (which would
                // otherwise have been hidden behind a fake "100% / Finished")
                // while keeping any partial results visible below it.
                if self.status == AnalysisStatus::Error
                    && let Some(message) = self.scan_error.clone()
                {
                    body = body.child(Alert::error("memory-scan-error", message).small());
                }

                // Combined dashboard — no tab selection. One SCAN feeds every
                // section, so they stack in a single scroll view: fragmentation
                // trend, TTL distribution, then the prefix and single-key tables.

                // Fragmentation trend chart (pulls from METRICS_CACHE populated
                // by the status_bar heartbeat). Always attempted — even before
                // the user clicks "Analyse" it shows the running
                // mem_fragmentation_ratio, so it doubles as ambient diagnostic.
                // Hidden for offline RDB results: the chart describes the live
                // connection, not the file being analyzed.
                if self.rdb_file.is_none()
                    && let Some(chart) = self.render_fragmentation_chart(cx)
                {
                    body = body.child(chart);
                }

                // Server-side key-size histogram — like the fragmentation
                // chart it needs no scan (one INFO), so it shows ambiently.
                // Hidden for offline RDB results (it describes the live
                // server) and on servers without the section (empty).
                if self.rdb_file.is_none() && !self.keysizes.is_empty() {
                    body = body.child(self.render_keysizes_body(cx));
                }

                // Where the sampled memory sits by type / encoding — the
                // broadest cut of the same scan, so it leads the sampled
                // sections.
                if has_type_data {
                    body = body.child(self.render_type_breakdown_body(cx));
                }

                // Unified empty state: nothing sampled yet and not running.
                if !has_data && !has_ttl_data && !is_running {
                    body = body.child(Empty::new().size_full().header(EmptyHeader::new().title(
                        EmptyTitle::new().child(
                            Label::new(i18n_memory_analysis(cx, "no_data")).text_color(cx.theme().muted_foreground),
                        ),
                    )));
                }

                // TTL distribution histogram (same scan — no extra round-trip).
                if has_ttl_data {
                    body = body.child(self.render_ttl_histogram_body(cx));
                }

                // Prefix groups table, under the breadcrumb naming the level
                // it is showing.
                if has_prefix || !self.prefix_root.is_empty() {
                    let table = fitted_table(
                        &self.prefix_table,
                        DataTable::new(&self.prefix_table)
                            .bordered(true)
                            .scrollbar_visible(false, false),
                    );

                    if let Some(breadcrumb) = self.render_prefix_breadcrumb(cx) {
                        body = body.child(breadcrumb);
                    }
                    body = body.child(self.render_table_section(
                        "prefix_table_title",
                        self.prefix_count,
                        table,
                        window,
                        cx,
                    ));
                }

                // Single keys table
                if has_single {
                    let table = fitted_table(
                        &self.single_table,
                        DataTable::new(&self.single_table)
                            .bordered(true)
                            .scrollbar_visible(false, false),
                    );

                    body = body.child(self.render_table_section(
                        "single_table_title",
                        self.single_count,
                        table,
                        window,
                        cx,
                    ));
                }

                body
            })
            // The toolbar Export dropdown dispatches these; handle them
            // here on the panel root (same pattern as the slow-log panel).
            .on_action(
                cx.listener(|this, event: &MemoryAnalysisAction, _window, cx| match event {
                    MemoryAnalysisAction::ExportPrefixesCsv => this.export_prefixes_csv(cx),
                    MemoryAnalysisAction::ExportKeysCsv => this.export_keys_csv(cx),
                    MemoryAnalysisAction::ExportDataDictionaryMd => this.export_data_dictionary_md(cx),
                    MemoryAnalysisAction::ExportDataDictionaryJson => this.export_data_dictionary_json(cx),
                }),
            )
            .into_any_element()
    }
}
