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
use crate::helpers::{build_csv, channel};
use crate::states::{
    LinkProblem, ServerEvent, ZedisGlobalStore, ZedisServerState, content_area_width, dialog_button_props, i18n_common,
    i18n_keyspace_notifications,
};
use crate::views::{
    bridge_asks_first, confirm_dangerous_command, export_to_file, focus_button, open_key_in_editor_on_db,
    open_key_timeline_dialog_for_key,
};
use ahash::AHashSet;
use gpui::{App, Edges, Entity, SharedString, Subscription, Task, Window, div, prelude::*, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{InputEvent, InputState},
    label::Label,
    notification::Notification,
    table::TableState,
    tooltip::Tooltip,
};
use rust_i18n::t;
use std::collections::VecDeque;
use std::rc::Rc;
use tracing::error;
use web_time::Instant;
use zedis_ui::{CellRenderer, CellStyle, CellStyleProvider, RowPredicate, TextColumn, ZedisDialog, ZedisTextTable};

const RING_BUFFER_CAPACITY: usize = 1000;
const BATCH_LIMIT: usize = 200;
/// Sliding window for events/sec badge.
const RATE_WINDOW_SECS: f64 = 5.0;

mod render;
mod subkey;
mod table;
use subkey::*;
use table::*;

pub struct ZedisKeyspaceNotifications {
    server_state: Entity<ZedisServerState>,
    attached_server_id: SharedString,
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
        let attached_server_id: SharedString = server_id.to_string().into();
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
        subscriptions.push(cx.subscribe(&server_state, |this, state, event, cx| match event {
            ServerEvent::ConnectionHealthChanged
                if matches!(state.read(cx).link_problem(), Some(LinkProblem::Disconnected)) =>
            {
                this.stop_subscribe(cx);
            }
            ServerEvent::ServerSelected(new_id) => {
                if !new_id.is_empty() && new_id.as_ref() == this.attached_server_id.as_ref() {
                    if !this.notify_flags_fetched || this.flags_error.is_some() {
                        this.refresh_notify_flags(cx);
                    }
                    return;
                }
                this.attached_server_id = new_id.clone();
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
                let name = get_server(new_id.as_ref())
                    .map(|s| s.name)
                    .unwrap_or_else(|_| "--".to_string());
                this.title = name.into();
                this.refresh_notify_flags(cx);
                cx.notify();
            }
            _ => {}
        }));

        let mut this = Self {
            server_state,
            attached_server_id,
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

    /// Close any live pubsub subscription when leaving the panel so zero
    /// background Redis traffic runs while hidden, while preserving captured
    /// rows and active filters.
    pub(crate) fn pause_on_leave(&mut self, cx: &mut Context<Self>) {
        self.stop_subscribe(cx);
    }

    #[cfg(test)]
    pub(crate) fn seed_live_subscription_for_test(&mut self, cx: &mut Context<Self>) {
        let task = cx
            .background_executor()
            .spawn(async { std::future::pending::<()>().await });
        self.subscribe_task = Some(task);
        self.subscribing = false;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn ingest_test_notification(&mut self, db: u32, key: &str, event: &str, cx: &mut Context<Self>) {
        self.ingest_batch(
            vec![NotificationRow {
                timestamp: "12:00:01".into(),
                db,
                key: SharedString::from(key.to_string()),
                subkeys: vec![],
                event: SharedString::from(event.to_string()),
                source: NotificationSource::Keyspace,
            }],
            cx,
        );
    }

    #[cfg(test)]
    pub(crate) fn is_subscribed_for_test(&self) -> bool {
        self.is_subscribed()
    }

    #[cfg(test)]
    pub(crate) fn captured_counts_for_test(&self) -> (usize, usize) {
        (self.row_count, self.total_count)
    }

    fn stop_subscribe(&mut self, cx: &mut Context<Self>) {
        if self.subscribe_task.take().is_some() || self.subscribing {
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
}

#[cfg(test)]
mod tests;
