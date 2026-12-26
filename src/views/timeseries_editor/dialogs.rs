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

//! Modal dialogs, form state, and inline validation for [`ZedisTimeSeriesEditor`].

use super::ZedisTimeSeriesEditor;
use crate::connection::{
    ServerDb, TsAlter, TsInfo, floors, ts_add, ts_aggregators, ts_alter, ts_create_rule, ts_delete_rule,
};
use crate::helpers::humanize_keystroke;
use crate::states::{ZedisGlobalStore, ZedisServerState, dialog_button_props, i18n_common, i18n_timeseries};
use gpui::{App, Context, Entity, EventEmitter, Render, SharedString, Subscription, Window, div, prelude::*, rems};
use gpui_kit::TestSupportExt;
use gpui_kit::component::{
    ActiveTheme, IndexPath, Sizable, WindowExt,
    alert::Alert,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    label::Label,
    select::{Select, SelectEvent, SelectState},
    v_flex,
};
use rust_i18n::t;
use zedis_ui::ZedisDialog;

pub(super) const TS_ADD_FORM_ID: &str = "ts-add-form";
pub(super) const TS_ADD_TS_INPUT_ID: &str = "ts-add-ts-input";
pub(super) const TS_ADD_VALUE_INPUT_ID: &str = "ts-add-value-input";
pub(super) const TS_ADD_ERROR_ID: &str = "ts-add-error";

pub(super) const TS_ALTER_FORM_ID: &str = "ts-alter-form";
pub(super) const TS_ALTER_RETENTION_INPUT_ID: &str = "ts-alter-retention-input";
pub(super) const TS_ALTER_LABELS_INPUT_ID: &str = "ts-alter-labels-input";
pub(super) const TS_ALTER_ERROR_ID: &str = "ts-alter-error";

pub(super) const TS_RULE_FORM_ID: &str = "ts-rule-form";
pub(super) const TS_RULE_DEST_INPUT_ID: &str = "ts-rule-dest-input";
pub(super) const TS_RULE_BUCKET_INPUT_ID: &str = "ts-rule-bucket-input";
pub(super) const TS_RULE_AGG_SELECT_ID: &str = "ts-rule-aggregation";
pub(super) const TS_RULE_ERROR_ID: &str = "ts-rule-error";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TsAddField {
    Timestamp,
    Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TsAlterField {
    Retention,
    Labels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TsRuleField {
    Destination,
    Bucket,
    Aggregation,
}

fn parse_ts_add_inputs(
    raw_ts: &str,
    raw_value: &str,
    supports_nan: bool,
) -> Result<(Option<i64>, f64), (TsAddField, &'static str)> {
    // Blank means "now" (`*`); anything else must be a whole number of
    // milliseconds, not a silent zero.
    let raw_ts = raw_ts.trim();
    let timestamp = if raw_ts.is_empty() {
        None
    } else {
        match raw_ts.parse::<i64>() {
            Ok(ts) => Some(ts),
            Err(_) => return Err((TsAddField::Timestamp, "add_timestamp_invalid")),
        }
    };
    let Ok(value) = raw_value.trim().parse::<f64>() else {
        return Err((TsAddField::Value, "add_value_invalid"));
    };
    if !value.is_finite() && !value.is_nan() {
        return Err((TsAddField::Value, "add_value_invalid"));
    }
    if value.is_nan() && !supports_nan {
        return Err((TsAddField::Value, "add_nan_unsupported"));
    }
    Ok((timestamp, value))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedTsAlter {
    retention_ms: i64,
    labels: Vec<(String, String)>,
}

fn parse_ts_alter_inputs(raw_retention: &str, raw_labels: &str) -> Result<ParsedTsAlter, (TsAlterField, &'static str)> {
    let Ok(retention_ms) = raw_retention.trim().parse::<i64>() else {
        return Err((TsAlterField::Retention, "alter_retention_invalid"));
    };
    if retention_ms < 0 {
        return Err((TsAlterField::Retention, "alter_retention_invalid"));
    }
    let mut labels = Vec::new();
    for line in raw_labels.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            return Err((TsAlterField::Labels, "alter_labels_invalid"));
        };
        let name = name.trim();
        if name.is_empty() {
            return Err((TsAlterField::Labels, "alter_labels_invalid"));
        }
        labels.push((name.to_string(), value.trim().to_string()));
    }
    Ok(ParsedTsAlter { retention_ms, labels })
}

fn parse_ts_rule_inputs(
    raw_dest: &str,
    raw_bucket: &str,
    aggregation: &str,
    available_aggs: &[String],
) -> Result<(String, i64, String), (TsRuleField, &'static str)> {
    let destination = raw_dest.trim().to_string();
    if destination.is_empty() {
        return Err((TsRuleField::Destination, "rule_destination_required"));
    }
    let Ok(bucket_ms) = raw_bucket.trim().parse::<i64>() else {
        return Err((TsRuleField::Bucket, "rule_bucket_invalid"));
    };
    if bucket_ms <= 0 {
        return Err((TsRuleField::Bucket, "rule_bucket_invalid"));
    }
    if !available_aggs.iter().any(|agg| agg == aggregation) {
        return Err((TsRuleField::Aggregation, "rule_aggregation_invalid"));
    }
    Ok((destination, bucket_ms, aggregation.to_string()))
}

fn clear_on_input_change<F, I>(
    target: &Entity<I>,
    cx: &mut Context<F>,
    error_slot: fn(&mut F) -> &mut Option<SharedString>,
) -> Subscription
where
    F: 'static,
    I: EventEmitter<InputEvent> + 'static,
{
    cx.subscribe(target, move |this, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) && error_slot(this).take().is_some() {
            cx.notify();
        }
    })
}

fn render_form_error(
    error_id: &'static str,
    alert_id: &'static str,
    error: Option<&SharedString>,
) -> Option<impl IntoElement> {
    error.cloned().map(|err| {
        div()
            .id(error_id)
            .test_support()
            .aria_value(err.clone())
            .child(Alert::error(alert_id, err).small())
    })
}

fn confirm_dialog(title: SharedString, width_rems: f32, window: &Window, cx: &App) -> ZedisDialog {
    ZedisDialog::new(title)
        .w(rems(width_rems).to_pixels(window.rem_size()))
        .ok_text(i18n_common(cx, "confirm"))
        .cancel_text(i18n_common(cx, "cancel"))
        .button_props(
            dialog_button_props(cx)
                .ok_text(i18n_common(cx, "confirm"))
                .cancel_text(i18n_common(cx, "cancel")),
        )
}

struct TsAddForm {
    server_state: Entity<ZedisServerState>,
    ts: Entity<InputState>,
    value: Entity<InputState>,
    ts_label: SharedString,
    value_label: SharedString,
    hint: SharedString,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl TsAddForm {
    fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let ts = cx.new(|cx| InputState::new(window, cx).placeholder(i18n_timeseries(cx, "add_now")));
        let value = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        let subscriptions = vec![
            clear_on_input_change(&ts, cx, |this| &mut this.error),
            clear_on_input_change(&value, cx, |this| &mut this.error),
        ];
        Self {
            server_state,
            ts,
            value,
            ts_label: i18n_timeseries(cx, "add_timestamp"),
            value_label: i18n_timeseries(cx, "add_value"),
            hint: i18n_timeseries(cx, "add_hint"),
            error: None,
            _subscriptions: subscriptions,
        }
    }

    fn try_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<(Option<i64>, f64)> {
        let supports_nan = self.server_state.read(cx).supports(floors::TS_NAN_AGGREGATORS);
        let raw_ts = self.ts.read(cx).value().to_string();
        let raw_value = self.value.read(cx).value().to_string();
        match parse_ts_add_inputs(&raw_ts, &raw_value, supports_nan) {
            Ok(parsed) => {
                if self.error.take().is_some() {
                    cx.notify();
                }
                Some(parsed)
            }
            Err((field, err_key)) => {
                self.error = Some(i18n_timeseries(cx, err_key));
                cx.notify();
                match field {
                    TsAddField::Timestamp => self.ts.update(cx, |state, cx| state.focus(window, cx)),
                    TsAddField::Value => self.value.update(cx, |state, cx| state.focus(window, cx)),
                }
                None
            }
        }
    }
}

impl Render for TsAddForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .id(TS_ADD_FORM_ID)
            .test_support()
            .w_full()
            .gap_2()
            .child(Label::new(self.ts_label.clone()).text_xs().text_color(muted))
            .child(Input::new(&self.ts).id(TS_ADD_TS_INPUT_ID))
            .child(Label::new(self.value_label.clone()).text_xs().text_color(muted))
            .child(Input::new(&self.value).id(TS_ADD_VALUE_INPUT_ID))
            .children(render_form_error(TS_ADD_ERROR_ID, "ts-add-alert", self.error.as_ref()))
            .child(
                Label::new(self.hint.clone())
                    .text_xs()
                    .text_color(muted)
                    .whitespace_normal(),
            )
    }
}

struct TsAlterForm {
    retention: Entity<InputState>,
    labels: Entity<TextareaState>,
    before_retention: i64,
    original_labels: String,
    retention_label: SharedString,
    labels_label: SharedString,
    hint: SharedString,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl TsAlterForm {
    fn new(info: &TsInfo, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let original_labels: String = info
            .labels
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("\n");
        let retention = cx.new(|cx| InputState::new(window, cx).default_value(info.retention_ms.to_string()));
        let labels = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(4)
                .default_value(original_labels.clone())
        });
        let subscriptions = vec![
            clear_on_input_change(&retention, cx, |this| &mut this.error),
            clear_on_input_change(&labels, cx, |this| &mut this.error),
        ];
        Self {
            retention,
            labels,
            before_retention: info.retention_ms,
            original_labels,
            retention_label: i18n_timeseries(cx, "alter_retention"),
            labels_label: i18n_timeseries(cx, "alter_labels"),
            hint: i18n_timeseries(cx, "alter_hint"),
            error: None,
            _subscriptions: subscriptions,
        }
    }

    fn try_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<TsAlter> {
        let raw_retention = self.retention.read(cx).value().to_string();
        let raw_labels = self.labels.read(cx).value().to_string();
        match parse_ts_alter_inputs(&raw_retention, &raw_labels) {
            Ok(parsed) => {
                if self.error.take().is_some() {
                    cx.notify();
                }
                Some(TsAlter {
                    retention_ms: (parsed.retention_ms != self.before_retention).then_some(parsed.retention_ms),
                    // Sent whenever the text changed, including to empty —
                    // that is how a label set is cleared.
                    labels: (raw_labels != self.original_labels).then_some(parsed.labels),
                })
            }
            Err((field, err_key)) => {
                self.error = Some(i18n_timeseries(cx, err_key));
                cx.notify();
                match field {
                    TsAlterField::Retention => self.retention.update(cx, |state, cx| state.focus(window, cx)),
                    TsAlterField::Labels => self.labels.update(cx, |state, cx| state.focus(window, cx)),
                }
                None
            }
        }
    }
}

impl Render for TsAlterForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .id(TS_ALTER_FORM_ID)
            .test_support()
            .w_full()
            .gap_2()
            .child(Label::new(self.retention_label.clone()).text_xs().text_color(muted))
            .child(Input::new(&self.retention).id(TS_ALTER_RETENTION_INPUT_ID))
            .child(Label::new(self.labels_label.clone()).text_xs().text_color(muted))
            .child(
                div()
                    .id(TS_ALTER_LABELS_INPUT_ID)
                    .test_support()
                    .w_full()
                    .child(Textarea::new(&self.labels)),
            )
            .children(render_form_error(
                TS_ALTER_ERROR_ID,
                "ts-alter-alert",
                self.error.as_ref(),
            ))
            .child(
                Label::new(self.hint.clone())
                    .text_xs()
                    .text_color(muted)
                    .whitespace_normal(),
            )
    }
}

struct TsRuleForm {
    dest: Entity<InputState>,
    bucket: Entity<InputState>,
    agg: Entity<SelectState<Vec<String>>>,
    available_aggs: Vec<String>,
    dest_label: SharedString,
    bucket_label: SharedString,
    agg_label: SharedString,
    hint: SharedString,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl TsRuleForm {
    fn new(available_aggs: Vec<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let dest = cx.new(|cx| InputState::new(window, cx).placeholder(i18n_timeseries(cx, "rule_destination")));
        let bucket = cx.new(|cx| InputState::new(window, cx).default_value("60000"));
        let agg = cx.new(|cx| SelectState::new(available_aggs.clone(), Some(IndexPath::new(0)), window, cx));
        let subscriptions = vec![
            clear_on_input_change(&dest, cx, |this| &mut this.error),
            clear_on_input_change(&bucket, cx, |this| &mut this.error),
            cx.subscribe(&agg, |this, _, event: &SelectEvent<Vec<String>>, cx| {
                if matches!(event, SelectEvent::Confirm(_)) && this.error.take().is_some() {
                    cx.notify();
                }
            }),
        ];
        let hint: SharedString = format!("{} — {}", i18n_timeseries(cx, "rule_hint"), available_aggs.join(", ")).into();
        Self {
            dest,
            bucket,
            agg,
            available_aggs,
            dest_label: i18n_timeseries(cx, "rule_destination"),
            bucket_label: i18n_timeseries(cx, "rule_bucket"),
            agg_label: i18n_timeseries(cx, "rule_aggregation"),
            hint,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    fn try_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<(String, String, i64)> {
        let raw_dest = self.dest.read(cx).value().to_string();
        let raw_bucket = self.bucket.read(cx).value().to_string();
        let aggregation = self
            .agg
            .read(cx)
            .selected_value()
            .cloned()
            .unwrap_or_else(|| "avg".to_string());
        match parse_ts_rule_inputs(&raw_dest, &raw_bucket, &aggregation, &self.available_aggs) {
            Ok((destination, bucket_ms, aggregation)) => {
                if self.error.take().is_some() {
                    cx.notify();
                }
                Some((destination, aggregation, bucket_ms))
            }
            Err((field, err_key)) => {
                self.error = Some(i18n_timeseries(cx, err_key));
                cx.notify();
                match field {
                    TsRuleField::Destination => self.dest.update(cx, |state, cx| state.focus(window, cx)),
                    TsRuleField::Bucket => self.bucket.update(cx, |state, cx| state.focus(window, cx)),
                    TsRuleField::Aggregation => {}
                }
                None
            }
        }
    }
}

impl Render for TsRuleForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .id(TS_RULE_FORM_ID)
            .test_support()
            .w_full()
            .gap_2()
            .child(Label::new(self.dest_label.clone()).text_xs().text_color(muted))
            .child(Input::new(&self.dest).id(TS_RULE_DEST_INPUT_ID))
            .child(Label::new(self.bucket_label.clone()).text_xs().text_color(muted))
            .child(Input::new(&self.bucket).id(TS_RULE_BUCKET_INPUT_ID))
            .child(Label::new(self.agg_label.clone()).text_xs().text_color(muted))
            .child(div().w_full().child(Select::new(&self.agg).id(TS_RULE_AGG_SELECT_ID)))
            .children(render_form_error(
                TS_RULE_ERROR_ID,
                "ts-rule-alert",
                self.error.as_ref(),
            ))
            .child(
                Label::new(self.hint.clone())
                    .text_xs()
                    .text_color(muted)
                    .whitespace_normal(),
            )
    }
}

impl ZedisTimeSeriesEditor {
    /// `TS.ADD`: a timestamp (blank = now) and a value (finite float or `NaN` on Redis 8.6+).
    pub(super) fn add_sample_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server_state = self.server_state.clone();
        let form = cx.new(|cx| TsAddForm::new(server_state, window, cx));
        let focus_ts = form.read(cx).ts.clone();
        let body_view = form.clone();
        let editor = cx.entity().downgrade();

        confirm_dialog(i18n_timeseries(cx, "add_title"), 26.25, window, cx)
            .child(move || body_view.clone())
            .on_ok(move |_, window, cx| {
                let Some((timestamp, value)) = form.update(cx, |this, cx| this.try_submit(window, cx)) else {
                    return false;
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
    pub(super) fn alter_dialog(&mut self, info: &TsInfo, window: &mut Window, cx: &mut Context<Self>) {
        let form = cx.new(|cx| TsAlterForm::new(info, window, cx));
        let focus_retention = form.read(cx).retention.clone();
        let body_view = form.clone();
        let editor = cx.entity().downgrade();

        confirm_dialog(i18n_timeseries(cx, "alter_title"), 28.75, window, cx)
            .child(move || body_view.clone())
            .on_ok(move |_, window, cx| {
                let Some(alter) = form.update(cx, |this, cx| this.try_submit(window, cx)) else {
                    return false;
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
    pub(super) fn create_rule_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let supports_nan = self.server_state.read(cx).supports(floors::TS_NAN_AGGREGATORS);
        let available_aggs: Vec<String> = ts_aggregators(supports_nan).iter().map(|s| (*s).to_string()).collect();
        let form = cx.new(|cx| TsRuleForm::new(available_aggs, window, cx));
        let focus_dest = form.read(cx).dest.clone();
        let body_view = form.clone();
        let editor = cx.entity().downgrade();

        confirm_dialog(i18n_timeseries(cx, "rule_title"), 28.75, window, cx)
            .child(move || body_view.clone())
            .on_ok(move |_, window, cx| {
                let Some((destination, aggregation, bucket_ms)) =
                    form.update(cx, |this, cx| this.try_submit(window, cx))
                else {
                    return false;
                };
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
    pub(super) fn confirm_delete_rule(&mut self, destination: String, window: &mut Window, cx: &mut Context<Self>) {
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
}

#[cfg(test)]
mod tests {
    use super::{
        ParsedTsAlter, TS_ADD_ERROR_ID, TS_ADD_TS_INPUT_ID, TS_ADD_VALUE_INPUT_ID, TS_ALTER_ERROR_ID,
        TS_ALTER_LABELS_INPUT_ID, TS_ALTER_RETENTION_INPUT_ID, TS_RULE_BUCKET_INPUT_ID, TS_RULE_DEST_INPUT_ID,
        TS_RULE_ERROR_ID, TsAddField, TsAlterField, TsRuleField, TsRuleForm, ZedisTimeSeriesEditor,
        parse_ts_add_inputs, parse_ts_alter_inputs, parse_ts_rule_inputs,
    };
    use crate::connection::{RedisServer, ScriptedRespCarrier, ServerFeatures, TsInfo, register_test_server};
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::states::{ZedisServerState, i18n_timeseries};
    use crate::test_support::init_ui;
    use gpui::{AppContext, Focusable, TestAppContext, px, size};
    use gpui_kit::component::{IndexPath, Root, Theme, select::SelectEvent};
    use gpui_kit::test::TestWindowExt;

    #[test]
    fn validates_ts_add_alter_and_rule_inputs() {
        assert_eq!(parse_ts_add_inputs("", "12.5", false), Ok((None, 12.5)));
        assert_eq!(parse_ts_add_inputs(" 1000 ", "-3.5", false), Ok((Some(1000), -3.5)));
        assert_eq!(
            parse_ts_add_inputs("12.5", "1", false),
            Err((TsAddField::Timestamp, "add_timestamp_invalid"))
        );
        assert_eq!(
            parse_ts_add_inputs("", "abc", false),
            Err((TsAddField::Value, "add_value_invalid"))
        );
        assert_eq!(
            parse_ts_add_inputs("", "inf", true),
            Err((TsAddField::Value, "add_value_invalid"))
        );
        assert_eq!(
            parse_ts_add_inputs("", "-inf", true),
            Err((TsAddField::Value, "add_value_invalid"))
        );
        assert_eq!(
            parse_ts_add_inputs("", "NaN", false),
            Err((TsAddField::Value, "add_nan_unsupported"))
        );
        let (_, nan_val) = parse_ts_add_inputs("", "NaN", true).expect("NaN allowed on 8.6+");
        assert!(nan_val.is_nan());

        assert_eq!(
            parse_ts_alter_inputs("0", "env=prod\n\nhost = a=b"),
            Ok(ParsedTsAlter {
                retention_ms: 0,
                labels: vec![("env".into(), "prod".into()), ("host".into(), "a=b".into())],
            })
        );
        assert_eq!(
            parse_ts_alter_inputs("60000", "   "),
            Ok(ParsedTsAlter {
                retention_ms: 60_000,
                labels: Vec::new(),
            })
        );
        assert_eq!(
            parse_ts_alter_inputs("-1", ""),
            Err((TsAlterField::Retention, "alter_retention_invalid"))
        );
        assert_eq!(
            parse_ts_alter_inputs("abc", ""),
            Err((TsAlterField::Retention, "alter_retention_invalid"))
        );
        assert_eq!(
            parse_ts_alter_inputs("0", "missing_equals"),
            Err((TsAlterField::Labels, "alter_labels_invalid"))
        );
        assert_eq!(
            parse_ts_alter_inputs("0", "=missing_key"),
            Err((TsAlterField::Labels, "alter_labels_invalid"))
        );

        let aggs = vec!["avg".to_string(), "sum".to_string()];
        assert_eq!(
            parse_ts_rule_inputs(" ts:1m ", " 60000 ", "avg", &aggs),
            Ok(("ts:1m".into(), 60_000, "avg".into()))
        );
        assert_eq!(
            parse_ts_rule_inputs("   ", "60000", "avg", &aggs),
            Err((TsRuleField::Destination, "rule_destination_required"))
        );
        assert_eq!(
            parse_ts_rule_inputs("ts:1m", "0", "avg", &aggs),
            Err((TsRuleField::Bucket, "rule_bucket_invalid"))
        );
        assert_eq!(
            parse_ts_rule_inputs("ts:1m", "-5", "avg", &aggs),
            Err((TsRuleField::Bucket, "rule_bucket_invalid"))
        );
        assert_eq!(
            parse_ts_rule_inputs("ts:1m", "abc", "avg", &aggs),
            Err((TsRuleField::Bucket, "rule_bucket_invalid"))
        );
        assert_eq!(
            parse_ts_rule_inputs("ts:1m", "1000", "countnan", &aggs),
            Err((TsRuleField::Aggregation, "rule_aggregation_invalid"))
        );
    }

    #[gpui::test]
    fn ts_add_dialog_validates_inputs_gates_nan_and_clears_error_on_edit(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let carrier = ScriptedRespCarrier::standalone("8.6.0");
        carrier.on_command(&["TS.ADD", "ts:sample"], b":2000\r\n");
        let guard = register_test_server(RedisServer::default(), carrier.clone());

        let server_state = cx.new(|_| ZedisServerState::new_for_test(guard.server_id()));
        server_state.update(cx, |state, cx| {
            state.set_facts_for_test("8.0.0", false, true, ServerFeatures::default(), cx);
        });

        let mut panel_slot = None;
        let handle = cx.open_window(size(px(900.), px(640.)), |window, cx| {
            let panel = cx.new(|cx| ZedisTimeSeriesEditor::new(server_state.clone(), window, cx));
            panel_slot = Some(panel.clone());
            Root::new(panel, window, cx)
        });
        cx.run_until_parked();
        let panel = panel_slot.expect("ts editor");
        panel.update(cx, |editor, _| editor.key = "ts:sample".into());

        // Open add dialog on Redis 8.0.0 and submit an invalid non-integer timestamp.
        cx.update_window(handle.into(), |_, window, cx| {
            panel.update(cx, |editor, cx| editor.add_sample_dialog(window, cx));
        })
        .expect("open add dialog");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(TS_ADD_TS_INPUT_ID, cx);
            window.input("12.5", cx);
        })
        .expect("enter invalid timestamp");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("submit invalid timestamp");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let err = window.find(TS_ADD_ERROR_ID);
            assert!(err.visible());
            assert_eq!(err.value(), Some(i18n_timeseries(cx, "add_timestamp_invalid").as_ref()));

            // Editing timestamp clears the inline error.
            window.click(TS_ADD_TS_INPUT_ID, cx);
            for _ in 0..4 {
                window.press("backspace", cx);
            }
        })
        .expect("edit timestamp clears error");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(TS_ADD_ERROR_ID).is_none());

            // Submitting ±inf shows inline value error.
            window.click(TS_ADD_VALUE_INPUT_ID, cx);
            window.press("backspace", cx);
            window.input("inf", cx);
        })
        .expect("enter inf");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("submit inf");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let err = window.find(TS_ADD_ERROR_ID);
            assert!(err.visible());
            assert_eq!(err.value(), Some(i18n_timeseries(cx, "add_value_invalid").as_ref()));

            // Entering NaN on Redis 8.0.0 clears previous error on type, then shows Redis 8.6+ floor error on OK.
            window.click(TS_ADD_VALUE_INPUT_ID, cx);
            for _ in 0..3 {
                window.press("backspace", cx);
            }
            window.input("NaN", cx);
        })
        .expect("type NaN");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(TS_ADD_ERROR_ID).is_none());
            window.click("zedis-dialog-ok", cx);
        })
        .expect("submit NaN on Redis 8.0.0");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let err = window.find(TS_ADD_ERROR_ID);
            assert!(err.visible());
            assert_eq!(err.value(), Some(i18n_timeseries(cx, "add_nan_unsupported").as_ref()));
            assert!(window.try_find(TS_ADD_VALUE_INPUT_ID).is_some());
        })
        .expect("NaN rejected below Redis 8.6");

        // Upgrade server facts to Redis 8.6.0 -> NaN is now accepted and sends TS.ADD … NaN.
        server_state.update(cx, |state, cx| {
            state.set_facts_for_test("8.6.0", false, true, ServerFeatures::default(), cx);
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("submit NaN on Redis 8.6.0");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(TS_ADD_VALUE_INPUT_ID).is_none());
        })
        .expect("dialog closed after valid NaN");

        assert!(
            carrier
                .recorded_commands()
                .iter()
                .any(|args| args == &["TS.ADD", "ts:sample", "*", "NaN"]),
            "expected TS.ADD ts:sample * NaN in {:?}",
            carrier.recorded_commands()
        );
    }

    #[gpui::test]
    fn ts_alter_dialog_validates_retention_and_labels_and_clears_error_on_edit(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let carrier = ScriptedRespCarrier::standalone("8.6.0");
        carrier.on_command(&["TS.ALTER", "ts:sample"], b"+OK\r\n");
        let guard = register_test_server(RedisServer::default(), carrier.clone());
        let server_state = cx.new(|_| ZedisServerState::new_for_test(guard.server_id()));

        let mut panel_slot = None;
        let handle = cx.open_window(size(px(900.), px(640.)), |window, cx| {
            let panel = cx.new(|cx| ZedisTimeSeriesEditor::new(server_state.clone(), window, cx));
            panel_slot = Some(panel.clone());
            Root::new(panel, window, cx)
        });
        cx.run_until_parked();
        let panel = panel_slot.expect("ts editor");
        panel.update(cx, |editor, _| editor.key = "ts:sample".into());

        let info = TsInfo {
            retention_ms: 0,
            labels: vec![("env".into(), "prod".into())],
            ..Default::default()
        };

        cx.update_window(handle.into(), |_, window, cx| {
            panel.update(cx, |editor, cx| editor.alter_dialog(&info, window, cx));
        })
        .expect("open alter dialog");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(TS_ALTER_RETENTION_INPUT_ID, cx);
            window.press("backspace", cx);
            window.input("-5", cx);
        })
        .expect("enter negative retention");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("submit negative retention");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let err = window.find(TS_ALTER_ERROR_ID);
            assert!(err.visible());
            assert_eq!(
                err.value(),
                Some(i18n_timeseries(cx, "alter_retention_invalid").as_ref())
            );

            // Fix retention -> error clears on edit.
            window.click(TS_ALTER_RETENTION_INPUT_ID, cx);
            window.press("backspace", cx);
            window.press("backspace", cx);
            window.input("60000", cx);
        })
        .expect("fix retention");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(TS_ALTER_ERROR_ID).is_none());

            // Enter malformed label line without `=`.
            window.click(TS_ALTER_LABELS_INPUT_ID, cx);
            window.input("\nbad_label", cx);
        })
        .expect("type malformed label");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("submit malformed label");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let err = window.find(TS_ALTER_ERROR_ID);
            assert!(err.visible());
            assert_eq!(err.value(), Some(i18n_timeseries(cx, "alter_labels_invalid").as_ref()));

            // Complete `=value` -> error clears and submit succeeds.
            window.click(TS_ALTER_LABELS_INPUT_ID, cx);
            window.input("=ok", cx);
        })
        .expect("fix label clears error");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(TS_ALTER_ERROR_ID).is_none());
            window.click("zedis-dialog-ok", cx);
        })
        .expect("submit valid alter");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(TS_ALTER_RETENTION_INPUT_ID).is_none());
        })
        .expect("alter dialog closed");

        assert!(
            carrier
                .recorded_commands()
                .iter()
                .any(|args| args.first().map(String::as_str) == Some("TS.ALTER")),
            "expected TS.ALTER in {:?}",
            carrier.recorded_commands()
        );
    }

    #[gpui::test]
    fn ts_rule_form_validates_destination_and_bucket_and_clears_on_select_or_input_change(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let aggs = vec!["avg".to_string(), "sum".to_string()];

        let mut form_slot = None;
        let handle = cx.open_window(size(px(520.), px(420.)), |window, cx| {
            let form = cx.new(|cx| TsRuleForm::new(aggs.clone(), window, cx));
            form_slot = Some(form.clone());
            Root::new(form, window, cx)
        });
        let form = form_slot.expect("rule form built");

        // Empty destination shows inline error and focuses destination input.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(form.update(cx, |this, cx| this.try_submit(window, cx)).is_none());
            window.render_frame(cx);
            let err = window.find(TS_RULE_ERROR_ID);
            assert!(err.visible());
            assert_eq!(
                err.value(),
                Some(i18n_timeseries(cx, "rule_destination_required").as_ref())
            );
            assert!(form.read(cx).dest.read(cx).focus_handle(cx).is_focused(window));

            // Typing into destination clears the error.
            window.click(TS_RULE_DEST_INPUT_ID, cx);
            window.input("ts:1m", cx);
        })
        .expect("empty destination error and clear");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(TS_RULE_ERROR_ID).is_none());

            // Non-positive bucket duration shows inline error and focuses bucket input.
            window.click(TS_RULE_BUCKET_INPUT_ID, cx);
            for _ in 0..5 {
                window.press("backspace", cx);
            }
            window.input("0", cx);
        })
        .expect("set invalid bucket");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(form.update(cx, |this, cx| this.try_submit(window, cx)).is_none());
            window.render_frame(cx);
            let err = window.find(TS_RULE_ERROR_ID);
            assert!(err.visible());
            assert_eq!(err.value(), Some(i18n_timeseries(cx, "rule_bucket_invalid").as_ref()));
            assert!(form.read(cx).bucket.read(cx).focus_handle(cx).is_focused(window));

            // Select change clears inline error.
            let agg = form.read(cx).agg.clone();
            agg.update(cx, |select, cx| {
                select.set_selected_index(Some(IndexPath::new(1)), window, cx);
                cx.emit(SelectEvent::Confirm(Some("sum".to_string())));
            });
        })
        .expect("select change clears error");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(TS_RULE_ERROR_ID).is_none());

            // Fix bucket to valid positive ms -> submit succeeds.
            window.click(TS_RULE_BUCKET_INPUT_ID, cx);
            window.press("backspace", cx);
            window.input("60000", cx);
        })
        .expect("enter valid bucket");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let result = form.update(cx, |this, cx| this.try_submit(window, cx));
            assert_eq!(result, Some(("ts:1m".to_string(), "sum".to_string(), 60_000)));
        })
        .expect("valid rule submits");
    }

    #[gpui::test]
    fn ts_create_rule_dialog_validates_and_submits_via_zedis_dialog(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let carrier = ScriptedRespCarrier::standalone("8.0.0");
        carrier.on_command(&["TS.CREATERULE", "ts:sample"], b"+OK\r\n");
        let guard = register_test_server(RedisServer::default(), carrier.clone());
        let server_state = cx.new(|_| ZedisServerState::new_for_test(guard.server_id()));
        server_state.update(cx, |state, cx| {
            state.set_facts_for_test("8.0.0", false, true, ServerFeatures::default(), cx);
        });

        let mut panel_slot = None;
        let handle = cx.open_window(size(px(900.), px(640.)), |window, cx| {
            let panel = cx.new(|cx| ZedisTimeSeriesEditor::new(server_state.clone(), window, cx));
            panel_slot = Some(panel.clone());
            Root::new(panel, window, cx)
        });
        cx.run_until_parked();
        let panel = panel_slot.expect("ts editor");
        panel.update(cx, |editor, _| editor.key = "ts:sample".into());

        cx.update_window(handle.into(), |_, window, cx| {
            panel.update(cx, |editor, cx| editor.create_rule_dialog(window, cx));
        })
        .expect("open rule dialog");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("submit empty rule destination");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let err = window.find(TS_RULE_ERROR_ID);
            assert!(err.visible());
            assert_eq!(
                err.value(),
                Some(i18n_timeseries(cx, "rule_destination_required").as_ref())
            );

            window.click(TS_RULE_DEST_INPUT_ID, cx);
            window.input("ts:sample:1m", cx);
        })
        .expect("enter rule destination");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(TS_RULE_ERROR_ID).is_none());
            window.click("zedis-dialog-ok", cx);
        })
        .expect("submit valid rule");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(TS_RULE_DEST_INPUT_ID).is_none());
        })
        .expect("rule dialog closed");

        assert!(
            carrier.recorded_commands().iter().any(|args| args
                == &[
                    "TS.CREATERULE",
                    "ts:sample",
                    "ts:sample:1m",
                    "AGGREGATION",
                    "avg",
                    "60000"
                ]),
            "expected TS.CREATERULE in {:?}",
            carrier.recorded_commands()
        );
    }
}
