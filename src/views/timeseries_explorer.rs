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

//! `TS.MRANGE` explorer: many time series at once, selected by label.
//!
//! The key editor's chart answers "what did *this* series do". A series set
//! organised by labels — `host`, `region`, `env` — is built to answer "what
//! did *all of these* do", and that question has no key to open, which is
//! why this is a tool page rather than another editor tab.
//!
//! Overlaying several series only means anything if their points line up, so
//! the query always downsamples: `AGGREGATION` puts every series on the same
//! bucket boundaries, and [`align_series`] then walks the union of those
//! buckets. Without it each line would be drawn against its own x-axis and
//! the picture would be confidently wrong.

use crate::connection::{ServerDb, TsMRange, TsSeries, floors, has_positive_matcher, ts_aggregators, ts_mrange};
use crate::error::Error;
use crate::helpers::unix_ts_millis;
use crate::states::{ServerEvent, ZedisServerState, content_area_width, i18n_common, i18n_timeseries};
use crate::views::{
    ChartParams, ChartSeries, ValueLabel, focus_button, format_timestamp_ms, make_series_chart, open_key_in_editor,
    value_range,
};
use gpui::{App, Context, Entity, Hsla, SharedString, Subscription, Task, Window, div, prelude::*, px, rems};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, IndexPath, Selectable, Sizable, StyledExt,
    alert::Alert,
    button::{Button, ButtonVariants},
    empty::{Empty, EmptyHeader, EmptyTitle},
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    select::{Select, SelectEvent, SelectState},
    table::{DataTable, TableState},
    tooltip::Tooltip,
    v_flex,
};
use std::rc::Rc;
use std::sync::Arc;
use zedis_ui::{CellAction, TextColumn, ZedisTextTable, bind_text_table_double_click, fitted_table, panel_header};

type Result<T, E = Error> = std::result::Result<T, E>;

/// How many series get a line. Beyond this the chart is noise, so the rest
/// stay in the table where their numbers are still readable.
const MAX_PLOTTED: usize = 8;
/// Buckets per query. The chart has a few hundred pixels of width; asking
/// for more points than that spends bandwidth to draw the same picture.
const MAX_BUCKETS: u64 = 400;
const CHART_HEIGHT: f32 = 260.0;

/// A shared time axis and one finite value row per plottable series, aligned onto it.
///
/// `TS.MRANGE … AGGREGATION` already snaps every series to the same bucket
/// boundaries, so the axis is the union of the finite sample timestamps. Non-finite
/// (`NaN`/`Inf`) samples are excluded from line coordinates so they never poison
/// chart geometry, and a series with no finite samples produces no line.
fn align_series(series: &[TsSeries]) -> (Vec<i64>, Vec<Vec<f64>>) {
    let mut axis: Vec<i64> = series
        .iter()
        .flat_map(|s| s.samples.iter().filter(|(_, v)| v.is_finite()).map(|(ts, _)| *ts))
        .collect();
    axis.sort_unstable();
    axis.dedup();
    if axis.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let rows = series
        .iter()
        .filter(|s| s.samples.iter().any(|(_, v)| v.is_finite()))
        .map(|s| {
            let first_finite = s
                .samples
                .iter()
                .find_map(|(_, v)| v.is_finite().then_some(*v))
                .unwrap_or(0.0);
            let mut row = Vec::with_capacity(axis.len());
            let mut cursor = 0usize;
            let mut last = 0.0_f64;
            let mut seen = false;
            for stamp in &axis {
                while cursor < s.samples.len() && s.samples[cursor].0 <= *stamp {
                    let val = s.samples[cursor].1;
                    if val.is_finite() {
                        last = val;
                        seen = true;
                    }
                    cursor += 1;
                }
                // Before this series' first finite sample there is nothing to carry,
                // so the line starts flat at its own first finite value instead of
                // dropping to zero and inventing a change.
                row.push(if seen { last } else { first_finite });
            }
            row
        })
        .collect();
    (axis, rows)
}

fn format_summary_value(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_string()
    } else if value.is_infinite() {
        if value.is_sign_positive() {
            "inf".to_string()
        } else {
            "-inf".to_string()
        }
    } else {
        format!("{value:.3}")
    }
}

/// A series' one-line summary for the table, showing `NaN` accurately for
/// `last` while computing `min`/`max` over finite samples only.
fn summarize(series: &TsSeries) -> (String, String, String) {
    let Some((_, last)) = series.samples.last() else {
        return ("—".to_string(), "—".to_string(), "—".to_string());
    };
    let last_str = format_summary_value(*last);
    let mut finite = series.samples.iter().map(|(_, v)| *v).filter(|v| v.is_finite());
    let Some(first_finite) = finite.next() else {
        return (last_str, "—".to_string(), "—".to_string());
    };
    let (min, max) = finite.fold((first_finite, first_finite), |(lo, hi), v| (lo.min(v), hi.max(v)));
    (last_str, format!("{min:.3}"), format!("{max:.3}"))
}

/// Query window, mirroring the single-series chart's range bar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Window_ {
    H1,
    H6,
    D1,
    D7,
}

impl Window_ {
    const ALL: [Window_; 4] = [Window_::H1, Window_::H6, Window_::D1, Window_::D7];

    fn span_ms(self) -> i64 {
        match self {
            Window_::H1 => 3_600_000,
            Window_::H6 => 6 * 3_600_000,
            Window_::D1 => 86_400_000,
            Window_::D7 => 7 * 86_400_000,
        }
    }

    fn i18n_key(self) -> &'static str {
        match self {
            Window_::H1 => "range_1h",
            Window_::H6 => "range_6h",
            Window_::D1 => "range_24h",
            Window_::D7 => "range_7d",
        }
    }
}

pub struct ZedisTimeSeriesExplorer {
    server_state: Entity<ZedisServerState>,
    /// Label matchers, whitespace separated (`env=prod host!=a`).
    filter_input: Entity<InputState>,
    aggregation_select: Entity<SelectState<Vec<String>>>,
    supports_nan_aggregators: bool,
    window: Window_,
    series: Vec<TsSeries>,
    table_state: Option<Entity<TableState<ZedisTextTable>>>,
    _table_sub: Option<Subscription>,
    error: Option<SharedString>,
    loading: bool,
    load_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ZedisTimeSeriesExplorer {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_timeseries(cx, "explorer_filter_placeholder")));
        let supports_nan_aggregators = server_state.read(cx).supports(floors::TS_NAN_AGGREGATORS);
        let agg_items: Vec<String> = ts_aggregators(supports_nan_aggregators)
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let aggregation_select = cx.new(|cx| SelectState::new(agg_items, Some(IndexPath::new(0)), window, cx));
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe(&filter_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.load(cx);
            }
        }));
        subscriptions.push(
            cx.subscribe(&aggregation_select, |this, _, event: &SelectEvent<Vec<String>>, cx| {
                if matches!(event, SelectEvent::Confirm(_)) && !this.series.is_empty() {
                    this.load(cx);
                }
            }),
        );
        subscriptions.push(cx.subscribe(&server_state, |this, _state, event, cx| {
            if let ServerEvent::ServerSelected(_) = event {
                this.series.clear();
                this.table_state = None;
                this._table_sub = None;
                this.error = None;
                cx.notify();
            }
        }));
        Self {
            server_state,
            filter_input,
            aggregation_select,
            supports_nan_aggregators,
            window: Window_::H1,
            series: Vec::new(),
            table_state: None,
            _table_sub: None,
            error: None,
            loading: false,
            load_task: None,
            _subscriptions: subscriptions,
        }
    }

    /// Focus the TimeSeries label matcher input (`⌘F`).
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn sync_aggregator_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let supports_nan = self.server_state.read(cx).supports(floors::TS_NAN_AGGREGATORS);
        if supports_nan == self.supports_nan_aggregators {
            return;
        }
        self.supports_nan_aggregators = supports_nan;
        let items: Vec<String> = ts_aggregators(supports_nan).iter().map(|s| (*s).to_string()).collect();
        let selected = self.aggregation_select.read(cx).selected_value().cloned();
        let next_index = selected
            .as_deref()
            .and_then(|s| items.iter().position(|item| item == s))
            .unwrap_or(0);
        self.aggregation_select.update(cx, |select, cx| {
            select.set_items(items, window, cx);
            select.set_selected_index(Some(IndexPath::new(next_index)), window, cx);
        });
    }

    /// The filters as typed, split on whitespace. A matcher with a quoted or
    /// spaced value is out of scope: RedisTimeSeries label values cannot
    /// contain spaces either.
    fn filters(&self, cx: &gpui::App) -> Vec<String> {
        self.filter_input
            .read(cx)
            .value()
            .split_whitespace()
            .map(str::to_string)
            .collect()
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let filters = self.filters(cx);
        if !has_positive_matcher(&filters) {
            // The server refuses a query that only excludes; saying so here
            // is a sentence about the form rather than a relayed error.
            self.error = Some(i18n_timeseries(cx, "explorer_needs_match"));
            self.series.clear();
            self.table_state = None;
            cx.notify();
            return;
        }
        let supports_nan = self.server_state.read(cx).supports(floors::TS_NAN_AGGREGATORS);
        let allowed = ts_aggregators(supports_nan);
        let aggregator = self
            .aggregation_select
            .read(cx)
            .selected_value()
            .filter(|agg| allowed.contains(&agg.as_str()))
            .cloned()
            .unwrap_or_else(|| "avg".to_string());
        let state = self.server_state.read(cx);
        let server_id = state.server_id().to_string();
        let db = state.db();
        let span_ms = self.window.span_ms();
        let now = unix_ts_millis();
        // One bucket per plotted point: the chart cannot show more, and every
        // series comes back on the same boundaries so the lines line up.
        let bucket_ms = (span_ms / MAX_BUCKETS as i64).max(1);
        let query = TsMRange {
            from_ms: Some(now - span_ms),
            to_ms: Some(now),
            filters,
            aggregation: Some((aggregator, bucket_ms)),
            // Buckets sit on the epoch's boundaries, not the window's, so
            // the window touches one more than it spans — a partial one at
            // each end. `COUNT` keeps the *first* n, and n = MAX_BUCKETS cut
            // off the newest, which is the one a reader looks at.
            count: Some(MAX_BUCKETS + 1),
        };
        self.loading = true;
        self.error = None;
        cx.notify();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result: Result<Vec<TsSeries>> =
                async { Ok(ts_mrange(&ServerDb::new(server_id, db), &query).await?) }.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(series) => {
                        this.series = series;
                        this.error = None;
                        this.table_state = None;
                    }
                    Err(e) => this.error = Some(SharedString::from(e.to_string())),
                }
                cx.notify();
            });
        }));
    }

    fn set_window(&mut self, window: Window_, cx: &mut Context<Self>) {
        if self.window == window {
            return;
        }
        self.window = window;
        if !self.series.is_empty() || self.error.is_some() {
            self.load(cx);
        }
    }

    fn build_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let numeric_w = 110.0;
        let labels_w = 240.0;
        // The key has what the others leave, and no less than this.
        let key_w = 160.;
        let columns = vec![
            TextColumn::new("key", i18n_timeseries(cx, "explorer_col_key"), key_w)
                .sortable()
                .fills(),
            TextColumn::new("labels", i18n_timeseries(cx, "explorer_col_labels"), labels_w),
            TextColumn::new("samples", i18n_timeseries(cx, "explorer_col_samples"), numeric_w)
                .sortable()
                .numeric(),
            TextColumn::new("last", i18n_timeseries(cx, "explorer_col_last"), numeric_w)
                .sortable()
                .numeric(),
            TextColumn::new("min", i18n_timeseries(cx, "explorer_col_min"), numeric_w)
                .sortable()
                .numeric(),
            TextColumn::new("max", i18n_timeseries(cx, "explorer_col_max"), numeric_w)
                .sortable()
                .numeric(),
        ];
        let rows: Vec<Vec<SharedString>> = self
            .series
            .iter()
            .map(|s| {
                let (last, min, max) = summarize(s);
                let labels = s
                    .labels
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                vec![
                    s.key.clone().into(),
                    labels.into(),
                    s.samples.len().to_string().into(),
                    last.into(),
                    min.into(),
                    max.into(),
                ]
            })
            .collect();
        let open_key_tooltip = i18n_common(cx, "open_key_tooltip");
        let server_state = self.server_state.clone();
        let mut table = ZedisTextTable::new(columns, i18n_common(cx, "copied_to_clipboard"))
            .copy_tooltip(i18n_common(cx, "copy_cell_tooltip"))
            .cell_action(Rc::new(move |col_ix, cells| {
                if col_ix != 0 {
                    return Vec::new();
                }
                let Some(key) = cells.first().cloned().filter(|k| !k.is_empty()) else {
                    return Vec::new();
                };
                let server_state = server_state.clone();
                vec![CellAction {
                    icon: IconName::Search,
                    tooltip: open_key_tooltip.clone(),
                    on_click: Rc::new(move |_window, cx| open_key_in_editor(&server_state, key.clone(), cx)),
                }]
            }))
            .fitted_to(content_area_width(window, cx));
        table.set_rows(rows);
        let table_state = cx.new(|cx| TableState::new(table, window, cx));
        self._table_sub = Some(bind_text_table_double_click(&table_state, window, cx));
        self.table_state = Some(table_state);
    }

    fn plottable_series(&self) -> Vec<TsSeries> {
        self.series
            .iter()
            .filter(|s| s.samples.iter().any(|(_, v)| v.is_finite()))
            .take(MAX_PLOTTED)
            .cloned()
            .collect()
    }

    /// Every plotted series on one chart: one date axis and one `y` range,
    /// which is the whole reason the query aggregates, and a hover tooltip
    /// with a row per key.
    fn render_chart(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let plotted = self.plottable_series();
        let (axis, rows) = align_series(&plotted);
        if axis.is_empty() || rows.is_empty() {
            return div().into_any_element();
        }
        let dates: Arc<Vec<SharedString>> = Arc::new(axis.iter().map(|ts| format_timestamp_ms(*ts)).collect());
        let every: Vec<f64> = rows.iter().flat_map(|row| row.iter().copied()).collect();
        let (y_min, y_max) = value_range(&every);
        let tick_margin = (dates.len() / 6).max(1);
        let palette = series_palette(cx);
        let series = plotted
            .iter()
            .zip(rows)
            .enumerate()
            .map(|(index, (plotted, row))| ChartSeries {
                name: plotted.key.clone().into(),
                values: Arc::new(row),
                stroke: palette[index % palette.len()],
                fill: None,
            })
            .collect();
        let params = ChartParams {
            id: "ts-explorer".into(),
            y_min,
            dates,
            y_max,
            y_label: ValueLabel::decimals(2),
            tick_margin,
        };
        div()
            .w_full()
            .h(px(CHART_HEIGHT))
            .child(make_series_chart(params, series, false))
            .into_any_element()
    }

    /// Which colour belongs to which series — an overlay without a legend is
    /// a picture of nothing in particular, and clicking a key jumps to it.
    fn render_legend(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = series_palette(cx);
        let open_tooltip = i18n_common(cx, "open_key_tooltip");
        let hover_bg = cx.theme().list_hover;
        let radius = cx.theme().radius;
        let mut legend = h_flex().flex_wrap().gap_x_3().gap_y_1().items_center();
        for (index, series) in self.plottable_series().iter().enumerate() {
            let key: SharedString = series.key.clone().into();
            let target_key = key.clone();
            let server_state = self.server_state.clone();
            legend = legend.child(
                focus_button(("ts-legend", index), key.clone(), window, cx)
                    .tooltip({
                        let tip = open_tooltip.clone();
                        move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .px_1p5()
                    .py_0p5()
                    .rounded(radius)
                    .hover(move |this| this.bg(hover_bg))
                    .on_click(move |_, _window, cx| open_key_in_editor(&server_state, target_key.clone(), cx))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .w(px(10.))
                                    .h(px(3.))
                                    .rounded_sm()
                                    .bg(palette[index % palette.len()]),
                            )
                            .child(Label::new(key).text_xs()),
                    ),
            );
        }
        legend
    }
}

fn series_palette(cx: &App) -> [Hsla; MAX_PLOTTED] {
    let theme = cx.theme();
    [
        theme.chart_1,
        theme.chart_2,
        theme.chart_3,
        theme.chart_4,
        theme.chart_5,
        theme.magenta,
        theme.cyan,
        theme.yellow,
    ]
}

impl Render for ZedisTimeSeriesExplorer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_aggregator_options(window, cx);
        if self.table_state.is_none() && !self.series.is_empty() {
            self.build_table(window, cx);
        }
        let muted = cx.theme().muted_foreground;

        let mut range_bar = h_flex().gap_1().items_center();
        for option in Window_::ALL {
            let label = i18n_timeseries(cx, option.i18n_key());
            let button = Button::new(("ts-explorer-range", option as usize))
                .outline()
                .selected(option == self.window)
                .label(label);
            range_bar = range_bar.child(button.on_click(cx.listener(move |this, _, _, cx| {
                this.set_window(option, cx);
            })));
        }

        let bar = panel_header()
            .gap_2()
            // The way back and the page's name, as on every other tool page:
            // without them this one opened straight onto a filter box.
            .child(
                Label::new(i18n_timeseries(cx, "explorer_title"))
                    .font_semibold()
                    .flex_none(),
            )
            .child(div().flex_1().child(Input::new(&self.filter_input)))
            .child(
                Label::new(i18n_timeseries(cx, "explorer_aggregation"))
                    .text_xs()
                    .text_color(muted),
            )
            .child(
                div()
                    .w(rems(8.5))
                    .flex_none()
                    .child(Select::new(&self.aggregation_select).id("ts-explorer-aggregation")),
            )
            .child(range_bar)
            .child(
                Button::new("ts-explorer-run")
                    .primary()
                    .loading(self.loading)
                    .disabled(self.loading)
                    .icon(IconName::Search)
                    .label(i18n_timeseries(cx, "explorer_run"))
                    .on_click(cx.listener(|this, _, _window, cx| this.load(cx))),
            );

        let body = if let Some(error) = self.error.clone() {
            Alert::error("ts-explorer-error", error).small().into_any_element()
        } else if self.series.is_empty() {
            Empty::new()
                .size_full()
                .header(
                    EmptyHeader::new().title(
                        EmptyTitle::new().child(
                            Label::new(i18n_timeseries(cx, "explorer_empty"))
                                .text_sm()
                                .text_color(muted),
                        ),
                    ),
                )
                .into_any_element()
        } else {
            v_flex()
                .w_full()
                .flex_1()
                .min_h_0()
                .gap_3()
                .child(self.render_legend(window, cx))
                .child(self.render_chart(cx))
                // Beyond the plotted few the table is where the numbers stay
                // readable, so it always lists every match.
                .when(self.series.len() > MAX_PLOTTED, |this| {
                    this.child(
                        Label::new(format!("{} / {}", MAX_PLOTTED, self.series.len()))
                            .text_xs()
                            .text_color(muted),
                    )
                })
                .when_some(self.table_state.clone(), |this, table| {
                    this.child(
                        div()
                            .flex_1()
                            .w_full()
                            .min_h(px(140.))
                            .child(fitted_table(&table, DataTable::new(&table).bordered(false))),
                    )
                })
                .into_any_element()
        };

        v_flex().size_full().gap_3().p_3().child(bar).child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::{ZedisTimeSeriesExplorer, align_series, summarize};
    use crate::connection::TsSeries;
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::states::ZedisServerState;
    use crate::test_support::init_ui;
    use gpui::{AppContext, TestAppContext, px, size};
    use gpui_kit::component::{Root, Theme};
    use gpui_kit::test::TestWindowExt;

    fn series(key: &str, samples: &[(i64, f64)]) -> TsSeries {
        TsSeries {
            key: key.to_string(),
            labels: Vec::new(),
            samples: samples.to_vec(),
        }
    }

    #[test]
    fn the_axis_is_the_union_of_every_series_timestamps() {
        let (axis, rows) = align_series(&[series("a", &[(1000, 1.0), (3000, 3.0)]), series("b", &[(2000, 20.0)])]);
        assert_eq!(axis, vec![1000, 2000, 3000]);
        assert_eq!(rows.len(), 2);
        // A gap carries the previous value forward rather than dropping to
        // zero, which would draw a change that never happened.
        assert_eq!(rows[0], vec![1.0, 1.0, 3.0]);
    }

    #[test]
    fn a_series_that_starts_late_holds_its_first_value_rather_than_zero() {
        let (_, rows) = align_series(&[
            series("early", &[(1000, 1.0), (2000, 2.0)]),
            series("late", &[(2000, 50.0)]),
        ]);
        // Before its own first sample the late series is flat at 50, not 0 —
        // a zero would read as a collapse that never occurred.
        assert_eq!(rows[1], vec![50.0, 50.0]);
    }

    #[test]
    fn nothing_to_plot_yields_no_axis() {
        let (axis, rows) = align_series(&[]);
        assert!(axis.is_empty() && rows.is_empty());
        let (axis, _) = align_series(&[series("empty", &[])]);
        assert!(axis.is_empty());
        let (axis, rows) = align_series(&[series("all_nan", &[(1000, f64::NAN)])]);
        assert!(axis.is_empty() && rows.is_empty());
    }

    #[test]
    fn align_series_skips_non_finite_values() {
        let (axis, rows) = align_series(&[
            series("a", &[(1000, 1.0), (2000, f64::NAN), (3000, 3.0)]),
            series("b", &[(2000, 20.0)]),
        ]);
        assert_eq!(axis, vec![1000, 2000, 3000]);
        assert_eq!(rows[0], vec![1.0, 1.0, 3.0]);
        assert!(rows.iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn the_summary_reports_last_min_and_max() {
        let (last, min, max) = summarize(&series("s", &[(1, 5.0), (2, 1.0), (3, 3.0)]));
        assert_eq!((last.as_str(), min.as_str(), max.as_str()), ("3.000", "1.000", "5.000"));
        let (last, min, max) = summarize(&series("s", &[]));
        assert_eq!((last.as_str(), min.as_str(), max.as_str()), ("—", "—", "—"));
        let (last, min, max) = summarize(&series("nan_last", &[(1, 2.0), (2, f64::NAN)]));
        assert_eq!((last.as_str(), min.as_str(), max.as_str()), ("NaN", "2.000", "2.000"));
        let (last, min, max) = summarize(&series("all_nan", &[(1, f64::NAN)]));
        assert_eq!((last.as_str(), min.as_str(), max.as_str()), ("NaN", "—", "—"));
    }

    #[gpui::test]
    fn explorer_toolbar_select_aligns_and_renders_nan_series(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());

        let mut view = None;
        let handle = cx.open_window(size(px(1080.), px(720.)), |window, cx| {
            let panel = cx.new(|cx| ZedisTimeSeriesExplorer::new(server_state.clone(), window, cx));
            view = Some(panel.clone());
            Root::new(panel, window, cx)
        });
        cx.run_until_parked();

        let panel = view.expect("ts explorer");
        panel.update(cx, |explorer, cx| {
            explorer.series = vec![
                series("cpu:ok", &[(1000, 1.0), (2000, f64::NAN), (3000, 3.0)]),
                series("cpu:nan", &[(1000, f64::NAN)]),
            ];
            explorer.table_state = None;
            cx.notify();
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let agg = window.find("ts-explorer-aggregation").bounds();
            let run = window.find("ts-explorer-run").bounds();
            assert_eq!(agg.size.height, px(28.));
            assert_eq!(run.size.height, px(28.));
            assert!((agg.center().y - run.center().y).abs() < px(1.0));
        })
        .expect("render ts explorer");

        panel.read_with(cx, |explorer, cx| {
            assert!(!explorer.supports_nan_aggregators);
            let rows = explorer
                .table_state
                .as_ref()
                .expect("summary table built")
                .read(cx)
                .delegate()
                .visible_rows();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[1][3].as_ref(), "NaN");
            assert_eq!(rows[1][4].as_ref(), "—");
        });
    }

    #[gpui::test]
    fn legend_table_enter_and_palette_jump_to_key_with_distinct_colors(cx: &mut TestAppContext) {
        use super::{MAX_PLOTTED, series_palette};
        use crate::states::{Route, ServerView, ZedisGlobalStore};
        use gpui::Focusable;
        use gpui_kit::component::table::TableEvent;

        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        cx.update_global::<ZedisGlobalStore, _>(|store, cx| {
            store.update(cx, |state, cx| {
                state.go_to(
                    Route::Server {
                        id: "s1".into(),
                        db: 0,
                        view: ServerView::TimeSeriesExplorer,
                    },
                    cx,
                );
            });
        });

        let palette = cx.read(series_palette);
        assert_eq!(palette.len(), MAX_PLOTTED);
        for i in 0..palette.len() {
            for j in (i + 1)..palette.len() {
                assert_ne!(palette[i], palette[j], "palette indices {i} and {j} must differ");
            }
        }

        let server_state = cx.new(|_| ZedisServerState::default());
        let mut view = None;
        let handle = cx.open_window(size(px(1080.), px(720.)), |window, cx| {
            let panel = cx.new(|cx| ZedisTimeSeriesExplorer::new(server_state.clone(), window, cx));
            view = Some(panel.clone());
            Root::new(panel, window, cx)
        });
        let any: gpui::AnyWindowHandle = handle.into();
        let panel = view.expect("ts explorer");
        panel.update(cx, |explorer, cx| {
            explorer.series = vec![
                series("ts:cpu:a", &[(1000, 1.0), (2000, 2.0)]),
                series("ts:cpu:b", &[(1000, 3.0), (2000, 4.0)]),
            ];
            explorer.table_state = None;
            cx.notify();
        });
        cx.run_until_parked();

        // Clicking legend item 0 jumps to ts:cpu:a in Editor.
        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            window.click(("ts-legend", 0usize), cx);
        })
        .expect("click legend 0");
        cx.run_until_parked();
        cx.read_global::<ZedisGlobalStore, _>(|store, cx| {
            assert_eq!(store.read(cx).route().server_view(), Some(ServerView::Editor));
        });
        assert_eq!(server_state.read_with(cx, |s, _| s.key()), Some("ts:cpu:a".into()));

        // Pressing Enter on focused table row 1 jumps to ts:cpu:b in Editor.
        cx.update_global::<ZedisGlobalStore, _>(|store, cx| {
            store.update(cx, |state, cx| state.go_to_view(ServerView::TimeSeriesExplorer, cx));
        });
        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            let table = panel.read(cx).table_state.clone().expect("table built");
            table.update(cx, |state, cx| {
                state.set_selected_row(1, cx);
                state.focus_handle(cx).focus(window, cx);
            });
            window.render_frame(cx);
        })
        .expect("focus table row 1");
        cx.simulate_keystrokes(any, "enter");
        cx.run_until_parked();
        cx.read_global::<ZedisGlobalStore, _>(|store, cx| {
            assert_eq!(store.read(cx).route().server_view(), Some(ServerView::Editor));
        });
        assert_eq!(server_state.read_with(cx, |s, _| s.key()), Some("ts:cpu:b".into()));

        // DoubleClickedRow opens row 0 cleanly too.
        cx.update_global::<ZedisGlobalStore, _>(|store, cx| {
            store.update(cx, |state, cx| state.go_to_view(ServerView::TimeSeriesExplorer, cx));
        });
        cx.update_window(any, |_, _window, cx| {
            let table = panel.read(cx).table_state.clone().expect("table built");
            table.update(cx, |_, cx| cx.emit(TableEvent::DoubleClickedRow(0)));
        })
        .expect("double click row 0");
        cx.run_until_parked();
        cx.read_global::<ZedisGlobalStore, _>(|store, cx| {
            assert_eq!(store.read(cx).route().server_view(), Some(ServerView::Editor));
        });
        assert_eq!(server_state.read_with(cx, |s, _| s.key()), Some("ts:cpu:a".into()));
    }
}
