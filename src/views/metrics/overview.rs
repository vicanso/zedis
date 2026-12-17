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

//! Overview tab widgets for [`ZedisMetrics`]: compact KPI strip with inline
//! sparklines, chart cards with multi-series legends, and the nine time-series
//! chart builders.

use super::*;
use crate::helpers::{client_counts, get_mono_font_family};
use crate::views::{ChartParams, ChartSeries, ValueLabel, make_line_chart, make_series_chart, make_sparkline};
use gpui::{Hsla, div, linear_color_stop, linear_gradient, prelude::*, px};
use gpui_kit::TestSupportExt;
use gpui_kit::component::{ActiveTheme, h_flex, label::Label, v_flex};
use std::sync::Arc;

const CHART_CARD_HEIGHT: Pixels = px(300.);
/// The floor a chart's maximum is given so an all-zero series still has an
/// axis; at or under it the series is drawn on 0–1 (see `chart_params`).
const FLAT_SERIES_MAX: f64 = 0.01;
const SPARKLINE_WIDTH: Pixels = px(56.);
const SPARKLINE_HEIGHT: Pixels = px(20.);

impl ZedisMetrics {
    pub(super) fn render_chart_card<E: IntoElement>(
        &self,
        cx: &mut Context<Self>,
        card_id: &'static str,
        label: impl Into<SharedString>,
        legends: Vec<(SharedString, Hsla)>,
        chart: E,
    ) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .flex_1()
            .h(CHART_CARD_HEIGHT)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius_lg)
            .p_4()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .mb_2()
                    .child(div().font_semibold().min_w_0().child(label.into()))
                    .when(!legends.is_empty(), |this| {
                        this.child(h_flex().flex_none().items_center().gap_3().children(
                            legends.into_iter().enumerate().map(|(idx, (name, color))| {
                                h_flex()
                                    .id(SharedString::from(format!("{card_id}-legend-{idx}")))
                                    .test_support()
                                    .items_center()
                                    .gap_1()
                                    .child(div().w_2p5().h(px(2.)).rounded_full().bg(color))
                                    .child(Label::new(name).text_xs().text_color(muted))
                            }),
                        ))
                    }),
            )
            .child(chart)
    }

    pub(super) fn chart_params(
        &self,
        id: &'static str,
        dates: Arc<Vec<SharedString>>,
        y_max: f64,
        y_label: ValueLabel,
    ) -> ChartParams {
        // A series that never left zero arrives with its floor for a maximum,
        // and an axis from 0 to that reads "0" on every tick. It gets 0–1 and
        // decimals instead (two: the ticks fall on quarters): a flat line on
        // a scale, not five zeros.
        let flat = y_max <= FLAT_SERIES_MAX;
        let y_label = if flat { ValueLabel::decimals(2) } else { y_label };
        ChartParams {
            id: id.into(),
            y_min: 0.0,
            dates,
            // A little room above the peak, which the axis rounds up to its
            // next tick: it ends on a tick, so a peak of a whole step (1 ms,
            // 2 clients) was otherwise drawn along the top edge.
            y_max: if flat { 1.0 } else { y_max * 1.05 },
            y_label,
            tick_margin: self.tick_margin,
        }
    }

    fn render_stat_tile(
        &self,
        cx: &mut Context<Self>,
        id: &'static str,
        label: SharedString,
        value: String,
        series: Arc<Vec<f64>>,
        stroke: Hsla,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let mono_font = get_mono_font_family();
        v_flex()
            .id(SharedString::from(format!("metrics-stat-card-{id}")))
            .test_support()
            .min_w_0()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_lg)
            .px_3()
            .py_2()
            .gap_1()
            .child(
                Label::new(label)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .text_ellipsis(),
            )
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div().min_w_0().overflow_hidden().child(
                            Label::new(value)
                                .text_sm()
                                .font_weight(gpui::FontWeight::BOLD)
                                .font_family(mono_font)
                                .text_ellipsis(),
                        ),
                    )
                    .child(
                        div()
                            .w(SPARKLINE_WIDTH)
                            .h(SPARKLINE_HEIGHT)
                            .flex_none()
                            .child(make_sparkline(series, stroke)),
                    ),
            )
    }

    pub(super) fn render_stat_cards(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(m) = self.latest_metrics else {
            return div().into_any_element();
        };

        let memory = if m.used_memory == 0 {
            "--".to_string()
        } else {
            humansize::format_size(m.used_memory, humansize::FormatSizeOptions::default().decimal_places(0))
        };
        let clients = client_counts(m.connected_clients, m.blocked_clients);
        let ops = format!("{} ops/s", m.instantaneous_ops_per_sec);
        let latency = format!("{} ms", m.latency_ms);
        let total = m.keyspace_hits + m.keyspace_misses;
        let hit_rate = if total > 0 {
            format!("{:.1}%", m.keyspace_hits as f64 / total as f64 * 100.)
        } else {
            "100%".to_string()
        };
        let net = net_rate_label(m.instantaneous_input_kbps, m.instantaneous_output_kbps);
        // 0 means INFO did not report it (a proxy), not a perfect ratio.
        let fragmentation = if m.mem_fragmentation_ratio > 0. {
            format!("{:.2}", m.mem_fragmentation_ratio)
        } else {
            "--".to_string()
        };
        let evicted = m.evicted_keys.to_string();

        let stat_cols: u16 = if content_area_width(window, cx) >= px(760.) {
            4
        } else {
            2
        };
        let line_color = cx.theme().chart_2;
        let warn_color = cx.theme().chart_1;
        let data = &self.metrics_chart_data;

        div()
            .col_span_full()
            .w_full()
            .grid()
            .gap_2()
            .grid_cols(stat_cols)
            .child(self.render_stat_tile(
                cx,
                "memory",
                i18n_metrics(cx, "memory"),
                memory,
                data.memory.clone(),
                line_color,
            ))
            // Named like the status bar's chip, the pair in the same order.
            .child(self.render_stat_tile(
                cx,
                "clients",
                i18n_common(cx, "clients_connected_blocked"),
                clients,
                data.connected_clients.clone(),
                line_color,
            ))
            .child(self.render_stat_tile(
                cx,
                "ops",
                i18n_metrics(cx, "ops"),
                ops,
                data.total_commands_processed.clone(),
                line_color,
            ))
            .child(self.render_stat_tile(
                cx,
                "latency",
                i18n_metrics(cx, "latency"),
                latency,
                data.latency.clone(),
                line_color,
            ))
            .child(self.render_stat_tile(
                cx,
                "hit-rate",
                i18n_metrics(cx, "hit_rate"),
                hit_rate,
                data.key_hit_rate.clone(),
                line_color,
            ))
            .child(self.render_stat_tile(
                cx,
                "net",
                i18n_metrics(cx, "net"),
                net,
                data.input_kbps.clone(),
                warn_color,
            ))
            .child(self.render_stat_tile(
                cx,
                "fragmentation",
                i18n_metrics(cx, "fragmentation"),
                fragmentation,
                data.fragmentation.clone(),
                line_color,
            ))
            .child(self.render_stat_tile(
                cx,
                "evicted",
                i18n_metrics(cx, "evicted_keys"),
                evicted,
                data.evicted_keys.clone(),
                line_color,
            ))
            .into_any_element()
    }

    pub(super) fn render_cpu_usage_chart(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = format!(
            "{}: {:.2}% - {:.2}%",
            i18n_metrics(cx, "cpu_usage"),
            self.metrics_chart_data.min_cpu_percent,
            self.metrics_chart_data.max_cpu_percent
        );
        let dates = self.metrics_chart_data.dates.clone();
        let sys_values = self.metrics_chart_data.cpu_sys.clone();
        let user_values = self.metrics_chart_data.cpu_user.clone();
        let max_val = self.metrics_chart_data.max_cpu_percent.max(0.01);
        let chart_1 = cx.theme().chart_1;
        let chart_2 = cx.theme().chart_2;
        let bg = cx.theme().background;
        let sys_label = i18n_metrics(cx, "series_system");
        let user_label = i18n_metrics(cx, "series_user");
        let chart = make_series_chart(
            self.chart_params("metrics-cpu", dates, max_val, ValueLabel::decimals(1).unit("%")),
            vec![
                ChartSeries {
                    name: sys_label.clone(),
                    values: sys_values,
                    stroke: chart_1,
                    fill: Some(linear_gradient(
                        0.,
                        linear_color_stop(chart_1.opacity(0.4), 1.),
                        linear_color_stop(bg.opacity(0.3), 0.),
                    )),
                },
                ChartSeries {
                    name: user_label.clone(),
                    values: user_values,
                    stroke: chart_2,
                    fill: Some(linear_gradient(
                        0.,
                        linear_color_stop(chart_2.opacity(0.4), 1.),
                        linear_color_stop(bg.opacity(0.3), 0.),
                    )),
                },
            ],
            false,
        );
        self.render_chart_card(
            cx,
            "metrics-cpu",
            label,
            vec![(sys_label, chart_1), (user_label, chart_2)],
            chart,
        )
    }

    pub(super) fn render_memory_usage_chart(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = format!(
            "{}: {:.0}MB - {:.0}MB",
            i18n_metrics(cx, "memory_usage"),
            self.metrics_chart_data.min_memory,
            self.metrics_chart_data.max_memory
        );
        let dates = self.metrics_chart_data.dates.clone();
        let values = self.metrics_chart_data.memory.clone();
        // A line on an axis drawn around the samples: as bars from zero, a
        // steady 500 MB was a solid wall and a 5 MB climb did not show.
        let (y_min, y_max) = memory_axis(self.metrics_chart_data.min_memory, self.metrics_chart_data.max_memory);
        let mut params = self.chart_params("metrics-memory", dates, y_max, ValueLabel::decimals(0));
        params.y_min = y_min;
        let chart = make_line_chart(params, values, cx.theme().chart_2);
        self.render_chart_card(cx, "metrics-memory", label, Vec::new(), chart)
    }

    pub(super) fn render_latency_chart(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = format!(
            "{}: {:.0}ms - {:.0}ms",
            i18n_metrics(cx, "latency"),
            self.metrics_chart_data.min_latency_ms,
            self.metrics_chart_data.max_latency_ms
        );
        let dates = self.metrics_chart_data.dates.clone();
        let values = self.metrics_chart_data.latency.clone();
        let max_val = self.metrics_chart_data.max_latency_ms.max(0.01);
        let stroke = cx.theme().chart_2;
        let chart = make_line_chart(
            self.chart_params("metrics-latency", dates, max_val, ValueLabel::decimals(0)),
            values,
            stroke,
        );
        self.render_chart_card(cx, "metrics-latency", label, Vec::new(), chart)
    }

    pub(super) fn render_connected_clients_chart(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = format!(
            "{}: {:.0} - {:.0} / {:.0}",
            i18n_metrics(cx, "clients_chart"),
            self.metrics_chart_data.min_connected_clients,
            self.metrics_chart_data.max_connected_clients,
            self.metrics_chart_data.max_blocked_clients.max(0.)
        );
        let dates = self.metrics_chart_data.dates.clone();
        let connected = self.metrics_chart_data.connected_clients.clone();
        let blocked = self.metrics_chart_data.blocked_clients.clone();
        // Blocked clients are a subset of connected, so one axis fits both.
        let max_val = self.metrics_chart_data.max_connected_clients.max(0.01);
        let chart_1 = cx.theme().chart_1;
        let chart_2 = cx.theme().chart_2;
        let conn_label = i18n_metrics(cx, "series_connected");
        let blocked_label = i18n_metrics(cx, "series_blocked");
        let chart = make_series_chart(
            self.chart_params("metrics-clients", dates, max_val, ValueLabel::decimals(0)),
            vec![
                ChartSeries {
                    name: conn_label.clone(),
                    values: connected,
                    stroke: chart_2,
                    fill: None,
                },
                ChartSeries {
                    name: blocked_label.clone(),
                    values: blocked,
                    stroke: chart_1,
                    fill: None,
                },
            ],
            true,
        );
        self.render_chart_card(
            cx,
            "metrics-clients",
            label,
            vec![(conn_label, chart_2), (blocked_label, chart_1)],
            chart,
        )
    }

    pub(super) fn render_fragmentation_chart(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = format!(
            "{}: {:.2} - {:.2}",
            i18n_metrics(cx, "fragmentation_ratio"),
            self.metrics_chart_data.min_fragmentation,
            self.metrics_chart_data.max_fragmentation
        );
        let dates = self.metrics_chart_data.dates.clone();
        let values = self.metrics_chart_data.fragmentation.clone();
        let max_val = self.metrics_chart_data.max_fragmentation.max(0.01);
        let stroke = cx.theme().chart_2;
        let chart = make_line_chart(
            self.chart_params("metrics-fragmentation", dates, max_val, ValueLabel::decimals(2)),
            values,
            stroke,
        );
        self.render_chart_card(cx, "metrics-fragmentation", label, Vec::new(), chart)
    }

    pub(super) fn render_total_commands_processed_chart(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = format!(
            "{}: {:.0} - {:.0} /s",
            i18n_metrics(cx, "total_commands_processed"),
            self.metrics_chart_data.min_total_commands_processed,
            self.metrics_chart_data.max_total_commands_processed
        );
        let dates = self.metrics_chart_data.dates.clone();
        let values = self.metrics_chart_data.total_commands_processed.clone();
        let max_val = self.metrics_chart_data.max_total_commands_processed.max(0.01);
        let stroke = cx.theme().chart_2;
        let chart = make_line_chart(
            self.chart_params("metrics-commands", dates, max_val, ValueLabel::decimals(0)),
            values,
            stroke,
        );
        self.render_chart_card(cx, "metrics-commands", label, Vec::new(), chart)
    }

    pub(super) fn render_net_kbps_chart(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = format!(
            "{}: {:.0} - {:.0}",
            i18n_metrics(cx, "net_kbps"),
            self.metrics_chart_data.min_net_kbps,
            self.metrics_chart_data.max_net_kbps
        );
        let dates = self.metrics_chart_data.dates.clone();
        let input = self.metrics_chart_data.input_kbps.clone();
        let output = self.metrics_chart_data.output_kbps.clone();
        let max_val = self.metrics_chart_data.max_net_kbps.max(0.01);
        let chart_1 = cx.theme().chart_1;
        let chart_2 = cx.theme().chart_2;
        let in_label = i18n_metrics(cx, "series_in");
        let out_label = i18n_metrics(cx, "series_out");
        let chart = make_series_chart(
            self.chart_params("metrics-net", dates, max_val, ValueLabel::decimals(0)),
            vec![
                ChartSeries {
                    name: in_label.clone(),
                    values: input,
                    stroke: chart_1,
                    fill: Some(chart_1.opacity(0.4).into()),
                },
                ChartSeries {
                    name: out_label.clone(),
                    values: output,
                    stroke: chart_2,
                    fill: Some(chart_2.opacity(0.4).into()),
                },
            ],
            false,
        );
        self.render_chart_card(
            cx,
            "metrics-net",
            label,
            vec![(in_label, chart_1), (out_label, chart_2)],
            chart,
        )
    }

    pub(super) fn render_key_hit_rate_chart(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = format!(
            "{}: {:.0}% - {:.0}%",
            i18n_metrics(cx, "key_hit_rate"),
            self.metrics_chart_data.min_key_hit_rate,
            self.metrics_chart_data.max_key_hit_rate
        );
        let dates = self.metrics_chart_data.dates.clone();
        let values = self.metrics_chart_data.key_hit_rate.clone();
        // A line on a fixed 0–100% axis. As bars from zero, a rate that sat
        // at 100% — the usual one — was a solid block that said nothing.
        let stroke = cx.theme().chart_2;
        let mut params = self.chart_params("metrics-hit-rate", dates, 100.0, ValueLabel::decimals(0).unit("%"));
        // A percentage ends at 100, without the room above a peak.
        params.y_max = 100.0;
        let chart = make_line_chart(params, values, stroke);
        self.render_chart_card(cx, "metrics-hit-rate", label, Vec::new(), chart)
    }

    pub(super) fn render_evicted_keys_chart(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = format!(
            "{}: {:.0} - {:.0}",
            i18n_metrics(cx, "evicted_keys"),
            self.metrics_chart_data.min_evicted_keys,
            self.metrics_chart_data.max_evicted_keys
        );
        let dates = self.metrics_chart_data.dates.clone();
        let values = self.metrics_chart_data.evicted_keys.clone();
        let max_val = self.metrics_chart_data.max_evicted_keys.max(0.01);
        let chart_2 = cx.theme().chart_2;
        let chart = make_series_chart(
            self.chart_params("metrics-evicted", dates, max_val, ValueLabel::decimals(0)),
            vec![ChartSeries {
                name: i18n_metrics(cx, "evicted_keys"),
                values,
                stroke: chart_2,
                fill: Some(chart_2.opacity(0.4).into()),
            }],
            false,
        );
        self.render_chart_card(cx, "metrics-evicted", label, Vec::new(), chart)
    }
}

/// The y axis of the memory chart, in the samples' own unit (MB): their
/// range and a margin either side — a quarter of the range, and never less
/// than 2% of the peak or one unit, so a flat series is a line across the
/// middle rather than one drawn on the frame. Never below zero; `(0, 1)`
/// while there is no sample.
pub(super) fn memory_axis(min: f64, max: f64) -> (f64, f64) {
    if !min.is_finite() || !max.is_finite() || min > max {
        return (0.0, 1.0);
    }
    let margin = ((max - min) * 0.25).max(max * 0.02).max(1.0);
    ((min - margin).max(0.0), max + margin)
}

/// The Net In / Out card. A negative rate is not traffic: Dragonfly answers
/// `instantaneous_input_kbps:-1` for a counter it does not keep, and the card
/// read "-1.0 / -1.0 KB/s". Unmeasured is "--", as the fragmentation card
/// beside it says for a ratio the server did not report.
pub(super) fn net_rate_label(input_kbps: f64, output_kbps: f64) -> String {
    if input_kbps < 0. || output_kbps < 0. {
        return "--".to_string();
    }
    format!("{input_kbps:.1} / {output_kbps:.1} KB/s")
}
