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

//! Keyspace and Redis 8.8 Subkey Notifications subscriber.
//!
//! Subscribes to `__keyspace@*__:*`, `__keyevent@*__:*`, and the Redis 8.8
//! subkey channels (`__subkeyspace@*__:*`, `__subkeyevent@*__:*`,
//! `__subkeyspaceitem@*__:*`, `__subkeyspaceevent@*__:*`) on the connected
//! server so the operator can answer "which client just touched key X (or
//! subkey F)" without leaving the GUI.

use crate::connection::{
    Capability, ChannelSubscription, DangerKind, ServerDb, SubscribeKind, config_get_one, config_set, floors,
    get_server,
};
use crate::error::Error;
use crate::helpers::channel;
use crate::helpers::{build_csv, get_mono_font_family, saves_files};
use crate::states::{
    ServerEvent, ZedisGlobalStore, ZedisServerState, content_area_width, dialog_button_props, i18n_common,
    i18n_keyspace_notifications,
};
use crate::views::unavailable_chip;
use crate::views::{
    bridge_asks_first, confirm_dangerous_command, export_to_file, focus_button, open_key_in_editor,
    open_key_timeline_dialog_for_key,
};
use ahash::AHashSet;
use gpui::{App, Edges, Entity, SharedString, Subscription, Task, Window, div, prelude::*, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, StyledExt, WindowExt,
    alert::Alert,
    button::{Button, ButtonVariants},
    empty::{Empty, EmptyContent, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    notification::Notification,
    table::{DataTable, TableState},
    tag::Tag,
    tooltip::Tooltip,
    v_flex,
};
use rust_i18n::t;
use std::collections::VecDeque;
use std::rc::Rc;
use tracing::error;
use web_time::Instant;
use zedis_ui::{
    CellRenderer, CellStyle, CellStyleProvider, RowPredicate, TextColumn, ZedisDialog, ZedisTextTable, fitted_table,
    help_popover, panel_header,
};

const RING_BUFFER_CAPACITY: usize = 1000;
const BATCH_LIMIT: usize = 200;
/// Sliding window for events/sec badge.
const RATE_WINDOW_SECS: f64 = 5.0;

mod subkey;
mod table;
use subkey::*;
use table::*;

pub struct ZedisKeyspaceNotifications {
    server_state: Entity<ZedisServerState>,
    title: SharedString,
    table_state: Entity<TableState<ZedisTextTable>>,
    row_count: usize,
    total_count: usize,
    subscribe_task: Option<Task<()>>,
    subscribing: bool,
    /// Drop inbound messages while true (subscription stays up).
    paused: bool,
    notify_flags: SharedString,
    notify_flags_fetched: bool,
    flags_error: Option<SharedString>,
    subscribe_error: Option<SharedString>,
    selected_events: Option<AHashSet<String>>,
    selected_dbs: Option<AHashSet<u32>>,
    source_filter: SourceFilter,
    key_filter: String,
    /// Optional key prefix handed from the key tree's "Watch This Prefix"
    /// action; narrows the keyspace/subkeyspace subscription patterns to
    /// `@<db>__:<prefix>*` while active.
    prefix_filter: Option<SharedString>,
    key_filter_input: Entity<InputState>,
    /// Timestamps of recent ingests for events/sec.
    rate_ticks: VecDeque<Instant>,
    pending_notification: Option<Notification>,
    _subscriptions: Vec<Subscription>,
}

impl ZedisKeyspaceNotifications {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = server_state.read(cx);
        let server_id = state.server_id();
        let name = get_server(server_id)
            .map(|s| s.name)
            .unwrap_or_else(|_| "--".to_string());
        let title: SharedString = name.into();

        let key_filter_input = cx.new(|cx| {
            InputState::new(window, cx)
                .clean_on_escape()
                .placeholder(i18n_keyspace_notifications(cx, "key_pattern_placeholder"))
        });

        let table_state = cx.new(|cx| TableState::new(build_table(server_state.clone(), window, cx), window, cx));

        let mut subscriptions = Vec::new();
        subscriptions.push(
            cx.subscribe_in(&key_filter_input, window, |this, state, event, _window, cx| {
                if let InputEvent::Change = event {
                    let next = state.read(cx).value().to_string();
                    if this.prefix_filter.as_ref().is_some_and(|p| p.as_ref() != next.as_str()) {
                        this.prefix_filter = None;
                    }
                    this.key_filter = next;
                    this.apply_filter_now(cx);
                }
            }),
        );
        subscriptions.push(cx.subscribe(&server_state, |this, _state, event, cx| {
            if let ServerEvent::ServerSelected(_) = event {
                this.stop_subscribe(cx);
                this.clear_rows(cx);
                this.notify_flags = SharedString::default();
                this.notify_flags_fetched = false;
                this.flags_error = None;
                this.subscribe_error = None;
                this.selected_events = None;
                this.selected_dbs = None;
                this.source_filter = SourceFilter::All;
                this.prefix_filter = None;
                // The table holds the filter a batch is pushed through.
                this.apply_filter_now(cx);
                this.paused = false;
                this.rate_ticks.clear();
                let name = get_server(this.server_state.read(cx).server_id())
                    .map(|s| s.name)
                    .unwrap_or_else(|_| "--".to_string());
                this.title = name.into();
                this.refresh_notify_flags(cx);
                cx.notify();
            }
        }));

        let mut this = Self {
            server_state,
            title,
            table_state,
            row_count: 0,
            total_count: 0,
            subscribe_task: None,
            subscribing: false,
            paused: false,
            notify_flags: SharedString::default(),
            notify_flags_fetched: false,
            flags_error: None,
            subscribe_error: None,
            selected_events: None,
            selected_dbs: None,
            source_filter: SourceFilter::All,
            key_filter: String::new(),
            prefix_filter: None,
            key_filter_input,
            rate_ticks: VecDeque::new(),
            pending_notification: None,
            _subscriptions: subscriptions,
        };
        this.apply_pending_prefix(window, cx);
        this
    }

    fn apply_pending_prefix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prefix) = self
            .server_state
            .update(cx, |state, _cx| state.take_pending_keyspace_prefix())
        else {
            return;
        };
        if prefix.is_empty() {
            return;
        }
        let db = self.server_state.read(cx).db() as u32;
        self.selected_dbs = Some(AHashSet::from_iter([db]));
        self.source_filter = SourceFilter::All;
        self.prefix_filter = Some(prefix.clone());
        self.key_filter = prefix.to_string();
        self.key_filter_input.update(cx, |input, cx| {
            input.set_value(prefix, window, cx);
        });
        self.apply_filter_now(cx);
        if self.is_subscribed() || self.subscribing {
            self.stop_subscribe(cx);
        }
        self.start_subscribe(cx);
    }

    /// Focus the keyspace pattern filter input (`⌘F`).
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.key_filter_input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn is_subscribed(&self) -> bool {
        self.subscribe_task.is_some()
    }

    fn events_per_sec(&self) -> f64 {
        let now = Instant::now();
        let window = std::time::Duration::from_secs_f64(RATE_WINDOW_SECS);
        let n = self
            .rate_ticks
            .iter()
            .filter(|t| now.duration_since(**t) <= window)
            .count();
        n as f64 / RATE_WINDOW_SECS
    }

    fn start_subscribe(&mut self, cx: &mut Context<Self>) {
        if self.is_subscribed() || self.subscribing {
            return;
        }
        let server_id = self.server_state.read(cx).server_id().to_string();
        if server_id.is_empty() {
            return;
        }
        self.subscribing = true;
        self.subscribe_error = None;
        cx.notify();

        let entity = cx.entity().downgrade();
        let at = ServerDb::new(server_id, self.server_state.read(cx).db());
        let patterns = subscription_patterns(at.db(), self.prefix_filter.as_deref());

        self.refresh_notify_flags(cx);

        self.subscribe_task = Some(cx.spawn(async move |_handle, cx| {
            let connect: Result<ChannelSubscription, Error> = cx
                .background_spawn(async move {
                    let pattern_refs: Vec<&str> = patterns.iter().map(String::as_str).collect();
                    Ok(ChannelSubscription::open(&at, SubscribeKind::KeyspaceEvents, &pattern_refs).await?)
                })
                .await;

            let mut pubsub = match connect {
                Ok(pubsub) => pubsub,
                Err(e) => {
                    error!(error = %e, "Keyspace notifications subscribe failed");
                    let msg = e.to_string();
                    let _ = entity.update(cx, |this, cx| {
                        this.subscribing = false;
                        this.subscribe_task = None;
                        this.subscribe_error = Some(msg.clone().into());
                        this.pending_notification = Some(Notification::error(format!(
                            "{}: {msg}",
                            i18n_keyspace_notifications(cx, "subscribe_failed")
                        )));
                        cx.notify();
                    });
                    return;
                }
            };

            if entity
                .update(cx, |this, cx| {
                    this.subscribing = false;
                    this.subscribe_error = None;
                    cx.notify();
                })
                .is_err()
            {
                return;
            }

            let (tx, rx) = channel::unbounded::<NotificationRow>();
            let reader = cx.background_spawn(async move {
                while let Some(msg) = pubsub.next_message().await {
                    if let Some(row) = parse_notification(&msg.channel, &msg.payload)
                        && tx.send(row).await.is_err()
                    {
                        break;
                    }
                }
            });

            while let Ok(first) = rx.recv().await {
                let mut batch = Vec::with_capacity(BATCH_LIMIT);
                batch.push(first);
                while batch.len() < BATCH_LIMIT {
                    match rx.try_recv() {
                        Ok(row) => batch.push(row),
                        Err(_) => break,
                    }
                }
                if entity.update(cx, |this, cx| this.ingest_batch(batch, cx)).is_err() {
                    break;
                }
            }

            drop(reader);
            // The stream ended on its own — the connection closed under the
            // subscription. Stop claiming to listen and say why. (Stop drops
            // this task and never gets here.)
            let _ = entity.update(cx, |this, cx| {
                this.subscribe_task = None;
                this.paused = false;
                this.subscribe_error = Some(i18n_common(cx, "subscription_closed"));
                cx.notify();
            });
        }));
    }

    fn stop_subscribe(&mut self, cx: &mut Context<Self>) {
        if self.subscribe_task.take().is_some() {
            self.subscribing = false;
            self.paused = false;
            cx.notify();
        }
    }

    fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        if !self.is_subscribed() {
            return;
        }
        self.paused = !self.paused;
        cx.notify();
    }

    fn ingest_batch(&mut self, batch: Vec<NotificationRow>, cx: &mut Context<Self>) {
        if self.paused {
            return;
        }
        let n = batch.len();
        // Through the filter the table already holds — every change to it
        // goes through `apply_filter_now` — rather than a new one per batch,
        // which re-filtered the whole buffer each time.
        self.table_state.update(cx, |state, _| {
            state
                .delegate_mut()
                .push_front_batch(batch.into_iter().map(|row| row.cells()));
        });
        let now = Instant::now();
        for _ in 0..n {
            self.rate_ticks.push_back(now);
        }
        // Trim old ticks.
        let window = std::time::Duration::from_secs_f64(RATE_WINDOW_SECS * 2.0);
        while self.rate_ticks.front().is_some_and(|t| now.duration_since(*t) > window) {
            self.rate_ticks.pop_front();
        }
        self.refresh_counts(cx);
        cx.notify();
    }

    fn clear_rows(&mut self, cx: &mut Context<Self>) {
        if self.total_count == 0 {
            return;
        }
        self.table_state.update(cx, |state, _| state.delegate_mut().clear());
        self.row_count = 0;
        self.total_count = 0;
        self.rate_ticks.clear();
        cx.notify();
    }

    fn refresh_counts(&mut self, cx: &App) {
        let d = self.table_state.read(cx).delegate();
        self.row_count = d.visible_len();
        self.total_count = d.total_len();
    }

    fn apply_filter_now(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected_events.clone();
        let key_filter = self.key_filter.clone();
        let prefix_filter = self.prefix_filter.clone();
        let selected_dbs = self.selected_dbs.clone();
        let source_filter = self.source_filter;
        self.table_state.update(cx, |state, _| {
            state.delegate_mut().set_row_filter(row_predicate(
                &selected,
                &key_filter,
                prefix_filter.as_deref(),
                &selected_dbs,
                source_filter,
            ));
        });
        self.refresh_counts(cx);
        cx.notify();
    }

    fn refresh_notify_flags(&mut self, cx: &mut Context<Self>) {
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        if server_id.is_empty() {
            return;
        }
        self.notify_flags_fetched = true;
        let entity = cx.entity().downgrade();
        cx.spawn(async move |_handle, cx| {
            let task = cx.background_spawn(async move {
                let flags = config_get_one(&ServerDb::new(&*server_id, db), "notify-keyspace-events").await?;
                Ok::<_, Error>(flags.unwrap_or_default())
            });
            let result = task.await;
            let _ = entity.update(cx, |this, cx| {
                match result {
                    Ok(flags) => {
                        this.notify_flags = flags.into();
                        this.flags_error = None;
                    }
                    Err(e) => this.flags_error = Some(e.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn enable_notifications(&mut self, flags: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.server_state.read(cx).can(Capability::ConfigWrite) {
            self.pending_notification = Some(Notification::error(i18n_keyspace_notifications(cx, "enable_readonly")));
            cx.notify();
            return;
        }
        let server_id = self.server_state.read(cx).server_id().to_string();
        if server_id.is_empty() {
            return;
        }
        let flags = flags.to_string();
        if let Some(kind) = bridge_asks_first(DangerKind::ConfigSet)
            && let Ok(server) = get_server(&server_id)
        {
            let db = self.server_state.read(cx).db();
            let line = format!("CONFIG SET notify-keyspace-events {flags}");
            let editor = cx.entity().downgrade();
            confirm_dangerous_command(&server, db, &kind, Some(&line), window, cx, move |_window, cx| {
                if let Some(editor) = editor.upgrade() {
                    editor.update(cx, |this, cx| this.run_enable(&flags, true, cx));
                }
            });
            return;
        }
        let high_risk = get_server(&server_id).map(|s| s.is_high_risk_tag()).unwrap_or(false);
        if high_risk {
            self.open_enable_confirm(&flags, window, cx);
        } else {
            self.run_enable(&flags, false, cx);
        }
    }

    fn open_enable_confirm(&mut self, flags: &str, window: &mut Window, cx: &mut Context<Self>) {
        let title = i18n_keyspace_notifications(cx, "enable_confirm_title");
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let body: SharedString = t!(
            "keyspace_notifications.enable_confirm_body",
            flags = flags,
            locale = locale
        )
        .to_string()
        .into();
        let editor = cx.entity().downgrade();
        let flags = flags.to_string();
        ZedisDialog::new_alert(title, body.to_string())
            .button_props(dialog_button_props(cx).ok_text(i18n_common(cx, "enable")))
            .on_ok(move |_, window, cx| {
                if let Some(editor) = editor.upgrade() {
                    editor.update(cx, |this, cx| this.run_enable(&flags, false, cx));
                }
                window.close_dialog(cx);
                true
            })
            .open(window, cx);
    }

    /// `CONFIG SET notify-keyspace-events`; `confirmed` when the bridge's
    /// question was asked and answered ([`bridge_asks_first`]).
    fn run_enable(&mut self, flags: &str, confirmed: bool, cx: &mut Context<Self>) {
        let at = if confirmed {
            self.server_state.read(cx).at_confirmed()
        } else {
            self.server_state.read(cx).at()
        };
        let entity = cx.entity().downgrade();
        let flags = flags.to_string();
        cx.spawn(async move |_handle, cx| {
            let task = cx.background_spawn(async move {
                config_set(&at, "notify-keyspace-events", &flags).await?;
                Ok::<_, Error>(())
            });
            let result = task.await;
            let _ = entity.update(cx, |this, cx| match result {
                Ok(()) => {
                    this.pending_notification =
                        Some(Notification::success(i18n_keyspace_notifications(cx, "enable_ok")));
                    this.refresh_notify_flags(cx);
                }
                Err(e) => {
                    this.pending_notification = Some(Notification::error(e.to_string()));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn toggle_event_chip(&mut self, event: &str, cx: &mut Context<Self>) {
        let set = self.selected_events.get_or_insert_with(AHashSet::new);
        if !set.insert(event.to_string()) {
            set.remove(event);
        }
        // Empty explicit set → treat as "show nothing" is confusing; if empty
        // after un-click last chip, reset to All.
        if set.is_empty() {
            self.selected_events = None;
        }
        self.apply_filter_now(cx);
    }

    fn reset_event_filter(&mut self, cx: &mut Context<Self>) {
        if self.selected_events.take().is_some() {
            self.apply_filter_now(cx);
        }
    }

    fn toggle_db_chip(&mut self, db: u32, cx: &mut Context<Self>) {
        let set = self.selected_dbs.get_or_insert_with(AHashSet::new);
        if !set.insert(db) {
            set.remove(&db);
        }
        if set.is_empty() {
            self.selected_dbs = None;
        }
        self.apply_filter_now(cx);
    }

    fn reset_db_filter(&mut self, cx: &mut Context<Self>) {
        if self.selected_dbs.take().is_some() {
            self.apply_filter_now(cx);
        }
    }

    fn set_source_filter(&mut self, filter: SourceFilter, cx: &mut Context<Self>) {
        if self.source_filter != filter {
            self.source_filter = filter;
            self.apply_filter_now(cx);
        }
    }

    /// Default chips first (including subkey TTL events when supported), then
    /// any extra event names seen in the buffer.
    fn event_chip_list(&self, cx: &App) -> Vec<String> {
        let mut seen: AHashSet<String> = DEFAULT_EVENT_CHIPS.iter().map(|s| (*s).to_string()).collect();
        let mut out: Vec<String> = DEFAULT_EVENT_CHIPS.iter().map(|s| (*s).to_string()).collect();
        if self.server_state.read(cx).supports(floors::SUBKEY_NOTIFICATIONS) {
            for &event in SUBKEY_EVENT_CHIPS {
                if seen.insert(event.to_string()) {
                    out.push(event.to_string());
                }
            }
        }
        let extra: AHashSet<String> = self
            .table_state
            .read(cx)
            .delegate()
            .all_rows()
            .iter()
            .filter_map(|cells| cells.get(EVENT_COLUMN))
            .map(|e| e.to_string())
            .filter(|e| !seen.contains(e.as_str()))
            .collect();
        let mut extra_sorted: Vec<String> = extra.into_iter().collect();
        extra_sorted.sort();
        for e in extra_sorted {
            if seen.insert(e.clone()) {
                out.push(e);
            }
        }
        out
    }

    fn db_chip_list(&self, cx: &App) -> Vec<u32> {
        let mut dbs: Vec<u32> = self
            .table_state
            .read(cx)
            .delegate()
            .all_rows()
            .iter()
            .filter_map(|cells| cells.get(DB_COLUMN)?.parse::<u32>().ok())
            .collect::<AHashSet<_>>()
            .into_iter()
            .collect();
        dbs.sort_unstable();
        dbs
    }

    /// Export the visible rows (filtered when a filter is active) as a
    /// CSV file — using full un-truncated subkeys when present.
    fn export_csv(&mut self, cx: &mut Context<Self>) {
        let rows = self.table_state.read(cx).delegate().visible_rows();
        if rows.is_empty() {
            return;
        }
        let data: Vec<Vec<String>> = rows
            .iter()
            .map(|cells| {
                let subkeys = cells
                    .get(FULL_SUBKEYS_CELL)
                    .filter(|s| !s.is_empty())
                    .or_else(|| cells.get(SUBKEYS_COLUMN))
                    .map(|c| c.to_string())
                    .unwrap_or_default();
                vec![
                    cells.get(TIME_COLUMN).map(|c| c.to_string()).unwrap_or_default(),
                    cells.get(DB_COLUMN).map(|c| c.to_string()).unwrap_or_default(),
                    cells.get(KEY_COLUMN).map(|c| c.to_string()).unwrap_or_default(),
                    subkeys,
                    cells.get(EVENT_COLUMN).map(|c| c.to_string()).unwrap_or_default(),
                    cells.get(SOURCE_COLUMN).map(|c| c.to_string()).unwrap_or_default(),
                ]
            })
            .collect();
        let csv = build_csv(&["time", "db", "key", "subkeys", "event", "source"], &data);
        let server_state = self.server_state.clone();
        let success = i18n_common(cx, "csv_exported");
        let error = i18n_common(cx, "csv_export_failed");
        export_to_file(
            cx,
            server_state,
            csv.into_bytes(),
            "keyspace-events.csv",
            success,
            error,
        );
    }

    // ── Render helpers ────────────────────────────────────────────────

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

    fn render_flags_status(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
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

    fn render_config_banner(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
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

    fn render_subscribe_error(&self, _cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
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

        let chips: Vec<gpui::AnyElement> = event_chips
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

        let db_btns: Vec<gpui::AnyElement> = db_chips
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

    fn render_empty_state(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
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

#[cfg(test)]
mod tests {
    use super::{
        EVENT_COLUMN, FULL_SUBKEYS_CELL, KEY_COLUMN, NotificationRow, NotificationSource, SUBKEYS_COLUMN, SourceFilter,
        ZedisKeyspaceNotifications, row_predicate,
    };
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::states::ZedisServerState;
    use crate::test_support::init_ui;
    use ahash::AHashSet;
    use gpui::{AppContext, SharedString, TestAppContext, px, size};
    use gpui_kit::component::{Root, Theme};
    use gpui_kit::test::TestWindowExt;

    #[test]
    fn row_predicate_anchors_prefix_and_filters_subkey_sources() {
        let predicate = row_predicate(&None, "orders:", Some("orders:"), &None, SourceFilter::KeyspaceOnly)
            .expect("prefix filter builds predicate");

        let match_row: Vec<SharedString> = vec![
            "12:00:00".into(),
            "0".into(),
            "orders:1".into(),
            "--".into(),
            "set".into(),
            "keyspace".into(),
            "".into(),
        ];
        let false_substring: Vec<SharedString> = vec![
            "12:00:00".into(),
            "0".into(),
            "my_orders:1".into(),
            "--".into(),
            "set".into(),
            "keyspace".into(),
            "".into(),
        ];
        let wrong_source: Vec<SharedString> = vec![
            "12:00:00".into(),
            "0".into(),
            "orders:1".into(),
            "--".into(),
            "set".into(),
            "keyevent".into(),
            "".into(),
        ];

        assert!(predicate(&match_row));
        assert!(!predicate(&false_substring));
        assert!(!predicate(&wrong_source));

        let subkey_only = row_predicate(&None, "", None, &None, SourceFilter::SubkeyOnly)
            .expect("subkey source filter builds predicate");
        assert!(!subkey_only(&match_row));
        for src in ["subkeyspace", "subkeyevent", "subkeyspaceitem", "subkeyspaceevent"] {
            let row: Vec<SharedString> = vec![
                "12:00:00".into(),
                "0".into(),
                "h:1".into(),
                "f1".into(),
                "hset".into(),
                src.into(),
                "f1".into(),
            ];
            assert!(subkey_only(&row), "{src}");
        }

        let substring_only =
            row_predicate(&None, "orders:", None, &None, SourceFilter::All).expect("substring filter builds predicate");
        assert!(substring_only(&false_substring));
        assert_eq!(KEY_COLUMN, 2);
        assert_eq!(SUBKEYS_COLUMN, 3);
        assert_eq!(EVENT_COLUMN, 4);
        assert_eq!(FULL_SUBKEYS_CELL, 6);
    }

    #[gpui::test]
    fn pending_prefix_from_key_tree_narrows_filters_on_open(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, _| {
            state.set_pending_keyspace_prefix("orders:".into());
        });

        let mut view = None;
        let handle = cx.open_window(size(px(960.), px(720.)), |window, cx| {
            let panel = cx.new(|cx| ZedisKeyspaceNotifications::new(server_state.clone(), window, cx));
            view = Some(panel.clone());
            Root::new(panel, window, cx)
        });
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let input_id = (
                "input",
                view.as_ref().expect("panel").read(cx).key_filter_input.entity_id(),
            );
            let input_bounds = window.find(input_id).bounds();
            assert_eq!(input_bounds.size.height, px(28.));
            for id in ["ksn-src-both", "ksn-src-ke", "ksn-src-ks", "ksn-src-subkey"] {
                let b = window.find(id).bounds();
                assert_eq!(b.size.height, px(28.), "{id}");
                assert!((b.center().y - input_bounds.center().y).abs() < px(1.0), "{id}");
            }
        })
        .expect("ksn window open");

        let panel = view.expect("the window built keyspace notifications");
        panel.read_with(cx, |panel, cx| {
            assert_eq!(panel.prefix_filter.as_ref().map(AsRef::as_ref), Some("orders:"));
            assert_eq!(panel.source_filter, SourceFilter::All);
            assert_eq!(panel.selected_dbs, Some(AHashSet::from_iter([0])));
            assert_eq!(panel.key_filter_input.read(cx).value(), "orders:");
            assert_eq!(panel.key_filter, "orders:");
        });
    }

    #[gpui::test]
    fn subkey_rows_ingest_and_filter_in_ui(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());

        let mut view = None;
        let handle = cx.open_window(size(px(1000.), px(720.)), |window, cx| {
            let panel = cx.new(|cx| ZedisKeyspaceNotifications::new(server_state.clone(), window, cx));
            view = Some(panel.clone());
            Root::new(panel, window, cx)
        });
        cx.run_until_parked();

        let panel = view.expect("panel");
        panel.update(cx, |panel, cx| {
            panel.ingest_batch(
                vec![
                    NotificationRow {
                        timestamp: "12:00:01".into(),
                        db: 0,
                        key: "user:1".into(),
                        subkeys: vec![],
                        event: "set".into(),
                        source: NotificationSource::Keyspace,
                    },
                    NotificationRow {
                        timestamp: "12:00:02".into(),
                        db: 0,
                        key: "h:sub".into(),
                        subkeys: vec!["f1".into(), "f2".into(), "f3".into(), "f4".into(), "f5".into()],
                        event: "hexpire".into(),
                        source: NotificationSource::Subkeyspace,
                    },
                ],
                cx,
            );
        });
        cx.run_until_parked();

        panel.read_with(cx, |panel, cx| {
            assert_eq!(panel.total_count, 2);
            assert_eq!(panel.row_count, 2);
            let rows = panel.table_state.read(cx).delegate().visible_rows();
            assert_eq!(rows[0][SUBKEYS_COLUMN].as_ref(), "f1, f2 (+3)");
            assert_eq!(rows[0][FULL_SUBKEYS_CELL].as_ref(), "f1, f2, f3, f4, f5");
            assert_eq!(rows[1][SUBKEYS_COLUMN].as_ref(), "--");
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("ksn-src-subkey", cx);
        })
        .expect("press subkey filter");
        cx.run_until_parked();

        panel.read_with(cx, |panel, _cx| {
            assert_eq!(panel.source_filter, SourceFilter::SubkeyOnly);
            assert_eq!(panel.row_count, 1);
            assert_eq!(panel.total_count, 2);
        });
    }

    #[gpui::test]
    fn key_cell_focus_button_has_a11y_label_and_keyboard_activation(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());

        let mut view = None;
        let handle = cx.open_window(size(px(1000.), px(720.)), |window, cx| {
            let panel = cx.new(|cx| ZedisKeyspaceNotifications::new(server_state.clone(), window, cx));
            view = Some(panel.clone());
            Root::new(panel, window, cx)
        });
        cx.run_until_parked();

        view.expect("panel").update(cx, |panel, cx| {
            panel.ingest_batch(
                vec![NotificationRow {
                    timestamp: "12:00:01".into(),
                    db: 0,
                    key: "orders:42".into(),
                    subkeys: vec![],
                    event: "set".into(),
                    source: NotificationSource::Keyspace,
                }],
                cx,
            );
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let open_key = window.find(("ks-open-key", 0usize));
            assert!(open_key.visible());
            assert_eq!(open_key.label(), Some("orders:42"));
            assert!(
                window
                    .find(("ks-open-timeline", 0usize))
                    .label()
                    .is_some_and(|l| !l.is_empty())
            );

            for _ in 0..96 {
                if window.find(("ks-open-key", 0usize)).focused() == Some(true) {
                    break;
                }
                window.press("tab", cx);
            }
            assert_eq!(window.find(("ks-open-key", 0usize)).focused(), Some(true));
            window.press("enter", cx);
            assert_eq!(server_state.read(cx).key().as_deref(), Some("orders:42"));
        })
        .expect("window is open");
    }
}
