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

use crate::connection::ServerCommand;
use crate::connection::{Capability, ChannelMessage, ChannelSubscription, ServerDb, SubscribeKind};
use crate::error::Error;
/// Redis Pub/Sub editor view.
///
/// Provides a UI for subscribing to Redis channels via pattern-based subscriptions
/// and publishing messages. Received messages are displayed in a scrollable table
/// with timestamp, channel, and message columns, exportable as CSV / JSON. The
/// Channels button opens the channel browser (`PUBSUB CHANNELS`), so a channel
/// can be picked instead of typed.
use crate::helpers::channel;
use crate::helpers::{
    build_csv, format_duration, get_mono_font_family, humanize_keystroke, now_datetime, pacing, saves_files, unix_ts,
};
use crate::states::{
    LinkProblem, ServerEvent, ServerView, ZedisGlobalStore, ZedisServerState, detect_and_decode, i18n_common,
    i18n_pubsub_editor, i18n_sidebar,
};
use crate::views::{ChannelPick, export_to_file, open_pubsub_channels_dialog, unavailable_chip};
use gpui::{Context, Entity, Role, SharedString, Subscription, Task, Window, div, prelude::*, px};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable, StyledExt, WindowExt,
    alert::Alert,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    empty::{Empty, EmptyHeader, EmptyTitle},
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    menu::{DropdownMenu, PopupMenuItem},
    separator::Separator,
    table::{DataTable, TableState},
    v_flex,
};
use std::rc::Rc;
use std::time::Duration;
use tracing::{error, info};
use zedis_ui::{TextColumn, ZedisTextTable, fitted_table, panel_header};

/// Cap on retained messages. The list is a ring buffer (like the Monitor
/// view's `MAX_RECORDS`) so subscribing to a hot channel can't grow
/// memory without bound; matches the Keyspace-notifications history cap.
const MAX_MESSAGES: usize = 1_000;

/// The table's columns, in order — also the CSV header / JSON keys of an
/// export.
const COLUMN_KEYS: [&str; 3] = ["timestamp", "channel", "message"];

/// A single message received from a Redis Pub/Sub channel.
#[derive(Clone, Debug)]
struct PubsubMessage {
    timestamp: SharedString,
    channel: SharedString,
    message: SharedString,
}

/// Decode one incoming message for the table. Runs on the reader's
/// background task, so payload decoding never lands on the UI thread.
fn decode_message(msg: ChannelMessage) -> PubsubMessage {
    let (_, text) = detect_and_decode(&msg.payload, 1024);
    PubsubMessage {
        timestamp: now_datetime().into(),
        channel: msg.channel.into(),
        message: text,
    }
}

impl PubsubMessage {
    fn cells(&self) -> Vec<SharedString> {
        vec![self.timestamp.clone(), self.channel.clone(), self.message.clone()]
    }
}

/// The message grid: newest first, capped at [`MAX_MESSAGES`]. Fixed
/// widths for timestamp and channel; the message column takes the rest.
fn build_table(window: &mut Window, cx: &mut gpui::App) -> ZedisTextTable {
    // Use the global content width if available; fall back to the full window width.
    let window_width = window.viewport_size().width;
    let content_width = cx
        .global::<ZedisGlobalStore>()
        .read(cx)
        .content_width()
        .unwrap_or(window_width);
    // Timestamp: "2026-08-01 12:34:56" = 19 mono chars + cell padding —
    // 200px clipped the seconds.
    let timestamp_width = 230.;
    let channel_width = 150.;
    // The message has what the two before it leave, and no less than this.
    let message_width = 200.;
    let columns = vec![
        TextColumn::new("timestamp", i18n_pubsub_editor(cx, "timestamp"), timestamp_width),
        TextColumn::new("channel", i18n_pubsub_editor(cx, "channel"), channel_width),
        TextColumn::new("message", i18n_pubsub_editor(cx, "message"), message_width).fills(),
    ];
    ZedisTextTable::new(columns, i18n_common(cx, "copied_to_clipboard"))
        .copy_tooltip(i18n_common(cx, "copy_cell_tooltip"))
        .max_rows(MAX_MESSAGES)
        .fitted_to(content_width)
}

/// Main Pub/Sub editor component.
///
/// Layout (top to bottom):
///   1. Subscribe bar  – channel pattern input + subscribe/unsubscribe button
///   2. Message table   – live stream of received messages (newest first)
///   3. Publish bar     – channel input + message input + publish button
///
/// The subscription mirrors the Monitor pattern: a dedicated connection is
/// read (and payloads decoded) on a *background* task that ferries parsed
/// messages over a `smol::channel`; a foreground drainer pulls them in
/// batches into the delegate's capped ring buffer with one `notify` per
/// batch. Dropping `subscribe_task` cancels the loop and the connection.
pub struct ZedisPubsubEditor {
    server_state: Entity<ZedisServerState>,
    attached_server_id: SharedString,
    attached_db: usize,

    subscribe_input_state: Entity<InputState>,
    publish_channel_input_state: Entity<InputState>,
    publish_message_input_state: Entity<InputState>,

    table_state: Entity<TableState<ZedisTextTable>>,
    /// Mirror of the delegate's row count, kept by the drainer so
    /// `render` can branch to the empty state without reading the table.
    message_count: usize,

    /// True while the initial subscribe handshake is in progress.
    subscribing: bool,

    /// Sharded mode (`SSUBSCRIBE` / `SPUBLISH`, Redis 7+): exact channel
    /// names instead of patterns, slot-routed on clusters. Toggled by the
    /// checkbox in the subscribe bar (only shown when the server supports it).
    sharded: bool,

    /// Holds the long-running subscription loop; `None` when not subscribed.
    subscribe_task: Option<Task<()>>,
    /// Why the last subscribe failed, shown under the bar — a server that
    /// rejects SUBSCRIBE must not look like an idle, empty stream.
    subscribe_error: Option<SharedString>,
    /// When the current subscription started, and when it last delivered
    /// something (unix seconds). Together they answer the question a quiet
    /// panel cannot: is this channel idle, or did the connection die? A
    /// dropped subscription used to look exactly like an empty one.
    subscribed_at: Option<i64>,
    last_message_at: Option<i64>,
    /// Repaints the status line while nothing arrives, so "last message 12m
    /// ago" keeps counting instead of freezing at the last batch.
    _tick_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ZedisPubsubEditor {
    /// Creates a new Pub/Sub editor bound to the given server connection.
    /// The subscribe input is auto-focused so the user can immediately type a channel pattern.
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();

        let subscribe_input_state = cx.new(|cx| {
            let input = InputState::new(window, cx)
                .clean_on_escape()
                .placeholder(i18n_pubsub_editor(cx, "subscribe_channel_placeholder"));
            input.focus(window, cx);
            input
        });

        let publish_channel_input_state = cx.new(|cx| {
            InputState::new(window, cx)
                .clean_on_escape()
                .placeholder(i18n_pubsub_editor(cx, "publish_channel_placeholder"))
        });

        let publish_message_input_state = cx.new(|cx| {
            InputState::new(window, cx)
                .clean_on_escape()
                .placeholder(i18n_pubsub_editor(cx, "publish_message_placeholder"))
        });

        // Enter in the subscribe input triggers subscription.
        subscriptions.push(
            cx.subscribe_in(&subscribe_input_state, window, |view, _state, event, window, cx| {
                if let InputEvent::PressEnter { .. } = &event {
                    view.handle_subscribe(window, cx);
                }
            }),
        );

        // Enter in the publish message input sends the message and clears the field.
        subscriptions.push(cx.subscribe_in(
            &publish_message_input_state,
            window,
            |view, _state, event, window, cx| {
                if let InputEvent::PressEnter { .. } = &event {
                    view.handle_publish(window, cx);
                    view.publish_message_input_state.update(cx, |state, cx| {
                        state.set_value(SharedString::default(), window, cx);
                    });
                }
            },
        ));

        let table_state = cx.new(|cx| TableState::new(build_table(window, cx), window, cx));
        let (attached_server_id, attached_db) = {
            let state = server_state.read(cx);
            (SharedString::from(state.server_id()), state.db())
        };

        subscriptions.push(cx.subscribe(&server_state, |this, state, event, cx| match event {
            ServerEvent::ConnectionHealthChanged => {
                if matches!(state.read(cx).link_problem(), Some(LinkProblem::Disconnected)) {
                    this.stop_subscribe(cx);
                }
            }
            ServerEvent::ServerSelected(_) => {
                let (id, db) = {
                    let s = state.read(cx);
                    (s.server_id(), s.db())
                };
                if id != this.attached_server_id.as_ref() || db != this.attached_db {
                    this.attached_server_id = id.to_string().into();
                    this.attached_db = db;
                    this.stop_subscribe(cx);
                    this.handle_clear(cx);
                }
            }
            _ => {}
        }));

        info!("Creating new pubsub editor");

        Self {
            server_state,
            attached_server_id,
            attached_db,
            subscribe_input_state,
            publish_channel_input_state,
            publish_message_input_state,
            table_state,
            message_count: 0,
            subscribing: false,
            sharded: false,
            subscribe_task: None,
            subscribe_error: None,
            subscribed_at: None,
            last_message_at: None,
            _tick_task: None,
            _subscriptions: subscriptions,
        }
    }

    /// Starts a subscription. Classic mode is pattern-based (`PSUBSCRIBE`,
    /// space-separated patterns like "news.* alerts.*"); sharded mode
    /// (`SSUBSCRIBE`, Redis 7+) takes exact channel names instead.
    /// A background task is spawned that opens a dedicated Pub/Sub connection,
    /// subscribes, and then loops forever reading incoming messages until the
    /// stream ends or the entity is dropped.
    fn handle_subscribe(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let channel: SharedString = self.subscribe_input_state.read(cx).value();
        if channel.is_empty() {
            return;
        }

        let server_state = self.server_state.read(cx);
        let at = ServerDb::new(server_state.server_id(), server_state.db());
        let sharded = self.sharded;
        self.subscribing = true;
        self.subscribe_error = None;
        cx.notify();

        let entity = cx.entity().downgrade();
        let channel_clone = channel.clone();
        let (tx, rx) = channel::unbounded::<PubsubMessage>();

        self.subscribe_task = Some(cx.spawn(async move |_handle, cx| {
            // Establish a dedicated Pub/Sub connection on a background thread
            // so the UI thread stays responsive during the network handshake.
            let result: Result<ChannelSubscription, Error> = cx
                .background_spawn(async move {
                    let channels = channel_clone
                        .split(' ')
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<&str>>();
                    // Classic mode subscribes by pattern; sharded mode
                    // (Redis 7+) by exact name, routed to the slot's owner.
                    let kind = if sharded {
                        SubscribeKind::Sharded
                    } else {
                        SubscribeKind::Patterns
                    };
                    Ok(ChannelSubscription::open(&at, kind, &channels).await?)
                })
                .await;

            match result {
                Ok(mut sub) => {
                    let _ = entity.update(cx, |this, cx| {
                        this.subscribing = false;
                        this.subscribed_at = Some(unix_ts());
                        this.last_message_at = None;
                        this.start_status_ticker(cx);
                        cx.notify();
                    });

                    // Read + decode messages on a background task so payload
                    // decoding never lands on the UI thread; parsed entries
                    // are ferried over the channel to the drainer below.
                    let reader = cx.background_spawn(async move {
                        while let Some(msg) = sub.next_message().await {
                            // Receiver gone (entity dropped) — stop reading.
                            if tx.send(decode_message(msg)).await.is_err() {
                                break;
                            }
                        }
                    });

                    // Foreground drainer (Monitor pattern): after the first
                    // recv() wakes us, drain everything pending (capped per
                    // batch) into the ring buffer with a single notify —
                    // a hot channel costs one refresh per batch, not per
                    // message, and memory stays bounded by MAX_MESSAGES.
                    const BATCH_LIMIT: usize = 200;
                    while let Ok(first) = rx.recv().await {
                        let mut batch = Vec::with_capacity(BATCH_LIMIT);
                        batch.push(first);
                        while batch.len() < BATCH_LIMIT {
                            match rx.try_recv() {
                                Ok(entry) => batch.push(entry),
                                Err(_) => break,
                            }
                        }

                        let result = entity.update(cx, |this, cx| {
                            this.push_messages(batch, cx);
                        });
                        // Entity was dropped – stop the loop.
                        if result.is_err() {
                            break;
                        }
                    }

                    // Stream ended or entity dropped: cancel the reader (and
                    // with it the dedicated Pub/Sub connection).
                    drop(reader);
                    // A stream that ends on its own is a connection that
                    // closed under the subscription: say so instead of
                    // leaving the panel claiming it still listens. (An
                    // Unsubscribe drops this task and never gets here.)
                    let _ = entity.update(cx, |this, cx| {
                        this.subscribe_task = None;
                        this.subscribed_at = None;
                        this._tick_task = None;
                        this.subscribe_error = Some(i18n_common(cx, "subscription_closed"));
                        cx.notify();
                    });
                }
                Err(e) => {
                    error!("Pubsub subscribe error: {:?}", e);
                    let _ = entity.update(cx, |this, cx| {
                        this.subscribing = false;
                        // A NOPERM / unknown-command reply degrades the feature
                        // matrix (and explains itself once); anything else is
                        // shown inline instead of vanishing into the log.
                        let explained = this
                            .server_state
                            .update(cx, |state, cx| state.note_command_error(&e, cx));
                        this.subscribe_error = (!explained).then(|| SharedString::from(e.to_string()));
                        cx.notify();
                    });
                }
            }
        }));
    }

    /// Focus the subscribe channel box (`⌘F`), or the publish channel box when subscribed.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.subscribe_task.is_some() || self.subscribing {
            self.publish_channel_input_state
                .update(cx, |input, cx| input.focus(window, cx));
        } else {
            self.subscribe_input_state
                .update(cx, |input, cx| input.focus(window, cx));
        }
    }

    fn push_messages(&mut self, batch: Vec<PubsubMessage>, cx: &mut Context<Self>) {
        let count = self.table_state.update(cx, |state, _| {
            let delegate = state.delegate_mut();
            // Newest first: prepend, the cap trims the tail.
            delegate.push_front_batch(batch.into_iter().map(|entry| entry.cells()));
            delegate.total_len()
        });
        self.message_count = count;
        self.last_message_at = Some(unix_ts());
        cx.notify();
    }

    fn stop_subscribe(&mut self, cx: &mut Context<Self>) {
        self.subscribe_task.take();
        self.subscribing = false;
        self.subscribed_at = None;
        self.last_message_at = None;
        self._tick_task = None;
        cx.notify();
    }

    /// Cancels the active subscription by dropping the background task,
    /// which in turn drops the Pub/Sub connection.
    fn handle_unsubscribe(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.stop_subscribe(cx);
    }

    /// Repaint every few seconds while subscribed. Without it the status
    /// line only moves when a message arrives — which is precisely when it
    /// does not need to move.
    fn start_status_ticker(&mut self, cx: &mut Context<Self>) {
        if self._tick_task.is_some() {
            return;
        }
        self._tick_task = Some(cx.spawn(async move |handle, cx| {
            loop {
                cx.background_executor()
                    .timer(pacing::PUBSUB_STATUS_TICK_INTERVAL)
                    .await;
                let alive = handle
                    .update(cx, |this, cx| {
                        if this.subscribed_at.is_none() {
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        }));
    }

    /// "Subscribed 5m · last message 12s ago", or "· no messages yet".
    /// Absent when nothing is subscribed.
    fn status_line(&self, cx: &gpui::App) -> Option<SharedString> {
        let since = self.subscribed_at?;
        let now = unix_ts();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let elapsed = |from: i64| format_duration(Duration::from_secs(now.saturating_sub(from).max(0) as u64));
        let last = match self.last_message_at {
            Some(at) => rust_i18n::t!("pubsub_editor.status_last_message", ago = elapsed(at), locale = &locale),
            None => rust_i18n::t!("pubsub_editor.status_no_messages", locale = &locale),
        };
        Some(
            rust_i18n::t!(
                "pubsub_editor.status_subscribed",
                elapsed = elapsed(since),
                last = last,
                locale = &locale
            )
            .to_string()
            .into(),
        )
    }

    /// Opens the channel browser; a picked channel replaces the running
    /// subscription (the dialog closes first, so the editor's input is
    /// what the user sees change).
    fn open_channels_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.entity().downgrade();
        let on_pick: ChannelPick = Rc::new(move |channel, window, cx| {
            window.close_dialog(cx);
            if let Some(editor) = editor.upgrade() {
                editor.update(cx, |this, cx| this.subscribe_to(channel, window, cx));
            }
        });
        open_pubsub_channels_dialog(self.server_state.clone(), self.sharded, on_pick, window, cx);
    }

    /// Subscribes to exactly `channel`, dropping the current subscription
    /// (the input is disabled while one runs, so this is the only way in).
    fn subscribe_to(&mut self, channel: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.subscribe_task.take();
        self.subscribing = false;
        self.subscribe_error = None;
        self.subscribe_input_state.update(cx, |state, cx| {
            state.set_value(channel, window, cx);
        });
        self.handle_subscribe(window, cx);
    }

    fn handle_clear(&mut self, cx: &mut Context<Self>) {
        self.table_state.update(cx, |state, _| state.delegate_mut().clear());
        self.message_count = 0;
        cx.notify();
    }

    /// Every retained message, newest first — what the table shows.
    fn rows_snapshot(&self, cx: &Context<Self>) -> Vec<Vec<SharedString>> {
        self.table_state.read(cx).delegate().all_rows()
    }

    fn export_csv(&mut self, cx: &mut Context<Self>) {
        let rows = self.rows_snapshot(cx);
        if rows.is_empty() {
            return;
        }
        let data: Vec<Vec<String>> = rows
            .iter()
            .map(|cells| cells.iter().map(|c| c.to_string()).collect())
            .collect();
        let csv = build_csv(&COLUMN_KEYS, &data);
        self.save_export(csv.into_bytes(), "pubsub.csv", true, cx);
    }

    fn export_json(&mut self, cx: &mut Context<Self>) {
        let rows = self.rows_snapshot(cx);
        if rows.is_empty() {
            return;
        }
        let values: Vec<serde_json::Value> = rows
            .iter()
            .map(|cells| {
                let object: serde_json::Map<String, serde_json::Value> = COLUMN_KEYS
                    .iter()
                    .zip(cells)
                    .map(|(key, cell)| (key.to_string(), serde_json::Value::String(cell.to_string())))
                    .collect();
                serde_json::Value::Object(object)
            })
            .collect();
        let json = serde_json::to_string_pretty(&serde_json::Value::Array(values)).unwrap_or_default();
        self.save_export(json.into_bytes(), "pubsub.json", false, cx);
    }

    /// Shared save flow for the exports — mirrors the Monitor panel.
    fn save_export(&mut self, bytes: Vec<u8>, suggested: &'static str, is_csv: bool, cx: &mut Context<Self>) {
        let server_state = self.server_state.clone();
        let (success_key, error_key) = if is_csv {
            ("csv_exported", "csv_export_failed")
        } else {
            ("json_exported", "json_export_failed")
        };
        let success = i18n_common(cx, success_key);
        let error = i18n_common(cx, error_key);
        export_to_file(cx, server_state, bytes, suggested, success, error);
    }

    /// Publishes a message to the specified channel via the server state.
    /// Does nothing if either the channel or message field is empty.
    fn handle_publish(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        // Defense in depth — the publish bar is hidden without PublishMessage.
        if !self.server_state.read(cx).can(Capability::PublishMessage) {
            return;
        }
        let channel: SharedString = self.publish_channel_input_state.read(cx).value();
        let message: SharedString = self.publish_message_input_state.read(cx).value();
        if channel.is_empty() || message.is_empty() {
            return;
        }

        let sharded = self.sharded;
        self.server_state.update(cx, move |state, cx| {
            state.publish_message(channel, message, sharded, cx);
        });
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let close_tooltip: SharedString = format!(
            "{} ({})",
            i18n_common(cx, "back_to_editor"),
            humanize_keystroke("escape")
        )
        .into();
        panel_header()
            .justify_between()
            .child(
                h_flex().gap_2().items_center().child(Icon::new(IconName::Rss)).child(
                    Label::new(i18n_pubsub_editor(cx, "title"))
                        .font_semibold()
                        .text_color(cx.theme().foreground),
                ),
            )
            .child(
                Button::new("pubsub-close")
                    .ghost()
                    .small()
                    .icon(IconName::X)
                    .label(i18n_sidebar(cx, "tool_keys"))
                    .tooltip(close_tooltip)
                    .on_click(|_, _window, cx| {
                        cx.global::<ZedisGlobalStore>()
                            .clone()
                            .update(cx, |state, cx| state.go_to_view(ServerView::Editor, cx));
                    }),
            )
    }

    /// Renders the top toolbar: a channel pattern input, a Sharded toggle
    /// (Redis 7+ only), the channel browser, a subscribe/unsubscribe
    /// button, and — for the message list — Export and Clear.
    /// While an active subscription exists the input is disabled and the button switches
    /// to "unsubscribe".
    fn render_subscribe_bar(&self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_subscriptions = self.subscribe_task.is_some();
        let has_messages = self.message_count > 0;
        let supports_sharded = self.server_state.read(cx).supports_sharded_pubsub();
        // PUBSUB CHANNELS missing / denied: name the reason where the
        // button was, the way the publish bar does.
        let channels_control = match self.server_state.read(cx).command_block(ServerCommand::PubsubChannels) {
            Some(status) => unavailable_chip(cx, ServerCommand::PubsubChannels, status).into_any_element(),
            None => Button::new("pubsub-channels-btn")
                .outline()
                .icon(Icon::new(IconName::ListCheck))
                .label(i18n_pubsub_editor(cx, "channels"))
                .tooltip(i18n_pubsub_editor(cx, "channels_tooltip"))
                .disabled(self.subscribing)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_channels_dialog(window, cx);
                }))
                .into_any_element(),
        };
        // The menu items call back into the editor directly rather than
        // dispatching an action: focus may sit in the key tree, which the
        // editor's element tree does not contain.
        let exporter = cx.entity().downgrade();
        let subscribe_btn = if has_subscriptions {
            Button::new("pubsub-unsubscribe-btn")
                .outline()
                .label(i18n_pubsub_editor(cx, "unsubscribe"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.handle_unsubscribe(window, cx);
                }))
        } else {
            Button::new("pubsub-subscribe-btn")
                .outline()
                // Spinner replaces the icon while loading (see CLAUDE.md).
                .icon(Icon::new(IconName::Rss))
                .loading(self.subscribing)
                .disabled(self.subscribing)
                .label(i18n_pubsub_editor(cx, "subscribe"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.handle_subscribe(window, cx);
                }))
        };

        h_flex()
            .w_full()
            .px_3()
            .py_2()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Input::new(&self.subscribe_input_state)
                    .w_full()
                    .flex_1()
                    .disabled(has_subscriptions),
            )
            .when(supports_sharded, |this| {
                this.child(
                    Checkbox::new("pubsub-sharded")
                        .label(i18n_pubsub_editor(cx, "sharded"))
                        .tooltip(i18n_pubsub_editor(cx, "sharded_tooltip"))
                        .checked(self.sharded)
                        // Mid-subscription the transport can't change; toggle
                        // applies to the next subscribe (and to publishes).
                        .disabled(has_subscriptions || self.subscribing)
                        .on_click(cx.listener(|this, checked: &bool, window, cx| {
                            this.sharded = *checked;
                            // Patterns don't exist in sharded mode — swap the
                            // input hint to exact channel names.
                            let key = if this.sharded {
                                "subscribe_sharded_channel_placeholder"
                            } else {
                                "subscribe_channel_placeholder"
                            };
                            let placeholder = i18n_pubsub_editor(cx, key);
                            this.subscribe_input_state.update(cx, |state, cx| {
                                state.set_placeholder(placeholder, window, cx);
                            });
                            cx.notify();
                        })),
                )
            })
            .child(channels_control)
            .child(subscribe_btn)
            // Exports save a file: not where the build has no save dialog.
            .when(saves_files(), |this| {
                this.child(Separator::vertical().h_5().flex_shrink_0()).child(
                    Button::new("pubsub-export-btn")
                        .outline()
                        .icon(Icon::new(IconName::Download))
                        .label(i18n_common(cx, "export"))
                        .disabled(!has_messages)
                        .dropdown_menu(move |menu, _window, cx| {
                            let csv = exporter.clone();
                            let json = exporter.clone();
                            menu.item(PopupMenuItem::new(i18n_common(cx, "export_csv")).on_click(
                                move |_, _window, cx| {
                                    if let Some(editor) = csv.upgrade() {
                                        editor.update(cx, |this, cx| this.export_csv(cx));
                                    }
                                },
                            ))
                            .item(
                                PopupMenuItem::new(i18n_common(cx, "export_json")).on_click(move |_, _window, cx| {
                                    if let Some(editor) = json.upgrade() {
                                        editor.update(cx, |this, cx| this.export_json(cx));
                                    }
                                }),
                            )
                        }),
                )
            })
            .child(
                Button::new("pubsub-clear-btn")
                    .outline()
                    .icon(Icon::new(IconName::Eraser))
                    .label(i18n_pubsub_editor(cx, "clear"))
                    .disabled(!has_messages)
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.handle_clear(cx);
                    })),
            )
    }

    /// Renders the bottom toolbar: channel input, message input, and a publish button.
    fn render_publish_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .px_3()
            .py_2()
            .gap_2()
            .items_center()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                Input::new(&self.publish_channel_input_state)
                    .w(px(200.))
                    .flex_shrink_0(),
            )
            .child(Input::new(&self.publish_message_input_state).w_full().flex_1())
            .child(
                Button::new("pubsub-publish-btn")
                    .outline()
                    .label(i18n_pubsub_editor(cx, "publish"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.handle_publish(window, cx);
                    })),
            )
    }
}

impl Render for ZedisPubsubEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_empty = self.message_count == 0;

        v_flex()
            .id("pubsub-panel")
            .role(Role::Region)
            .test_support()
            .size_full()
            .overflow_hidden()
            .child(self.render_header(cx))
            .child(self.render_subscribe_bar(window, cx))
            // SUBSCRIBE missing / denied on this server (proxies that don't
            // forward subscriptions, restricted ACL users).
            .when_some(
                self.server_state.read(cx).command_block(ServerCommand::Subscribe),
                |this, status| {
                    this.child(
                        h_flex()
                            .px_3()
                            .py_1()
                            .child(unavailable_chip(cx, ServerCommand::Subscribe, status)),
                    )
                },
            )
            .when_some(self.status_line(cx), |this, status| {
                this.child(
                    div()
                        .px_3()
                        .py_1()
                        .child(Label::new(status).text_xs().text_color(cx.theme().muted_foreground)),
                )
            })
            .when_some(self.subscribe_error.clone(), |this, error| {
                this.child(
                    div()
                        .px_3()
                        .py_1()
                        .child(Alert::error("pubsub-subscribe-error", error).small()),
                )
            })
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .when(is_empty, |this| {
                        this.child(
                            Empty::new().size_full().header(
                                EmptyHeader::new().title(
                                    EmptyTitle::new().child(
                                        Label::new(i18n_pubsub_editor(cx, "no_messages"))
                                            .text_color(cx.theme().muted_foreground),
                                    ),
                                ),
                            ),
                        )
                    })
                    .when(!is_empty, |this| {
                        this.child(
                            div()
                                .size_full()
                                .font_family(get_mono_font_family())
                                .child(fitted_table(
                                    &self.table_state,
                                    DataTable::new(&self.table_state)
                                        .bordered(false)
                                        .scrollbar_visible(true, true),
                                )),
                        )
                    }),
            )
            // PUBLISH mutates server state (Capability::PublishMessage);
            // subscribing stays available read-only (Observe).
            .when(self.server_state.read(cx).can(Capability::PublishMessage), |this| {
                this.child(self.render_publish_bar(cx))
            })
            // PUBLISH the server forbids: name the reason where the bar was.
            .when_some(
                self.server_state.read(cx).blocked_by(Capability::PublishMessage),
                |this, (command, status)| {
                    this.child(h_flex().px_3().py_2().child(unavailable_chip(cx, command, status)))
                },
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
