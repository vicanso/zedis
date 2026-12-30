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

//! Threshold alert rules dialog for a server connection.
//!
//! Strictly opt-in (`enabled = false` by default). Lets the user toggle
//! alert evaluation for the active server, configure each metric's
//! threshold, sustained duration, and cooldown, reset to defaults, and
//! inspect/clear recent triggered alerts.

use crate::connection::get_server;
use crate::helpers::{format_unix_millis_with, get_mono_font_family, has_alert_webhooks};
use crate::states::{
    ZedisGlobalStore, ZedisServerState, alert_metric_label, dialog_button_props, i18n_common, i18n_metrics,
};
use gpui::{App, Entity, SharedString, Subscription, Window, div, prelude::*, rems};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    empty::{Empty, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    notification::Notification,
    scroll::ScrollableElement,
    v_flex,
};
use rust_i18n::t;
use std::fmt::Display;
use tracing::error;
use zedis_core::alerts::{
    AlertComparator, AlertMetric, AlertRule, TriggeredAlert, default_alert_rules, validate_alert_webhook_url,
};
use zedis_db::get_alert_rules_manager;
use zedis_ui::ZedisDialog;

pub(crate) const ALERTS_MASTER_CHECKBOX_ID: &str = "metrics-alerts-master-enable";
pub(crate) const ALERTS_RESET_BTN_ID: &str = "metrics-alerts-reset-defaults";
pub(crate) const ALERTS_CLEAR_HISTORY_BTN_ID: &str = "metrics-alerts-clear-history";
pub(crate) const ALERTS_WEBHOOK_INPUT_ID: &str = "metrics-alerts-webhook-url";
pub(crate) const ALERTS_WEBHOOK_ERROR_ID: &str = "metrics-alerts-webhook-error";

struct RuleRowState {
    metric: AlertMetric,
    comparator: AlertComparator,
    enabled: bool,
    threshold: Entity<InputState>,
    sustained_secs: Entity<InputState>,
    cooldown_secs: Entity<InputState>,
}

pub struct ZedisServerAlertsDialog {
    server_id: String,
    server_state: Entity<ZedisServerState>,
    enabled: bool,
    rows: Vec<RuleRowState>,
    webhook_url: Entity<InputState>,
    webhook_error: Option<SharedString>,
    last_failed_webhook: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

fn format_alerts_save_error(err: &dyn Display, cx: &App) -> SharedString {
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
    t!("metrics.alerts_save_failed", error = err.to_string(), locale = locale)
        .to_string()
        .into()
}

fn format_threshold(val: f64) -> String {
    if (val - val.round()).abs() < f64::EPSILON {
        format!("{val:.0}")
    } else {
        format!("{val:.2}")
    }
}

impl ZedisServerAlertsDialog {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let server_id = server_state.read(cx).server_id().to_string();
        let config_enabled = get_server(&server_id).ok().and_then(|s| s.alerts_enabled);
        let manager = get_alert_rules_manager();
        let enabled = manager.is_enabled(&server_id, config_enabled);
        let rules = manager.rules_for(&server_id);
        let rows = Self::build_rows(&rules, window, cx);
        let initial_webhook = manager.webhook_url_for(&server_id).unwrap_or_default();
        let webhook_placeholder = i18n_metrics(cx, "alerts_webhook_placeholder");
        let webhook_url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(webhook_placeholder)
                .default_value(initial_webhook)
        });
        let sub = cx.subscribe(&webhook_url, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && this.webhook_error.is_some() {
                let current = input.read(cx).value();
                if this.last_failed_webhook.as_ref() != Some(&current) {
                    this.webhook_error = None;
                    this.last_failed_webhook = None;
                    cx.notify();
                }
            }
        });
        Self {
            server_id,
            server_state,
            enabled,
            rows,
            webhook_url,
            webhook_error: None,
            last_failed_webhook: None,
            _subscriptions: vec![sub],
        }
    }

    pub fn validate_webhook_url(&mut self, cx: &mut Context<Self>) -> Result<Option<String>, SharedString> {
        let raw = self.webhook_url.read(cx).value();
        match validate_alert_webhook_url(raw.as_ref()) {
            Ok(normalized) => {
                if self.webhook_error.is_some() || self.last_failed_webhook.is_some() {
                    self.webhook_error = None;
                    self.last_failed_webhook = None;
                    cx.notify();
                }
                Ok(normalized)
            }
            Err(err) => {
                let message = i18n_metrics(cx, err.i18n_key());
                self.webhook_error = Some(message.clone());
                self.last_failed_webhook = Some(raw);
                cx.notify();
                Err(message)
            }
        }
    }

    pub fn submit(
        view: &Entity<Self>,
        server_state: &Entity<ZedisServerState>,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        Self::submit_with_webhook_support(view, server_state, has_alert_webhooks(), window, cx)
    }

    fn submit_with_webhook_support(
        view: &Entity<Self>,
        server_state: &Entity<ZedisServerState>,
        allow_webhooks: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let webhook_url = if allow_webhooks {
            match view.update(cx, |dialog, cx| dialog.validate_webhook_url(cx)) {
                Ok(url) => Some(url),
                Err(err_msg) => {
                    let input = view.read(cx).webhook_url.clone();
                    input.update(cx, |state, cx| state.focus(window, cx));
                    window.push_notification(Notification::error(err_msg), cx);
                    return false;
                }
            }
        } else {
            None
        };
        let (enabled, rules, server_id) = {
            let dialog = view.read(cx);
            let (enabled, rules) = dialog.collect_config(cx);
            (enabled, rules, dialog.server_id.clone())
        };
        let manager = get_alert_rules_manager();
        let save_result = match webhook_url {
            Some(url) => manager.save_rules(&server_id, enabled, rules, url),
            None => manager.save_config(&server_id, enabled, rules),
        };
        if let Err(err) = save_result {
            error!(error = %err, server_id = server_id.as_str(), "failed to save alert rules");
            window.push_notification(Notification::error(format_alerts_save_error(&err, cx)), cx);
            return false;
        }
        let saved_msg = i18n_metrics(cx, "alerts_saved");
        server_state.update(cx, |state, cx| {
            state.notify_alert_config_changed(enabled, cx);
            state.emit_info_notification(saved_msg, cx);
        });
        true
    }

    fn build_rows(rules: &[AlertRule], window: &mut Window, cx: &mut Context<Self>) -> Vec<RuleRowState> {
        rules
            .iter()
            .map(|rule| {
                let threshold_str = format_threshold(rule.threshold);
                let sustained_str = rule.sustained_secs.to_string();
                let cooldown_str = rule.cooldown_secs.to_string();
                RuleRowState {
                    metric: rule.metric,
                    comparator: rule.comparator,
                    enabled: rule.enabled,
                    threshold: cx.new(|cx| InputState::new(window, cx).default_value(threshold_str)),
                    sustained_secs: cx.new(|cx| InputState::new(window, cx).default_value(sustained_str)),
                    cooldown_secs: cx.new(|cx| InputState::new(window, cx).default_value(cooldown_str)),
                }
            })
            .collect()
    }

    fn reset_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let defaults = default_alert_rules();
        for (row, def) in self.rows.iter_mut().zip(defaults.iter()) {
            row.enabled = def.enabled;
            row.comparator = def.comparator;
            let threshold_str = format_threshold(def.threshold);
            let sustained_str = def.sustained_secs.to_string();
            let cooldown_str = def.cooldown_secs.to_string();
            row.threshold.update(cx, |input, cx| {
                input.set_value(threshold_str, window, cx);
            });
            row.sustained_secs.update(cx, |input, cx| {
                input.set_value(sustained_str, window, cx);
            });
            row.cooldown_secs.update(cx, |input, cx| {
                input.set_value(cooldown_str, window, cx);
            });
        }
        cx.notify();
    }

    pub fn collect_config(&self, cx: &App) -> (bool, Vec<AlertRule>) {
        let defaults = default_alert_rules();
        let rules = self
            .rows
            .iter()
            .map(|row| {
                let fallback = defaults
                    .iter()
                    .find(|d| d.metric == row.metric)
                    .cloned()
                    .unwrap_or(AlertRule {
                        metric: row.metric,
                        enabled: true,
                        comparator: row.comparator,
                        threshold: 0.0,
                        sustained_secs: 0,
                        cooldown_secs: 300,
                    });
                let threshold = if row.metric == AlertMetric::LinkOffline {
                    0.5
                } else {
                    row.threshold
                        .read(cx)
                        .value()
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite() && *v >= 0.0)
                        .unwrap_or(fallback.threshold)
                };
                let sustained_secs = row
                    .sustained_secs
                    .read(cx)
                    .value()
                    .trim()
                    .parse::<u64>()
                    .unwrap_or(fallback.sustained_secs)
                    .min(3600);
                let cooldown_secs = row
                    .cooldown_secs
                    .read(cx)
                    .value()
                    .trim()
                    .parse::<u64>()
                    .unwrap_or(fallback.cooldown_secs)
                    .clamp(10, 86_400);
                AlertRule {
                    metric: row.metric,
                    enabled: row.enabled,
                    comparator: row.comparator,
                    threshold,
                    sustained_secs,
                    cooldown_secs,
                }
            })
            .collect();
        (self.enabled, rules)
    }

    fn render_rule_row(&self, ix: usize, row: &RuleRowState, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let metric_name = alert_metric_label(cx, row.metric);
        let unit = row.metric.unit();
        let is_link_offline = row.metric == AlertMetric::LinkOffline;
        let row_disabled = !self.enabled || !row.enabled;

        h_flex()
            .id(("alert-rule-row", ix))
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py_1p5()
            .border_b_1()
            .border_color(border)
            .child(
                h_flex().w(rems(16.5)).items_center().gap_2().child(
                    Checkbox::new(("alert-rule-enable", ix))
                        .checked(row.enabled)
                        .disabled(!self.enabled)
                        .label(metric_name)
                        .on_click(cx.listener(move |this, checked: &bool, _window, cx| {
                            if let Some(r) = this.rows.get_mut(ix) {
                                r.enabled = *checked;
                                cx.notify();
                            }
                        })),
                ),
            )
            .child(
                h_flex()
                    .w(rems(10.))
                    .items_center()
                    .gap_1()
                    .when(!is_link_offline, |this| {
                        this.child(
                            Label::new(row.comparator.symbol())
                                .text_xs()
                                .text_color(muted)
                                .font_family(get_mono_font_family()),
                        )
                        .child(
                            div()
                                .w(rems(5.75))
                                .overflow_hidden()
                                .child(Input::new(&row.threshold).xsmall().disabled(row_disabled)),
                        )
                        .when(!unit.is_empty(), |this| {
                            this.child(Label::new(unit).text_xs().text_color(muted))
                        })
                    })
                    .when(is_link_offline, |this| {
                        this.child(Label::new("--").text_xs().text_color(muted))
                    }),
            )
            .child(
                h_flex()
                    .w(rems(8.))
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .w(rems(5.25))
                            .overflow_hidden()
                            .child(Input::new(&row.sustained_secs).xsmall().disabled(row_disabled)),
                    )
                    .child(Label::new("s").text_xs().text_color(muted)),
            )
            .child(
                h_flex()
                    .w(rems(8.))
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .w(rems(5.25))
                            .overflow_hidden()
                            .child(Input::new(&row.cooldown_secs).xsmall().disabled(row_disabled)),
                    )
                    .child(Label::new("s").text_xs().text_color(muted)),
            )
    }

    fn render_recent_alerts(&self, recent: &[TriggeredAlert], cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let warning = cx.theme().yellow;
        let border = cx.theme().border;
        let metric_labels: Vec<(AlertMetric, SharedString)> = recent
            .iter()
            .rev()
            .take(20)
            .map(|alert| (alert.metric, alert_metric_label(cx, alert.metric)))
            .collect();

        v_flex()
            .w_full()
            .gap_1p5()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        Label::new(i18n_metrics(cx, "alerts_recent_title"))
                            .text_xs()
                            .text_color(muted),
                    )
                    .when(!recent.is_empty(), |this| {
                        this.child(
                            Button::new(ALERTS_CLEAR_HISTORY_BTN_ID)
                                .ghost()
                                .xsmall()
                                .label(i18n_metrics(cx, "alerts_clear_history"))
                                .on_click(cx.listener(|this, _, _window, cx| {
                                    this.server_state.update(cx, |state, cx| {
                                        state.clear_recent_alerts(cx);
                                    });
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(if recent.is_empty() {
                Empty::new()
                    .header(
                        EmptyHeader::new()
                            .media(
                                EmptyMedia::new()
                                    .with_variant(EmptyMediaVariant::Icon)
                                    .child(Icon::new(IconName::Bell)),
                            )
                            .title(
                                EmptyTitle::new().child(
                                    Label::new(i18n_metrics(cx, "alerts_recent_empty"))
                                        .text_sm()
                                        .text_color(muted),
                                ),
                            ),
                    )
                    .into_any_element()
            } else {
                v_flex()
                    .id("metrics-alerts-recent-scroll")
                    .test_support()
                    .w_full()
                    .h(rems(6.0))
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(border)
                    .overflow_hidden()
                    .child(
                        v_flex().size_full().overflow_y_scrollbar().p_2().gap_1().children(
                            recent.iter().rev().take(20).zip(metric_labels).enumerate().map(
                                |(ix, (alert, (_, label)))| {
                                    let time_str = format_unix_millis_with(alert.triggered_at_ms, "%H:%M:%S")
                                        .unwrap_or_else(|| "--:--:--".to_string());
                                    let line = if alert.metric == AlertMetric::LinkOffline {
                                        format!("[{time_str}] {label}")
                                    } else {
                                        let unit = alert.metric.unit();
                                        format!(
                                            "[{time_str}] {label}: {:.1}{unit} ({} {:.1}{unit})",
                                            alert.observed,
                                            alert.comparator.symbol(),
                                            alert.threshold
                                        )
                                    };
                                    Label::new(SharedString::from(line))
                                        .id(("alert-recent", ix))
                                        .text_xs()
                                        .text_color(warning)
                                        .font_family(get_mono_font_family())
                                },
                            ),
                        ),
                    )
                    .into_any_element()
            })
    }

    fn render_webhook_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        v_flex()
            .w_full()
            .gap_1()
            .child(
                Label::new(i18n_metrics(cx, "alerts_webhook_label"))
                    .text_xs()
                    .text_color(muted),
            )
            .child(
                div().w_full().overflow_hidden().child(
                    Input::new(&self.webhook_url)
                        .id(ALERTS_WEBHOOK_INPUT_ID)
                        .small()
                        .cleanable(true),
                ),
            )
            .child(match &self.webhook_error {
                Some(err) => h_flex()
                    .items_center()
                    .gap_1()
                    .child(Icon::new(IconName::TriangleAlert).xsmall().text_color(danger))
                    .child(
                        Label::new(err.clone())
                            .id(ALERTS_WEBHOOK_ERROR_ID)
                            .text_xs()
                            .text_color(danger),
                    )
                    .into_any_element(),
                None => Label::new(i18n_metrics(cx, "alerts_webhook_hint"))
                    .text_xs()
                    .text_color(muted)
                    .into_any_element(),
            })
    }
}

impl Render for ZedisServerAlertsDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let recent: Vec<TriggeredAlert> = self.server_state.read(cx).recent_alerts().iter().cloned().collect();

        let rows_view: Vec<_> = (0..self.rows.len())
            .map(|ix| {
                let row = &self.rows[ix];
                self.render_rule_row(ix, row, cx).into_any_element()
            })
            .collect();

        v_flex()
            .w_full()
            .gap_3()
            .child(
                Label::new(i18n_metrics(cx, "alerts_enable_hint"))
                    .text_xs()
                    .text_color(muted),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .p_2()
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().muted)
                    .child(
                        Checkbox::new(ALERTS_MASTER_CHECKBOX_ID)
                            .checked(self.enabled)
                            .label(i18n_metrics(cx, "alerts_enable_label"))
                            .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                                this.enabled = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(ALERTS_RESET_BTN_ID)
                            .ghost()
                            .xsmall()
                            .label(i18n_metrics(cx, "alerts_reset_defaults"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.reset_defaults(window, cx);
                            })),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(border)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_2()
                            .py_1p5()
                            .border_b_1()
                            .border_color(border)
                            .bg(cx.theme().muted)
                            .child(
                                div().w(rems(16.5)).child(
                                    Label::new(i18n_metrics(cx, "alerts_col_rule"))
                                        .text_xs()
                                        .text_color(muted),
                                ),
                            )
                            .child(
                                div().w(rems(10.)).child(
                                    Label::new(i18n_metrics(cx, "alerts_col_threshold"))
                                        .text_xs()
                                        .text_color(muted),
                                ),
                            )
                            .child(
                                div().w(rems(8.)).child(
                                    Label::new(i18n_metrics(cx, "alerts_col_sustained"))
                                        .text_xs()
                                        .text_color(muted),
                                ),
                            )
                            .child(
                                div().w(rems(8.)).child(
                                    Label::new(i18n_metrics(cx, "alerts_col_cooldown"))
                                        .text_xs()
                                        .text_color(muted),
                                ),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("metrics-alerts-rules-scroll")
                            .test_support()
                            .w_full()
                            .h(rems(13.75))
                            .child(v_flex().size_full().overflow_y_scrollbar().children(rows_view)),
                    ),
            )
            .when(has_alert_webhooks(), |this| this.child(self.render_webhook_section(cx)))
            .child(self.render_recent_alerts(&recent, cx))
    }
}

pub fn open_server_alerts_dialog(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut App) {
    let server_id = server_state.read(cx).server_id().to_string();
    if server_id.is_empty() {
        return;
    }
    let view = cx.new(|cx| ZedisServerAlertsDialog::new(server_state.clone(), window, cx));
    let view_child = view.clone();
    let view_ok = view;
    let save_label = i18n_common(cx, "save");
    let cancel_label = i18n_common(cx, "cancel");

    ZedisDialog::new(i18n_metrics(cx, "alerts_dialog_title"))
        .w(rems(48.5).to_pixels(window.rem_size()))
        .ok_text(save_label.clone())
        .cancel_text(cancel_label.clone())
        .button_props(dialog_button_props(cx).ok_text(save_label).cancel_text(cancel_label))
        .child(move || view_child.clone())
        .on_ok(move |_, window, cx| ZedisServerAlertsDialog::submit(&view_ok, &server_state, window, cx))
        .open(window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::states::get_active_alerts_snapshot;
    use crate::test_support::{hold_the_alert_snapshot, init_ui};
    use gpui::{AppContext, TestAppContext, px, size};
    use gpui_kit::component::{Root, Theme};
    use gpui_kit::test::TestWindowExt;
    use zedis_core::alerts::{AlertComparator, AlertMetric, AlertRule, AlertSample};

    #[gpui::test]
    fn save_error_is_localized_with_user_guidance(cx: &mut TestAppContext) {
        init_ui(cx);
        for (locale, expected_prefix) in [("en", "Could not save alert rules"), ("zh", "无法保存告警规则")] {
            cx.update(|cx| {
                let store = cx.global::<ZedisGlobalStore>().clone();
                store.update(cx, |state, _| state.set_locale(locale.to_string()));
                let msg = format_alerts_save_error(&"disk full", cx);
                assert!(
                    msg.starts_with(expected_prefix),
                    "unexpected message in `{locale}`: {msg}"
                );
                assert!(msg.contains("disk full"), "detail missing in `{locale}`: {msg}");
            });
        }
    }

    #[gpui::test]
    fn rules_and_recent_scroll_boxes_scale_with_enlarged_rem_size(cx: &mut TestAppContext) {
        let _alert_guard = hold_the_alert_snapshot();
        init_ui(cx);
        get_active_alerts_snapshot().clear();

        let server_id = "alerts-dialog-rem-scale-srv";
        let rule = AlertRule {
            metric: AlertMetric::MemoryPercent,
            enabled: true,
            comparator: AlertComparator::Above,
            threshold: 80.0,
            sustained_secs: 0,
            cooldown_secs: 60,
        };
        get_alert_rules_manager()
            .save_rules(server_id, true, vec![rule], None)
            .expect("save alert rules");

        let server_state = cx.new(|_| ZedisServerState::new_for_test(server_id));
        server_state.update(cx, |state, cx| {
            state.evaluate_alert_sample_for_test(
                AlertSample {
                    timestamp_ms: 10_000,
                    used_memory: 900,
                    maxmemory: 1_000,
                    ..Default::default()
                },
                cx,
            );
        });

        struct Host;
        impl Render for Host {
            fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }

        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let handle = cx.open_window(size(px(1100.), px(860.)), |window, cx| {
            let host = cx.new(|_| Host);
            Root::new(host, window, cx)
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            open_server_alerts_dialog(server_state.clone(), window, cx);
        })
        .expect("window is open");
        cx.run_until_parked();

        let (rules_h_14, recent_h_14, webhook_w_14) = cx
            .update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                let rules_h = window.find("metrics-alerts-rules-scroll").bounds().size.height;
                let recent_h = window.find("metrics-alerts-recent-scroll").bounds().size.height;
                let webhook_w = window.find(ALERTS_WEBHOOK_INPUT_ID).bounds().size.width;
                assert_eq!(rules_h, px(13.75 * DEFAULT_UI_FONT_SIZE));
                assert_eq!(recent_h, px(6.0 * DEFAULT_UI_FONT_SIZE));
                window.close_dialog(cx);
                (rules_h, recent_h, webhook_w)
            })
            .expect("window is open");
        cx.run_until_parked();

        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(20.)));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            open_server_alerts_dialog(server_state.clone(), window, cx);
        })
        .expect("window is open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let rules = window.find("metrics-alerts-rules-scroll");
            let recent = window.find("metrics-alerts-recent-scroll");
            let webhook = window.find(ALERTS_WEBHOOK_INPUT_ID);
            assert!(rules.visible());
            assert!(recent.visible());
            assert!(webhook.visible());
            assert_eq!(rules.bounds().size.height, px(13.75 * 20.));
            assert_eq!(recent.bounds().size.height, px(6.0 * 20.));
            assert!(rules.bounds().size.height > rules_h_14);
            assert!(recent.bounds().size.height > recent_h_14);
            assert!(webhook.bounds().size.width > webhook_w_14);
            window.close_dialog(cx);
        })
        .expect("window is open");

        let _ = get_alert_rules_manager().save_rules(server_id, false, vec![], None);
        get_active_alerts_snapshot().clear();
    }

    #[gpui::test]
    fn submit_without_webhook_support_skips_validation_and_preserves_existing_webhook(cx: &mut TestAppContext) {
        let _alert_guard = hold_the_alert_snapshot();
        init_ui(cx);
        get_active_alerts_snapshot().clear();

        let server_id = "alerts-dialog-web-preserve-webhook-srv";
        let preserved_url = "https://hooks.example.com/desktop-alert";
        get_alert_rules_manager()
            .save_rules(server_id, false, default_alert_rules(), Some(preserved_url.to_string()))
            .expect("seed desktop alert webhook");

        let server_state = cx.new(|_| ZedisServerState::new_for_test(server_id));
        struct Host;
        impl Render for Host {
            fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }
        let mut dialog_entity: Option<Entity<ZedisServerAlertsDialog>> = None;
        let handle = cx.open_window(size(px(1100.), px(860.)), |window, cx| {
            dialog_entity = Some(cx.new(|cx| ZedisServerAlertsDialog::new(server_state.clone(), window, cx)));
            let host = cx.new(|_| Host);
            Root::new(host, window, cx)
        });
        cx.run_until_parked();
        let dialog = dialog_entity.expect("dialog built");

        cx.update_window(handle.into(), |_, window, cx| {
            dialog.update(cx, |state, cx| {
                state.enabled = true;
                // Simulate invalid or cleared input that must not block or overwrite in browser mode.
                state
                    .webhook_url
                    .update(cx, |input, cx| input.set_value("not-a-valid-url", window, cx));
            });
            assert!(
                ZedisServerAlertsDialog::submit_with_webhook_support(&dialog, &server_state, false, window, cx),
                "web submit skips webhook validation and saves rules"
            );
        })
        .expect("window is open");
        cx.run_until_parked();

        let manager = get_alert_rules_manager();
        assert!(manager.is_enabled(server_id, None));
        assert_eq!(manager.webhook_url_for(server_id).as_deref(), Some(preserved_url));

        let _ = manager.save_rules(server_id, false, vec![], None);
        get_active_alerts_snapshot().clear();
    }
}
