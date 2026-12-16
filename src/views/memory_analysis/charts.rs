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

//! Chart cards for [`ZedisMemoryAnalysis`]: fragmentation trend, Redis 8+
//! `INFO keysizes` distribution, and TTL histogram.

use super::*;

impl ZedisMemoryAnalysis {
    /// Pull the metrics history kept by the status bar heartbeat and
    /// render a fragmentation-ratio line chart. Returns `None` when
    /// there are fewer than two data points — a single sample isn't
    /// a "trend" yet, so don't waste vertical space.
    ///
    /// Color encodes severity using BOTH the ratio and the absolute
    /// wasted bytes (RSS - used). At very small dataset sizes the
    /// ratio is noisy (jemalloc fixed overhead is ~100MB regardless
    /// of `used_memory`) so a 6× ratio on a 20MB DB is normal, not
    /// a fire — we keep it green until the absolute waste is big
    /// enough to be a real cost.
    ///
    /// - `< FRAG_FLOOR_BYTES` waste → always green (noise floor)
    /// - waste ≥ floor AND ratio ≥ 2.0 → red
    /// - waste ≥ floor AND ratio ≥ 1.5 → yellow
    /// - otherwise → green
    pub(super) fn render_fragmentation_chart(&mut self, cx: &mut gpui::Context<Self>) -> Option<gpui::AnyElement> {
        // 200MB. Below this much absolute overhead, jemalloc's fixed
        // costs dominate and the ratio carries no signal. Any modern
        // server can absorb a few hundred MB of allocator slack.
        const FRAG_FLOOR_BYTES: i64 = 200 * 1024 * 1024;

        let server_id = self.server_state.read(cx).server_id().to_string();
        if server_id.is_empty() {
            return None;
        }
        let newest = get_metrics_cache().latest_metrics(&server_id)?.timestamp_ms;
        let source = (server_id, newest);
        if self.frag_series.as_ref().is_none_or(|series| series.source != source) {
            let history = get_metrics_cache().list_metrics(&source.0);
            // Filter out zero ratios — INFO emits 0 before sampling finishes.
            let samples: Vec<(i64, f64, i64)> = history
                .iter()
                .filter(|m| m.mem_fragmentation_ratio > 0.0)
                .map(|m| {
                    // fragmentation_bytes = RSS - used; saturating sub
                    // because in rare cases RSS can momentarily be
                    // smaller than used (RSS lags by one sampling tick).
                    let frag_bytes = (m.used_memory_rss as i64).saturating_sub(m.used_memory as i64);
                    (m.timestamp_ms, m.mem_fragmentation_ratio, frag_bytes)
                })
                .collect();
            self.frag_series = Some(FragSeries {
                source,
                dates: Arc::new(samples.iter().map(|(ts, _, _)| format_timestamp_ms(*ts)).collect()),
                values: Arc::new(samples.iter().map(|(_, v, _)| *v).collect()),
                latest_frag_bytes: samples.last().map(|(_, _, b)| *b).unwrap_or(0),
            });
        }
        let series = self.frag_series.as_ref()?;
        if series.values.len() < 2 {
            return None;
        }
        let values = &series.values;
        let latest_ratio = *values.last().unwrap_or(&1.0);
        let latest_frag_bytes = series.latest_frag_bytes;
        // Pad y_max slightly above the peak so the line doesn't touch
        // the top edge; clamp the floor at 2.0 so a flat-healthy chart
        // still has room for a future spike.
        let raw_max = values.iter().cloned().fold(f64::MIN, f64::max);
        let y_max = (raw_max * 1.1).max(2.0);

        let theme = cx.theme();
        // Severity needs BOTH a bad ratio AND a meaningful absolute
        // waste — see the constant doc above for why.
        let stroke = if latest_frag_bytes < FRAG_FLOOR_BYTES {
            theme.green
        } else if latest_ratio >= 2.0 {
            theme.red
        } else if latest_ratio >= 1.5 {
            theme.yellow
        } else {
            theme.green
        };
        // Format the absolute waste so users can sanity-check the
        // ratio. "6× ratio · 100MB waste" is much less scary than
        // just "6× ratio" alone.
        let waste_str = if latest_frag_bytes > 0 {
            humansize::format_size(
                latest_frag_bytes as u64,
                humansize::FormatSizeOptions::default().decimal_places(0),
            )
        } else {
            "0 B".to_string()
        };
        let label_text = format!(
            "{} · {}: {:.2}× ({} {})",
            i18n_memory_analysis(cx, "fragmentation_chart_title"),
            i18n_memory_analysis(cx, "fragmentation_chart_latest"),
            latest_ratio,
            waste_str,
            i18n_memory_analysis(cx, "fragmentation_chart_waste"),
        );

        // Aim for at most ~5 X-axis labels. Lower than the metrics
        // view's ~10 because this chart sits in a body that's the
        // user's full content width *but* can shrink with the window.
        // On a 600px-wide window with 100+ samples, 8 labels still
        // produced <5px gaps between adjacent HH:MM:SS strings — the
        // first label's right edge overlapped the second's left edge.
        // 5 labels gives comfortable spacing even at narrow widths.
        const TARGET_X_LABELS: usize = 5;
        let tick_margin = values.len().div_ceil(TARGET_X_LABELS).max(1);
        let params = ChartParams {
            id: "memory-fragmentation".into(),
            y_min: 0.0,
            dates: series.dates.clone(),
            y_max,
            y_label: ValueLabel::decimals(2),
            tick_margin,
        };
        let chart = make_line_chart(params, series.values.clone(), stroke);

        Some(
            v_flex()
                // `w_full` is critical — without it the card collapses
                // to the label's natural width (~200px) and the chart
                // inherits that, jamming HH:MM:SS x-axis labels on top
                // of each other. `flex_none` prevents vertical squeeze
                // when the body has many siblings.
                .w_full()
                .flex_none()
                .h(px(180.0))
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius_lg)
                .p_3()
                .child(div().font_semibold().child(label_text).mb_2())
                .child(chart)
                .into_any_element(),
        )
    }

    /// Server-side key-size histogram (`INFO keysizes`, Redis 8+): one bar
    /// chart with a type picker. Unlike the sampled tables these are exact
    /// whole-keyspace counts straight from the server — buckets are
    /// power-of-two lower bounds, strings by value bytes, containers by
    /// element count.
    pub(super) fn render_keysizes_body(&self, cx: &mut gpui::Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let Some(dist) = self.keysizes.get(self.keysizes_selected) else {
            return div().into_any_element();
        };

        let dates: Vec<SharedString> = dist
            .buckets
            .iter()
            .map(|(label, _)| SharedString::from(format!("≥{label}")))
            .collect();
        let values: Vec<f64> = dist.buckets.iter().map(|(_, count)| *count as f64).collect();
        let raw_max = values.iter().cloned().fold(0.0_f64, f64::max);
        let y_max = (raw_max * 1.1).max(1.0);
        let params = ChartParams {
            id: "memory-keysizes".into(),
            y_min: 0.0,
            dates: Arc::new(dates),
            y_max,
            y_label: ValueLabel::decimals(0),
            tick_margin: 1,
        };
        let chart = make_bar_chart(params, Arc::new(values), theme.chart_1);

        // Type picker — Redis type names verbatim, with each type's exact
        // key count so the busiest type is pickable at a glance.
        let mut picker = h_flex().gap_1().items_center().flex_wrap();
        for (ix, d) in self.keysizes.iter().enumerate() {
            let active = ix == self.keysizes_selected;
            picker = picker.child(
                Button::new(SharedString::from(format!("keysizes-type-{ix}")))
                    .outline()
                    .xsmall()
                    .selected(active)
                    .label(format!("{} ({})", d.type_name, group_thousands(d.total())))
                    .on_click(cx.listener(move |this, _, _w, cx| {
                        this.keysizes_selected = ix;
                        cx.notify();
                    })),
            );
        }

        let unit = i18n_memory_analysis(
            cx,
            match dist.unit {
                KeysizesUnit::Bytes => "keysizes_unit_bytes",
                KeysizesUnit::Items => "keysizes_unit_items",
            },
        );
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let summary: SharedString = rust_i18n::t!(
            "memory_analysis.keysizes_summary",
            count = group_thousands(dist.total()),
            kind = dist.type_name,
            unit = unit.as_ref(),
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
                    .h(px(220.0))
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius_lg)
                    .p_3()
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .mb_2()
                            .child(div().font_semibold().child(i18n_memory_analysis(cx, "keysizes_title")))
                            .child(picker),
                    )
                    .child(chart),
            )
            .child(div().px_2().child(Label::new(summary).text_sm().text_color(muted)))
            .into_any_element()
    }

    /// Render the TTL distribution body — a 6-bar histogram plus a
    /// summary line. Bars share the chart helpers used by the Metrics
    /// panel so visual styling stays consistent. `ratio` is folded into
    /// the summary so users see both the sampled count and an estimated
    /// total ("12,345 sampled → ~123,450 estimated") which matters when
    /// they ran with `ratio < 1.0` and the absolute bar height alone
    /// doesn't reveal cluster impact.
    pub(super) fn render_ttl_histogram_body(&self, cx: &mut gpui::Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let h = &self.ttl_histogram;
        let total = h.total();

        // Bucket order = visual left→right = expiry urgency: imminent
        // first, "no TTL" last. Same i18n key naming pattern so the
        // localised label sits next to its raw bucket name in the source.
        let buckets: [(&'static str, u64); 6] = [
            ("ttl_bucket_lt_1m", h.lt_1m),
            ("ttl_bucket_lt_1h", h.lt_1h),
            ("ttl_bucket_lt_1d", h.lt_1d),
            ("ttl_bucket_lt_7d", h.lt_7d),
            ("ttl_bucket_gte_7d", h.gte_7d),
            ("ttl_bucket_no_ttl", h.no_ttl),
        ];

        let dates: Vec<SharedString> = buckets.iter().map(|(key, _)| i18n_memory_analysis(cx, key)).collect();
        let values: Vec<f64> = buckets.iter().map(|(_, count)| *count as f64).collect();

        // Pad y_max 10 % above the peak so the tallest bar doesn't
        // touch the top edge. Floor at 1.0 because zero values would
        // collapse the chart to a degenerate scale.
        let raw_max = values.iter().cloned().fold(0.0_f64, f64::max);
        let y_max = (raw_max * 1.1).max(1.0);

        // 6 buckets and the chart is usually wide → label every bar.
        let params = ChartParams {
            id: "memory-ttl".into(),
            y_min: 0.0,
            dates: Arc::new(dates),
            y_max,
            y_label: ValueLabel::decimals(0),
            tick_margin: 1,
        };

        // Pick fill colour by aggregate urgency: if the leftmost two
        // buckets (≤1h) dominate the histogram, paint amber to draw
        // the eye to the eviction cliff. Otherwise the standard chart_2.
        let imminent = h.lt_1m + h.lt_1h;
        let fill_color = if total > 0 && imminent * 2 > total {
            theme.yellow
        } else {
            theme.chart_2
        };
        let chart = make_bar_chart(params, Arc::new(values), fill_color);

        // Summary line: sampled total + (if ratio<1) estimated full
        // population + no-TTL share (the "are we leaking?" signal).
        let summary_text: SharedString = {
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
            let ratio = self.row_ratio();
            let estimated = if ratio > 0.0 && ratio < 1.0 {
                ((total as f64) / ratio as f64) as u64
            } else {
                total
            };
            let no_ttl_pct = if total > 0 {
                (h.no_ttl as f64 / total as f64) * 100.0
            } else {
                0.0
            };
            rust_i18n::t!(
                "memory_analysis.ttl_summary_label",
                sampled = group_thousands(total),
                estimated = group_thousands(estimated),
                no_ttl_pct = format!("{no_ttl_pct:.1}"),
                locale = locale
            )
            .to_string()
            .into()
        };

        // Dominant-bucket callout: which bucket has the most keys? Helps
        // users spot the "everyone expires in the same hour" landmine
        // at a glance without parsing every bar.
        let dominant_label: Option<SharedString> =
            buckets
                .iter()
                .max_by_key(|(_, c)| *c)
                .filter(|(_, c)| *c > 0)
                .map(|(key, count)| {
                    let bucket_name = i18n_memory_analysis(cx, key);
                    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                    rust_i18n::t!(
                        "memory_analysis.ttl_dominant_label",
                        bucket = bucket_name.as_ref(),
                        count = group_thousands(*count),
                        locale = locale
                    )
                    .to_string()
                    .into()
                });

        v_flex()
            .w_full()
            .flex_none()
            .gap_2()
            .child(
                v_flex()
                    .w_full()
                    .flex_none()
                    .h(px(220.0))
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius_lg)
                    .p_3()
                    .child(
                        div()
                            .font_semibold()
                            .child(i18n_memory_analysis(cx, "ttl_histogram_title"))
                            .mb_2(),
                    )
                    .child(chart),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .px_2()
                    .child(Label::new(summary_text).text_sm().text_color(muted))
                    .when_some(dominant_label, |this, d| {
                        this.child(Label::new(d).text_xs().text_color(muted))
                    }),
            )
            .into_any_element()
    }
}
