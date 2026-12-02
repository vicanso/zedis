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

//! Absolute-expiry picker for the selected key (`EXPIREAT`).
//!
//! Reached from the editor key bar's TTL dropdown. A duration field answers
//! "keep this for an hour"; this one answers "drop this at midnight", which
//! is arithmetic nobody should do by hand and which goes stale while they
//! type it.
//!
//! `DatePicker` is date-only, so the instant is composed here from a picked
//! calendar date plus a `TimeField` (`HH:MM:SS`), both read in the Settings time
//! zone like every other timestamp in the app. The preview line resolves
//! them the same way the OK button will, so what the dialog says is what
//! the server gets — including the refusal to accept an instant that has
//! already passed, because `EXPIREAT` in the past *deletes the key* and
//! that belongs to the delete button, not to a mistyped hour.

use crate::helpers::{
    format_duration_units, format_unix_secs, from_picker_date, picker_before_matcher, to_picker_date,
    unix_secs_from_parts, unix_secs_to_parts, unix_ts,
};
use crate::states::{ZedisGlobalStore, i18n_editor, i18n_expire_at};
use gpui::{Entity, SharedString, Subscription, Window, prelude::*, px};
use gpui_kit::component::date_picker::{DatePicker, DatePickerState};
use gpui_kit::component::time_field::{HourCycle, TimeField, TimeFieldEvent, TimeFieldState, TimePrecision};
use gpui_kit::component::{ActiveTheme, Sizable, button::Button, h_flex, label::Label, v_flex};
use jiff::{
    SignedDuration, Timestamp,
    civil::{Date, Time},
};
use rust_i18n::t;
use std::time::Duration;

/// One "…from now" / "…at" shortcut. `apply` returns the instant it means,
/// resolved against the current clock at click time rather than at render.
struct ExpirePreset {
    id: &'static str,
    i18n_key: &'static str,
    offset: SignedDuration,
    /// Truncate to the start of the day after applying the offset — how
    /// "tonight" and "tomorrow" differ from "+24h".
    midnight: bool,
}

const PRESETS: &[ExpirePreset] = &[
    ExpirePreset {
        id: "1h",
        i18n_key: "preset_1h",
        offset: SignedDuration::from_hours(1),
        midnight: false,
    },
    ExpirePreset {
        id: "1d",
        i18n_key: "preset_1d",
        offset: SignedDuration::from_hours(24),
        midnight: false,
    },
    ExpirePreset {
        id: "7d",
        i18n_key: "preset_7d",
        offset: SignedDuration::from_hours(7 * 24),
        midnight: false,
    },
    ExpirePreset {
        id: "midnight",
        i18n_key: "preset_midnight",
        offset: SignedDuration::from_hours(24),
        midnight: true,
    },
];

pub struct ZedisExpireAtDialog {
    date_state: Entity<DatePickerState>,
    time_state: Entity<TimeFieldState>,
    _subscriptions: Vec<Subscription>,
}

impl ZedisExpireAtDialog {
    /// `current` is the key's existing expiry (unix seconds), used to
    /// prefill both controls so nudging a deadline is an edit and not a
    /// retype. A key with no expiry starts an hour out — a deadline the
    /// user is about to replace anyway, and never an empty form.
    pub fn new(current: Option<i64>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let seed = current.filter(|at| *at > unix_ts()).unwrap_or_else(|| unix_ts() + 3600);
        let (date, time) = unix_secs_to_parts(seed).unwrap_or_else(|| (jiff::ZonedDateTime::now().date(), Time::MIN));
        // Yesterday and earlier are greyed out: no time of day can rescue a
        // date that is already over, and the preview would only be able to
        // say so after the fact. Today stays selectable — a later hour
        // today is a perfectly good deadline.
        let today = unix_secs_to_parts(unix_ts()).map(|(date, _)| date);
        let date_state = cx.new(|cx| {
            let mut state = DatePickerState::new(window, cx).date_format("%Y-%m-%d");
            if let Some(today) = today {
                state = state.disabled_matcher(picker_before_matcher(today));
            }
            state.set_date(to_picker_date(date), window, cx);
            state
        });
        let time_state = cx.new(|cx| {
            let mut state = TimeFieldState::new(window, cx)
                .precision(TimePrecision::Second)
                .hour_cycle(HourCycle::H23);
            state.set_time(time, window, cx);
            state
        });
        let subscriptions = vec![
            cx.subscribe_in(&time_state, window, |_this, _, _: &TimeFieldEvent, _, cx| {
                cx.notify();
            }),
        ];
        Self {
            date_state,
            time_state,
            _subscriptions: subscriptions,
        }
    }

    /// The picked date, if the calendar has one.
    fn date(&self, cx: &gpui::App) -> Option<Date> {
        from_picker_date(self.date_state.read(cx).date())
    }

    /// The composed instant, or `None` when the date is missing or the zone has
    /// no such wall-clock moment.
    pub fn expire_at(&self, cx: &gpui::App) -> Option<i64> {
        let date = self.date(cx)?;
        let time = self.time_state.read(cx).time();
        unix_secs_from_parts(date, time)
    }

    fn apply_preset(&mut self, preset_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(preset) = PRESETS.iter().find(|p| p.id == preset_id) else {
            return;
        };
        let Ok(target) = Timestamp::from_second(unix_ts()) else {
            return;
        };
        let target = target + preset.offset;
        let Some((date, mut time)) = unix_secs_to_parts(target.as_second()) else {
            return;
        };
        // "Tomorrow 00:00" is the offset's date at the start of the day —
        // which is a different instant from "+24h" whenever it is not
        // already midnight, and the one people actually mean.
        if preset.midnight {
            time = Time::MIN;
        }
        self.date_state
            .update(cx, |state, cx| state.set_date(to_picker_date(date), window, cx));
        self.time_state.update(cx, |state, cx| {
            state.set_time(time, window, cx);
        });
        cx.notify();
    }
}

impl Render for ZedisExpireAtDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let now = unix_ts();
        let expire_at = self.expire_at(cx);
        let in_past = matches!(expire_at, Some(at) if at <= now);
        // The preview resolves exactly what OK will send, so a form that
        // reads fine here can never surprise on submit.
        let (preview, preview_color) = match expire_at {
            None => (i18n_expire_at(cx, "invalid"), cx.theme().danger),
            Some(at) if at <= now => (i18n_expire_at(cx, "in_past"), cx.theme().danger),
            Some(at) => {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                let absolute = format_unix_secs(at).unwrap_or_default();
                let ago = format_duration_units(Duration::from_secs((at - now).max(0) as u64));
                let relative = t!("expire_at.in_label", ago = ago, locale = locale);
                (
                    SharedString::from(format!(
                        "{} {absolute} · {relative}",
                        i18n_editor(cx, "expires_at_label")
                    )),
                    muted,
                )
            }
        };

        let mut presets = h_flex().gap_2().flex_wrap();
        for preset in PRESETS {
            let id = preset.id;
            presets = presets.child(
                Button::new(SharedString::from(format!("expire-at-preset-{id}")))
                    .small()
                    .outline()
                    .label(i18n_expire_at(cx, preset.i18n_key))
                    .on_click(cx.listener(move |this, _, window, cx| this.apply_preset(id, window, cx))),
            );
        }

        v_flex()
            .w_full()
            .gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .items_end()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(Label::new(i18n_expire_at(cx, "date")).text_xs().text_color(muted))
                            .child(DatePicker::new(&self.date_state).small().w(px(180.))),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(Label::new(i18n_expire_at(cx, "time")).text_xs().text_color(muted))
                            .child(TimeField::new(&self.time_state).small().invalid(in_past)),
                    ),
            )
            .child(presets)
            .child(Label::new(preview).text_xs().text_color(preview_color))
    }
}
