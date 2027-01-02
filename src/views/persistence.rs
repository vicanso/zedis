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

//! Persistence management panel.
//!
//! Surfaces the RDB/AOF state pulled from `INFO persistence`, a read-only
//! summary of the relevant `CONFIG` knobs, and (on cluster) a per-master
//! table. Actions (`BGSAVE` / `BGREWRITEAOF`) are gated by:
//!   * `Capability::PersistenceWrite` (safe / strict RO);
//!   * Redis still loading from disk;
//!   * a fork already running (shows elapsed seconds).
//!
//! Confirm dialogs go through `escalate_dangerous_body` so PROD-tagged
//! servers get the escalated warning.

use crate::connection::{Capability, ServerDb, config_get_named, floors, get_server};
use crate::helpers::{format_duration, format_unix_secs, get_mono_font_family, unix_ts};
use crate::states::{
    PersistenceNodeSnapshot, RedisMetrics, ServerEvent, ServerView, ZedisGlobalStore, ZedisServerState,
    dialog_button_props, escalate_dangerous_body, i18n_common, i18n_persistence,
};
use crate::views::unavailable_chip;
use gpui::{Entity, SharedString, Subscription, Task, Window, div, prelude::*, rems};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable, StyledExt, WindowExt,
    alert::Alert,
    button::{Button, ButtonVariants},
    description_list::DescriptionList,
    h_flex,
    label::Label,
    notification::Notification,
    scroll::ScrollableElement,
    v_flex,
};
use std::time::Duration;
use zedis_ui::{ZedisDialog, ZedisSkeletonLoading, panel_header};

/// Soft staleness threshold for the "snapshot is old" info banner.
const STALE_SAVE_SECS: i64 = 6 * 3600;

/// Labels + state for a BGSAVE / BGREWRITEAOF action card.
struct PersistenceActionCard {
    id: &'static str,
    title_key: &'static str,
    description_key: &'static str,
    button_label_key: &'static str,
    in_progress_label_key: &'static str,
    in_progress: bool,
    in_progress_elapsed_sec: i64,
    can_write: bool,
    loading: bool,
    /// A cancel beside the running action, where the server has one
    /// (`BGSAVE CANCEL`, Valkey 8.1+): `None` hides it.
    cancel_id: &'static str,
    cancel_label_key: Option<&'static str>,
}

/// What the cancel button does; boxed so a card without one passes `None`.
type CancelHandler = Box<dyn Fn(&mut ZedisPersistence, &mut Window, &mut Context<ZedisPersistence>) + 'static>;

/// Read-only CONFIG subset shown under the status cards.
#[derive(Debug, Clone, Default)]
struct PersistenceConfig {
    save: String,
    appendonly: String,
    appendfsync: String,
    auto_aof_rewrite_percentage: String,
    auto_aof_rewrite_min_size: String,
    dir: String,
    dbfilename: String,
    appendfilename: String,
    /// True when CONFIG GET failed (e.g. managed cloud NOPERM).
    unavailable: bool,
}

pub struct ZedisPersistence {
    title: SharedString,
    server_state: Entity<ZedisServerState>,
    config: Option<PersistenceConfig>,
    /// Previous in-progress flags — used to fire completion toasts when
    /// a fork transitions 1 → 0 between INFO polls.
    prev_rdb_bgsave: bool,
    /// A `BGSAVE CANCEL` was just sent: the next "no longer in progress"
    /// is that, not a snapshot finishing — Valkey reports the cancelled
    /// save's status as `ok`, so the transition alone cannot tell.
    bgsave_cancelled: bool,
    prev_aof_rewrite: bool,
    pending_notification: Option<Notification>,
    #[cfg(test)]
    test_metrics: Option<(RedisMetrics, Vec<PersistenceNodeSnapshot>)>,
    _config_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// `name - type(masters)`: the count of masters.
fn persistence_title(state: &ZedisServerState) -> SharedString {
    let name = get_server(state.server_id())
        .map(|s| s.name)
        .unwrap_or_else(|_| "--".to_string());
    format!(
        "{name} - {}({})",
        state.nodes_description().server_type,
        state.nodes().0
    )
    .into()
}

impl ZedisPersistence {
    pub fn new(server_state: Entity<ZedisServerState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = server_state.read(cx);
        let title = persistence_title(state);

        let metrics = state.redis_info().map(|i| i.metrics);
        let prev_rdb = metrics.is_some_and(|m| m.rdb_bgsave_in_progress);
        let prev_aof = metrics.is_some_and(|m| m.aof_rewrite_in_progress);

        let mut this = Self {
            title,
            server_state: server_state.clone(),
            config: None,
            prev_rdb_bgsave: prev_rdb,
            bgsave_cancelled: false,
            prev_aof_rewrite: prev_aof,
            pending_notification: None,
            #[cfg(test)]
            test_metrics: None,
            _config_task: None,
            _subscriptions: Vec::new(),
        };

        this._subscriptions
            .push(cx.subscribe(&server_state, |this, state, event, cx| match event {
                ServerEvent::ServerRedisInfoUpdated => {
                    this.detect_completion(&state, cx);
                    cx.notify();
                }
                // The topology lands after the switch: the title follows it
                // there too, or it kept the `(0)` it had at the switch.
                ServerEvent::ServerInfoUpdated => {
                    this.title = persistence_title(state.read(cx));
                    cx.notify();
                }
                ServerEvent::ServerSelected(_) => {
                    this.title = persistence_title(state.read(cx));
                    this.config = None;
                    this.prev_rdb_bgsave = false;
                    this.prev_aof_rewrite = false;
                    this.fetch_config(cx);
                    cx.notify();
                }
                _ => {}
            }));

        this.fetch_config(cx);
        this
    }

    fn metrics(&self, cx: &Context<Self>) -> Option<RedisMetrics> {
        #[cfg(test)]
        if let Some((m, _)) = &self.test_metrics {
            return Some(*m);
        }
        self.server_state.read(cx).redis_info().map(|i| i.metrics)
    }

    fn persistence_nodes(&self, cx: &Context<Self>) -> Vec<PersistenceNodeSnapshot> {
        #[cfg(test)]
        if let Some((_, nodes)) = &self.test_metrics {
            return nodes.clone();
        }
        self.server_state
            .read(cx)
            .redis_info()
            .map(|i| i.persistence_nodes.clone())
            .unwrap_or_default()
    }

    fn can_write(&self, cx: &Context<Self>) -> bool {
        self.server_state.read(cx).can(Capability::PersistenceWrite)
    }

    fn detect_completion(&mut self, state: &Entity<ZedisServerState>, cx: &mut Context<Self>) {
        let Some(m) = state.read(cx).redis_info().map(|i| i.metrics) else {
            return;
        };
        if self.prev_rdb_bgsave && !m.rdb_bgsave_in_progress && self.bgsave_cancelled {
            // The cancel's own notification said what happened.
            self.bgsave_cancelled = false;
        } else if self.prev_rdb_bgsave && !m.rdb_bgsave_in_progress {
            let msg = if m.rdb_last_bgsave_success {
                i18n_persistence(cx, "bgsave_finished_ok")
            } else {
                i18n_persistence(cx, "bgsave_finished_fail")
            };
            self.pending_notification = Some(if m.rdb_last_bgsave_success {
                Notification::success(msg)
            } else {
                Notification::error(msg)
            });
        }
        if self.prev_aof_rewrite && !m.aof_rewrite_in_progress {
            let msg = if m.aof_last_bgrewrite_success {
                i18n_persistence(cx, "bgrewriteaof_finished_ok")
            } else {
                i18n_persistence(cx, "bgrewriteaof_finished_fail")
            };
            self.pending_notification = Some(if m.aof_last_bgrewrite_success {
                Notification::success(msg)
            } else {
                Notification::error(msg)
            });
        }
        self.prev_rdb_bgsave = m.rdb_bgsave_in_progress;
        self.prev_aof_rewrite = m.aof_rewrite_in_progress;
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.server_state.update(cx, |state, cx| {
            state.refresh_redis_info(cx);
        });
        self.fetch_config(cx);
    }

    fn fetch_config(&mut self, cx: &mut Context<Self>) {
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        if server_id.is_empty() {
            return;
        }
        self._config_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let keys = [
                    "save",
                    "appendonly",
                    "appendfsync",
                    "auto-aof-rewrite-percentage",
                    "auto-aof-rewrite-min-size",
                    "dir",
                    "dbfilename",
                    "appendfilename",
                ];
                let mut cfg = PersistenceConfig::default();
                let mut any_ok = false;
                let values = config_get_named(&ServerDb::new(server_id, db), &keys).await?;
                for (key, value) in keys.into_iter().zip(values) {
                    // `None`: NOPERM / blocked / unknown — the panel is marked
                    // unavailable only if nothing at all could be read.
                    let Some(val) = value else { continue };
                    any_ok = true;
                    match key {
                        "save" => cfg.save = val,
                        "appendonly" => cfg.appendonly = val,
                        "appendfsync" => cfg.appendfsync = val,
                        "auto-aof-rewrite-percentage" => cfg.auto_aof_rewrite_percentage = val,
                        "auto-aof-rewrite-min-size" => cfg.auto_aof_rewrite_min_size = val,
                        "dir" => cfg.dir = val,
                        "dbfilename" => cfg.dbfilename = val,
                        "appendfilename" => cfg.appendfilename = val,
                        _ => {}
                    }
                }
                if !any_ok {
                    cfg.unavailable = true;
                }
                Ok::<_, crate::error::Error>(cfg)
            });
            if let Ok(cfg) = task.await {
                let _ = handle.update(cx, |this, cx| {
                    this.config = Some(cfg);
                    cx.notify();
                });
            }
        }));
    }

    // ── Header ─────────────────────────────────────────────────────────
    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        panel_header()
            .justify_between()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Label::new(i18n_persistence(cx, "title")).font_semibold())
                    .child(Label::new(self.title.clone()).text_color(theme.muted_foreground)),
            )
            .child(
                Button::new("persistence-refresh")
                    .outline()
                    .small()
                    .icon(Icon::new(IconName::RotateCw))
                    .tooltip(i18n_persistence(cx, "refresh_tooltip"))
                    .on_click(cx.listener(|this, _, _w, cx| this.refresh(cx))),
            )
    }

    // ── Banners ────────────────────────────────────────────────────────
    fn render_loading_banner(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .mx_4()
            .my_2()
            .child(Alert::warning("persistence-loading-banner", i18n_persistence(cx, "loading_state")).small())
    }

    fn render_failure_banner(&self, message: SharedString, _cx: &mut Context<Self>) -> impl IntoElement {
        let id = SharedString::from(format!("persistence-failure-{message}"));
        div().mx_4().my_2().child(Alert::error(id, message).small())
    }

    fn render_stale_banner(&self, m: &RedisMetrics, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if m.rdb_last_save_time <= 0 {
            return None;
        }
        let age = unix_ts().saturating_sub(m.rdb_last_save_time);
        if age < STALE_SAVE_SECS {
            return None;
        }
        let dur = format_duration(Duration::from_secs(age.max(0) as u64));
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let msg: SharedString = rust_i18n::t!("persistence.stale_banner", age = dur, locale = locale)
            .to_string()
            .into();
        Some(
            div()
                .mx_4()
                .my_2()
                .child(Alert::warning("persistence-stale-banner", msg).small()),
        )
    }

    // ── Status cards ───────────────────────────────────────────────────
    fn render_stat_card(
        &self,
        cx: &mut Context<Self>,
        label: SharedString,
        value: SharedString,
        hint: Option<SharedString>,
        accent: Option<gpui::Hsla>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let value_color = accent.unwrap_or(theme.foreground);
        let id = SharedString::from(format!("persistence-stat-{label}"));
        v_flex()
            .id(id)
            .flex_1()
            .min_w(rems(11.25))
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_lg)
            .p_4()
            .gap_1()
            .child(Label::new(label).text_sm().text_color(theme.muted_foreground))
            .child(Label::new(value).font_semibold().text_color(value_color))
            .when_some(hint, |this, h| {
                this.child(Label::new(h).text_xs().text_color(theme.muted_foreground))
            })
    }

    fn render_last_save_card(&self, m: &RedisMetrics, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (value, accent) = if m.rdb_last_save_time <= 0 {
            (i18n_persistence(cx, "state_never"), Some(theme.muted_foreground))
        } else {
            let elapsed = unix_ts().saturating_sub(m.rdb_last_save_time).max(0) as u64;
            let value: SharedString = if elapsed < 5 {
                i18n_persistence(cx, "state_now")
            } else {
                let dur = format_duration(Duration::from_secs(elapsed));
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                rust_i18n::t!("persistence.state_ago", ago = dur, locale = locale)
                    .to_string()
                    .into()
            };
            (value, None)
        };

        // Hint: absolute time · last duration · ok/failed
        let mut parts: Vec<String> = Vec::new();
        if m.rdb_last_save_time > 0 {
            parts.push(format_unix_local(m.rdb_last_save_time));
        }
        if m.rdb_last_bgsave_time_sec >= 0 {
            let dur = format_duration(Duration::from_secs(m.rdb_last_bgsave_time_sec as u64));
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
            parts.push(rust_i18n::t!("persistence.last_duration", duration = dur, locale = locale).to_string());
        }
        parts.push(
            if m.rdb_last_bgsave_success {
                i18n_persistence(cx, "state_ok")
            } else {
                i18n_persistence(cx, "state_failed")
            }
            .to_string(),
        );
        let hint: SharedString = parts.join(" · ").into();

        self.render_stat_card(cx, i18n_persistence(cx, "card_last_save"), value, Some(hint), accent)
    }

    fn render_changes_card(&self, m: &RedisMetrics, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let accent = if m.rdb_changes_since_last_save > 0 {
            Some(theme.warning)
        } else {
            None
        };
        let hint = if m.rdb_changes_since_last_save == 0 {
            i18n_persistence(cx, "changes_clean")
        } else {
            i18n_persistence(cx, "changes_pending")
        };
        self.render_stat_card(
            cx,
            i18n_persistence(cx, "card_changes"),
            m.rdb_changes_since_last_save.to_string().into(),
            Some(hint),
            accent,
        )
    }

    fn render_aof_status_card(&self, m: &RedisMetrics, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (value, accent, hint) = if m.aof_enabled {
            (
                i18n_persistence(cx, "aof_enabled"),
                None,
                Some(i18n_persistence(cx, "aof_enabled_hint")),
            )
        } else {
            (
                i18n_persistence(cx, "aof_disabled"),
                Some(theme.muted_foreground),
                Some(i18n_persistence(cx, "aof_disabled_hint")),
            )
        };
        self.render_stat_card(cx, i18n_persistence(cx, "card_aof_status"), value, hint, accent)
    }

    fn render_aof_size_card(&self, m: &RedisMetrics, cx: &mut Context<Self>) -> impl IntoElement {
        let current = humansize::format_size(
            m.aof_current_size,
            humansize::FormatSizeOptions::default().decimal_places(1),
        );
        let mut hint_parts: Vec<String> = Vec::new();
        if m.aof_base_size == 0 {
            hint_parts.push(i18n_persistence(cx, "aof_no_baseline").to_string());
        } else {
            let ratio = m.aof_current_size as f64 / m.aof_base_size as f64;
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
            hint_parts.push(
                rust_i18n::t!(
                    "persistence.aof_growth",
                    ratio = format!("{:.2}", ratio),
                    locale = locale
                )
                .to_string(),
            );
        }
        if m.aof_last_rewrite_time_sec >= 0 {
            let dur = format_duration(Duration::from_secs(m.aof_last_rewrite_time_sec as u64));
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
            hint_parts.push(rust_i18n::t!("persistence.last_duration", duration = dur, locale = locale).to_string());
        }
        let hint: SharedString = hint_parts.join(" · ").into();
        self.render_stat_card(
            cx,
            i18n_persistence(cx, "card_aof_size"),
            current.into(),
            Some(hint),
            None,
        )
    }

    fn render_stat_grid(&self, m: &RedisMetrics, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .px_4()
            .gap_2()
            .flex_wrap()
            .items_stretch()
            .child(self.render_last_save_card(m, cx))
            .child(self.render_changes_card(m, cx))
            .child(self.render_aof_status_card(m, cx))
            .when(m.aof_enabled, |this| this.child(self.render_aof_size_card(m, cx)))
    }

    // ── Policy / path summary ──────────────────────────────────────────
    fn render_policy_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let Some(cfg) = self.config.as_ref() else {
            return div()
                .px_4()
                .child(
                    Label::new(i18n_persistence(cx, "policy_loading"))
                        .text_xs()
                        .text_color(theme.muted_foreground),
                )
                .into_any_element();
        };
        if cfg.unavailable {
            return div()
                .px_4()
                .child(
                    Label::new(i18n_persistence(cx, "policy_unavailable"))
                        .text_xs()
                        .text_color(theme.muted_foreground),
                )
                .into_any_element();
        }

        let save_display = if cfg.save.trim().is_empty() {
            i18n_persistence(cx, "save_disabled").to_string()
        } else {
            // Redis stores as "900 1 300 10 60 10000" — group into pairs for readability.
            format_save_policy(&cfg.save)
        };

        let path_display = {
            let dir = if cfg.dir.is_empty() { "—" } else { cfg.dir.as_str() };
            let rdb = if cfg.dbfilename.is_empty() {
                "dump.rdb"
            } else {
                cfg.dbfilename.as_str()
            };
            if cfg.appendonly == "yes" {
                let aof = if cfg.appendfilename.is_empty() {
                    "appendonly.aof"
                } else {
                    cfg.appendfilename.as_str()
                };
                format!("{dir}/{rdb} · {aof}")
            } else {
                format!("{dir}/{rdb}")
            }
        };

        let aof_line = if cfg.appendonly == "yes" {
            format!(
                "appendonly=yes · fsync={} · auto-rewrite {}% / {}",
                if cfg.appendfsync.is_empty() {
                    "—"
                } else {
                    cfg.appendfsync.as_str()
                },
                if cfg.auto_aof_rewrite_percentage.is_empty() {
                    "—"
                } else {
                    cfg.auto_aof_rewrite_percentage.as_str()
                },
                if cfg.auto_aof_rewrite_min_size.is_empty() {
                    "—"
                } else {
                    cfg.auto_aof_rewrite_min_size.as_str()
                },
            )
        } else {
            i18n_persistence(cx, "aof_disabled_hint").to_string()
        };

        v_flex()
            .px_4()
            .gap_2()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(Label::new(i18n_persistence(cx, "policy_title")).font_semibold())
                    .child(div().flex_1())
                    .child(
                        Button::new("persistence-open-config")
                            .ghost()
                            .small()
                            .label(i18n_persistence(cx, "open_config"))
                            .on_click(|_, _w, cx| {
                                cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                                    store.update(cx, |state, cx| state.go_to_view(ServerView::Config, cx));
                                });
                            }),
                    ),
            )
            .child({
                let mono = get_mono_font_family();
                v_flex()
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius_lg)
                    .p_3()
                    .child(
                        DescriptionList::horizontal()
                            .columns(1)
                            .bordered(false)
                            .small()
                            .label_width(rems(5.5))
                            .item(
                                Label::new(i18n_persistence(cx, "policy_save"))
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .into_any_element(),
                                Label::new(save_display)
                                    .text_xs()
                                    .font_family(mono.clone())
                                    .text_color(theme.foreground)
                                    .into_any_element(),
                                1,
                            )
                            .item(
                                Label::new(i18n_persistence(cx, "policy_aof"))
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .into_any_element(),
                                Label::new(aof_line)
                                    .text_xs()
                                    .font_family(mono.clone())
                                    .text_color(theme.foreground)
                                    .into_any_element(),
                                1,
                            )
                            .item(
                                Label::new(i18n_persistence(cx, "policy_path"))
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .into_any_element(),
                                Label::new(path_display)
                                    .text_xs()
                                    .font_family(mono)
                                    .text_color(theme.foreground)
                                    .into_any_element(),
                                1,
                            ),
                    )
            })
            .into_any_element()
    }

    // ── Cluster per-node table ─────────────────────────────────────────
    fn render_nodes_table(&self, nodes: &[PersistenceNodeSnapshot], cx: &mut Context<Self>) -> impl IntoElement {
        const LAST_SAVE_COL_REMS: f32 = 8.75;
        const CHANGES_COL_REMS: f32 = 5.625;
        const STATUS_COL_REMS: f32 = 7.5;
        const AOF_COL_REMS: f32 = 6.25;

        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let mut rows: Vec<gpui::AnyElement> = Vec::with_capacity(nodes.len() + 1);
        rows.push(
            h_flex()
                .px_2()
                .py_1()
                .gap_2()
                .child(
                    div().flex_1().min_w(rems(10.0)).overflow_hidden().child(
                        Label::new(i18n_persistence(cx, "node_col_addr"))
                            .text_xs()
                            .text_color(muted)
                            .truncate(),
                    ),
                )
                .child(
                    Label::new(i18n_persistence(cx, "node_col_last_save"))
                        .text_xs()
                        .text_color(muted)
                        .w(rems(LAST_SAVE_COL_REMS)),
                )
                .child(
                    Label::new(i18n_persistence(cx, "node_col_changes"))
                        .text_xs()
                        .text_color(muted)
                        .w(rems(CHANGES_COL_REMS)),
                )
                .child(
                    Label::new(i18n_persistence(cx, "node_col_status"))
                        .text_xs()
                        .text_color(muted)
                        .w(rems(STATUS_COL_REMS)),
                )
                .child(
                    Label::new(i18n_persistence(cx, "node_col_aof"))
                        .text_xs()
                        .text_color(muted)
                        .w(rems(AOF_COL_REMS)),
                )
                .into_any_element(),
        );
        for (ix, n) in nodes.iter().enumerate() {
            let last = if n.rdb_last_save_time <= 0 {
                i18n_persistence(cx, "state_never").to_string()
            } else {
                let elapsed = unix_ts().saturating_sub(n.rdb_last_save_time).max(0) as u64;
                let duration = format_duration(Duration::from_secs(elapsed));
                rust_i18n::t!("persistence.duration_ago", duration = duration, locale = &locale).to_string()
            };
            let status = if n.rdb_bgsave_in_progress {
                i18n_persistence(cx, "bgsave_in_progress").to_string()
            } else if n.rdb_last_bgsave_success {
                i18n_persistence(cx, "state_ok").to_string()
            } else {
                i18n_persistence(cx, "state_failed").to_string()
            };
            let status_color = if n.rdb_bgsave_in_progress {
                theme.warning
            } else if n.rdb_last_bgsave_success {
                theme.green
            } else {
                theme.danger
            };
            let aof = if !n.aof_enabled {
                i18n_persistence(cx, "aof_disabled").to_string()
            } else if n.aof_rewrite_in_progress {
                i18n_persistence(cx, "bgrewriteaof_in_progress").to_string()
            } else {
                humansize::format_size(
                    n.aof_current_size,
                    humansize::FormatSizeOptions::default().decimal_places(1),
                )
            };
            rows.push(
                h_flex()
                    .id(("persistence-node", ix))
                    .px_2()
                    .py_1()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div().flex_1().min_w(rems(10.0)).overflow_hidden().child(
                            Label::new(n.label.clone())
                                .text_xs()
                                .font_family(get_mono_font_family())
                                .truncate(),
                        ),
                    )
                    .child(Label::new(last).text_xs().w(rems(LAST_SAVE_COL_REMS)))
                    .child(
                        Label::new(n.rdb_changes_since_last_save.to_string())
                            .text_xs()
                            .w(rems(CHANGES_COL_REMS)),
                    )
                    .child(
                        Label::new(status)
                            .text_xs()
                            .text_color(status_color)
                            .w(rems(STATUS_COL_REMS)),
                    )
                    .child(Label::new(aof).text_xs().w(rems(AOF_COL_REMS)))
                    .into_any_element(),
            );
        }
        v_flex()
            .px_4()
            .gap_2()
            .child(Label::new(i18n_persistence(cx, "nodes_title")).font_semibold())
            .child(
                v_flex()
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius_lg)
                    .overflow_hidden()
                    .children(rows),
            )
    }

    // ── Action cards ───────────────────────────────────────────────────
    fn render_action_card(
        &self,
        cx: &mut Context<Self>,
        card: PersistenceActionCard,
        on_click: impl Fn(&mut ZedisPersistence, &mut Window, &mut Context<ZedisPersistence>) + 'static,
        on_cancel: Option<CancelHandler>,
    ) -> impl IntoElement {
        let PersistenceActionCard {
            id,
            title_key,
            description_key,
            button_label_key,
            in_progress_label_key,
            in_progress,
            in_progress_elapsed_sec,
            can_write,
            loading,
            cancel_id,
            cancel_label_key,
        } = card;
        let theme = cx.theme();
        let disabled = !can_write || loading || in_progress;
        // Only while the action runs, and only where the server can stop it.
        let cancel_button = match (cancel_label_key, on_cancel) {
            (Some(key), Some(handler)) if in_progress && can_write && !loading => Some(
                Button::new(cancel_id)
                    .outline()
                    .small()
                    .label(i18n_persistence(cx, key))
                    .tooltip(i18n_persistence(cx, "bgsave_cancel_tooltip"))
                    .on_click(cx.listener(move |this, _, window, cx| handler(this, window, cx))),
            ),
            _ => None,
        };

        let tooltip: Option<SharedString> = if !can_write {
            Some(i18n_persistence(cx, "readonly_tooltip"))
        } else if loading {
            Some(i18n_persistence(cx, "loading_tooltip"))
        } else if in_progress {
            Some(i18n_persistence(cx, "in_progress_tooltip"))
        } else {
            None
        };

        let (button_label, status_line) = if in_progress {
            let dur = format_duration(Duration::from_secs(in_progress_elapsed_sec.max(0) as u64));
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
            let status = rust_i18n::t!("persistence.elapsed_running", elapsed = dur, locale = locale).to_string();
            (i18n_persistence(cx, in_progress_label_key), Some(status))
        } else {
            (i18n_persistence(cx, button_label_key), None)
        };

        v_flex()
            .id(SharedString::from(format!("persistence-action-{id}")))
            .flex_1()
            .min_w(rems(17.5))
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_lg)
            .p_4()
            .gap_2()
            .child(Label::new(i18n_persistence(cx, title_key)).font_semibold())
            .child(
                Label::new(i18n_persistence(cx, description_key))
                    .text_sm()
                    .text_color(theme.muted_foreground),
            )
            .child(
                h_flex()
                    .pt_2()
                    .gap_2()
                    .items_center()
                    .child({
                        let mut btn = Button::new(id).outline().small().label(button_label);
                        if disabled {
                            btn = btn.disabled(true);
                        } else {
                            btn = btn.on_click(cx.listener(move |this, _, window, cx| {
                                on_click(this, window, cx);
                            }));
                        }
                        if let Some(t) = tooltip {
                            btn = btn.tooltip(t);
                        }
                        btn
                    })
                    .when_some(cancel_button, |this, button| this.child(button))
                    .when_some(status_line, |this, s| {
                        this.child(Label::new(s).text_sm().text_color(theme.muted_foreground))
                    }),
            )
    }

    fn render_bgsave_card(&self, m: &RedisMetrics, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_action_card(
            cx,
            PersistenceActionCard {
                id: "persistence-bgsave",
                title_key: "bgsave_title",
                description_key: "bgsave_description",
                button_label_key: "bgsave_button",
                in_progress_label_key: "bgsave_in_progress",
                in_progress: m.rdb_bgsave_in_progress,
                in_progress_elapsed_sec: m.rdb_current_bgsave_time_sec,
                can_write: self.can_write(cx),
                loading: m.loading,
                cancel_id: "persistence-bgsave-cancel",
                cancel_label_key: self
                    .server_state
                    .read(cx)
                    .supports(floors::BGSAVE_CANCEL)
                    .then_some("bgsave_cancel_button"),
            },
            Self::open_bgsave_dialog,
            Some(Box::new(
                |this: &mut ZedisPersistence, _window: &mut Window, cx: &mut Context<ZedisPersistence>| {
                    this.bgsave_cancelled = true;
                    this.server_state.update(cx, |state, cx| state.bgsave_cancel(cx));
                },
            )),
        )
    }

    fn render_bgrewriteaof_card(&self, m: &RedisMetrics, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_action_card(
            cx,
            PersistenceActionCard {
                id: "persistence-bgrewriteaof",
                title_key: "bgrewriteaof_title",
                description_key: "bgrewriteaof_description",
                button_label_key: "bgrewriteaof_button",
                in_progress_label_key: "bgrewriteaof_in_progress",
                in_progress: m.aof_rewrite_in_progress,
                in_progress_elapsed_sec: m.aof_current_rewrite_time_sec,
                can_write: self.can_write(cx),
                loading: m.loading,
                cancel_id: "persistence-bgrewriteaof-cancel",
                cancel_label_key: None,
            },
            Self::open_bgrewriteaof_dialog,
            None,
        )
    }

    fn open_bgsave_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = i18n_persistence(cx, "bgsave_confirm_title");
        let body = i18n_persistence(cx, "bgsave_confirm_body");
        let server_state = self.server_state.clone();
        let server_id = self.server_state.read(cx).server_id().to_string();
        ZedisDialog::new_alert(title, escalate_dangerous_body(cx, &server_id, body.to_string()))
            .button_props(dialog_button_props(cx).ok_text(i18n_persistence(cx, "bgsave_button")))
            .on_ok(move |_, window, cx| {
                server_state.update(cx, |state, cx| state.bgsave(cx));
                window.close_dialog(cx);
                true
            })
            .open(window, cx);
    }

    fn open_bgrewriteaof_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = i18n_persistence(cx, "bgrewriteaof_confirm_title");
        let body = i18n_persistence(cx, "bgrewriteaof_confirm_body");
        let server_state = self.server_state.clone();
        let server_id = self.server_state.read(cx).server_id().to_string();
        ZedisDialog::new_alert(title, escalate_dangerous_body(cx, &server_id, body.to_string()))
            .button_props(dialog_button_props(cx).ok_text(i18n_persistence(cx, "bgrewriteaof_button")))
            .on_ok(move |_, window, cx| {
                server_state.update(cx, |state, cx| state.bgrewriteaof(cx));
                window.close_dialog(cx);
                true
            })
            .open(window, cx);
    }
}

fn format_unix_local(ts: i64) -> String {
    format_unix_secs(ts).unwrap_or_else(|| ts.to_string())
}

/// Turn Redis `save` config (`900 1 300 10 60 10000`) into `900s/1 · 300s/10 · 60s/10000`.
fn format_save_policy(raw: &str) -> String {
    let nums: Vec<&str> = raw.split_whitespace().collect();
    if nums.is_empty() {
        return raw.to_string();
    }
    let mut parts = Vec::new();
    for chunk in nums.chunks(2) {
        if chunk.len() == 2 {
            parts.push(format!("{}s/{}", chunk[0], chunk[1]));
        } else {
            parts.push(chunk[0].to_string());
        }
    }
    parts.join(" · ")
}

impl Render for ZedisPersistence {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(notification) = self.pending_notification.take() {
            window.push_notification(notification, cx);
        }

        let Some(m) = self.metrics(cx) else {
            return ZedisSkeletonLoading::new()
                .text(i18n_common(cx, "loading"))
                .into_any_element();
        };

        let nodes = self.persistence_nodes(cx);

        let mut body = v_flex()
            .id("persistence-body-scroll")
            .size_full()
            .overflow_y_scrollbar();
        if m.loading {
            body = body.child(self.render_loading_banner(cx));
        }
        if !m.rdb_last_bgsave_success {
            body = body.child(self.render_failure_banner(i18n_persistence(cx, "rdb_failure_banner"), cx));
        }
        if m.aof_enabled && !m.aof_last_bgrewrite_success {
            body = body.child(self.render_failure_banner(i18n_persistence(cx, "aof_failure_banner"), cx));
        }
        if m.aof_enabled && !m.aof_last_write_success {
            body = body.child(self.render_failure_banner(i18n_persistence(cx, "aof_write_failure_banner"), cx));
        }
        if let Some(banner) = self.render_stale_banner(&m, cx) {
            body = body.child(banner);
        }

        body = body.child(div().h(rems(0.5)));
        body = body.child(self.render_stat_grid(&m, cx));
        body = body.child(div().h(rems(0.75)));
        body = body.child(self.render_policy_section(cx));

        if !nodes.is_empty() {
            body = body.child(div().h(rems(0.75)));
            body = body.child(self.render_nodes_table(&nodes, cx));
        }

        body = body.child(div().h(rems(1.0)));
        body = body.child(
            div()
                .px_4()
                .child(Label::new(i18n_persistence(cx, "actions_title")).font_semibold()),
        );
        body = body.child(div().h(rems(0.5)));
        body = body.child(
            h_flex()
                .w_full()
                .px_4()
                .gap_2()
                .flex_wrap()
                // BGSAVE denied / missing (managed clouds): the cards stay,
                // greyed, and this says why.
                .when_some(
                    self.server_state.read(cx).blocked_by(Capability::PersistenceWrite),
                    |this, (command, status)| this.child(unavailable_chip(cx, command, status)),
                )
                .child(self.render_bgsave_card(&m, cx))
                .when(m.aof_enabled, |this| this.child(self.render_bgrewriteaof_card(&m, cx))),
        );
        body = body.child(div().h(rems(1.0)));

        v_flex()
            .id("persistence-panel")
            .test_support()
            .size_full()
            .overflow_hidden()
            .child(
                div()
                    .id("persistence-header")
                    .test_support()
                    .flex_none()
                    .w_full()
                    .child(self.render_header(cx)),
            )
            .child(
                v_flex()
                    .id("persistence-body-viewport")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(body),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::test_support::init_ui;
    use gpui::{AppContext, ScrollDelta, TestAppContext, point, px, size};
    use gpui_kit::base::test_support::texts;
    use gpui_kit::component::{Root, Theme};
    use gpui_kit::test::TestWindowExt;

    #[gpui::test]
    fn stat_cards_and_node_rows_scale_with_rem_size(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut persistence = None;
        let handle = cx.open_window(size(px(1100.), px(760.)), |window, cx| {
            let view = cx.new(|cx| ZedisPersistence::new(server_state.clone(), window, cx));
            view.update(cx, |this, cx| {
                this.test_metrics = Some((
                    RedisMetrics {
                        rdb_last_bgsave_success: true,
                        aof_enabled: true,
                        aof_last_bgrewrite_success: true,
                        aof_last_write_success: true,
                        ..Default::default()
                    },
                    vec![PersistenceNodeSnapshot {
                        label: "10.0.0.1:7000".into(),
                        rdb_last_bgsave_success: true,
                        aof_enabled: true,
                        aof_current_size: 4096,
                        ..Default::default()
                    }],
                ));
                cx.notify();
            });
            persistence = Some(view.clone());
            Root::new(view, window, cx)
        });
        let _persistence = persistence.expect("persistence view created");

        let action_y_14 = cx
            .update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                let btn = window.find("persistence-bgsave");
                assert!(btn.visible());
                btn.bounds().origin.y
            })
            .expect("window is open");

        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(20.)));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let btn = window.find("persistence-bgsave");
            assert!(btn.visible());
            assert!(
                btn.bounds().origin.y > action_y_14,
                "persistence action section should shift downward when rem scales ({action_y_14:?} -> {:?})",
                btn.bounds().origin.y
            );
        })
        .expect("window is open");
    }

    #[gpui::test]
    fn node_rows_localize_last_save_duration_ago(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let saved_at = unix_ts() - 120;
        let handle = cx.open_window(size(px(1100.), px(760.)), |window, cx| {
            let view = cx.new(|cx| ZedisPersistence::new(server_state.clone(), window, cx));
            view.update(cx, |this, cx| {
                this.test_metrics = Some((
                    RedisMetrics {
                        rdb_last_bgsave_success: true,
                        ..Default::default()
                    },
                    vec![PersistenceNodeSnapshot {
                        label: "10.0.0.1:7000".into(),
                        rdb_last_save_time: saved_at,
                        rdb_last_bgsave_success: true,
                        ..Default::default()
                    }],
                ));
                cx.notify();
            });
            Root::new(view, window, cx)
        });

        for (locale, expected_suffix) in [("en", "ago"), ("zh", "前")] {
            cx.update(|cx| {
                let store = cx.global::<ZedisGlobalStore>().clone();
                store.update(cx, |state, _| state.set_locale(locale.to_string()));
            });
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                let label_texts: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
                assert!(
                    label_texts
                        .iter()
                        .any(|t| t.ends_with(expected_suffix) && t.contains('m')),
                    "expected localized duration_ago ({expected_suffix}) in `{locale}`, got: {label_texts:?}"
                );
            })
            .expect("window is open");
        }
    }

    #[gpui::test]
    fn header_stays_pinned_while_cluster_persistence_body_scrolls(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let nodes: Vec<PersistenceNodeSnapshot> = (0..18)
            .map(|i| PersistenceNodeSnapshot {
                label: format!("10.0.1.{}:7000", i + 1).into(),
                rdb_last_bgsave_success: true,
                aof_enabled: true,
                aof_current_size: 4096,
                ..Default::default()
            })
            .collect();
        let handle = cx.open_window(size(px(960.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ZedisPersistence::new(server_state.clone(), window, cx));
            view.update(cx, |this, cx| {
                this.test_metrics = Some((
                    RedisMetrics {
                        rdb_last_bgsave_success: true,
                        aof_enabled: true,
                        aof_last_bgrewrite_success: true,
                        aof_last_write_success: true,
                        ..Default::default()
                    },
                    nodes,
                ));
                cx.notify();
            });
            Root::new(view, window, cx)
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let header_bounds = window.find("persistence-header").bounds();
            let refresh_bounds = window.find("persistence-refresh").bounds();
            let scroll_bounds = window.find("persistence-body-viewport").bounds();
            let bgsave_y_before = window.find("persistence-bgsave").bounds().origin.y;

            assert!(header_bounds.bottom() <= scroll_bounds.origin.y + px(1.));
            assert!(scroll_bounds.bottom() <= px(601.));
            assert!(
                bgsave_y_before > scroll_bounds.bottom(),
                "18 cluster nodes should overflow 600px scroll viewport"
            );

            window.scroll(
                "persistence-body-viewport",
                ScrollDelta::Pixels(point(px(0.), px(-260.))),
                cx,
            );
            window.render_frame(cx);

            assert_eq!(
                window.find("persistence-header").bounds().origin.y,
                header_bounds.origin.y
            );
            assert_eq!(
                window.find("persistence-refresh").bounds().origin.y,
                refresh_bounds.origin.y
            );
            let bgsave_y_after = window.find("persistence-bgsave").bounds().origin.y;
            assert!(
                bgsave_y_after < bgsave_y_before,
                "persistence body should scroll upward ({bgsave_y_before:?} -> {bgsave_y_after:?})"
            );
        })
        .expect("window is open");
    }
}
