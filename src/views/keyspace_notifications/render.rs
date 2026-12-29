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

//! Header, config banner, filter bar, empty state, and message table rendering
//! for [`ZedisKeyspaceNotifications`].

use super::subkey::{
    ENABLE_FLAGS_AKE, ENABLE_FLAGS_AKES, ENABLE_FLAGS_KEA, ENABLE_FLAGS_STRING, active_subkey_flags,
    enable_subkey_flags,
};
use super::table::SourceFilter;
use super::{RING_BUFFER_CAPACITY, ZedisKeyspaceNotifications};
use crate::connection::{Capability, floors};
use crate::helpers::{get_mono_font_family, saves_files};
use crate::states::{ZedisGlobalStore, i18n_common, i18n_keyspace_notifications};
use crate::views::unavailable_chip;
use gpui::{AnyElement, Context, SharedString, Window, div, prelude::*, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, StyledExt, WindowExt,
    alert::Alert,
    button::{Button, ButtonVariants},
    empty::{Empty, EmptyContent, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    h_flex,
    input::Input,
    label::Label,
    table::DataTable,
    tag::Tag,
    tooltip::Tooltip,
    v_flex,
};
use rust_i18n::t;
use zedis_ui::{fitted_table, help_popover, panel_header};

impl ZedisKeyspaceNotifications {
    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let subscribed = self.is_subscribed();
        let subscribing = self.subscribing;
        let paused = self.paused;
        let visible = self.row_count;
        let total = self.total_count;

        let config_banner_has_primary = self.flags_error.is_none()
            && self.notify_flags.is_empty()
            && self.server_state.read(cx).can(Capability::ConfigWrite);

        let action_btn = if subscribed {
            Button::new("ksn-stop")
                .outline()
                .small()
                .label(i18n_keyspace_notifications(cx, "stop"))
                .icon(IconName::CircleX)
                .on_click(cx.listener(|this, _, _w, cx| this.stop_subscribe(cx)))
        } else {
            Button::new("ksn-subscribe")
                .when_else(config_banner_has_primary, |b| b.outline(), |b| b.primary())
                .small()
                .loading(subscribing)
                .disabled(subscribing)
                .label(i18n_keyspace_notifications(cx, "subscribe"))
                .icon(IconName::Play)
                .on_click(cx.listener(|this, _, _w, cx| this.start_subscribe(cx)))
        };

        let count_label: SharedString = if total == 0 {
            SharedString::default()
        } else if visible == total {
            format!("({total}/{RING_BUFFER_CAPACITY})").into()
        } else {
            format!("({visible}/{total} · cap {RING_BUFFER_CAPACITY})").into()
        };

        let rate = self.events_per_sec();
        let rate_label: Option<SharedString> = if subscribed && rate > 0.05 {
            Some(format!("{rate:.1}/s").into())
        } else {
            None
        };

        panel_header()
            .justify_between()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(IconName::Bell))
                    .child(Label::new(i18n_keyspace_notifications(cx, "title")).font_semibold())
                    .child(help_popover(
                        "keyspace-notifications-help",
                        i18n_common(cx, "help_tooltip"),
                        i18n_keyspace_notifications(cx, "help"),
                    ))
                    .child(Label::new(self.title.clone()).text_color(theme.muted_foreground))
                    .child(Label::new(count_label).text_xs().text_color(theme.muted_foreground))
                    .when_some(rate_label, |this, r| {
                        this.child(Label::new(r).text_xs().text_color(if rate > 50.0 {
                            theme.warning
                        } else {
                            theme.muted_foreground
                        }))
                    })
                    .when(paused, |this| {
                        this.child(
                            Label::new(i18n_keyspace_notifications(cx, "paused_badge"))
                                .text_xs()
                                .text_color(theme.yellow),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .when(subscribed, |this| {
                        this.child(
                            Button::new("ksn-pause")
                                .outline()
                                .small()
                                .label(if paused {
                                    i18n_keyspace_notifications(cx, "resume")
                                } else {
                                    i18n_keyspace_notifications(cx, "pause")
                                })
                                .tooltip(i18n_keyspace_notifications(cx, "pause_tooltip"))
                                .on_click(cx.listener(|this, _, _w, cx| this.toggle_pause(cx))),
                        )
                    })
                    .when(saves_files(), |this| {
                        this.child(
                            Button::new("ksn-export")
                                .ghost()
                                .small()
                                .label(i18n_keyspace_notifications(cx, "export"))
                                .tooltip(i18n_keyspace_notifications(cx, "export_tooltip"))
                                .disabled(total == 0)
                                .on_click(cx.listener(|this, _, _w, cx| this.export_csv(cx))),
                        )
                    })
                    .child(action_btn)
                    .child(
                        Button::new("ksn-clear")
                            .ghost()
                            .small()
                            .label(i18n_keyspace_notifications(cx, "clear"))
                            .disabled(total == 0)
                            .on_click(cx.listener(|this, _, _w, cx| this.clear_rows(cx))),
                    ),
            )
    }

    fn render_flags_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(err) = &self.flags_error {
            return Some(
                div()
                    .mx_4()
                    .my_1()
                    .child(Alert::error("ksn-flags-error", err.clone()).small())
                    .into_any_element(),
            );
        }
        if self.notify_flags.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let flags = self.notify_flags.clone();
        let subkey_flags = active_subkey_flags(flags.as_ref());
        let supports_subkey = self.server_state.read(cx).supports(floors::SUBKEY_NOTIFICATIONS);
        let can_write = self.server_state.read(cx).can(Capability::ConfigWrite);
        let subkey_badge = if subkey_flags.is_empty() {
            None
        } else {
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
            let flag_list = subkey_flags
                .iter()
                .map(|c| c.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let label: SharedString = t!(
                "keyspace_notifications.subkey_flags_active",
                flags = flag_list,
                locale = locale
            )
            .to_string()
            .into();
            let tooltip = i18n_keyspace_notifications(cx, "subkey_flags_tooltip");
            Some((label, tooltip))
        };

        Some(
            h_flex()
                .mx_4()
                .my_1()
                .px_3()
                .py_1()
                .gap_2()
                .items_center()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .child(
                    Label::new(i18n_keyspace_notifications(cx, "flags_label"))
                        .text_xs()
                        .text_color(theme.muted_foreground),
                )
                .child(
                    Label::new(flags.clone())
                        .text_xs()
                        .font_family(get_mono_font_family())
                        .text_color(theme.green),
                )
                .when_some(subkey_badge, |this, (badge_label, tooltip)| {
                    this.child(
                        div()
                            .id("ksn-subkey-flags-badge")
                            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                            .child(
                                Tag::secondary()
                                    .small()
                                    .px_2()
                                    .py_0p5()
                                    .child(Label::new(badge_label).text_xs()),
                            ),
                    )
                })
                .child(div().flex_1())
                .when(subkey_flags.is_empty() && supports_subkey && can_write, |this| {
                    let next_flags = enable_subkey_flags(flags.as_ref());
                    this.child(
                        Button::new("ksn-flags-enable-subkey")
                            .outline()
                            .xsmall()
                            .label(i18n_keyspace_notifications(cx, "enable_subkey"))
                            .tooltip(i18n_keyspace_notifications(cx, "enable_subkey_tooltip"))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.enable_notifications(&next_flags, w, cx);
                            })),
                    )
                })
                .child(
                    Button::new("ksn-flags-refresh")
                        .ghost()
                        .xsmall()
                        .label(i18n_keyspace_notifications(cx, "flags_refresh"))
                        .on_click(cx.listener(|this, _, _w, cx| {
                            this.notify_flags_fetched = false;
                            this.refresh_notify_flags(cx);
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_config_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        if self.flags_error.is_some() {
            return None;
        }
        if !self.notify_flags.is_empty() {
            return None;
        }
        let can_write = self.server_state.read(cx).can(Capability::ConfigWrite);
        let config_block = self.server_state.read(cx).blocked_by(Capability::ConfigWrite);
        let supports_subkey = self.server_state.read(cx).supports(floors::SUBKEY_NOTIFICATIONS);
        let actions_row = h_flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .when(can_write, |this| {
                this.child(
                    Button::new("ksn-enable-ake")
                        .primary()
                        .small()
                        .label(i18n_keyspace_notifications(cx, "enable_ake"))
                        .tooltip(i18n_keyspace_notifications(cx, "enable_ake_tooltip"))
                        .on_click(cx.listener(|this, _, w, cx| this.enable_notifications(ENABLE_FLAGS_AKE, w, cx))),
                )
                .when(supports_subkey, |this| {
                    this.child(
                        Button::new("ksn-enable-akes")
                            .outline()
                            .small()
                            .label(i18n_keyspace_notifications(cx, "enable_akes"))
                            .tooltip(i18n_keyspace_notifications(cx, "enable_akes_tooltip"))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.enable_notifications(ENABLE_FLAGS_AKES, w, cx); // spellchecker:disable-line
                            })),
                    )
                })
                .child(
                    Button::new("ksn-enable-kea")
                        .outline()
                        .small()
                        .label(i18n_keyspace_notifications(cx, "enable_kea"))
                        .tooltip(i18n_keyspace_notifications(cx, "enable_kea_tooltip"))
                        .on_click(cx.listener(|this, _, w, cx| this.enable_notifications(ENABLE_FLAGS_KEA, w, cx))),
                )
                .child(
                    Button::new("ksn-enable-str")
                        .outline()
                        .small()
                        .label(i18n_keyspace_notifications(cx, "enable_string"))
                        .tooltip(i18n_keyspace_notifications(cx, "enable_string_tooltip"))
                        .on_click(cx.listener(|this, _, w, cx| this.enable_notifications(ENABLE_FLAGS_STRING, w, cx))),
                )
            })
            .when(!can_write, |this| match config_block {
                // The server, not the access mode, forbids it.
                Some((command, status)) => this.child(unavailable_chip(cx, command, status)),
                None => this.child(
                    Label::new(i18n_keyspace_notifications(cx, "enable_readonly"))
                        .text_xs()
                        .text_color(theme.muted_foreground),
                ),
            });
        Some(
            v_flex()
                .mx_4()
                .my_2()
                .gap_2()
                .child(
                    Alert::warning(
                        "ksn-disabled-banner",
                        i18n_keyspace_notifications(cx, "banner_disabled"),
                    )
                    .small(),
                )
                .child(actions_row)
                .into_any_element(),
        )
    }

    fn render_subscribe_error(&self, _cx: &mut Context<Self>) -> Option<AnyElement> {
        let err = self.subscribe_error.as_ref()?;
        Some(
            div()
                .mx_4()
                .my_1()
                .child(Alert::error("ksn-subscribe-error", err.clone()).small())
                .into_any_element(),
        )
    }

    fn render_filter_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let event_chips = self.event_chip_list(cx);
        let db_chips = self.db_chip_list(cx);

        let chips: Vec<AnyElement> = event_chips
            .iter()
            .enumerate()
            .map(|(i, event)| {
                let event_owned = event.clone();
                // Only highlight chips when an *explicit* filter is active.
                let active = match &self.selected_events {
                    None => false,
                    Some(set) => set.contains(event.as_str()),
                };
                Button::new(("ksn-chip", i as u32))
                    .xsmall()
                    .outline()
                    .selected(active)
                    .label(event.as_str())
                    .on_click(cx.listener(move |this, _, _w, cx| {
                        this.toggle_event_chip(&event_owned, cx);
                    }))
                    .into_any_element()
            })
            .collect();

        let db_btns: Vec<AnyElement> = db_chips
            .iter()
            .enumerate()
            .map(|(i, db)| {
                let db = *db;
                let active = match &self.selected_dbs {
                    None => false,
                    Some(set) => set.contains(&db),
                };
                Button::new(("ksn-db", i as u32))
                    .xsmall()
                    .outline()
                    .selected(active)
                    .label(db.to_string())
                    .on_click(cx.listener(move |this, _, _w, cx| this.toggle_db_chip(db, cx)))
                    .into_any_element()
            })
            .collect();

        v_flex()
            .w_full()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .child(
                        Label::new(i18n_keyspace_notifications(cx, "filter_event_types"))
                            .text_xs()
                            .text_color(theme.muted_foreground),
                    )
                    .child({
                        let active = self.selected_events.is_none();
                        Button::new("ksn-chip-all")
                            .xsmall()
                            .outline()
                            .selected(active)
                            .label(i18n_keyspace_notifications(cx, "filter_event_all"))
                            .on_click(cx.listener(|this, _, _w, cx| this.reset_event_filter(cx)))
                    })
                    .children(chips),
            )
            .when(!db_chips.is_empty(), |this| {
                this.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(
                            Label::new(i18n_keyspace_notifications(cx, "filter_db"))
                                .text_xs()
                                .text_color(theme.muted_foreground),
                        )
                        .child({
                            let active = self.selected_dbs.is_none();
                            Button::new("ksn-db-all")
                                .xsmall()
                                .outline()
                                .selected(active)
                                .label(i18n_keyspace_notifications(cx, "filter_event_all"))
                                .on_click(cx.listener(|this, _, _w, cx| this.reset_db_filter(cx)))
                        })
                        .children(db_btns),
                )
            })
            .child(self.render_source_filter_row(cx))
    }

    fn render_source_filter_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let source_filter = self.source_filter;
        h_flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .child(
                Label::new(i18n_keyspace_notifications(cx, "filter_source"))
                    .text_xs()
                    .text_color(muted),
            )
            .child(
                Button::new("ksn-src-both")
                    .outline()
                    .selected(matches!(source_filter, SourceFilter::All))
                    .label(i18n_keyspace_notifications(cx, "source_all"))
                    .on_click(cx.listener(|this, _, _w, cx| this.set_source_filter(SourceFilter::All, cx))),
            )
            .child(
                Button::new("ksn-src-ke")
                    .outline()
                    .selected(matches!(source_filter, SourceFilter::KeyeventOnly))
                    .label(i18n_keyspace_notifications(cx, "source_keyevent"))
                    .on_click(cx.listener(|this, _, _w, cx| this.set_source_filter(SourceFilter::KeyeventOnly, cx))),
            )
            .child(
                Button::new("ksn-src-ks")
                    .outline()
                    .selected(matches!(source_filter, SourceFilter::KeyspaceOnly))
                    .label(i18n_keyspace_notifications(cx, "source_keyspace"))
                    .on_click(cx.listener(|this, _, _w, cx| this.set_source_filter(SourceFilter::KeyspaceOnly, cx))),
            )
            .child(
                Button::new("ksn-src-subkey")
                    .outline()
                    .selected(matches!(source_filter, SourceFilter::SubkeyOnly))
                    .label(i18n_keyspace_notifications(cx, "source_subkey"))
                    .on_click(cx.listener(|this, _, _w, cx| this.set_source_filter(SourceFilter::SubkeyOnly, cx))),
            )
            .child(div().w(px(12.)))
            .child(
                Label::new(i18n_keyspace_notifications(cx, "filter_key_pattern"))
                    .text_xs()
                    .text_color(muted),
            )
            // Wide enough for the placeholder, which names an example.
            .child(div().w(px(300.)).child(Input::new(&self.key_filter_input)))
    }

    fn render_empty_state(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let is_unsubscribed = !self.is_subscribed() && !self.subscribing;
        let is_filtered = self.selected_events.is_some()
            || self.selected_dbs.is_some()
            || !self.key_filter.is_empty()
            || !matches!(self.source_filter, SourceFilter::All);
        let msg = if is_unsubscribed {
            if self.notify_flags.is_empty() && self.flags_error.is_none() {
                i18n_keyspace_notifications(cx, "empty_enable_or_subscribe")
            } else {
                i18n_keyspace_notifications(cx, "empty_subscribe")
            }
        } else if self.paused {
            i18n_keyspace_notifications(cx, "empty_paused")
        } else if is_filtered {
            i18n_keyspace_notifications(cx, "empty_filtered")
        } else {
            i18n_keyspace_notifications(cx, "empty_waiting")
        };

        let cta = if is_unsubscribed {
            Some(
                Button::new("ksn-empty-subscribe")
                    .outline()
                    .small()
                    .icon(IconName::Play)
                    .label(i18n_keyspace_notifications(cx, "subscribe"))
                    .on_click(cx.listener(|this, _, _w, cx| this.start_subscribe(cx))),
            )
        } else if self.paused {
            Some(
                Button::new("ksn-empty-resume")
                    .outline()
                    .small()
                    .label(i18n_keyspace_notifications(cx, "resume"))
                    .on_click(cx.listener(|this, _, _w, cx| {
                        this.paused = false;
                        cx.notify();
                    })),
            )
        } else if is_filtered {
            Some(
                Button::new("ksn-empty-clear-filters")
                    .outline()
                    .small()
                    .label(i18n_common(cx, "clear"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.selected_events = None;
                        this.selected_dbs = None;
                        this.key_filter.clear();
                        this.prefix_filter = None;
                        this.source_filter = SourceFilter::All;
                        this.key_filter_input.update(cx, |s, cx| s.set_value("", window, cx));
                        this.apply_filter_now(cx);
                    })),
            )
        } else {
            None
        };

        let mut empty = Empty::new().size_full().header(
            EmptyHeader::new()
                .media(
                    EmptyMedia::new()
                        .with_variant(EmptyMediaVariant::Icon)
                        .child(Icon::new(IconName::Inbox)),
                )
                .title(
                    EmptyTitle::new().child(
                        Label::new(msg)
                            .text_sm()
                            .text_color(muted)
                            .text_center()
                            .whitespace_normal(),
                    ),
                ),
        );
        if let Some(button) = cta {
            empty = empty.content(EmptyContent::new().child(button));
        }
        empty.into_any_element()
    }

    fn render_message_table(&self) -> impl IntoElement {
        div()
            .flex_1()
            .w_full()
            .min_h_0()
            .font_family(get_mono_font_family())
            .child(fitted_table(
                &self.table_state,
                DataTable::new(&self.table_state)
                    .bordered(false)
                    .scrollbar_visible(true, true),
            ))
    }
}

impl Render for ZedisKeyspaceNotifications {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.apply_pending_prefix(window, cx);
        if let Some(notification) = self.pending_notification.take() {
            window.push_notification(notification, cx);
        }
        if !self.notify_flags_fetched {
            self.refresh_notify_flags(cx);
        }

        let show_empty = self.row_count == 0;

        let mut body = v_flex().size_full();
        body = body.child(self.render_header(cx));
        if let Some(banner) = self.render_config_banner(cx) {
            body = body.child(banner);
        }
        if let Some(status) = self.render_flags_status(cx) {
            body = body.child(status);
        }
        if let Some(err) = self.render_subscribe_error(cx) {
            body = body.child(err);
        }
        body = body.child(self.render_filter_bar(cx));
        if show_empty {
            body = body.child(self.render_empty_state(cx));
        } else {
            body = body.child(self.render_message_table());
        }
        body.into_any_element()
    }
}
