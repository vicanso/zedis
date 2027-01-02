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

/// Redis Client Management viewer.
///
/// Displays a sortable table of connected clients fetched via `CLIENT LIST`
/// along with `By IP` and `By user` aggregation views, buffer anomaly
/// highlights (`qbuf` / `omem` / `tot-mem`), and `CLIENT KILL` / `CLIENT PAUSE`.
mod aggregate;
mod model;
mod table;

use crate::connection::{
    Capability, PauseMode, RedisServer, ServerDb, client_kill_by, client_kill_id, client_list, client_pause,
    client_unpause, floors, is_zedis_client_name,
};
use crate::error::Error;
use crate::helpers::{channel, format_duration_units, humanize_keystroke};
use crate::states::{
    ServerEvent, ZedisGlobalStore, ZedisServerState, content_area_width, dialog_button_props, escalate_dangerous_body,
    i18n_clients_manager, i18n_common, update_app_state_and_save,
};
use crate::views::{KillFilterSupport, ZedisClientKillFilterDialog, ZedisClientPauseDialog, unavailable_chip};
use aggregate::build_agg_table;
use gpui::{App, Entity, SharedString, Subscription, Task, Window, div, prelude::*, px, rems};
#[cfg(test)]
use gpui::{FocusHandle, Focusable};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, IndexPath, Selectable, Sizable, StyledExt, WindowExt,
    alert::Alert,
    button::{Button, ButtonGroup, ButtonVariants},
    checkbox::Checkbox,
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    select::{Select, SelectEvent, SelectItem, SelectState},
    table::{DataTable, TableState},
    tag::Tag,
    tooltip::Tooltip,
    v_flex,
};
use model::*;
use rust_i18n::t;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use table::*;
use tracing::error;
use zedis_ui::{ZedisDialog, ZedisTextTable, fitted_table, panel_header, panel_subbar};

type Result<T, E = Error> = std::result::Result<T, E>;

const KEYWORD_INPUT_WIDTH_REMS: f32 = 12.5;
/// Wide enough for the longest localized client-type label.
const FLAG_SELECT_WIDTH_REMS: f32 = 7.5;

pub struct ZedisClientsManager {
    server_state: Entity<ZedisServerState>,
    table_state: Entity<TableState<ZedisTextTable>>,
    agg_table_state: Entity<TableState<ZedisTextTable>>,
    view_mode: ClientViewMode,
    raw_rows: Vec<ClientRow>,
    /// Shared with the table's kill button — see [`KillContext`].
    kill: Rc<RefCell<KillContext>>,
    keyword_state: Entity<InputState>,
    idle_state: Entity<InputState>,
    age_state: Entity<InputState>,
    /// Client-type filter (`CLIENT LIST` flag letter) — see [`FLAG_FILTERS`].
    flag_state: Entity<SelectState<Vec<FlagOption>>>,
    /// Show Zedis's own pooled connections (`zedis:v…`). Off by default so the
    /// client list surfaces external callers first.
    show_own: bool,
    row_count: usize,
    /// How many of the visible rows the batch kill would reach.
    killable_count: usize,
    /// Set when `CLIENT LIST` fails, so the empty body shows an `Alert`
    /// instead of a misleading "no clients" message.
    error: Option<SharedString>,
    initial_loaded: bool,
    _fetch_task: Option<Task<()>>,
    _kill_task: Option<Task<()>>,
    _unpause_task: Option<Task<()>>,
    _batch_kill_task: Option<Task<()>>,
    _pause_task: Option<Task<()>>,
    _kill_filter_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ZedisClientsManager {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut gpui::Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        let readonly = !server_state.read(cx).can(Capability::KillClient);
        let kill = Rc::new(RefCell::new(KillContext {
            readonly,
            ..Default::default()
        }));
        let table_state = cx.new(|cx| TableState::new(build_table(readonly, kill.clone(), window, cx), window, cx));

        let weak_self = cx.weak_entity();
        let drill_down = Self::drill_down_callback(weak_self.clone());
        let agg_table_state = cx.new(|cx| {
            TableState::new(
                build_agg_table(ClientViewMode::ByIp, drill_down, window, cx),
                window,
                cx,
            )
        });

        subscriptions.push(cx.subscribe(&server_state, move |this, _state, event, cx| match event {
            ServerEvent::ServerSelected(_) => {
                this.initial_loaded = false;
                this.fetch_clients(cx);
            }
            ServerEvent::ServerInfoUpdated => {
                if !this.initial_loaded {
                    this.fetch_clients(cx);
                } else {
                    let readonly = !this.server_state.read(cx).can(Capability::KillClient);
                    if this.kill.borrow().readonly != readonly {
                        this.kill.borrow_mut().readonly = readonly;
                        cx.notify();
                    }
                }
            }
            _ => {}
        }));

        let keyword_state = cx.new(|cx| {
            InputState::new(window, cx)
                .clean_on_escape()
                .placeholder(i18n_common(cx, "keyword_placeholder"))
        });
        let idle_state = cx.new(|cx| InputState::new(window, cx).clean_on_escape().placeholder("0"));
        let age_state = cx.new(|cx| InputState::new(window, cx).clean_on_escape().placeholder("0"));

        for state in [&keyword_state, &idle_state, &age_state] {
            subscriptions.push(cx.subscribe(state, |this, _input, event, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Change => this.handle_filter(cx),
                _ => {}
            }));
        }

        let flag_options = FLAG_FILTERS
            .iter()
            .map(|(key, flag)| FlagOption {
                label: i18n_clients_manager(cx, key),
                flag: *flag,
            })
            .collect::<Vec<_>>();
        let flag_state = cx.new(|cx| SelectState::new(flag_options, Some(IndexPath::new(0)), window, cx));
        subscriptions.push(cx.subscribe_in(
            &flag_state,
            window,
            |this, _state, event: &SelectEvent<Vec<FlagOption>>, _window, cx| match event {
                SelectEvent::Confirm(_) => this.handle_filter(cx),
            },
        ));

        let show_own = cx.global::<ZedisGlobalStore>().read(cx).clients_show_own();
        let mut this = Self {
            server_state,
            table_state,
            agg_table_state,
            view_mode: ClientViewMode::All,
            raw_rows: Vec::new(),
            keyword_state,
            idle_state,
            age_state,
            flag_state,
            show_own,
            row_count: 0,
            killable_count: 0,
            error: None,
            initial_loaded: false,
            _fetch_task: None,
            _kill_task: None,
            _unpause_task: None,
            _batch_kill_task: None,
            _pause_task: None,
            _kill_filter_task: None,
            kill,
            _subscriptions: subscriptions,
        };

        this.fetch_clients(cx);
        this
    }

    /// Focus the client keyword filter input (`⌘F`).
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        self.keyword_state.update(cx, |input, cx| input.focus(window, cx));
    }

    #[cfg(test)]
    pub(crate) fn active_search_focus(&self, cx: &App) -> FocusHandle {
        self.keyword_state.focus_handle(cx)
    }

    fn drill_down_callback(weak_self: gpui::WeakEntity<Self>) -> DrillDownCallback {
        Rc::new(move |token, window, cx| {
            let _ = weak_self.update(cx, |this, cx| {
                this.drill_down_group(token, window, cx);
            });
        })
    }

    fn drill_down_group(&mut self, token: SharedString, window: &mut Window, cx: &mut gpui::Context<Self>) {
        self.keyword_state.update(cx, |input, cx| {
            input.set_value(token.to_string(), window, cx);
        });
        self.set_view_mode(ClientViewMode::All, window, cx);
        self.handle_filter(cx);
    }

    fn set_view_mode(&mut self, mode: ClientViewMode, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if self.view_mode == mode {
            return;
        }
        self.view_mode = mode;
        if matches!(mode, ClientViewMode::ByIp | ClientViewMode::ByUser) {
            let drill_down = Self::drill_down_callback(cx.weak_entity());
            self.agg_table_state =
                cx.new(|cx| TableState::new(build_agg_table(mode, drill_down, window, cx), window, cx));
            self.refresh_agg_table(cx);
        }
        self.sync_counts(cx);
        cx.notify();
    }

    fn refresh_agg_table(&mut self, cx: &mut gpui::Context<Self>) {
        let visible_raw: Vec<ClientRow> = self
            .raw_rows
            .iter()
            .filter(|r| self.show_own || !r.is_own)
            .cloned()
            .collect();
        let grouped = aggregate_clients(&visible_raw, self.view_mode);
        let keyword = self.keyword_state.read(cx).value().to_string();
        self.agg_table_state.update(cx, |state, _| {
            let delegate = state.delegate_mut();
            delegate.set_rows(grouped.iter().map(ClientGroupRow::cells).collect());
            delegate.set_filter(&keyword);
        });
    }

    fn set_show_own(&mut self, show: bool, cx: &mut gpui::Context<Self>) {
        self.show_own = show;
        update_app_state_and_save(cx, "clients_show_own", move |state, _| {
            state.set_clients_show_own(show);
        });
        if self.view_mode != ClientViewMode::All {
            self.refresh_agg_table(cx);
        }
        self.handle_filter(cx);
    }

    fn sync_counts(&mut self, cx: &App) {
        if self.view_mode == ClientViewMode::All {
            self.row_count = self.table_state.read(cx).delegate().visible_len();
            self.killable_count = self.count_killable(cx);
        } else {
            self.row_count = self.agg_table_state.read(cx).delegate().visible_len();
            self.killable_count = 0;
        }
    }

    fn active_total_len(&self, cx: &App) -> usize {
        if self.view_mode == ClientViewMode::All {
            self.table_state.read(cx).delegate().total_len()
        } else {
            self.agg_table_state.read(cx).delegate().total_len()
        }
    }

    fn filter_params(&self, cx: &gpui::Context<Self>) -> (String, Option<u64>, Option<u64>, Option<char>) {
        let keyword = self.keyword_state.read(cx).value().to_string();
        let min_idle = self.idle_state.read(cx).value().parse::<u64>().ok();
        let min_age = self.age_state.read(cx).value().parse::<u64>().ok();
        let flag = self.flag_state.read(cx).selected_value().copied().flatten();
        (keyword, min_idle, min_age, flag)
    }

    fn handle_filter(&mut self, cx: &mut gpui::Context<Self>) {
        let (keyword, min_idle, min_age, flag) = self.filter_params(cx);
        let show_own = self.show_own;
        self.table_state.update(cx, |state, _| {
            let delegate = state.delegate_mut();
            delegate.set_filter(&keyword);
            delegate.set_row_filter(row_predicate(min_idle, min_age, flag, show_own));
        });
        if self.view_mode != ClientViewMode::All {
            self.agg_table_state.update(cx, |state, _| {
                state.delegate_mut().set_filter(&keyword);
            });
        }
        self.sync_counts(cx);
        cx.notify();
    }

    fn apply_fetched_rows(&mut self, rows: Vec<ClientRow>, cx: &mut gpui::Context<Self>) {
        let server_id_for_delegate = self.server_state.read(cx).server_id().to_string();
        let readonly = !self.server_state.read(cx).can(Capability::KillClient);
        let (keyword, min_idle, min_age, flag) = self.filter_params(cx);
        let show_own = self.show_own;
        {
            let mut kill = self.kill.borrow_mut();
            kill.readonly = readonly;
            kill.server_id = server_id_for_delegate;
            kill.nodes = rows.iter().map(|r| (node_key(&r.node), r.node.clone())).collect();
        }
        self.table_state.update(cx, |state, _| {
            let delegate = state.delegate_mut();
            delegate.set_rows(rows.iter().map(ClientRow::cells).collect());
            delegate.set_filter(&keyword);
            delegate.set_row_filter(row_predicate(min_idle, min_age, flag, show_own));
        });
        self.raw_rows = rows;
        if self.view_mode != ClientViewMode::All {
            self.refresh_agg_table(cx);
        }
        self.sync_counts(cx);
        self.error = None;
        self.setup_kill_callback(cx);
        cx.notify();
    }

    fn fetch_clients(&mut self, cx: &mut gpui::Context<Self>) {
        let server_id = self.server_state.read(cx).server_id().to_string();
        if server_id.is_empty() {
            return;
        }
        self.initial_loaded = true;
        let db = self.server_state.read(cx).db();

        self._fetch_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let mut all_rows = Vec::new();
                for (node, raw) in client_list(&ServerDb::new(server_id, db)).await? {
                    all_rows.extend(parse_client_list(&raw, &node));
                }
                all_rows.sort_by_key(|b| std::cmp::Reverse(b.age));
                Ok::<Vec<ClientRow>, Error>(all_rows)
            });

            let result: Result<Vec<ClientRow>> = task.await;
            let _ = handle.update(cx, move |this, cx| match result {
                Ok(rows) => this.apply_fetched_rows(rows, cx),
                Err(e) => {
                    error!(error = %e, "Failed to fetch client list");
                    this.error = Some(e.to_string().into());
                    cx.notify();
                }
            });
        }));
    }

    /// The visible rows minus replica links, each with the node it was
    /// listed from — the batch-kill set.
    fn killable_targets(&self, cx: &gpui::Context<Self>) -> Vec<(SharedString, RedisServer)> {
        let kill = self.kill.borrow();
        self.table_state
            .read(cx)
            .delegate()
            .visible_iter()
            .filter_map(|cells| killable_target(cells, &kill.nodes))
            .map(|(id, node)| (id.clone(), node.clone()))
            .collect()
    }

    /// [`Self::killable_targets`]' length, without copying a row.
    fn count_killable(&self, cx: &App) -> usize {
        let kill = self.kill.borrow();
        self.table_state
            .read(cx)
            .delegate()
            .visible_iter()
            .filter(|cells| killable_target(cells, &kill.nodes).is_some())
            .count()
    }

    fn setup_kill_callback(&mut self, cx: &mut gpui::Context<Self>) {
        let server_state = self.server_state.clone();

        let (tx, rx) = channel::unbounded::<(SharedString, SharedString, RedisServer)>();

        self.kill.borrow_mut().callback = Some(Arc::new(move |id, addr, node| {
            let _ = tx.try_send((id, addr, node));
        }));

        self._kill_task = Some(cx.spawn(async move |handle, cx| {
            while let Ok((client_id, _client_addr, node)) = rx.recv().await {
                let at = server_state.update(cx, |state, _| ServerDb::new(state.server_id(), state.db()));

                let id_clone = client_id.clone();
                let task = cx.background_spawn(async move {
                    client_kill_id(&at, &node, id_clone.as_ref()).await?;
                    Ok::<(), Error>(())
                });

                let result = task.await;
                let _ = handle.update(cx, move |this, cx| {
                    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                    match result {
                        Ok(()) => {
                            let msg = t!(
                                "clients_manager.kill_success",
                                addr = client_id.as_ref(),
                                locale = locale
                            );
                            this.server_state.update(cx, |state, cx| {
                                state.emit_success_notification(msg.into(), "CLIENT KILL".into(), cx);
                            });
                            this.fetch_clients(cx);
                        }
                        Err(e) => {
                            let msg = t!("clients_manager.kill_failed", error = e.to_string(), locale = locale);
                            this.server_state.update(cx, |state, cx| {
                                state.emit_error_notification(msg.into(), cx);
                            });
                        }
                    }
                });
            }
        }));
    }

    fn handle_unpause(&mut self, cx: &mut gpui::Context<Self>) {
        let server_id = self.server_state.read(cx).server_id().to_string();
        if server_id.is_empty() {
            return;
        }
        self.initial_loaded = true;
        let db = self.server_state.read(cx).db();
        let server_state = self.server_state.clone();
        self._unpause_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                client_unpause(&ServerDb::new(server_id, db)).await?;
                Ok::<(), Error>(())
            });
            let result = task.await;
            let _ = handle.update(cx, move |_this, cx| {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                match result {
                    Ok(()) => {
                        let msg = t!("clients_manager.unpause_success", locale = locale);
                        server_state.update(cx, |state, cx| {
                            state.note_client_unpause(cx);
                            state.emit_success_notification(msg.to_string().into(), "CLIENT UNPAUSE".into(), cx);
                        });
                    }
                    Err(e) => {
                        let msg = t!("clients_manager.unpause_failed", error = e.to_string(), locale = locale);
                        server_state.update(cx, |state, cx| {
                            state.emit_error_notification(msg.to_string().into(), cx);
                        });
                    }
                }
                cx.notify();
            });
        }));
    }

    fn handle_batch_kill(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if !self.server_state.read(cx).can(Capability::KillClient) {
            return;
        }
        let targets = self.killable_targets(cx);
        if targets.is_empty() {
            return;
        }

        let server_id = self.server_state.read(cx).server_id().to_string();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let title = i18n_clients_manager(cx, "batch_kill_confirm_title");
        let prompt = t!(
            "clients_manager.batch_kill_confirm_prompt",
            count = targets.len(),
            locale = locale
        )
        .to_string();
        let prompt = escalate_dangerous_body(cx, &server_id, prompt);
        let entity = cx.entity().clone();

        confirm_kill(
            title,
            prompt,
            move |_, window, cx| {
                let targets = targets.clone();
                entity.update(cx, |this, cx| {
                    this.batch_kill(targets, cx);
                });
                window.close_dialog(cx);
                true
            },
            window,
            cx,
        );
    }

    fn batch_kill(&mut self, targets: Vec<(SharedString, RedisServer)>, cx: &mut gpui::Context<Self>) {
        let at = {
            let state = self.server_state.read(cx);
            ServerDb::new(state.server_id(), state.db())
        };

        self._batch_kill_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let mut ok = 0usize;
                let mut failed = 0usize;
                for (id, node) in targets {
                    let result = async {
                        client_kill_id(&at, &node, id.as_ref()).await?;
                        Ok::<(), Error>(())
                    }
                    .await;
                    match result {
                        Ok(()) => ok += 1,
                        Err(e) => {
                            error!(error = %e, id = id.as_ref(), "batch client kill fail");
                            failed += 1;
                        }
                    }
                }
                (ok, failed)
            });

            let (ok, failed) = task.await;
            let _ = handle.update(cx, move |this, cx| {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                if failed == 0 {
                    let msg = t!("clients_manager.batch_kill_success", count = ok, locale = locale);
                    this.server_state.update(cx, |state, cx| {
                        state.emit_success_notification(msg.into(), "CLIENT KILL".into(), cx);
                    });
                } else {
                    let msg = t!(
                        "clients_manager.batch_kill_partial",
                        ok = ok,
                        failed = failed,
                        locale = locale
                    );
                    this.server_state.update(cx, |state, cx| {
                        state.emit_error_notification(msg.into(), cx);
                    });
                }
                this.fetch_clients(cx);
            });
        }));
    }

    fn open_pause_dialog(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if !self.server_state.read(cx).can(Capability::KillClient) {
            return;
        }
        let mode_supported = self.server_state.read(cx).supports(floors::CLIENT_PAUSE_WRITE);
        let view = cx.new(|cx| ZedisClientPauseDialog::new(mode_supported, window, cx));
        let view_child = view.clone();
        let view_ok = view.clone();
        let entity = cx.entity().clone();
        ZedisDialog::new(i18n_clients_manager(cx, "pause_title"))
            // Audited dialog width bound.
            .w(px(420.))
            .ok_text(i18n_clients_manager(cx, "pause_ok"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_clients_manager(cx, "pause_ok"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || view_child.clone())
            .on_ok(move |_, window, cx| {
                let Some((timeout_ms, mode)) = view_ok.update(cx, |view, cx| view.validate(cx)) else {
                    return false;
                };
                entity.update(cx, |this, cx| this.run_pause(timeout_ms, mode, mode_supported, cx));
                window.close_dialog(cx);
                true
            })
            .open(window, cx);
    }

    fn run_pause(&mut self, timeout_ms: u64, mode: PauseMode, mode_supported: bool, cx: &mut gpui::Context<Self>) {
        let server_id = self.server_state.read(cx).server_id().to_string();
        if server_id.is_empty() {
            return;
        }
        self.initial_loaded = true;
        let db = self.server_state.read(cx).db();
        let server_state = self.server_state.clone();
        self._pause_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                client_pause(&ServerDb::new(server_id, db), timeout_ms, mode, mode_supported).await?;
                Ok::<(), Error>(())
            });
            let result = task.await;
            let _ = handle.update(cx, move |_this, cx| {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                match result {
                    Ok(()) => {
                        let msg = t!(
                            "clients_manager.pause_success",
                            ms = timeout_ms,
                            mode = mode.as_str(),
                            locale = locale
                        );
                        server_state.update(cx, |state, cx| {
                            state.note_client_pause(mode, timeout_ms, cx);
                            state.emit_success_notification(msg.to_string().into(), "CLIENT PAUSE".into(), cx);
                        });
                    }
                    Err(e) => {
                        let msg = t!("clients_manager.pause_failed", error = e.to_string(), locale = locale);
                        server_state.update(cx, |state, cx| {
                            state.emit_error_notification(msg.to_string().into(), cx);
                        });
                    }
                }
                cx.notify();
            });
        }));
    }

    fn open_kill_filter_dialog(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if !self.server_state.read(cx).can(Capability::KillClient) {
            return;
        }
        let support = {
            let state = self.server_state.read(cx);
            KillFilterSupport {
                user: state.supports(floors::CLIENT_KILL_USER),
                laddr: state.supports(floors::CLIENT_KILL_LADDR),
                maxage: state.supports(floors::CLIENT_KILL_MAXAGE),
                ids: state.nodes().0 <= 1,
            }
        };
        let view = cx.new(|cx| ZedisClientKillFilterDialog::new(support, window, cx));
        let view_child = view.clone();
        let view_ok = view.clone();
        let entity = cx.entity().clone();
        let server_id = self.server_state.read(cx).server_id().to_string();
        ZedisDialog::new(i18n_clients_manager(cx, "kill_filter_title"))
            // Audited dialog width bound.
            .w(px(520.))
            .ok_text(i18n_clients_manager(cx, "kill_filter_ok"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_clients_manager(cx, "kill_filter_ok"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || view_child.clone())
            .on_ok(move |_, window, cx| {
                let Some(plan) = view_ok.update(cx, |view, cx| view.validate(cx)) else {
                    return false;
                };
                window.close_dialog(cx);
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                let title = i18n_clients_manager(cx, "kill_filter_confirm_title");
                let prompt = t!(
                    "clients_manager.kill_filter_confirm_prompt",
                    command = plan.summary,
                    locale = locale
                )
                .to_string();
                let prompt = escalate_dangerous_body(cx, &server_id, prompt);
                let entity = entity.clone();
                let commands = plan.commands;
                confirm_kill(
                    title,
                    prompt,
                    move |_, window, cx| {
                        let commands = commands.clone();
                        entity.update(cx, |this, cx| this.run_kill_filter(commands, cx));
                        window.close_dialog(cx);
                        true
                    },
                    window,
                    cx,
                );
                false
            })
            .open(window, cx);
    }

    fn run_kill_filter(&mut self, commands: Vec<Vec<String>>, cx: &mut gpui::Context<Self>) {
        let server_id = self.server_state.read(cx).server_id().to_string();
        if server_id.is_empty() || commands.is_empty() {
            return;
        }
        let db = self.server_state.read(cx).db();
        self._kill_filter_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let killed = client_kill_by(&ServerDb::new(server_id, db), &commands).await?;
                Ok::<i64, Error>(killed)
            });
            let result = task.await;
            let _ = handle.update(cx, move |this, cx| {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                match result {
                    Ok(count) => {
                        let msg = t!("clients_manager.kill_filter_success", count = count, locale = locale);
                        this.server_state.update(cx, |state, cx| {
                            state.emit_success_notification(msg.to_string().into(), "CLIENT KILL".into(), cx);
                        });
                    }
                    Err(e) => {
                        let msg = t!(
                            "clients_manager.kill_filter_failed",
                            error = e.to_string(),
                            locale = locale
                        );
                        this.server_state.update(cx, |state, cx| {
                            state.emit_error_notification(msg.to_string().into(), cx);
                        });
                    }
                }
                this.fetch_clients(cx);
            });
        }));
    }
    fn render_header_actions(
        &self,
        readonly: bool,
        is_all_mode: bool,
        killable: usize,
        cx: &mut gpui::Context<Self>,
    ) -> impl IntoElement {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let client_pause = self.server_state.read(cx).client_pause();
        let is_paused = client_pause.is_some();

        h_flex()
            .gap_2()
            .items_center()
            .when_some(
                self.server_state.read(cx).blocked_by(Capability::KillClient),
                |this, (command, status)| this.child(unavailable_chip(cx, command, status)),
            )
            .when_some(client_pause.as_ref(), |this, pause| {
                let mode = if pause.actions.is_empty() {
                    "all"
                } else {
                    pause.actions.as_str()
                };
                let badge = t!("clients_manager.paused_badge", mode = mode, locale = &locale).to_string();
                this.child(
                    div().id("clients-paused-badge").child(
                        Tag::warning()
                            .outline()
                            .small()
                            .px_1p5()
                            .py_0()
                            .rounded(cx.theme().radius)
                            .child(Label::new(badge).text_xs().text_color(cx.theme().warning)),
                    ),
                )
            })
            .when(!readonly, |this| {
                let batch_kill_label =
                    t!("clients_manager.batch_kill_button", count = killable, locale = &locale).to_string();
                let unpause_button = if is_paused {
                    Button::new("unpause-clients")
                        .primary()
                        .small()
                        .icon(IconName::Play)
                        .label(i18n_clients_manager(cx, "unpause_button"))
                } else {
                    Button::new("unpause-clients").ghost().small().icon(IconName::Play)
                }
                .tooltip(i18n_clients_manager(cx, "unpause_tooltip"))
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.handle_unpause(cx);
                }));

                this.when(is_all_mode, |this| {
                    this.child(
                        Button::new("batch-kill-clients")
                            .danger()
                            .small()
                            .icon(Icon::new(IconName::Delete))
                            .label(batch_kill_label)
                            .tooltip(i18n_clients_manager(cx, "batch_kill_tooltip"))
                            .disabled(killable == 0)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.handle_batch_kill(window, cx);
                            })),
                    )
                })
                .child(unpause_button)
                .child(
                    Button::new("pause-clients")
                        .outline()
                        .small()
                        .label(i18n_clients_manager(cx, "pause_button"))
                        .tooltip(i18n_clients_manager(cx, "pause_tooltip"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_pause_dialog(window, cx);
                        })),
                )
                .child(
                    Button::new("kill-filter-clients")
                        .outline()
                        .small()
                        .label(i18n_clients_manager(cx, "kill_filter_button"))
                        .tooltip(i18n_clients_manager(cx, "kill_filter_tooltip"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_kill_filter_dialog(window, cx);
                        })),
                )
            })
            .child(
                Button::new("refresh-clients")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::RotateCw))
                    .tooltip(i18n_clients_manager(cx, "refresh_tooltip"))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.fetch_clients(cx);
                    })),
            )
    }
}

impl gpui::Render for ZedisClientsManager {
    fn render(&mut self, _window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let is_empty = self.row_count == 0;
        let total = self.active_total_len(cx);
        let readonly = self.kill.borrow().readonly;
        let killable = self.killable_count;
        let is_all_mode = self.view_mode == ClientViewMode::All;
        let view_mode = self.view_mode;
        let count_label = if self.row_count == total {
            format!("({})", total)
        } else {
            format!("({}/{})", self.row_count, total)
        };
        let active_table = if is_all_mode {
            &self.table_state
        } else {
            &self.agg_table_state
        };

        v_flex()
            .size_full()
            .overflow_hidden()
            .child(
                panel_header()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Icon::new(IconName::AudioWaveform))
                            .child(
                                Label::new(i18n_clients_manager(cx, "title"))
                                    .font_semibold()
                                    .text_color(cx.theme().foreground),
                            )
                            .child(
                                Label::new(count_label)
                                    .text_color(cx.theme().muted_foreground)
                                    .text_sm(),
                            )
                            .child(
                                ButtonGroup::new("clients-view-mode")
                                    .compact()
                                    .small()
                                    .outline()
                                    .children(ClientViewMode::ALL.into_iter().map(|mode| {
                                        Button::new(mode.button_id())
                                            .label(i18n_clients_manager(cx, mode.label_key()))
                                            .selected(view_mode == mode)
                                    }))
                                    .on_click(cx.listener(|this, clicks: &Vec<usize>, window, cx| {
                                        if let Some(&mode) = clicks.first().and_then(|ix| ClientViewMode::ALL.get(*ix))
                                        {
                                            this.set_view_mode(mode, window, cx);
                                        }
                                    })),
                            ),
                    )
                    .child(self.render_header_actions(readonly, is_all_mode, killable, cx)),
            )
            .child(
                panel_subbar()
                    .child(
                        Input::new(&self.keyword_state)
                            .w(rems(KEYWORD_INPUT_WIDTH_REMS))
                            .cleanable(true),
                    )
                    .when(is_all_mode, |this| {
                        let muted = cx.theme().muted_foreground;
                        let unit = i18n_clients_manager(cx, "unit_seconds");
                        this.child(
                            div()
                                .w(rems(FLAG_SELECT_WIDTH_REMS))
                                .flex_none()
                                .child(Select::new(&self.flag_state)),
                        )
                        .child(
                            Input::new(&self.idle_state)
                                .prefix(
                                    Label::new(i18n_clients_manager(cx, "idle_prefix"))
                                        .text_xs()
                                        .text_color(muted),
                                )
                                .suffix(Label::new(unit.clone()).text_xs().text_color(muted))
                                .w(rems(8.5))
                                .cleanable(true),
                        )
                        .child(
                            Input::new(&self.age_state)
                                .prefix(
                                    Label::new(i18n_clients_manager(cx, "age_prefix"))
                                        .text_xs()
                                        .text_color(muted),
                                )
                                .suffix(Label::new(unit).text_xs().text_color(muted))
                                .w(rems(8.5))
                                .cleanable(true),
                        )
                    })
                    .child(
                        Button::new("filter-clients")
                            .outline()
                            .icon(IconName::Search)
                            .tooltip(i18n_common(cx, "search"))
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.handle_filter(cx);
                            })),
                    )
                    .child(
                        Checkbox::new("clients-show-own")
                            .label(i18n_clients_manager(cx, "show_own"))
                            .tooltip(i18n_clients_manager(cx, "show_own_tooltip"))
                            .checked(self.show_own)
                            .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                                this.set_show_own(*checked, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .when_some(self.error.clone(), |this, err| {
                        this.child(div().p_4().child(Alert::error("clients-fetch-error", err)))
                    })
                    .when(self.error.is_none() && is_empty, |this| {
                        let own_hidden_count = if self.show_own {
                            0
                        } else {
                            self.raw_rows.iter().filter(|r| r.is_own).count()
                        };
                        let (kw, min_idle, min_age, flag) = self.filter_params(cx);
                        let other_filters_active =
                            !kw.trim().is_empty() || min_idle.is_some() || min_age.is_some() || flag.is_some();
                        let only_own_hidden = !self.raw_rows.is_empty()
                            && !other_filters_active
                            && own_hidden_count == self.raw_rows.len();
                        let title = if only_own_hidden {
                            i18n_clients_manager(cx, "no_other_clients")
                        } else {
                            i18n_clients_manager(cx, "no_clients")
                        };
                        let mut header = EmptyHeader::new()
                            .media(
                                EmptyMedia::new()
                                    .with_variant(EmptyMediaVariant::Icon)
                                    .child(Icon::new(IconName::AudioWaveform)),
                            )
                            .title(EmptyTitle::new().child(Label::new(title).text_sm().font_medium()));
                        let mut empty = Empty::new();
                        if only_own_hidden {
                            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                            let desc = t!(
                                "clients_manager.only_own_hidden",
                                count = own_hidden_count,
                                locale = locale
                            )
                            .to_string();
                            header = header.description(
                                EmptyDescription::new()
                                    .child(Label::new(desc).text_sm().text_color(cx.theme().muted_foreground)),
                            );
                            empty = empty.header(header).content(
                                EmptyContent::new().child(
                                    Button::new("clients-empty-show-own")
                                        .outline()
                                        .small()
                                        .label(i18n_clients_manager(cx, "show_own"))
                                        .on_click(cx.listener(|this, _, _window, cx| {
                                            this.set_show_own(true, cx);
                                        })),
                                ),
                            );
                        } else {
                            empty = empty.header(header);
                        }
                        this.child(div().size_full().flex().items_center().justify_center().child(empty))
                    })
                    .when(self.error.is_none() && !is_empty, |this| {
                        this.child(fitted_table(
                            active_table,
                            DataTable::new(active_table)
                                .bordered(false)
                                .scrollbar_visible(true, true),
                        ))
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::test_support::init_ui;
    use gpui::{TestAppContext, size};
    use gpui_kit::component::{Root, Theme};
    use gpui_kit::test::TestWindowExt;

    #[gpui::test]
    fn a_kill_is_asked_as_a_destructive_confirm(cx: &mut TestAppContext) {
        init_ui(cx);
        struct Page;
        impl Render for Page {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
            }
        }
        let handle = cx.open_window(size(px(800.), px(600.)), |window, cx| {
            let page = cx.new(|_| Page);
            Root::new(page, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            confirm_kill("Kill Client", "10.0.0.1:50000", |_, _, _| true, window, cx)
        })
        .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx));
            let ok = window.find("zedis-dialog-ok");
            assert_eq!(ok.label(), Some("Kill"));
        })
        .expect("the window is open");
    }

    #[test]
    fn a_row_is_found_by_its_node_and_id_not_the_id_alone() {
        let node = |port: u16| RedisServer {
            host: "10.0.0.1".to_string(),
            port,
            ..Default::default()
        };
        let (a, b) = (node(7000), node(7001));
        let raw = "id=137 addr=10.0.0.9:50000 age=1 idle=0 flags=N db=0 cmd=get\n";
        let row_a = parse_client_list(raw, &a).remove(0).cells();
        let row_b = parse_client_list(raw, &b).remove(0).cells();
        assert_eq!(row_a[ID_COLUMN], row_b[ID_COLUMN]);
        assert_ne!(row_a[CELL_NODE], row_b[CELL_NODE]);

        let nodes: HashMap<String, RedisServer> = [&a, &b].into_iter().map(|n| (node_key(n), n.clone())).collect();
        assert_eq!(nodes.get(row_a[CELL_NODE].as_ref()).map(|n| n.port), Some(7000));
        assert_eq!(nodes.get(row_b[CELL_NODE].as_ref()).map(|n| n.port), Some(7001));
    }

    #[test]
    fn the_batch_kill_reaches_clients_not_replica_links() {
        let node = RedisServer {
            host: "10.0.0.1".to_string(),
            port: 7000,
            ..Default::default()
        };
        let raw = "id=1 addr=10.0.0.9:50000 age=1 idle=0 flags=N db=0 cmd=get\n\
                   id=2 addr=10.0.0.2:6379 age=1 idle=0 flags=M db=0 cmd=replconf\n\
                   id=3 addr=10.0.0.3:6379 age=1 idle=0 flags=S db=0 cmd=replconf\n";
        let rows: Vec<Vec<SharedString>> = parse_client_list(raw, &node).iter().map(ClientRow::cells).collect();
        let known: HashMap<String, RedisServer> = HashMap::from([(node_key(&node), node.clone())]);
        let reached: Vec<&str> = rows
            .iter()
            .filter_map(|cells| killable_target(cells, &known))
            .map(|(id, _)| id.as_ref())
            .collect();
        assert_eq!(reached, ["1"]);
        assert!(
            rows.iter()
                .all(|cells| killable_target(cells, &HashMap::new()).is_none())
        );
    }

    #[test]
    fn client_list_lines_carry_user_library_omem_and_memory() {
        let node = RedisServer::default();
        let raw = "id=7 addr=10.0.0.9:50000 laddr=10.0.0.1:6379 fd=12 name=zedis age=120 idle=3 flags=N db=2 \
                   sub=0 psub=0 multi=-1 qbuf=26 qbuf-free=20448 omem=2048000 tot-mem=2240000 events=r \
                   cmd=client|list user=app lib-name=zedis lib-ver=0.8.3\n\
                   id=8 addr=[::1]:50001 age=1 idle=0 flags=N db=0 cmd=NULL\n\
                   \n";
        let rows = parse_client_list(raw, &node);
        assert_eq!(rows.len(), 2);
        let first = &rows[0];
        assert_eq!(
            (first.id.as_ref(), first.user.as_ref(), first.lib.as_ref()),
            ("7", "app", "zedis 0.8.3")
        );
        assert_eq!((first.qbuf, first.omem, first.tot_mem), (26, 2_048_000, 2_240_000));
        assert_eq!((first.age_display.as_ref(), first.idle_display.as_ref()), ("2m", "3s"));
        assert_eq!(first.omem_display.as_ref(), "2.0MB");
        assert_eq!(first.tot_mem_display.as_ref(), "2.2MB");
        let cells = first.cells();
        assert_eq!(cells[CELL_QBUF].as_ref(), "26");
        assert_eq!(cells[CELL_OMEM].as_ref(), "2048000");
        assert_eq!(cells[CELL_TOT_MEM].as_ref(), "2240000");
        assert_eq!(cells[CELL_IS_OWN].as_ref(), "1");
        assert_eq!(cells.len(), CELL_IS_OWN + 1);
        let second = &rows[1];
        assert_eq!(
            (second.user.as_ref(), second.lib.as_ref(), second.omem_display.as_ref()),
            ("", "", "0")
        );
        assert_eq!(second.command.as_ref(), REDIS_NO_COMMAND);
    }

    #[test]
    fn strip_client_port_and_aggregate_clients_by_ip_and_user() {
        assert_eq!(strip_client_port("10.0.0.9:50000"), "10.0.0.9");
        assert_eq!(strip_client_port("[2001:db8::1]:50000"), "2001:db8::1");
        assert_eq!(strip_client_port("/tmp/redis.sock:0"), "/tmp/redis.sock");
        assert_eq!(strip_client_port(""), "—");

        let node = RedisServer::default();
        let raw = "id=1 addr=10.0.0.9:50001 age=10 idle=2 flags=N db=0 qbuf=100 omem=2000 tot-mem=5000 user=app cmd=get\n\
                   id=2 addr=10.0.0.9:50002 age=20 idle=8 flags=N db=0 qbuf=0 omem=4000 tot-mem=7000 user=app cmd=set\n\
                   id=3 addr=[::1]:50003 age=5 idle=1 flags=N db=0 qbuf=0 omem=0 tot-mem=1000 user=worker cmd=ping\n";
        let rows = parse_client_list(raw, &node);

        let by_ip = aggregate_clients(&rows, ClientViewMode::ByIp);
        assert_eq!(by_ip.len(), 2);
        assert_eq!(by_ip[0].label.as_ref(), "10.0.0.9");
        assert_eq!(by_ip[0].count, 2);
        assert_eq!(by_ip[0].total_mem, 12_000);
        assert_eq!(by_ip[0].max_omem, 4_000);
        assert_eq!(by_ip[0].max_idle, 8);
        assert_eq!(by_ip[1].label.as_ref(), "::1");
        assert_eq!(by_ip[1].filter_token.as_ref(), "::1");

        let by_user = aggregate_clients(&rows, ClientViewMode::ByUser);
        assert_eq!(by_user.len(), 2);
        assert_eq!(by_user[0].label.as_ref(), "app");
        assert_eq!(by_user[0].count, 2);
        assert_eq!(by_user[1].label.as_ref(), "worker");
        assert_eq!(by_user[1].count, 1);
    }

    #[gpui::test]
    fn switching_to_by_ip_and_drilling_down_filters_raw_table(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());
        let handle = cx.open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisClientsManager::new(server_state.clone(), window, cx));
            view.update(cx, |this, cx| {
                let rows = parse_client_list(
                    "id=1 addr=10.0.0.9:50001 age=10 idle=2 flags=N db=0 omem=0 tot-mem=5000 user=app cmd=get\n\
                     id=2 addr=10.0.0.9:50002 age=20 idle=8 flags=N db=0 omem=2000000 tot-mem=2500000 user=app cmd=set\n\
                     id=3 addr=10.0.0.8:50003 age=5 idle=1 flags=N db=0 omem=0 tot-mem=1000 user=worker cmd=ping\n",
                    &RedisServer::default(),
                );
                this.apply_fetched_rows(rows, cx);
            });
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        cx.update_window(handle.into(), |root, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("clients-view-by-ip").is_some());
            assert!(window.try_find("filter-clients").is_some());
            let view = root
                .downcast::<Root>()
                .expect("root")
                .read(cx)
                .view()
                .clone()
                .downcast::<ZedisClientsManager>()
                .expect("clients manager");
            let filter_btn = window.find("filter-clients").bounds();
            assert_eq!(filter_btn.size.height, px(28.));
            let (kw_id, idle_id, age_id) = {
                let state = view.read(cx);
                (
                    ("input", state.keyword_state.entity_id()),
                    ("input", state.idle_state.entity_id()),
                    ("input", state.age_state.entity_id()),
                )
            };
            for id in [kw_id, idle_id, age_id] {
                let b = window.find(id).bounds();
                assert_eq!(b.size.height, px(28.));
                assert!((b.center().y - filter_btn.center().y).abs() < px(1.0));
            }
            assert!(window.try_find("clients-back").is_none());
            assert_eq!(window.find("refresh-clients").bounds().size.height, px(21.));
            window.click("clients-view-by-ip", cx);
        })
        .expect("window open");
        cx.run_until_parked();
        cx.update_window(handle.into(), |root, window, cx| {
            window.render_frame(cx);
            let root = root.downcast::<Root>().expect("root");
            let view = root
                .read(cx)
                .view()
                .clone()
                .downcast::<ZedisClientsManager>()
                .expect("clients manager");
            assert_eq!(view.read(cx).view_mode, ClientViewMode::ByIp);
            assert_eq!(view.read(cx).row_count, 2);
            view.update(cx, |this, cx| this.drill_down_group("10.0.0.9".into(), window, cx));
        })
        .expect("window open");
        cx.run_until_parked();
        cx.update_window(handle.into(), |root, window, cx| {
            window.render_frame(cx);
            let root = root.downcast::<Root>().expect("root");
            let view = root
                .read(cx)
                .view()
                .clone()
                .downcast::<ZedisClientsManager>()
                .expect("clients manager");
            assert_eq!(view.read(cx).view_mode, ClientViewMode::All);
            assert_eq!(view.read(cx).row_count, 2);
            assert_eq!(view.read(cx).keyword_state.read(cx).value().as_ref(), "10.0.0.9");
        })
        .expect("window open");
    }

    #[gpui::test]
    fn show_own_defaults_hidden_with_empty_cta_and_badge(cx: &mut TestAppContext) {
        use gpui::Role;
        use gpui_kit::test::TestQueryExt;

        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());
        let handle = cx.open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisClientsManager::new(server_state.clone(), window, cx));
            view.update(cx, |this, cx| {
                let rows = parse_client_list(
                    "id=1 addr=10.0.0.9:50001 age=10 idle=0 flags=N db=0 name=zedis:v0.25.0 cmd=scan\n",
                    &RedisServer::default(),
                );
                this.apply_fetched_rows(rows, cx);
            });
            Root::new(view, window, cx)
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |root, window, cx| {
            window.render_frame(cx);
            let view = root
                .downcast::<Root>()
                .expect("root")
                .read(cx)
                .view()
                .clone()
                .downcast::<ZedisClientsManager>()
                .expect("clients manager");
            assert!(!view.read(cx).show_own);
            assert_eq!(view.read(cx).row_count, 0);
            assert!(window.find("clients-empty-show-own").visible());
            let labels: Vec<String> = window
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|l| l.value().map(str::to_string))
                .collect();
            let expected_title = i18n_clients_manager(cx, "no_other_clients").to_string();
            let disconnected_title = i18n_clients_manager(cx, "no_clients").to_string();
            assert!(
                labels.contains(&expected_title),
                "expected '{expected_title}' in {labels:?}"
            );
            assert!(
                !labels.contains(&disconnected_title),
                "must not show disconnected copy '{disconnected_title}' when only own connections are hidden"
            );
            window.click("clients-empty-show-own", cx);
        })
        .expect("clients empty cta");
        cx.run_until_parked();

        cx.update_window(handle.into(), |root, window, cx| {
            window.render_frame(cx);
            let view = root
                .downcast::<Root>()
                .expect("root")
                .read(cx)
                .view()
                .clone()
                .downcast::<ZedisClientsManager>()
                .expect("clients manager");
            assert!(view.read(cx).show_own);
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
        .expect("clients row and badge visible");
    }

    #[gpui::test]
    fn live_filter_updates_killable_count_and_batch_kill_label_on_change(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt;

        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());
        let handle = cx.open_window(size(px(1200.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisClientsManager::new(server_state.clone(), window, cx));
            view.update(cx, |this, cx| {
                let rows = parse_client_list(
                    "id=1 addr=10.0.0.9:50001 age=10 idle=5 flags=N db=0 name=api cmd=get\n\
                     id=2 addr=10.0.0.8:50002 age=20 idle=90 flags=N db=0 name=worker cmd=scan\n",
                    &RedisServer::default(),
                );
                this.apply_fetched_rows(rows, cx);
            });
            Root::new(view, window, cx)
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |root, window, cx| {
            window.render_frame(cx);
            let view = root
                .downcast::<Root>()
                .expect("root")
                .read(cx)
                .view()
                .clone()
                .downcast::<ZedisClientsManager>()
                .expect("clients manager");
            assert_eq!(view.read(cx).killable_count, 2);
            assert_eq!(window.find("batch-kill-clients").label(), Some("Kill matching (2)…"));
            let keyword_state = view.read(cx).keyword_state.clone();
            keyword_state.update(cx, |input, cx| input.replace_all("10.0.0.9", window, cx));
        })
        .expect("keyword filter");
        cx.run_until_parked();

        cx.update_window(handle.into(), |root, window, cx| {
            window.render_frame(cx);
            let view = root
                .downcast::<Root>()
                .expect("root")
                .read(cx)
                .view()
                .clone()
                .downcast::<ZedisClientsManager>()
                .expect("clients manager");
            assert_eq!(view.read(cx).row_count, 1);
            assert_eq!(view.read(cx).killable_count, 1);
            assert_eq!(window.find("batch-kill-clients").label(), Some("Kill matching (1)…"));
            let keyword_state = view.read(cx).keyword_state.clone();
            keyword_state.update(cx, |input, cx| input.replace_all("", window, cx));
            let idle_state = view.read(cx).idle_state.clone();
            idle_state.update(cx, |input, cx| input.replace_all("60", window, cx));
        })
        .expect("idle filter");
        cx.run_until_parked();

        cx.update_window(handle.into(), |root, window, cx| {
            window.render_frame(cx);
            let view = root
                .downcast::<Root>()
                .expect("root")
                .read(cx)
                .view()
                .clone()
                .downcast::<ZedisClientsManager>()
                .expect("clients manager");
            assert_eq!(view.read(cx).row_count, 1);
            assert_eq!(view.read(cx).killable_count, 1);
            assert_eq!(window.find("batch-kill-clients").label(), Some("Kill matching (1)…"));
        })
        .expect("idle filter applied");
    }

    #[gpui::test]
    fn pause_state_renders_badge_and_prominent_unpause_button(cx: &mut TestAppContext) {
        use gpui::Role;
        use gpui_kit::test::{TestQueryExt, TestWindowExt};

        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());
        let handle = cx.open_window(size(px(1200.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisClientsManager::new(server_state.clone(), window, cx));
            Root::new(view, window, cx)
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("unpause-clients").label(),
                Some(i18n_clients_manager(cx, "unpause_tooltip").as_ref())
            );
            let labels: Vec<String> = window
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|l| l.value().map(str::to_string))
                .collect();
            assert!(!labels.iter().any(|l| l == "Paused (write)"));
            server_state.update(cx, |state, cx| {
                state.note_client_pause(PauseMode::Write, 60_000, cx);
            });
        })
        .expect("idle then paused");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("unpause-clients").label(), Some("Unpause"));
            let labels: Vec<String> = window
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|l| l.value().map(str::to_string))
                .collect();
            assert!(
                labels.iter().any(|l| l == "Paused (write)"),
                "expected 'Paused (write)' label in {labels:?}"
            );
            server_state.update(cx, |state, cx| {
                state.note_client_unpause(cx);
            });
        })
        .expect("paused then unpaused");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("unpause-clients").label(),
                Some(i18n_clients_manager(cx, "unpause_tooltip").as_ref())
            );
            let labels: Vec<String> = window
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|l| l.value().map(str::to_string))
                .collect();
            assert!(!labels.iter().any(|l| l == "Paused (write)"));
        })
        .expect("badge cleared");
    }
}
