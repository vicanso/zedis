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

//! RedisTimeSeries (`TS.*`) value viewer.
//!
//! Rendered by [`crate::views::ZedisEditor`] whenever the selected key
//! reports the module type `TSDB-TYPE` (mapped to
//! [`crate::states::KeyType::TimeSeries`]). No separate module/version
//! gate is needed: a key only resolves to this type when the
//! `timeseries` module is loaded, so the viewer self-gates by the key's
//! existence — mirroring the RedisJSON (`ReJSON-RL`) dispatch path.
//!
//! Data is fetched directly through the pooled connection (the metrics
//! view's self-owned-task pattern) rather than through `ServerState`
//! ops: `TS.INFO` for metadata and `TS.RANGE` (server-side `AVG`, or
//! Redis 8.8+ `avg,min,max,countnan`, bucketed to ~[`TARGET_POINTS`])
//! for the chart and sample table, so a multi-million-sample series never
//! ships every point to the UI.

use crate::connection::{
    Capability, ServerCommand, ServerDb, TsAlter, TsInfo, TsWindow, floors, ts_add, ts_aggregators, ts_alter,
    ts_create_rule, ts_delete_rule, ts_window,
};
use crate::error::Error;
use crate::helpers::{format_unix_millis_with, get_mono_font_family, humanize_keystroke};
use crate::states::{
    ZedisGlobalStore, ZedisServerState, content_area_width, dialog_button_props, i18n_common, i18n_timeseries,
};
use crate::views::{ChartParams, ChartSeries, ValueLabel, make_line_chart, make_series_chart, value_range};
use gpui::{Context, Entity, SharedString, Task, Window, div, prelude::*, px, rems};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, IndexPath, Selectable, Sizable, StyledExt, WindowExt,
    alert::Alert,
    button::{Button, ButtonVariants},
    empty::{Empty, EmptyHeader, EmptyTitle},
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    label::Label,
    select::{Select, SelectState},
    table::{DataTable, TableState},
    tag::Tag,
    v_flex,
};
use rust_i18n::t;
use std::rc::Rc;
use std::sync::Arc;
use tracing::info;
use zedis_ui::{CellStyle, CellStyleProvider, TextColumn, ZedisDialog, ZedisTextTable, fitted_table};

type Result<T, E = Error> = std::result::Result<T, E>;

/// Target number of points to draw. The range is bucketed with a
/// server-side aggregation so the chart stays readable (and the
/// payload bounded) regardless of how dense the underlying series is.
const TARGET_POINTS: i64 = 240;
const CHART_HEIGHT: f32 = 260.;
/// Half the width of the widest x label (`%m-%d %H:%M`), which is how far the
/// last label reaches past the plot.
const CHART_LABEL_OVERHANG: f32 = 40.;

/// Selectable look-back windows for the chart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TsRange {
    M15,
    H1,
    H6,
    D1,
    D7,
    All,
}

impl TsRange {
    const ALL: [TsRange; 6] = [
        TsRange::M15,
        TsRange::H1,
        TsRange::H6,
        TsRange::D1,
        TsRange::D7,
        TsRange::All,
    ];

    /// Window length in milliseconds, or `None` for the full history.
    fn window_ms(self) -> Option<i64> {
        match self {
            TsRange::M15 => Some(15 * 60 * 1000),
            TsRange::H1 => Some(60 * 60 * 1000),
            TsRange::H6 => Some(6 * 60 * 60 * 1000),
            TsRange::D1 => Some(24 * 60 * 60 * 1000),
            TsRange::D7 => Some(7 * 24 * 60 * 60 * 1000),
            TsRange::All => None,
        }
    }

    fn i18n_key(self) -> &'static str {
        match self {
            TsRange::M15 => "range_15m",
            TsRange::H1 => "range_1h",
            TsRange::H6 => "range_6h",
            TsRange::D1 => "range_24h",
            TsRange::D7 => "range_7d",
            TsRange::All => "range_all",
        }
    }
}

pub struct ZedisTimeSeriesEditor {
    server_state: Entity<ZedisServerState>,
    /// Key snapshotted at construction. The editor is recreated per key
    /// (taken on `ValueLoaded` by `ZedisEditor`), so this never goes
    /// stale relative to the live selection.
    key: SharedString,
    range: TsRange,
    data: Option<TsWindow>,
    table_state: Option<Entity<TableState<ZedisTextTable>>>,
    error: Option<SharedString>,
    loading: bool,
    /// In-flight fetch. Dropping it (new key, range switch, teardown)
    /// cancels the previous request.
    load_task: Option<Task<()>>,
}

impl ZedisTimeSeriesEditor {
    pub fn new(server_state: Entity<ZedisServerState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let key = server_state.read(cx).key().unwrap_or_default();
        info!("Creating new time series editor view");
        let mut this = Self {
            server_state,
            key,
            range: TsRange::All,
            data: None,
            table_state: None,
            error: None,
            loading: false,
            load_task: None,
        };
        this.load(cx);
        this
    }

    /// Kick off a background `TS.INFO` + `TS.RANGE` fetch for the current
    /// key and range, replacing any in-flight request.
    fn load(&mut self, cx: &mut Context<Self>) {
        let state = self.server_state.read(cx);
        let server_id = state.server_id().to_string();
        let db = state.db();
        let key = self.key.to_string();
        if key.is_empty() {
            return;
        }
        let range = self.range;
        self.loading = true;
        self.error = None;
        cx.notify();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = ts_window(&ServerDb::new(server_id, db), &key, range.window_ms(), TARGET_POINTS).await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(data) => {
                        this.data = Some(data);
                        this.table_state = None;
                        this.error = None;
                    }
                    Err(e) => this.error = Some(SharedString::from(e.to_string())),
                }
                cx.notify();
            });
        }));
    }

    fn set_range(&mut self, range: TsRange, cx: &mut Context<Self>) {
        if self.range == range {
            return;
        }
        self.range = range;
        self.load(cx);
    }

    fn render_range_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.range;
        let mut bar = h_flex().gap_1().items_center();
        for r in TsRange::ALL {
            let label = i18n_timeseries(cx, r.i18n_key());
            let button = Button::new(("ts-range", r as usize))
                .label(label)
                .small()
                .ghost()
                .selected(r == current);
            bar = bar.child(button.on_click(cx.listener(move |this, _, _, cx| this.set_range(r, cx))));
        }
        bar
    }

    fn render_meta(&self, data: &TsWindow, cx: &mut Context<Self>) -> impl IntoElement {
        let info = &data.info;
        let muted = cx.theme().muted_foreground;
        let chip = |label: SharedString, value: String| {
            let id = SharedString::from(format!("ts-chip-{label}"));
            h_flex()
                .id(id)
                .gap_1()
                .items_baseline()
                .child(Label::new(label).text_xs().text_color(muted))
                .child(
                    Label::new(value)
                        .font_family(get_mono_font_family())
                        .text_xs()
                        .font_semibold(),
                )
        };

        let mut row = h_flex().flex_wrap().gap_x_4().gap_y_1().items_center();
        row = row.child(chip(i18n_timeseries(cx, "samples"), info.total_samples.to_string()));
        if data.nan_count > 0 {
            row = row.child(chip(i18n_timeseries(cx, "nan_samples"), data.nan_count.to_string()));
        }
        if let Some((lo, hi)) = band_overall_range(&data.band_min_max) {
            row = row.child(chip(
                i18n_timeseries(cx, "bucket_range"),
                format!("{} – {}", format_ts_value(lo), format_ts_value(hi)),
            ));
        }
        if info.memory_usage > 0 {
            let mem = humansize::format_size(info.memory_usage as u64, humansize::DECIMAL);
            row = row.child(chip(i18n_timeseries(cx, "memory"), mem));
        }
        row = row.child(chip(i18n_timeseries(cx, "retention"), human_ms(info.retention_ms)));
        if info.chunk_count > 0 {
            row = row.child(chip(i18n_timeseries(cx, "chunks"), info.chunk_count.to_string()));
        }
        for (ix, (k, v)) in info.labels.iter().enumerate() {
            row = row.child(
                div().id(("ts-label", ix)).child(
                    Tag::secondary()
                        .small()
                        .rounded_full()
                        .px_2()
                        .py_0p5()
                        .child(Label::new(format!("{k}={v}")).text_xs().text_color(muted)),
                ),
            );
        }
        // Where this series' samples come from, when it is a compaction
        // destination — the reason its Add button is absent.
        if let Some(source) = info.source_key.as_deref() {
            row = row.child(chip(i18n_timeseries(cx, "source_key"), source.to_string()));
        }

        // Compaction rules, each with the way to drop it. Shown at all
        // because TS.INFO reports them and nothing else in the app did.
        let can_rule = self.server_state.read(cx).can(Capability::TimeSeriesWrite);
        let mut rules = v_flex().w_full().gap_1();
        for rule in &info.rules {
            let destination = rule.destination.clone();
            let rule_key = format!("{}-{}-{}", rule.destination, rule.aggregator, rule.bucket_ms);
            rules = rules.child(
                h_flex()
                    .id(SharedString::from(format!("ts-rule-{rule_key}")))
                    .items_center()
                    .gap_2()
                    .child(Label::new(i18n_timeseries(cx, "rule")).text_xs().text_color(muted))
                    .child(Label::new(rule.destination.clone()).text_xs().font_semibold())
                    .child(
                        Label::new(format!("{} / {}", rule.aggregator, human_ms(rule.bucket_ms)))
                            .text_xs()
                            .text_color(muted),
                    )
                    .when(can_rule, |this| {
                        let destination = destination.clone();
                        this.child(
                            Button::new(SharedString::from(format!("ts-delete-rule-{rule_key}")))
                                .xsmall()
                                .ghost()
                                .icon(IconName::X)
                                .tooltip(i18n_timeseries(cx, "rule_delete_title"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.confirm_delete_rule(destination.clone(), window, cx);
                                })),
                        )
                    }),
            );
        }

        v_flex()
            .w_full()
            .gap_1()
            .child(row)
            .when(!info.rules.is_empty(), |this| this.child(rules))
    }

    fn build_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(data) = self.data.as_ref() else {
            return;
        };
        if data.samples.is_empty() {
            return;
        }
        let has_band = !data.band_min_max.is_empty() && data.band_min_max.len() == data.samples.len();
        let time_width = 180.;
        let value_width = 140.;
        let (columns, rows): (Vec<TextColumn>, Vec<Vec<SharedString>>) = if has_band {
            let columns = vec![
                TextColumn::new("time", i18n_timeseries(cx, "col_time"), time_width).sort_by_cell(4),
                TextColumn::new("avg", i18n_timeseries(cx, "col_avg"), 120.).fills(),
                TextColumn::new("min", i18n_timeseries(cx, "col_min"), 120.),
                TextColumn::new("max", i18n_timeseries(cx, "col_max"), 120.),
            ];
            let rows = data
                .samples
                .iter()
                .zip(&data.band_min_max)
                .rev()
                .map(|((ts, avg), (_, mn, mx))| {
                    let formatted = format_unix_millis_with(*ts, "%Y-%m-%d %H:%M:%S")
                        .map(SharedString::from)
                        .unwrap_or_else(|| ts.to_string().into());
                    vec![
                        formatted,
                        format_ts_value(*avg).into(),
                        format_ts_value(*mn).into(),
                        format_ts_value(*mx).into(),
                        ts.to_string().into(),
                    ]
                })
                .collect();
            (columns, rows)
        } else {
            let columns = vec![
                TextColumn::new("time", i18n_timeseries(cx, "col_time"), time_width).sort_by_cell(2),
                TextColumn::new("value", i18n_timeseries(cx, "col_value"), value_width).fills(),
            ];
            let rows = data
                .samples
                .iter()
                .rev()
                .map(|(ts, val)| {
                    let formatted = format_unix_millis_with(*ts, "%Y-%m-%d %H:%M:%S")
                        .map(SharedString::from)
                        .unwrap_or_else(|| ts.to_string().into());
                    vec![formatted, format_ts_value(*val).into(), ts.to_string().into()]
                })
                .collect();
            (columns, rows)
        };

        let style: CellStyleProvider = Rc::new(|col_ix, cells, cx| {
            let theme = cx.theme();
            let color = if col_ix == 0 {
                theme.muted_foreground
            } else if cells.get(col_ix).map(AsRef::as_ref) == Some("NaN") {
                theme.warning
            } else {
                theme.foreground
            };
            CellStyle {
                color: Some(color),
                ..Default::default()
            }
        });

        let mut table = ZedisTextTable::new(columns, i18n_common(cx, "copied_to_clipboard"))
            .copy_tooltip(i18n_common(cx, "copy_cell_tooltip"))
            .cell_style(style)
            .fitted_to(content_area_width(window, cx));
        table.set_rows(rows);
        self.table_state = Some(cx.new(|cx| TableState::new(table, window, cx)));
    }

    /// Runs one module write against this series and reloads.
    ///
    /// A reload rather than an optimistic edit: every one of these changes
    /// something `TS.INFO` reports (retention, labels, rules) or adds a
    /// sample the chart has to re-range for, and the panel is one round trip
    /// away from the truth anyway.
    fn run_write<F, Fut>(&mut self, op: F, cx: &mut Context<Self>)
    where
        F: FnOnce(String, usize, String) -> Fut + 'static,
        Fut: std::future::Future<Output = Result<()>> + 'static,
    {
        let state = self.server_state.read(cx);
        let server_id = state.server_id().to_string();
        let db = state.db();
        let key = self.key.to_string();
        if key.is_empty() {
            return;
        }
        self.loading = true;
        cx.notify();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = op(server_id, db, key).await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(()) => {
                        this.error = None;
                        this.load(cx);
                    }
                    Err(e) => {
                        this.error = Some(SharedString::from(e.to_string()));
                        cx.notify();
                    }
                }
            });
        }));
    }

    /// `TS.ADD`: a timestamp (blank = now) and a value (finite float or `NaN`).
    fn add_sample_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ts_state = cx.new(|cx| InputState::new(window, cx).placeholder(i18n_timeseries(cx, "add_now")));
        let value_state = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        let ts_label = i18n_timeseries(cx, "add_timestamp");
        let value_label = i18n_timeseries(cx, "add_value");
        let hint = i18n_timeseries(cx, "add_hint");
        let body_view = cx.new(|_| TsAddForm {
            ts: ts_state.clone(),
            value: value_state.clone(),
            ts_label,
            value_label,
            hint,
        });
        let focus_ts = ts_state.clone();
        let submit = (ts_state, value_state);
        let editor = cx.entity().downgrade();

        ZedisDialog::new(i18n_timeseries(cx, "add_title"))
            .w(rems(26.25).to_pixels(window.rem_size()))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body_view.clone())
            .on_ok(move |_, _window, cx| {
                let raw_ts = submit.0.read(cx).value().trim().to_string();
                let Ok(value) = submit.1.read(cx).value().trim().parse::<f64>() else {
                    return false;
                };
                if !value.is_finite() && !value.is_nan() {
                    return false;
                }
                // Blank means "now" (`*`); anything else must be a whole
                // number of milliseconds, not a silent zero.
                let timestamp = if raw_ts.is_empty() {
                    None
                } else {
                    match raw_ts.parse::<i64>() {
                        Ok(ts) => Some(ts),
                        Err(_) => return false,
                    }
                };
                if let Some(editor) = editor.upgrade() {
                    editor.update(cx, |this, cx| {
                        this.run_write(
                            move |server_id, db, key| async move {
                                ts_add(&ServerDb::new(server_id, db), &key, timestamp, value).await?;
                                Ok(())
                            },
                            cx,
                        );
                    });
                }
                true
            })
            .open(window, cx);
        focus_ts.update(cx, |state, cx| state.focus(window, cx));
    }

    /// `TS.ALTER`: retention and labels, prefilled from what the panel shows.
    ///
    /// Labels are edited as `k=v` lines. An omitted `LABELS` argument leaves
    /// them alone while an empty one *clears* them, so the two are kept
    /// distinct: an untouched field means "leave", and emptying the box
    /// means "clear".
    fn alter_dialog(&mut self, info: &TsInfo, window: &mut Window, cx: &mut Context<Self>) {
        let original_labels: String = info
            .labels
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("\n");
        let retention_state = cx.new(|cx| InputState::new(window, cx).default_value(info.retention_ms.to_string()));
        let labels_state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(4)
                .default_value(original_labels.clone())
        });
        let retention_label = i18n_timeseries(cx, "alter_retention");
        let labels_label = i18n_timeseries(cx, "alter_labels");
        let hint = i18n_timeseries(cx, "alter_hint");
        let body_view = cx.new(|_| TsAlterForm {
            retention: retention_state.clone(),
            labels: labels_state.clone(),
            retention_label,
            labels_label,
            hint,
        });
        let focus_retention = retention_state.clone();
        let submit = (retention_state, labels_state);
        let before_retention = info.retention_ms;
        let editor = cx.entity().downgrade();

        ZedisDialog::new(i18n_timeseries(cx, "alter_title"))
            .w(rems(28.75).to_pixels(window.rem_size()))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body_view.clone())
            .on_ok(move |_, _window, cx| {
                let Ok(retention) = submit.0.read(cx).value().trim().parse::<i64>() else {
                    return false;
                };
                let raw_labels = submit.1.read(cx).value().to_string();
                let labels: Vec<(String, String)> = raw_labels
                    .lines()
                    .filter_map(|line| {
                        let line = line.trim();
                        if line.is_empty() {
                            return None;
                        }
                        let (name, value) = line.split_once('=')?;
                        Some((name.trim().to_string(), value.trim().to_string()))
                    })
                    .collect();
                let alter = TsAlter {
                    retention_ms: (retention != before_retention).then_some(retention),
                    // Sent whenever the text changed, including to empty —
                    // that is how a label set is cleared.
                    labels: (raw_labels != original_labels).then_some(labels),
                };
                if alter.is_empty() {
                    return true;
                }
                if let Some(editor) = editor.upgrade() {
                    editor.update(cx, |this, cx| {
                        this.run_write(
                            move |server_id, db, key| async move {
                                ts_alter(&ServerDb::new(server_id, db), &key, &alter).await?;
                                Ok(())
                            },
                            cx,
                        );
                    });
                }
                true
            })
            .open(window, cx);
        focus_retention.update(cx, |state, cx| state.focus(window, cx));
    }

    /// `TS.CREATERULE`: destination series, aggregator picker (gated on
    /// `floors::TS_NAN_AGGREGATORS`), bucket duration.
    fn create_rule_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let supports_nan = self.server_state.read(cx).supports(floors::TS_NAN_AGGREGATORS);
        let available_aggs: Vec<String> = ts_aggregators(supports_nan).iter().map(|s| (*s).to_string()).collect();
        let dest_state = cx.new(|cx| InputState::new(window, cx).placeholder(i18n_timeseries(cx, "rule_destination")));
        let bucket_state = cx.new(|cx| InputState::new(window, cx).default_value("60000"));
        let agg_state = cx.new(|cx| SelectState::new(available_aggs.clone(), Some(IndexPath::new(0)), window, cx));
        let dest_label = i18n_timeseries(cx, "rule_destination");
        let bucket_label = i18n_timeseries(cx, "rule_bucket");
        let agg_label = i18n_timeseries(cx, "rule_aggregation");
        let hint: SharedString = format!("{} — {}", i18n_timeseries(cx, "rule_hint"), available_aggs.join(", ")).into();
        let body_view = cx.new(|_| TsCreateRuleForm {
            dest: dest_state.clone(),
            bucket: bucket_state.clone(),
            agg: agg_state.clone(),
            dest_label,
            bucket_label,
            agg_label,
            hint,
        });
        let focus_dest = dest_state.clone();
        let submit = (dest_state, bucket_state, agg_state);
        let editor = cx.entity().downgrade();

        ZedisDialog::new(i18n_timeseries(cx, "rule_title"))
            .w(rems(28.75).to_pixels(window.rem_size()))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body_view.clone())
            .on_ok(move |_, _window, cx| {
                let destination = submit.0.read(cx).value().trim().to_string();
                let aggregation = submit
                    .2
                    .read(cx)
                    .selected_value()
                    .cloned()
                    .unwrap_or_else(|| "avg".to_string());
                let Ok(bucket_ms) = submit.1.read(cx).value().trim().parse::<i64>() else {
                    return false;
                };
                if destination.is_empty() || !available_aggs.contains(&aggregation) || bucket_ms <= 0 {
                    return false;
                }
                if let Some(editor) = editor.upgrade() {
                    editor.update(cx, |this, cx| {
                        this.run_write(
                            move |server_id, db, key| async move {
                                ts_create_rule(
                                    &ServerDb::new(server_id, db),
                                    &key,
                                    &destination,
                                    &aggregation,
                                    bucket_ms,
                                )
                                .await?;
                                Ok(())
                            },
                            cx,
                        );
                    });
                }
                true
            })
            .open(window, cx);
        focus_dest.update(cx, |state, cx| state.focus(window, cx));
    }

    /// `TS.DELETERULE` for one destination, behind a confirmation: the
    /// destination series keeps whatever it already aggregated, but stops
    /// receiving anything new, and nothing says so afterwards.
    fn confirm_delete_rule(&mut self, destination: String, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.entity().downgrade();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let message = t!(
            "timeseries.rule_delete_prompt",
            destination = destination.as_str(),
            locale = locale
        )
        .to_string();
        ZedisDialog::new_alert(i18n_timeseries(cx, "rule_delete_title"), message)
            .danger()
            .ok_text(i18n_common(cx, "delete"))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .on_ok(move |_, window, cx| {
                let destination = destination.clone();
                if let Some(editor) = editor.upgrade() {
                    editor.update(cx, |this, cx| {
                        this.run_write(
                            move |server_id, db, key| async move {
                                ts_delete_rule(&ServerDb::new(server_id, db), &key, &destination).await?;
                                Ok(())
                            },
                            cx,
                        );
                    });
                }
                window.close_dialog(cx);
                true
            })
            .open(window, cx);
    }

    fn render_chart(&self, data: &TsWindow, cx: &mut Context<Self>) -> gpui::AnyElement {
        let muted = cx.theme().muted_foreground;
        let has_band = !data.band_min_max.is_empty() && data.band_min_max.len() == data.samples.len();

        if has_band {
            let finite_rows: Vec<(i64, f64, f64, f64)> = data
                .samples
                .iter()
                .zip(&data.band_min_max)
                .filter_map(|((ts, avg), (_, mn, mx))| {
                    (avg.is_finite() && mn.is_finite() && mx.is_finite()).then_some((*ts, *avg, *mn, *mx))
                })
                .collect();
            if finite_rows.is_empty() {
                return Empty::new()
                    .w_full()
                    .h(px(CHART_HEIGHT))
                    .header(EmptyHeader::new().title(
                        EmptyTitle::new().child(Label::new(i18n_timeseries(cx, "all_nan")).text_sm().text_color(muted)),
                    ))
                    .into_any_element();
            }
            let span_ms = match (finite_rows.first(), finite_rows.last()) {
                (Some((first, ..)), Some((last, ..))) => last - first,
                _ => 0,
            };
            let label_format = ts_label_format(span_ms);
            let dates: Vec<SharedString> = finite_rows
                .iter()
                .map(|(ts, ..)| {
                    format_unix_millis_with(*ts, label_format)
                        .map(SharedString::from)
                        .unwrap_or_else(|| "--".into())
                })
                .collect();
            let avg_values: Vec<f64> = finite_rows.iter().map(|(_, avg, ..)| *avg).collect();
            let min_values: Vec<f64> = finite_rows.iter().map(|(_, _, mn, _)| *mn).collect();
            let max_values: Vec<f64> = finite_rows.iter().map(|(_, _, _, mx)| *mx).collect();
            let mut all_vals = Vec::with_capacity(finite_rows.len() * 3);
            all_vals.extend_from_slice(&avg_values);
            all_vals.extend_from_slice(&min_values);
            all_vals.extend_from_slice(&max_values);
            let (y_min, y_max) = value_range(&all_vals);
            let tick_margin = (dates.len() / 6).max(1);
            let params = ChartParams {
                id: "ts-editor-band".into(),
                y_min,
                dates: Arc::new(dates),
                y_max,
                y_label: ValueLabel::decimals(2),
                tick_margin,
            };
            let series = vec![
                ChartSeries {
                    name: i18n_timeseries(cx, "col_max"),
                    values: Arc::new(max_values),
                    stroke: cx.theme().chart_3,
                    fill: None,
                },
                ChartSeries {
                    name: i18n_timeseries(cx, "col_avg"),
                    values: Arc::new(avg_values),
                    stroke: cx.theme().chart_1,
                    fill: None,
                },
                ChartSeries {
                    name: i18n_timeseries(cx, "col_min"),
                    values: Arc::new(min_values),
                    stroke: cx.theme().chart_2,
                    fill: None,
                },
            ];
            let chart = make_series_chart(params, series, false);
            return v_flex()
                .w_full()
                .h(px(CHART_HEIGHT))
                .pr(px(CHART_LABEL_OVERHANG))
                .child(chart)
                .into_any_element();
        }

        // Filter non-finite samples so NaN/Inf never pollute axis bounds or plot coordinates.
        let finite_samples: Vec<(i64, f64)> = data.samples.iter().copied().filter(|(_, v)| v.is_finite()).collect();
        if finite_samples.is_empty() {
            return Empty::new()
                .w_full()
                .h(px(CHART_HEIGHT))
                .header(EmptyHeader::new().title(
                    EmptyTitle::new().child(Label::new(i18n_timeseries(cx, "all_nan")).text_sm().text_color(muted)),
                ))
                .into_any_element();
        }

        let span_ms = match (finite_samples.first(), finite_samples.last()) {
            (Some((first, _)), Some((last, _))) => last - first,
            _ => 0,
        };
        let label_format = ts_label_format(span_ms);
        let dates: Vec<SharedString> = finite_samples
            .iter()
            .map(|(ts, _)| {
                format_unix_millis_with(*ts, label_format)
                    .map(SharedString::from)
                    .unwrap_or_else(|| "--".into())
            })
            .collect();
        let values: Vec<f64> = finite_samples.iter().map(|(_, v)| *v).collect();
        let (y_min, y_max) = value_range(&values);
        let tick_margin = (dates.len() / 6).max(1);

        let params = ChartParams {
            id: "ts-editor".into(),
            y_min,
            dates: Arc::new(dates),
            y_max,
            y_label: ValueLabel::decimals(2),
            tick_margin,
        };
        let chart = make_line_chart(params, Arc::new(values), cx.theme().chart_1);
        v_flex()
            .w_full()
            .h(px(CHART_HEIGHT))
            .pr(px(CHART_LABEL_OVERHANG))
            .child(chart)
            .into_any_element()
    }
}

/// Formats a TimeSeries sample/aggregate value for display in meta chips and the sample table.
fn format_ts_value(value: f64) -> String {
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

/// Computes the overall finite `(min, max)` across all buckets in `band_min_max`.
fn band_overall_range(band: &[(i64, f64, f64)]) -> Option<(f64, f64)> {
    let mut vals = band.iter().flat_map(|(_, mn, mx)| [*mn, *mx]).filter(|v| v.is_finite());
    let first = vals.next()?;
    Some(vals.fold((first, first), |(lo, hi), v| (lo.min(v), hi.max(v))))
}

/// The x-axis label format for a window `span_ms` long.
fn ts_label_format(span_ms: i64) -> &'static str {
    const HOUR_MS: i64 = 60 * 60 * 1000;
    if span_ms > 24 * HOUR_MS {
        "%m-%d %H:%M"
    } else if span_ms > HOUR_MS {
        "%H:%M"
    } else {
        "%H:%M:%S"
    }
}

impl Render for ZedisTimeSeriesEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.table_state.is_none() && self.data.as_ref().is_some_and(|d| !d.samples.is_empty()) {
            self.build_table(window, cx);
        }
        let muted = cx.theme().muted_foreground;
        // Writes only when the module answers *and* the connection allows
        // them; a server without RedisTimeSeries simply keeps the panel as
        // the read-only chart it has always been.
        let server_state = self.server_state.read(cx);
        let can_write = server_state.can(Capability::TimeSeriesWrite);
        let can_alter = can_write && server_state.features().is_usable(ServerCommand::TsAlter);
        let can_rule = can_write && server_state.features().is_usable(ServerCommand::TsCreateRule);
        // A compaction destination is written by its rule, not by hand.
        let is_compaction = self.data.as_ref().is_some_and(|d| d.info.source_key.is_some());
        let info_for_alter = self.data.as_ref().map(|d| d.info.clone());

        let header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .child(Label::new(i18n_timeseries(cx, "title")).font_semibold())
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .when(can_write && !is_compaction, |this| {
                        this.child(
                            Button::new("ts-add")
                                .small()
                                .ghost()
                                .icon(IconName::Plus)
                                .tooltip(i18n_timeseries(cx, "add_title"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.add_sample_dialog(window, cx);
                                })),
                        )
                    })
                    .when_some(info_for_alter.filter(|_| can_alter), |this, info| {
                        this.child(
                            Button::new("ts-alter")
                                .small()
                                .ghost()
                                .icon(IconName::FilePenLine)
                                .tooltip(i18n_timeseries(cx, "alter_title"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.alter_dialog(&info, window, cx);
                                })),
                        )
                    })
                    .when(can_rule, |this| {
                        this.child(
                            Button::new("ts-create-rule")
                                .small()
                                .ghost()
                                .icon(IconName::GitCompareArrows)
                                .tooltip(i18n_timeseries(cx, "rule_title"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.create_rule_dialog(window, cx);
                                })),
                        )
                    })
                    .child(self.render_range_bar(cx)),
            );

        let body = if let Some(error) = self.error.clone() {
            Alert::error("ts-editor-error", error).small().into_any_element()
        } else if let Some(data) = self.data.as_ref() {
            if data.samples.is_empty() {
                Empty::new()
                    .size_full()
                    .header(EmptyHeader::new().title(
                        EmptyTitle::new().child(Label::new(i18n_timeseries(cx, "no_data")).text_sm().text_color(muted)),
                    ))
                    .into_any_element()
            } else {
                v_flex()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .gap_3()
                    .child(self.render_meta(data, cx))
                    .child(self.render_chart(data, cx))
                    .when_some(self.table_state.clone(), |this, table| {
                        this.child(
                            div()
                                .id("ts-editor-sample-table")
                                .test_support()
                                .flex_1()
                                .w_full()
                                .min_h(rems(8.75))
                                .font_family(get_mono_font_family())
                                .child(fitted_table(
                                    &table,
                                    DataTable::new(&table).bordered(false).scrollbar_visible(true, true),
                                )),
                        )
                    })
                    .into_any_element()
            }
        } else {
            div()
                .p_4()
                .child(Label::new(i18n_timeseries(cx, "loading")).text_sm().text_color(muted))
                .into_any_element()
        };

        v_flex().size_full().gap_3().p_3().child(header).child(body)
    }
}

/// Compact humanization of a millisecond duration; `0` (or less) means
/// "no retention limit".
fn human_ms(ms: i64) -> String {
    if ms <= 0 {
        return "∞".to_string();
    }
    let secs = ms / 1000;
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86_400)
    }
}

struct TsAddForm {
    ts: Entity<InputState>,
    value: Entity<InputState>,
    ts_label: SharedString,
    value_label: SharedString,
    hint: SharedString,
}

impl Render for TsAddForm {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("ts-add-form")
            .test_support()
            .w_full()
            .gap_2()
            .child(Label::new(self.ts_label.clone()).text_xs())
            .child(Input::new(&self.ts))
            .child(Label::new(self.value_label.clone()).text_xs())
            .child(Input::new(&self.value))
            .child(Label::new(self.hint.clone()).text_xs())
    }
}

struct TsAlterForm {
    retention: Entity<InputState>,
    labels: Entity<TextareaState>,
    retention_label: SharedString,
    labels_label: SharedString,
    hint: SharedString,
}

impl Render for TsAlterForm {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .gap_2()
            .child(Label::new(self.retention_label.clone()).text_xs())
            .child(Input::new(&self.retention))
            .child(Label::new(self.labels_label.clone()).text_xs())
            .child(Textarea::new(&self.labels))
            .child(Label::new(self.hint.clone()).text_xs())
    }
}

struct TsCreateRuleForm {
    dest: Entity<InputState>,
    bucket: Entity<InputState>,
    agg: Entity<SelectState<Vec<String>>>,
    dest_label: SharedString,
    bucket_label: SharedString,
    agg_label: SharedString,
    hint: SharedString,
}

impl Render for TsCreateRuleForm {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .gap_2()
            .child(Label::new(self.dest_label.clone()).text_xs())
            .child(Input::new(&self.dest))
            .child(Label::new(self.bucket_label.clone()).text_xs())
            .child(Input::new(&self.bucket))
            .child(Label::new(self.agg_label.clone()).text_xs())
            .child(div().w_full().child(Select::new(&self.agg).id("ts-rule-aggregation")))
            .child(Label::new(self.hint.clone()).text_xs())
    }
}

#[cfg(test)]
mod tests {
    use super::{ZedisTimeSeriesEditor, band_overall_range, format_ts_value};
    use crate::connection::{TsInfo, TsWindow};
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::states::ZedisServerState;
    use crate::test_support::init_ui;
    use gpui::{AppContext, TestAppContext, px, size};
    use gpui_kit::component::{Root, Theme, WindowExt};
    use gpui_kit::test::TestWindowExt;

    #[test]
    fn formats_nan_infinite_and_finite_sample_values() {
        assert_eq!(format_ts_value(f64::NAN), "NaN");
        assert_eq!(format_ts_value(f64::INFINITY), "inf");
        assert_eq!(format_ts_value(f64::NEG_INFINITY), "-inf");
        assert_eq!(format_ts_value(12.5), "12.500");
    }

    #[test]
    fn band_overall_range_ignores_non_finite_values() {
        assert_eq!(
            band_overall_range(&[(1000, f64::NAN, f64::NAN), (2000, 3.0, 9.0), (3000, 1.0, 7.0)]),
            Some((1.0, 9.0))
        );
        assert_eq!(band_overall_range(&[(1000, f64::NAN, f64::NAN)]), None);
        assert_eq!(band_overall_range(&[]), None);
    }

    #[gpui::test]
    fn editor_renders_nan_samples_and_multi_agg_band_without_panicking(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());

        let mut view = None;
        let handle = cx.open_window(size(px(960.), px(720.)), |window, cx| {
            let panel = cx.new(|cx| ZedisTimeSeriesEditor::new(server_state.clone(), window, cx));
            view = Some(panel.clone());
            Root::new(panel, window, cx)
        });
        cx.run_until_parked();

        let panel = view.expect("ts editor");
        panel.update(cx, |editor, cx| {
            editor.loading = false;
            editor.data = Some(TsWindow {
                info: TsInfo {
                    total_samples: 5,
                    ..Default::default()
                },
                samples: vec![(1000, 10.0), (2000, f64::NAN), (3000, 30.0)],
                band_min_max: vec![(1000, 5.0, 15.0), (2000, f64::NAN, f64::NAN), (3000, 20.0, 40.0)],
                nan_count: 2,
            });
            editor.table_state = None;
            cx.notify();
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("render multi-agg window");

        panel.read_with(cx, |editor, cx| {
            let rows = editor
                .table_state
                .as_ref()
                .expect("sample table built")
                .read(cx)
                .delegate()
                .visible_rows();
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[0][1].as_ref(), "30.000");
            assert_eq!(rows[1][1].as_ref(), "NaN");
            assert_eq!(rows[1][2].as_ref(), "NaN");
            assert_eq!(rows[2][2].as_ref(), "5.000");
        });

        // All-NaN window renders empty-chart fallback cleanly while preserving NaN table rows.
        panel.update(cx, |editor, cx| {
            editor.data = Some(TsWindow {
                info: TsInfo {
                    total_samples: 2,
                    ..Default::default()
                },
                samples: vec![(1000, f64::NAN), (2000, f64::NAN)],
                band_min_max: Vec::new(),
                nan_count: 2,
            });
            editor.table_state = None;
            cx.notify();
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("render all-nan window");

        panel.read_with(cx, |editor, cx| {
            let rows = editor
                .table_state
                .as_ref()
                .expect("sample table built for all-nan")
                .read(cx)
                .delegate()
                .visible_rows();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0][1].as_ref(), "NaN");
            assert_eq!(rows[1][1].as_ref(), "NaN");
        });
    }

    #[gpui::test]
    fn sample_table_and_dialogs_scale_with_enlarged_rem_size(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());

        let mut view = None;
        let handle = cx.open_window(size(px(960.), px(720.)), |window, cx| {
            let panel = cx.new(|cx| ZedisTimeSeriesEditor::new(server_state.clone(), window, cx));
            view = Some(panel.clone());
            Root::new(panel, window, cx)
        });
        cx.run_until_parked();

        let panel = view.expect("ts editor");
        panel.update(cx, |editor, cx| {
            editor.loading = false;
            editor.data = Some(TsWindow {
                info: TsInfo {
                    total_samples: 2,
                    ..Default::default()
                },
                samples: vec![(1000, 10.0), (2000, 20.0)],
                band_min_max: Vec::new(),
                nan_count: 0,
            });
            editor.table_state = None;
            cx.notify();
        });
        cx.run_until_parked();

        let (form_w_14, ok_x_14) = cx
            .update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                assert!(window.find("ts-editor-sample-table").bounds().size.height >= px(8.75 * DEFAULT_UI_FONT_SIZE));
                panel.update(cx, |editor, cx| editor.add_sample_dialog(window, cx));
                window.render_frame(cx);
                let form_w = window.find("ts-add-form").bounds().size.width;
                let ok_x = window.find("zedis-dialog-ok").bounds().origin.x;
                window.close_dialog(cx);
                (form_w, ok_x)
            })
            .expect("window is open");
        cx.run_until_parked();

        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(20.)));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let table_bounds = window.find("ts-editor-sample-table").bounds();
            assert!(
                table_bounds.size.height >= px(8.75 * 20.),
                "sample table min height should scale to >= 175px at 20px rem: {table_bounds:?}"
            );
            panel.update(cx, |editor, cx| editor.add_sample_dialog(window, cx));
        })
        .expect("window is open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let form_bounds = window.find("ts-add-form").bounds();
            let ok_bounds = window.find("zedis-dialog-ok").bounds();
            assert!(
                form_bounds.size.width > form_w_14,
                "scaled dialog form width should grow ({form_w_14:?} -> {:?})",
                form_bounds.size.width
            );
            assert!(
                ok_bounds.origin.x > ok_x_14,
                "scaled dialog footer button should move right ({ok_x_14:?} -> {:?})",
                ok_bounds.origin.x
            );
            window.close_dialog(cx);
        })
        .expect("window is open");
    }
}
