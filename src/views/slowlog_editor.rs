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

/// Redis Slow Log viewer.
///
/// Displays a table of slow-query log entries fetched from the server's
/// periodic `SLOWLOG GET` refresh cycle (plus manual refresh). Columns:
/// Timestamp, Duration, Command, Client. Rows are sortable by arrival order
/// (newest first). On Valkey 8.1 the same table shows either of `COMMANDLOG`'s
/// size logs (large requests / large replies, fetched by the panel with a 30s
/// poll) behind a log-kind switch; the Duration column reads Size there.
use crate::connection::{
    Capability, CommandLogKind, LatencyEvent, LatencySample, ServerCommand, ServerDb, SlowLogEntry, SlowLogSettings,
    command_log_reset, command_logs, config_set, floors, get_server, is_subcommand, is_zedis_client_name,
    latency_history, latency_latest, latency_monitor_threshold, latency_reset, script_show, slow_logs,
    slowlog_settings,
};
use crate::error::Error;
use crate::helpers::saves_files;
use crate::helpers::{
    SlowlogAction, build_csv, djb2_hash, format_unix_secs, get_mono_font_family, humanize_keystroke, pacing,
};
use crate::states::{
    ServerEvent, ServerView, ZedisGlobalStore, ZedisServerState, command_unavailable_message, content_area_width,
    dialog_button_props, escalate_dangerous_body, i18n_common, i18n_hotkeys, i18n_monitor, i18n_slowlog_editor,
    update_app_state_and_save,
};
use crate::views::{
    ChartParams, ServerReport, ValueLabel, confirm_unlock_writes, export_to_file, format_timestamp_ms, make_line_chart,
    open_key_in_editor, open_server_report_dialog,
};
use ahash::AHashMap;
use gpui::{
    AnyElement, Edges, Entity, SharedString, Subscription, Task, WeakEntity, Window, div, prelude::*, px, rems,
};
#[cfg(test)]
use gpui::{App, FocusHandle, Focusable};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, StyledExt, WindowExt,
    alert::Alert,
    button::{Button, ButtonGroup, ButtonVariants},
    checkbox::Checkbox,
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle},
    h_flex,
    label::Label,
    menu::DropdownMenu,
    progress::Progress,
    table::{DataTable, TableState},
    v_flex,
};
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use zedis_core::tally::totals_by_command;
use zedis_ui::{
    CellAction, CellActionProvider, CellRenderer, CellStyle, CellStyleProvider, TextColumn, ZedisDialog,
    ZedisTextTable, bind_text_table_double_click, fitted_table, panel_header, panel_subbar,
};

// One file per tab / subsystem that has a life of its own.
mod commandlog;
mod latency;
mod table;
mod top_commands;

use table::{SlowLogRow, build_table, correlated_slowlog_count_for_event};
use top_commands::{filter_unit, format_us_as_ms};

/// Which sub-panel the performance view is showing. Slow Log is the
/// default — historically this view was slow-log only, so keeping it
/// as the landing tab avoids surprising users on upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PerformanceTab {
    SlowLog,
    TopCommands,
    Latency,
}

const PERFORMANCE_TABS: [PerformanceTab; 3] = [
    PerformanceTab::SlowLog,
    PerformanceTab::TopCommands,
    PerformanceTab::Latency,
];

/// Width of the toolbar's keyword box — the args it searches are long, so give
/// it room to hold a recognisable fragment of a key.
const KEYWORD_INPUT_WIDTH_REMS: f32 = 11.25;

/// Main Slow Log viewer component.
///
/// Subscribes to [`ServerEvent::ServerRedisInfoUpdated`] and
/// [`ServerEvent::ServerSelected`] so the table is refreshed whenever the
/// background poller delivers new `SLOWLOG GET` data or the user switches to a
/// different server connection.
///
/// Layout:
///   1. Toolbar  – snail icon + label + entry count + filters
///   2. Table    – slowlog rows (hidden when empty, replaced by a placeholder)
pub struct ZedisSlowlogEditor {
    server_state: Entity<ZedisServerState>,
    /// Whether the server can show a cached script's source (Valkey's
    /// `SCRIPT SHOW`, `floors::SCRIPT_SHOW`) — read by the table's cell
    /// actions, which have no context of their own, so it is a cell shared
    /// with them and refreshed as the server reports itself.
    script_show_supported: Rc<Cell<bool>>,
    /// Shared table state that owns the [`SlowlogTableDelegate`] and drives rendering.
    table_state: Entity<TableState<ZedisTextTable>>,
    _table_sub: Subscription,
    /// The [`ZedisServerState::slow_logs_generation`] the rows were built
    /// from: a heartbeat that brought no new log (all but one a minute)
    /// rebuilds nothing.
    shown_slow_logs: Option<u64>,
    /// Total number of filtered rows currently displayed.
    row_count: usize,
    /// All unfiltered rows from the server.
    all_rows: Vec<SlowLogRow>,
    /// Unique command names extracted from all rows, sorted alphabetically.
    available_commands: Vec<SharedString>,
    /// Currently selected commands for filtering. Empty means show all.
    selected_commands: HashSet<SharedString>,
    /// Minimum measure filter — milliseconds in the slow log, bytes in a
    /// size log (the box takes KB). 0 means no filter.
    min_amount: u64,
    duration_input_state: Entity<InputState>,
    /// Free-text filter, already trimmed + lowercased. Matched against the
    /// command, its arguments and the client. Empty means no filter.
    keyword: String,
    keyword_state: Entity<InputState>,
    /// Show slow-log entries originating from Zedis's own connections (`zedis:v…`).
    /// Off by default so periodic `SCAN` / `INFO` traffic doesn't bury real queries.
    show_own: bool,

    // --- Latency tab state (LATENCY LATEST / HISTORY / GRAPH / RESET) ---
    current_tab: PerformanceTab,
    /// Rows from `LATENCY LATEST` for the currently active server.
    latency_events: Vec<LatencyEvent>,
    /// Current `latency-monitor-threshold` (ms). 0 ⇒ latency tracking
    /// disabled; UI surfaces an explainer instead of an empty table.
    latency_threshold_ms: u64,
    /// `true` when LATENCY came back as `ERR unknown` — pre-2.8.13
    /// servers, or a build with the command stripped.
    latency_unsupported: bool,
    latency_loading: bool,
    /// Event whose drill-down (GRAPH + recent samples) is expanded
    /// below the row. At most one expanded at a time to keep the panel
    /// readable.
    expanded_event: Option<SharedString>,
    /// Cached `LATENCY HISTORY <event>` samples. Drives the GPU
    /// sparkline (we render this rather than the server-side ASCII
    /// `LATENCY GRAPH` so the chart scales with the panel and the
    /// styling matches the Metrics view's line canvases).
    event_histories: AHashMap<SharedString, Vec<LatencySample>>,
    _latency_task: Option<Task<()>>,
    _event_detail_task: Option<Task<()>>,
    _slowlog_reset_task: Option<Task<()>>,
    /// 5-second auto-poll task for the Latency tab. Holds a Task whose
    /// drop cancels the loop, so switching tabs (or destroying the view)
    /// stops polling without explicit teardown.
    _latency_poll_task: Option<Task<()>>,

    /// Which log the SlowLog / Top Commands tabs show: the slow log every
    /// server has (from the heartbeat), or one of Valkey 8.1's COMMANDLOG
    /// size logs, fetched by the panel itself.
    log_kind: CommandLogKind,
    /// The size log's entries (`COMMANDLOG GET`), newest first — the slow
    /// log's live on the server state.
    commandlog_entries: Vec<SlowLogEntry>,
    commandlog_loading: bool,
    _commandlog_task: Option<Task<()>>,
    /// 30-second poll while a size log is shown; dropped on the switch back
    /// to the slow log.
    _commandlog_poll_task: Option<Task<()>>,

    /// Time window in unix seconds (inclusive). When set, the slow-log
    /// table is filtered to rows whose `raw_timestamp` falls inside the
    /// window — used by the "N slow nearby" chip on the Latency tab to
    /// jump the user back with the relevant rows in view. `None` means
    /// no window filter is active.
    window_filter: Option<(i64, i64)>,
    /// Label rendered inside the "filter active" pill so the user
    /// remembers why the table is showing a subset (e.g. "near fork at
    /// 2026-05-28 14:32:00"). Cleared together with `window_filter`.
    window_filter_label: Option<SharedString>,
    /// What the server records — `slowlog-log-slower-than` and
    /// `slowlog-max-len` — read best-effort with each slow log and printed
    /// above the table. The Latency tab says its threshold; this tab used to
    /// say nothing about why its table was empty or short (#238). `None`
    /// until read, and when the server would not say.
    slowlog_settings: Option<SlowLogSettings>,
    slowlog_loading: bool,
    _slowlog_fetch_task: Option<Task<()>>,
    _slowlog_settings_task: Option<Task<()>>,

    _subscriptions: Vec<Subscription>,
}

impl ZedisSlowlogEditor {
    /// Creates a new [`ZedisSlowlogEditor`], immediately populating the table with
    /// whatever slow-log data is already cached on the server state, and wiring up
    /// a subscription to keep it in sync with future updates.
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut gpui::Context<Self>) -> Self {
        let mut subscriptions = Vec::new();

        // No latency events at construction time — they get populated
        // by the first `fetch_latency` call when the user enters the
        // Latency tab. Initial rows therefore have no correlation chips,
        // which is correct (we have nothing to correlate against yet).
        let show_own = cx.global::<ZedisGlobalStore>().read(cx).slowlog_show_own_commands();
        let all_rows = Self::build_all_rows(server_state.read(cx).slow_logs(), CommandLogKind::Slow, &[]);
        let shown_slow_logs = Some(server_state.read(cx).slow_logs_generation());
        let available_commands = Self::extract_commands(&all_rows);
        let filtered: Vec<SlowLogRow> = all_rows.iter().filter(|row| show_own || !row.is_own).cloned().collect();
        let row_count = filtered.len();
        let editor_weak = cx.entity().downgrade();
        // Read by the table's cell actions, which have no context of their
        // own; set as the server reports itself (the subscription below).
        let script_show_supported = Rc::new(Cell::new(false));
        let table_state = cx.new(|cx| {
            TableState::new(
                build_table(
                    editor_weak,
                    CommandLogKind::Slow,
                    script_show_supported.clone(),
                    window,
                    cx,
                ),
                window,
                cx,
            )
        });
        let table_sub = bind_text_table_double_click(&table_state, window, cx);
        table_state.update(cx, |state, _| {
            state
                .delegate_mut()
                .set_rows(filtered.iter().map(SlowLogRow::cells).collect());
        });

        let duration_input_state = cx.new(|cx| InputState::new(window, cx).clean_on_escape().placeholder("0"));

        subscriptions.push(
            cx.subscribe_in(&duration_input_state, window, |this, state, event, _window, cx| {
                if let InputEvent::Change = event {
                    let text = state.read(cx).value();
                    this.min_amount = text.trim().parse::<u64>().unwrap_or(0) * filter_unit(this.log_kind);
                    this.apply_filters(cx);
                }
            }),
        );

        // Free-text filter over command / args / client — the duration threshold
        // only answers "how slow", not "what". Filters live as you type: the rows
        // are already in memory (SLOWLOG GET is capped), so there is nothing to
        // debounce.
        let keyword_state = cx.new(|cx| {
            InputState::new(window, cx)
                .clean_on_escape()
                .placeholder(i18n_common(cx, "keyword_placeholder"))
        });
        subscriptions.push(
            cx.subscribe_in(&keyword_state, window, |this, state, event, _window, cx| {
                if let InputEvent::Change = event {
                    this.keyword = state.read(cx).value().trim().to_lowercase();
                    this.apply_filters(cx);
                }
            }),
        );

        // Refresh table whenever the server delivers updated slow-log data or the
        // active server connection changes. The early-return on equal timestamps
        // prevents redundant re-renders when the data hasn't actually changed.
        subscriptions.push(
            cx.subscribe_in(&server_state, window, |this, _state, event, window, cx| {
                // The server's word on `SCRIPT SHOW` arrives with its version.
                this.script_show_supported
                    .set(this.server_state.read(cx).supports(floors::SCRIPT_SHOW));
                // A new server starts on its slow log — the size log shown was
                // the previous server's — and its own settings are read.
                if matches!(event, ServerEvent::ServerSelected(_)) {
                    this.set_log_kind(CommandLogKind::Slow, window, cx);
                    this.fetch_slowlog_settings(cx);
                }
                // A size log is the panel's own fetch, not the heartbeat's.
                if !this.log_kind.is_slow() {
                    return;
                }
                if matches!(
                    event,
                    ServerEvent::ServerRedisInfoUpdated | ServerEvent::ServerSelected(_)
                ) {
                    // Skip the rebuild — every row formatted, per master —
                    // when the log is the one already shown.
                    let generation = this.server_state.read(cx).slow_logs_generation();
                    if this.shown_slow_logs == Some(generation) {
                        return;
                    }
                    this.shown_slow_logs = Some(generation);
                    // Use the current latency_events snapshot so chips appear
                    // immediately when slowlog refreshes after latency was
                    // already populated.
                    let new_rows = this.rows_from_current_log(cx);
                    this.replace_rows(new_rows, cx);
                    // A setting changed elsewhere (the Config panel, redis-cli)
                    // is picked up with the next sample.
                    this.fetch_slowlog_settings(cx);
                }
            }),
        );

        let mut editor = Self {
            server_state,
            script_show_supported,
            table_state,
            _table_sub: table_sub,
            shown_slow_logs,
            row_count,
            all_rows,
            available_commands,
            selected_commands: HashSet::new(),
            min_amount: 0,
            duration_input_state,
            keyword: String::new(),
            keyword_state,
            show_own,
            current_tab: PerformanceTab::SlowLog,
            latency_events: Vec::new(),
            latency_threshold_ms: 0,
            latency_unsupported: false,
            latency_loading: false,
            expanded_event: None,
            event_histories: AHashMap::new(),
            _latency_task: None,
            _event_detail_task: None,
            _slowlog_reset_task: None,
            _latency_poll_task: None,
            log_kind: CommandLogKind::Slow,
            commandlog_entries: Vec::new(),
            commandlog_loading: false,
            _commandlog_task: None,
            _commandlog_poll_task: None,
            window_filter: None,
            window_filter_label: None,
            slowlog_settings: None,
            slowlog_loading: false,
            _slowlog_fetch_task: None,
            _slowlog_settings_task: None,
            _subscriptions: subscriptions,
        };
        editor.fetch_slowlog_settings(cx);
        editor
    }

    /// Manually pull `SLOWLOG GET` now so users don't have to wait for the next
    /// background heartbeat tick after running a slow query.
    pub(super) fn fetch_slowlog_now(&mut self, cx: &mut gpui::Context<Self>) {
        if !self.log_kind.is_slow() {
            self.fetch_commandlog(cx);
            return;
        }
        if self.slowlog_loading {
            return;
        }
        let state = self.server_state.read(cx);
        if state.server_id().is_empty() {
            return;
        }
        let at = state.at();
        self.slowlog_loading = true;
        cx.notify();
        self._slowlog_fetch_task = Some(cx.spawn(async move |handle, cx| {
            let result: std::result::Result<Vec<SlowLogEntry>, Error> =
                cx.background_spawn(async move { Ok(slow_logs(&at).await?) }).await;
            let _ = handle.update(cx, |this, cx| {
                this.slowlog_loading = false;
                match result {
                    Ok(entries) => {
                        this.server_state.update(cx, |state, cx| {
                            state.apply_slow_logs(entries, cx);
                        });
                        this.fetch_slowlog_settings(cx);
                    }
                    Err(err) => {
                        this.server_state.update(cx, |state, cx| {
                            if !state.note_command_error(&err, cx) {
                                state.emit_error_notification(err.to_string().into(), cx);
                            }
                        });
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Returns why a destructive or config write action is hard-blocked here
    /// (StrictReadOnly, non-SafeMode read-only, or denied `ConfigSet` probe).
    /// SafeMode `write_locked` stays clickable and unlocks via `confirm_unlock_writes`.
    pub(super) fn write_block_reason(&self, requires_config_write: bool, cx: &gpui::App) -> Option<SharedString> {
        let state = self.server_state.read(cx);
        if state.is_strict_readonly() {
            return Some(i18n_common(cx, "strict_readonly_locked"));
        }
        if !state.is_write_locked() && state.readonly() {
            return Some(i18n_common(cx, state.readonly_reason_key()));
        }
        if requires_config_write && let Some((cmd, status)) = state.blocked_by(Capability::ConfigWrite) {
            return Some(command_unavailable_message(cx, cmd, status));
        }
        None
    }

    /// Gate a write action cleanly against read-only / denied capability and
    /// prompt `confirm_unlock_writes` when in entry-level SafeMode lock.
    pub(super) fn guard_write_action<F>(
        &mut self,
        requires_config_write: bool,
        command_line: Option<&str>,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
        action: F,
    ) where
        F: Fn(&mut Self, &mut Window, &mut gpui::Context<Self>) + 'static,
    {
        if self.write_block_reason(requires_config_write, cx).is_some() || window.has_active_dialog(cx) {
            return;
        }
        if self.server_state.read(cx).is_write_locked() {
            let editor = cx.entity().downgrade();
            confirm_unlock_writes(
                self.server_state.clone(),
                None,
                command_line,
                window,
                cx,
                move |window, cx| {
                    if let Some(editor) = editor.upgrade() {
                        editor.update(cx, |this, cx| action(this, window, cx));
                    }
                },
            );
            return;
        }
        action(self, window, cx);
    }

    /// Read the two settings behind the slow log, best-effort: a refusal
    /// (`CONFIG` hidden by a managed cloud, a user without `@admin`) leaves
    /// them unknown and the line above the table unsaid.
    fn fetch_slowlog_settings(&mut self, cx: &mut gpui::Context<Self>) {
        let state = self.server_state.read(cx);
        if state.server_id().is_empty() {
            return;
        }
        let at = state.at();
        self._slowlog_settings_task = Some(cx.spawn(async move |handle, cx| {
            let settings = cx.background_spawn(async move { slowlog_settings(&at).await }).await;
            let _ = handle.update(cx, |this, cx| {
                this.slowlog_settings = settings.ok().filter(|settings| !settings.is_unknown());
                cx.notify();
            });
        }));
    }

    /// What the server records, said above the Slow Log table: the threshold
    /// and the length kept — or that logging is off, which is why the table
    /// is empty — with the way to the Config panel beside it (#238). Nothing
    /// for a size log (its thresholds are in its empty state) or where the
    /// settings could not be read.
    fn render_slowlog_settings_line(&self, cx: &mut gpui::Context<Self>) -> Option<AnyElement> {
        if !self.log_kind.is_slow() {
            return None;
        }
        let settings = self.slowlog_settings?;
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let mut color = cx.theme().muted_foreground;
        let mut parts: Vec<String> = Vec::new();
        if settings.is_disabled() {
            parts.push(i18n_slowlog_editor(cx, "settings_disabled").to_string());
            color = cx.theme().yellow;
        } else if settings.logs_every_command() {
            parts.push(i18n_slowlog_editor(cx, "settings_every_command").to_string());
        } else if let Some(us) = settings.slower_than_us {
            let threshold = format_us_as_ms(u64::try_from(us).unwrap_or(0));
            parts.push(
                rust_i18n::t!(
                    "slowlog_editor.settings_slower_than",
                    threshold = threshold,
                    locale = locale
                )
                .to_string(),
            );
        }
        if let Some(max) = settings.max_len {
            parts.push(rust_i18n::t!("slowlog_editor.settings_max_len", max = max, locale = locale).to_string());
        }
        if parts.is_empty() {
            return None;
        }
        Some(
            h_flex()
                .mx_3()
                .mt_2()
                .gap_2()
                .items_center()
                .flex_wrap()
                .child(
                    Label::new(SharedString::from(parts.join(" · ")))
                        .text_xs()
                        .text_color(color),
                )
                .child(
                    Button::new("slowlog-open-config")
                        .ghost()
                        .xsmall()
                        .label(i18n_slowlog_editor(cx, "settings_open_config"))
                        .on_click(|_, _w, cx| {
                            cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                                store.update(cx, |state, cx| state.go_to_view(ServerView::Config, cx));
                            });
                        }),
                )
                .into_any_element(),
        )
    }

    /// The empty state of the shown log: the slow log explains the periodic
    /// refresh, a size log its thresholds — or "Loading…" while its first
    /// fetch is out.
    fn empty_message(&self, cx: &gpui::App) -> SharedString {
        if self.log_kind.is_slow() {
            i18n_slowlog_editor(cx, "no_slowlogs")
        } else if self.commandlog_loading {
            i18n_common(cx, "loading")
        } else {
            i18n_slowlog_editor(cx, "no_commandlogs")
        }
    }

    /// Toggles whether slow-log entries from Zedis's own connections are shown.
    pub(super) fn set_show_own(&mut self, show: bool, cx: &mut gpui::Context<Self>) {
        self.show_own = show;
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.apply_slowlog_show_own_commands(show, cx));
        update_app_state_and_save(cx, "slowlog_show_own_commands", move |state, _| {
            state.set_slowlog_show_own_commands(show);
        });
        self.apply_filters(cx);
    }

    pub(super) fn render_empty_state(&self, cx: &mut gpui::Context<Self>) -> AnyElement {
        let empty_message = self.empty_message(cx);
        let muted = cx.theme().muted_foreground;
        let own_hidden_count = if self.show_own {
            0
        } else {
            self.all_rows.iter().filter(|row| row.is_own).count()
        };
        let other_filters_active = !self.selected_commands.is_empty()
            || self.min_amount > 0
            || !self.keyword.is_empty()
            || self.window_filter.is_some();

        let mut header = EmptyHeader::new().title(EmptyTitle::new().child(Label::new(empty_message).text_color(muted)));
        let mut empty = Empty::new().size_full();

        if !self.all_rows.is_empty() && !other_filters_active && own_hidden_count > 0 {
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
            let desc = rust_i18n::t!(
                "slowlog_editor.only_own_hidden",
                count = own_hidden_count,
                locale = locale
            )
            .to_string();
            header = header.description(EmptyDescription::new().child(Label::new(desc).text_sm().text_color(muted)));
            empty = empty.header(header).content(
                EmptyContent::new().child(
                    Button::new("slowlog-empty-show-own")
                        .outline()
                        .small()
                        .label(i18n_slowlog_editor(cx, "show_own"))
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.set_show_own(true, cx);
                        })),
                ),
            );
            return empty.into_any_element();
        }

        empty = empty.header(header);
        if !self.all_rows.is_empty() && other_filters_active {
            empty = empty.content(
                EmptyContent::new().child(
                    Button::new("slowlog-empty-clear-filters")
                        .outline()
                        .small()
                        .label(i18n_common(cx, "clear"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.selected_commands.clear();
                            this.min_amount = 0;
                            this.duration_input_state
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            this.keyword.clear();
                            this.keyword_state.update(cx, |s, cx| s.set_value("", window, cx));
                            this.window_filter = None;
                            this.window_filter_label = None;
                            this.apply_filters(cx);
                        })),
                ),
            );
        }
        empty.into_any_element()
    }

    /// Single entry point for switching the active sub-tab. Centralises
    /// the side-effect of starting/stopping the Latency auto-poll loop
    /// so we don't have to remember to start the timer at every site
    /// that sets `current_tab`.
    fn set_tab(&mut self, tab: PerformanceTab, cx: &mut gpui::Context<Self>) {
        if self.current_tab == tab {
            return;
        }
        self.current_tab = tab;
        match tab {
            PerformanceTab::Latency => self.start_latency_polling(cx),
            PerformanceTab::SlowLog | PerformanceTab::TopCommands => self.stop_latency_polling(),
        }
    }

    /// Focus the SlowLog keyword filter input when the SlowLog sub-tab is active (`⌘F`).
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if self.current_tab == PerformanceTab::SlowLog {
            self.keyword_state.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    #[cfg(test)]
    pub(crate) fn active_search_focus(&self, cx: &App) -> FocusHandle {
        self.keyword_state.focus_handle(cx)
    }
}

impl gpui::Render for ZedisSlowlogEditor {
    /// Renders the slow-log viewer.
    ///
    /// When there are no entries the table area is replaced by a centered
    /// placeholder message. Otherwise the [`DataTable`] is rendered with
    /// alternating row stripes and visible scrollbars.
    fn render(&mut self, _window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let is_empty = self.row_count == 0;
        let total_count = self.all_rows.len();
        let own_hidden = !self.show_own && self.all_rows.iter().any(|row| row.is_own);
        let has_filter =
            !self.selected_commands.is_empty() || self.min_amount > 0 || !self.keyword.is_empty() || own_hidden;

        // Count label: show "filtered/total" when filters are active
        let count_label = if has_filter {
            format!("({}/{})", self.row_count, total_count)
        } else {
            format!("({})", total_count)
        };

        v_flex()
            .size_full()
            .overflow_hidden()
            // Toolbar. One row where it fits; where it does not, the
            // actions drop to a second row instead of running off the edge
            // (at 900px Export and Reset could not be reached).
            .child(
                panel_header()
                    .justify_between()
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_2()
                            .items_center()
                            .child(Icon::new(IconName::Snail))
                            .child(
                                Label::new(i18n_slowlog_editor(cx, "panel_title"))
                                    .font_semibold()
                                    .text_color(cx.theme().foreground),
                            )
                            // Tab switcher: SlowLog ↔ Top Commands ↔ Latency.
                            .child(
                                ButtonGroup::new("perf-tabs")
                                    .compact()
                                    .small()
                                    .outline()
                                    .children(PERFORMANCE_TABS.into_iter().map(|tab| {
                                        let (id, key) = match tab {
                                            PerformanceTab::SlowLog => ("perf-tab-slowlog", "tab_slowlog"),
                                            PerformanceTab::TopCommands => {
                                                ("perf-tab-top-commands", "tab_top_commands")
                                            }
                                            PerformanceTab::Latency => ("perf-tab-latency", "tab_latency"),
                                        };
                                        Button::new(id)
                                            .label(i18n_slowlog_editor(cx, key))
                                            .selected(self.current_tab == tab)
                                    }))
                                    .on_click(cx.listener(|this, clicks: &Vec<usize>, _w, cx| {
                                        if let Some(&tab) = clicks.first().and_then(|ix| PERFORMANCE_TABS.get(*ix)) {
                                            this.set_tab(tab, cx);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                Label::new(count_label)
                                    .text_color(cx.theme().muted_foreground)
                                    .text_sm(),
                            ),
                    )
                    .child(div().flex_none().child(self.render_header_actions(cx))),
            )
            .children(self.render_filter_subbar(cx))
            // Body — slowlog table or latency panel depending on active tab.
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .when(self.current_tab == PerformanceTab::SlowLog, |this| {
                        let window_pill = self.window_filter_label.clone();
                        let settings_line = self.render_slowlog_settings_line(cx);
                        this
                            // What the server records, whether or not it has
                            // recorded anything yet.
                            .children(settings_line)
                            // Pill banner sits above both the empty-state
                            // message and the table so users always see why
                            // the table is narrowed even when the filter
                            // happens to yield zero rows.
                            .when_some(window_pill, |this, label| {
                                this.child(self.render_window_pill(label, cx))
                            })
                            .when(is_empty, |this| this.child(self.render_empty_state(cx)))
                            .when(!is_empty, |this| {
                                this.child(fitted_table(
                                    &self.table_state,
                                    DataTable::new(&self.table_state)
                                        .bordered(false)
                                        .scrollbar_visible(true, true),
                                ))
                            })
                    })
                    .when(self.current_tab == PerformanceTab::TopCommands, |this| {
                        this.child(self.render_top_commands_body(cx))
                    })
                    .when(self.current_tab == PerformanceTab::Latency, |this| {
                        this.child(self.render_latency_body(cx))
                    }),
            )
            // The toolbar Export dropdown dispatches these; handle them
            // here on the panel root (same pattern as `EditorAction`).
            .on_action(cx.listener(|this, event: &SlowlogAction, _window, cx| match event {
                SlowlogAction::ExportCsv => this.export_csv(cx),
                SlowlogAction::ExportJson => this.export_json(cx),
                SlowlogAction::ToggleCommand(ix) => {
                    // The action carries an index into `available_commands` (it has
                    // to be `Copy`), so resolve it back to the name here. A stale
                    // index — the list is rebuilt on every refresh — simply misses.
                    if let Some(cmd) = this.available_commands.get(*ix as usize).cloned() {
                        this.toggle_command(cmd, cx);
                    }
                }
                SlowlogAction::ClearCommands => {
                    this.selected_commands.clear();
                    this.apply_filters(cx);
                }
            }))
            .into_any_element()
    }
}

fn centered_message(text: SharedString, color: gpui::Hsla) -> impl IntoElement {
    Empty::new()
        .size_full()
        .header(EmptyHeader::new().title(EmptyTitle::new().child(Label::new(text).text_color(color))))
}

fn severity_color(ms: i64, cx: &gpui::App) -> gpui::Hsla {
    let theme = cx.theme();
    match ms {
        i64::MIN..0 => theme.muted_foreground,
        0..=100 => theme.green,
        101..=1000 => theme.yellow,
        _ => theme.red,
    }
}

fn format_unix_seconds(ts: i64) -> String {
    if ts <= 0 {
        return "--".to_string();
    }
    format_unix_secs(ts).unwrap_or_else(|| ts.to_string())
}

#[cfg(test)]
mod tests {
    use super::top_commands::aggregate_commands;
    use super::{CommandLogKind, SlowLogEntry, SlowLogRow, format_us_as_ms};
    use std::time::Duration;

    fn row(command: &str, duration_us: u64) -> SlowLogRow {
        SlowLogRow {
            timestamp: "2026-08-02 10:00:00".into(),
            raw_timestamp: 0,
            amount_text: "--".into(),
            amount: duration_us / 1000,
            amount_fine: duration_us,
            command: command.to_string().into(),
            args: "".into(),
            client: "".into(),
            is_own: false,
            correlated_event: None,
        }
    }

    #[test]
    fn aggregates_by_command_ranked_by_total_time() {
        let rows = vec![
            row("GET", 2_000),
            row("HGETALL", 30_000),
            row("GET", 4_000),
            row("KEYS", 20_000),
        ];
        let aggs = aggregate_commands(&rows);
        assert_eq!(aggs.len(), 3);
        // Ranked by total time: HGETALL(30ms) > KEYS(20ms) > GET(6ms).
        assert_eq!(aggs[0].command.as_ref(), "HGETALL");
        assert_eq!(aggs[1].command.as_ref(), "KEYS");
        assert_eq!(aggs[2].command.as_ref(), "GET");
        assert_eq!(aggs[2].count, 2);
        assert_eq!(aggs[2].total, 6_000);
        assert_eq!(aggs[2].max, 4_000);
        let share_sum: f64 = aggs.iter().map(|a| a.share_pct).sum();
        assert!((share_sum - 100.0).abs() < 1e-6);
    }

    /// A container's subcommand is part of the command whatever version
    /// the server is: `CONFIG GET` is the command and `maxmemory` its
    /// argument. The set this was asked of was built at version 0.0.0, which
    /// every command postdates, so it was empty and the column said `CONFIG`.
    #[test]
    fn a_subcommand_is_part_of_the_command() {
        crate::init_embedded_commands();
        let entry = |args: &[&str]| SlowLogEntry {
            id: 1,
            timestamp: 1,
            duration: Duration::from_micros(10),
            amount: 10,
            args: args.iter().map(|arg| arg.to_string()).collect(),
            client_addr: None,
            client_name: None,
        };
        let row = SlowLogRow::from_entry(&entry(&["config", "get", "maxmemory"]), CommandLogKind::Slow);
        assert_eq!((row.command.as_ref(), row.args.as_ref()), ("CONFIG GET", "maxmemory"));
        // A key that happens to spell a subcommand is still a key.
        let row = SlowLogRow::from_entry(&entry(&["GET", "set"]), CommandLogKind::Slow);
        assert_eq!((row.command.as_ref(), row.args.as_ref()), ("GET", "set"));
    }

    #[test]
    fn empty_rows_yield_no_aggregates() {
        assert!(aggregate_commands(&[]).is_empty());
    }

    #[test]
    fn formats_microseconds_as_ms() {
        assert_eq!(format_us_as_ms(12_500), "12.5 ms");
        assert_eq!(format_us_as_ms(400), "0.4 ms");
    }

    #[gpui::test]
    fn show_own_defaults_hidden_with_empty_cta_and_badge_and_filters_top_commands(cx: &mut gpui::TestAppContext) {
        use super::{PerformanceTab, ZedisSlowlogEditor, djb2_hash};
        use crate::helpers::DEFAULT_UI_FONT_SIZE;
        use crate::states::ZedisServerState;
        use crate::test_support::init_ui;
        use gpui::{AppContext, Role, px, size};
        use gpui_kit::component::{Root, Theme};
        use gpui_kit::test::{TestQueryExt, TestWindowExt};

        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());
        let handle = cx.open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisSlowlogEditor::new(server_state.clone(), window, cx));
            view.update(cx, |this, cx| {
                let own_entry = SlowLogEntry {
                    id: 1,
                    timestamp: 1_700_000_000,
                    duration: Duration::from_micros(15_000),
                    amount: 15_000,
                    args: vec!["SCAN".into(), "0".into()],
                    client_addr: Some("127.0.0.1:50000".into()),
                    client_name: Some("zedis:v0.25.0-conn".into()),
                };
                this.all_rows = vec![SlowLogRow::from_entry(&own_entry, CommandLogKind::Slow)];
                this.apply_filters(cx);
            });
            Root::new(view, window, cx)
        });
        cx.run_until_parked();

        // Initially hidden in SlowLog tab, with the helpful "Show this app" CTA.
        cx.update_window(handle.into(), |root, window, cx| {
            window.render_frame(cx);
            let view = root
                .downcast::<Root>()
                .expect("root")
                .read(cx)
                .view()
                .clone()
                .downcast::<ZedisSlowlogEditor>()
                .expect("slowlog editor");
            assert!(!view.read(cx).show_own);
            assert_eq!(view.read(cx).row_count, 0);
            assert!(window.find("slowlog-empty-show-own").visible());
            window.click("perf-tab-top-commands", cx);
        })
        .expect("slowlog empty cta");
        cx.run_until_parked();

        // Top Commands also hides own-app entries until toggled on via CTA.
        cx.update_window(handle.into(), |root, window, cx| {
            window.render_frame(cx);
            let view = root
                .downcast::<Root>()
                .expect("root")
                .read(cx)
                .view()
                .clone()
                .downcast::<ZedisSlowlogEditor>()
                .expect("slowlog editor");
            assert_eq!(view.read(cx).current_tab, PerformanceTab::TopCommands);
            assert!(window.try_find(("agg-view-rows", djb2_hash("SCAN"))).is_none());
            assert!(window.find("slowlog-empty-show-own").visible());
            window.click("slowlog-empty-show-own", cx);
        })
        .expect("top commands empty cta");
        cx.run_until_parked();

        // Clicking CTA reveals Top Commands aggregation and SlowLog row with "This app" badge.
        cx.update_window(handle.into(), |root, window, cx| {
            window.render_frame(cx);
            let view = root
                .downcast::<Root>()
                .expect("root")
                .read(cx)
                .view()
                .clone()
                .downcast::<ZedisSlowlogEditor>()
                .expect("slowlog editor");
            assert!(view.read(cx).show_own);
            assert!(window.find(("agg-view-rows", djb2_hash("SCAN"))).visible());
            window.click("perf-tab-slowlog", cx);
        })
        .expect("top commands revealed");
        cx.run_until_parked();

        cx.update_window(handle.into(), |root, window, cx| {
            window.render_frame(cx);
            let view = root
                .downcast::<Root>()
                .expect("root")
                .read(cx)
                .view()
                .clone()
                .downcast::<ZedisSlowlogEditor>()
                .expect("slowlog editor");
            assert_eq!(view.read(cx).row_count, 1);
            let labels: Vec<String> = window
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|l| l.value().map(str::to_string))
                .collect();
            assert!(
                labels.iter().any(|l| l == "This app"),
                "expected 'This app' badge label in {labels:?}"
            );
        })
        .expect("slowlog row and badge visible");
    }

    #[gpui::test]
    fn latency_and_top_commands_columns_scale_with_rem_size(cx: &mut gpui::TestAppContext) {
        use super::{PerformanceTab, ZedisSlowlogEditor, djb2_hash};
        use crate::connection::LatencyEvent;
        use crate::helpers::DEFAULT_UI_FONT_SIZE;
        use crate::states::ZedisServerState;
        use crate::test_support::init_ui;
        use gpui::{AppContext, px, size};
        use gpui_kit::component::{Root, Theme};
        use gpui_kit::test::TestWindowExt;

        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut view_slot = None;
        let handle = cx.open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisSlowlogEditor::new(server_state.clone(), window, cx));
            view.update(cx, |this, cx| {
                this.current_tab = PerformanceTab::Latency;
                this.latency_events = vec![LatencyEvent {
                    event: "command".into(),
                    timestamp: 1_700_000_000,
                    latest_ms: 42,
                    max_ms: 120,
                    avg_ms: Some(64.5),
                    avg_samples: 10,
                    avg_exact: true,
                }];
                let entry = SlowLogEntry {
                    id: 1,
                    timestamp: 1_700_000_000,
                    duration: Duration::from_micros(15_000),
                    amount: 15_000,
                    args: vec!["SCAN".into(), "0".into()],
                    client_addr: Some("127.0.0.1:50000".into()),
                    client_name: None,
                };
                this.all_rows = vec![SlowLogRow::from_entry(&entry, CommandLogKind::Slow)];
                this.apply_filters(cx);
            });
            view_slot = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        let view = view_slot.expect("slowlog editor");

        let toggle_x_14 = cx
            .update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                let toggle = window.find(("latency-toggle", djb2_hash("command")));
                assert!(toggle.visible());
                toggle.bounds().origin.x
            })
            .expect("window is open");

        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(20.)));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let toggle = window.find(("latency-toggle", djb2_hash("command")));
            assert!(toggle.visible());
            assert_ne!(toggle.bounds().origin.x, toggle_x_14);

            view.update(cx, |this, cx| {
                this.current_tab = PerformanceTab::TopCommands;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.find(("agg-view-rows", djb2_hash("SCAN"))).visible());
        })
        .expect("window is open");
    }

    #[gpui::test]
    fn slowlog_refresh_button_loads_entries_via_scripted_carrier(cx: &mut gpui::TestAppContext) {
        use super::ZedisSlowlogEditor;
        use crate::connection::{RedisServer, ScriptedRespCarrier, register_test_server};
        use crate::helpers::DEFAULT_UI_FONT_SIZE;
        use crate::states::ZedisServerState;
        use crate::test_support::init_ui;
        use gpui::{AppContext, px, size};
        use gpui_kit::component::{Root, Theme};
        use gpui_kit::test::TestWindowExt;

        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let carrier = ScriptedRespCarrier::standalone("7.2.4");
        carrier.on_command(
            &["SLOWLOG", "GET"],
            b"*1\r\n*6\r\n:42\r\n:1700000000\r\n:18000\r\n*2\r\n$3\r\nGET\r\n$3\r\nfoo\r\n$15\r\n127.0.0.1:50000\r\n$0\r\n\r\n",
        );
        let guard = register_test_server(
            RedisServer {
                name: "slowlog-refresh-test".into(),
                host: "127.0.0.1".into(),
                port: 6379,
                ..Default::default()
            },
            carrier,
        );
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| {
            state.select(guard.server_id().to_string().into(), 0, cx);
        });
        cx.run_until_parked();

        let mut view_slot = None;
        let handle = cx.open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisSlowlogEditor::new(server_state.clone(), window, cx));
            view_slot = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        let view = view_slot.expect("slowlog editor");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(view.read(cx).row_count, 0);
            assert!(window.find("slowlog-refresh").visible());
            window.click("slowlog-refresh", cx);
        })
        .expect("click slowlog-refresh");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(view.read(cx).row_count, 1);
            assert_eq!(view.read(cx).all_rows[0].command.as_ref(), "GET");
            assert_eq!(window.find("slowlog-reset").disabled(), None);
        })
        .expect("slowlog refreshed");
    }

    #[gpui::test]
    fn reset_and_enable_buttons_gate_on_empty_strict_readonly_safe_mode_and_confirm(cx: &mut gpui::TestAppContext) {
        use super::{PerformanceTab, ZedisSlowlogEditor};
        use crate::connection::{AccessMode, LatencyEvent, RedisServer, ScriptedRespCarrier, register_test_server};
        use crate::helpers::DEFAULT_UI_FONT_SIZE;
        use crate::states::ZedisServerState;
        use crate::test_support::init_ui;
        use gpui::{AppContext, px, size};
        use gpui_kit::component::{Root, Theme, WindowExt};
        use gpui_kit::test::TestWindowExt;
        use std::time::Duration;

        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let guard = register_test_server(
            RedisServer {
                name: "slowlog-gate-prod".into(),
                host: "127.0.0.1".into(),
                port: 6379,
                write_lock: Some(true),
                ..Default::default()
            },
            ScriptedRespCarrier::standalone("7.2.4"),
        );
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| {
            state.select(guard.server_id().to_string().into(), 0, cx);
            state.set_access_mode_for_test(AccessMode::ReadWrite);
        });
        cx.run_until_parked();

        let mut view_slot = None;
        let handle = cx.open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisSlowlogEditor::new(server_state.clone(), window, cx));
            view_slot = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        let view = view_slot.expect("slowlog editor");

        // Empty logs disable reset buttons; populate rows and events next.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("slowlog-reset").disabled(), Some(true));
            view.update(cx, |this, cx| {
                this.current_tab = PerformanceTab::Latency;
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(window.find("latency-reset").disabled(), Some(true));
            view.update(cx, |this, cx| {
                let entry = SlowLogEntry {
                    id: 1,
                    timestamp: 1_700_000_000,
                    duration: Duration::from_micros(15_000),
                    amount: 15_000,
                    args: vec!["GET".into(), "k".into()],
                    client_addr: Some("127.0.0.1:50000".into()),
                    client_name: None,
                };
                this.all_rows = vec![SlowLogRow::from_entry(&entry, CommandLogKind::Slow)];
                this.latency_events = vec![LatencyEvent {
                    event: "command".into(),
                    timestamp: 1_700_000_000,
                    latest_ms: 42,
                    max_ms: 120,
                    avg_ms: Some(64.5),
                    avg_samples: 10,
                    avg_exact: true,
                }];
                this.apply_filters(cx);
            });
        })
        .expect("empty states disabled");
        cx.run_until_parked();

        // Clicking latency-reset opens a danger confirm dialog without wiping events first.
        server_state.update(cx, |state, cx| {
            state.set_access_mode_for_test(AccessMode::ReadWrite);
            cx.notify();
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(!server_state.read(cx).is_write_locked());
            assert_eq!(window.find("latency-reset").disabled(), None);
            assert_eq!(window.find("latency-enable-tracking").disabled(), None);
            assert!(!window.has_active_dialog(cx));
            window.click("latency-reset", cx);
        })
        .expect("click latency-reset");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx), "latency-reset must confirm first");
            assert_eq!(window.find("zedis-dialog-ok").label(), Some("Reset"));
            assert_eq!(view.read(cx).latency_events.len(), 1);
            window.close_dialog(cx);
        })
        .expect("latency reset confirm visible");
        cx.run_until_parked();

        // StrictReadOnly disables latency-reset, latency-enable-tracking, and slowlog-reset.
        server_state.update(cx, |state, cx| {
            state.set_access_mode_for_test(AccessMode::StrictReadOnly);
            cx.notify();
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("latency-reset").disabled(), Some(true));
            assert_eq!(window.find("latency-enable-tracking").disabled(), Some(true));
            view.update(cx, |this, cx| {
                this.current_tab = PerformanceTab::SlowLog;
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(window.find("slowlog-reset").disabled(), Some(true));
        })
        .expect("strict readonly disables writes");
        cx.run_until_parked();

        // SafeMode keeps buttons enabled and prompts to unlock writes on click.
        server_state.update(cx, |state, cx| {
            state.set_access_mode_for_test(AccessMode::SafeMode);
            cx.notify();
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            view.update(cx, |this, cx| {
                this.current_tab = PerformanceTab::Latency;
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(window.find("latency-enable-tracking").disabled(), None);
            assert!(!window.has_active_dialog(cx));
            window.click("latency-enable-tracking", cx);
        })
        .expect("safe mode prompts unlock");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.has_active_dialog(cx),
                "SafeMode click must prompt confirm_unlock_writes"
            );
        })
        .expect("unlock prompt open");
    }

    #[gpui::test]
    fn open_key_cell_action_enter_and_context_menu_skip_non_key_commands(cx: &mut gpui::TestAppContext) {
        use super::{CommandLogKind, SlowLogRow, ZedisSlowlogEditor};
        use crate::connection::SlowLogEntry;
        use crate::states::{Route, ServerView, ZedisGlobalStore, ZedisServerState, i18n_common};
        use crate::test_support::init_ui;
        use gpui::{AppContext, Focusable, px, size};
        use gpui_kit::component::Root;
        use gpui_kit::component::table::TableEvent;
        use gpui_kit::test::TestWindowExt;
        use std::time::Duration;

        init_ui(cx);
        cx.update_global::<ZedisGlobalStore, _>(|store, cx| {
            store.update(cx, |state, cx| {
                state.go_to(
                    Route::Server {
                        id: "s1".into(),
                        db: 0,
                        view: ServerView::Slowlog,
                    },
                    cx,
                );
            });
        });
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut view_slot = None;
        let handle = cx.open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisSlowlogEditor::new(server_state.clone(), window, cx));
            let entries = [
                SlowLogEntry {
                    id: 1,
                    timestamp: 1_700_000_001,
                    duration: Duration::from_micros(2_000),
                    amount: 2_000,
                    args: vec!["PING".into()],
                    client_addr: None,
                    client_name: None,
                },
                SlowLogEntry {
                    id: 2,
                    timestamp: 1_700_000_002,
                    duration: Duration::from_micros(3_000),
                    amount: 3_000,
                    args: vec!["CONFIG".into(), "GET".into(), "slowlog-max-len".into()],
                    client_addr: None,
                    client_name: None,
                },
                SlowLogEntry {
                    id: 3,
                    timestamp: 1_700_000_003,
                    duration: Duration::from_micros(4_000),
                    amount: 4_000,
                    args: vec!["GET".into(), "user:42".into()],
                    client_addr: None,
                    client_name: None,
                },
            ];
            view.update(cx, |this, cx| {
                this.all_rows = entries
                    .iter()
                    .map(|e| SlowLogRow::from_entry(e, CommandLogKind::Slow))
                    .collect();
                this.apply_filters(cx);
            });
            view_slot = Some(view.clone());
            Root::new(view, window, cx)
        });
        let view = view_slot.expect("slowlog view");
        let any: gpui::AnyWindowHandle = handle.into();
        cx.run_until_parked();

        // Non-key commands (PING, CONFIG GET) expose no row action; GET user:42 exposes Open key.
        view.read_with(cx, |this, cx| {
            let delegate = this.table_state.read(cx).delegate();
            assert!(delegate.row_actions(0).is_empty());
            assert!(delegate.row_actions(1).is_empty());
            let actions = delegate.row_actions(2);
            assert_eq!(actions.len(), 1);
            assert_eq!(actions[0].tooltip, i18n_common(cx, "open_key_tooltip"));
        });

        // Enter on focused GET row selects key and routes to Editor.
        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            let table = view.read(cx).table_state.clone();
            table.update(cx, |state, cx| {
                state.set_selected_row(2, cx);
                state.focus_handle(cx).focus(window, cx);
            });
            window.render_frame(cx);
        })
        .expect("focus row 2");
        cx.simulate_keystrokes(any, "enter");
        cx.run_until_parked();

        cx.read_global::<ZedisGlobalStore, _>(|store, cx| {
            assert_eq!(store.read(cx).route().server_view(), Some(ServerView::Editor));
        });
        assert_eq!(server_state.read_with(cx, |s, _| s.key()), Some("user:42".into()));

        // Context menu on row 2 also opens the key in Editor.
        cx.update_global::<ZedisGlobalStore, _>(|store, cx| {
            store.update(cx, |state, cx| state.go_to_view(ServerView::Slowlog, cx));
        });
        server_state.update(cx, |state, cx| state.select_key("".into(), cx));
        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            window.right_click(("row", 2usize), cx);
        })
        .expect("right click slowlog row 2");
        cx.run_until_parked();

        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            let tooltip = i18n_common(cx, "open_key_tooltip");
            let mut menu = window.within("popup-menu");
            assert!(menu.find_by_label(&tooltip).visible());
            menu.click(0usize, cx);
        })
        .expect("click Open key context menu item");
        cx.run_until_parked();

        cx.read_global::<ZedisGlobalStore, _>(|store, cx| {
            assert_eq!(store.read(cx).route().server_view(), Some(ServerView::Editor));
        });
        assert_eq!(server_state.read_with(cx, |s, _| s.key()), Some("user:42".into()));

        // DoubleClickedRow opens the key too.
        cx.update_global::<ZedisGlobalStore, _>(|store, cx| {
            store.update(cx, |state, cx| state.go_to_view(ServerView::Slowlog, cx));
        });
        server_state.update(cx, |state, cx| state.select_key("".into(), cx));
        cx.update_window(any, |_, _window, cx| {
            let table = view.read(cx).table_state.clone();
            table.update(cx, |_, cx| cx.emit(TableEvent::DoubleClickedRow(2)));
        })
        .expect("emit double click");
        cx.run_until_parked();
        cx.read_global::<ZedisGlobalStore, _>(|store, cx| {
            assert_eq!(store.read(cx).route().server_view(), Some(ServerView::Editor));
        });
        assert_eq!(server_state.read_with(cx, |s, _| s.key()), Some("user:42".into()));
    }
}
