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

//! Redis ACL manager view.
//!
//! Two tabs over one object — this server's ACL:
//!   * **Users**: every ACL user (via `ACL USERS` + `ACL GETUSER`) with
//!     their flags / commands / patterns, an add/edit/delete rules editor
//!     that round-trips as `ACL SETUSER`, a per-user `ACL DRYRUN` tester
//!     (Redis 7.0+) and `ACL GENPASS` in the editor.
//!   * **Security log**: `ACL LOG` — the commands, keys, channels and
//!     authentications the server refused, which is where an application's
//!     `NOPERM` actually explains itself.
//!
//! `ACL SETUSER` only changes the *running* configuration. On a server with
//! an `aclfile` the header therefore offers `ACL SAVE` / `ACL LOAD`, and on
//! one without it says so, because otherwise every edit made here quietly
//! disappears on restart.

use crate::views::unavailable_chip;
use crate::{
    connection::{
        AclDryRun, AclLogEntry, AclUser, Capability, ServerCommand, ServerDb, acl_del_user, acl_dryrun, acl_file,
        acl_genpass, acl_get_user, acl_list, acl_load, acl_log, acl_log_reset, acl_save, acl_set_user, acl_whoami,
        floors, split_acl_rules,
    },
    error::Error,
    helpers::{format_duration, format_unix_secs, get_mono_font_family, humanize_keystroke},
    states::{
        ServerEvent, ZedisGlobalStore, ZedisServerState, content_area_width, dialog_button_props,
        escalate_dangerous_body, i18n_acl, i18n_common,
    },
};
use gpui::{Entity, SharedString, Subscription, Task, Window, div, prelude::*, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::table::{DataTable, TableState};
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    label::Label,
    v_flex,
};
use rust_i18n::t;
use std::time::Duration;
use tracing::error;
use zedis_ui::{TextColumn, ZedisDialog, ZedisTextTable, fitted_table, panel_header};

mod editor;
mod render;

use editor::{AclEditorCapabilities, ZedisAclDryRun, ZedisAclEditor};

type Result<T, E = Error> = std::result::Result<T, E>;

const COL_LOG_TIME: &str = "log_time";
const COL_LOG_USER: &str = "log_user";
const COL_LOG_REASON: &str = "log_reason";
const COL_LOG_OBJECT: &str = "log_object";
const COL_LOG_CONTEXT: &str = "log_context";
const COL_LOG_COUNT: &str = "log_count";
const COL_LOG_CLIENT: &str = "log_client";

/// Payload cells after the seven columns: what the two numeric columns
/// actually sort by.
const LOG_CELL_WHEN: usize = 7;
const LOG_CELL_COUNT: usize = 8;

/// One `ACL LOG` entry as table cells. `time` is the entry's creation
/// timestamp where the server reports one (Redis 7.0+) and its age
/// otherwise, so a Redis 6 log still reads in order.
fn log_cells(entry: &AclLogEntry) -> Vec<SharedString> {
    let (when, when_sort) = if entry.timestamp_created > 0 {
        let seconds = entry.timestamp_created / 1_000;
        (
            format_unix_secs(seconds).unwrap_or_default().into(),
            seconds.to_string(),
        )
    } else {
        // Age counts *down* into the past, so negate it to sort like a
        // timestamp: the most recent event first.
        (
            SharedString::from(format_duration(Duration::from_secs(entry.age_seconds.max(0.0) as u64))),
            (-(entry.age_seconds as i64)).to_string(),
        )
    };
    vec![
        when,
        entry.username.clone().into(),
        entry.reason.clone().into(),
        entry.object.clone().into(),
        entry.context.clone().into(),
        entry.count.to_string().into(),
        entry.client_info.clone().into(),
        when_sort.into(),
        entry.count.to_string().into(),
    ]
}

/// The security-log grid: fixed columns with the client info taking the
/// rest, filtered and exported through the shared text table.
fn log_table(window: &mut Window, cx: &mut gpui::App) -> ZedisTextTable {
    let time_w = 190.;
    let user_w = 130.;
    let reason_w = 110.;
    let object_w = 200.;
    let context_w = 110.;
    let count_w = 90.;
    // The client info has what the others leave, and no less than this.
    let client_w = 200.;
    let title = |key: &'static str| i18n_acl(cx, key);
    let columns = vec![
        TextColumn::new(COL_LOG_TIME, title(COL_LOG_TIME), time_w).sort_by_cell(LOG_CELL_WHEN),
        TextColumn::new(COL_LOG_USER, title(COL_LOG_USER), user_w).sortable(),
        TextColumn::new(COL_LOG_REASON, title(COL_LOG_REASON), reason_w).sortable(),
        TextColumn::new(COL_LOG_OBJECT, title(COL_LOG_OBJECT), object_w).sortable(),
        TextColumn::new(COL_LOG_CONTEXT, title(COL_LOG_CONTEXT), context_w).sortable(),
        TextColumn::new(COL_LOG_COUNT, title(COL_LOG_COUNT), count_w).sort_by_cell(LOG_CELL_COUNT),
        TextColumn::new(COL_LOG_CLIENT, title(COL_LOG_CLIENT), client_w).fills(),
    ];
    ZedisTextTable::new(columns, i18n_common(cx, "copied_to_clipboard"))
        .copy_tooltip(i18n_common(cx, "copy_cell_tooltip"))
        .fitted_to(content_area_width(window, cx))
}

/// How many `ACL LOG` entries are read at a time. The server's own
/// `acllog-max-len` (128 by default) is the real ceiling; this caps the
/// reply on one configured to keep far more.
const LOG_FETCH_LIMIT: u64 = 512;

/// The two halves of the ACL page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum AclTab {
    #[default]
    Users,
    Log,
}

pub struct ZedisAclManager {
    server_state: Entity<ZedisServerState>,
    tab: AclTab,
    users: Vec<AclUser>,
    whoami: SharedString,
    /// The server's `aclfile`, when it has one — what decides whether
    /// `ACL SAVE` / `LOAD` are offered at all.
    acl_file: Option<SharedString>,
    error: Option<SharedString>,
    unsupported: bool,
    loading: bool,
    initial_loaded: bool,
    can_write: bool,
    /// `ACL LOG` rows. Fetched only once the log tab is opened, and by its
    /// own Refresh after that — a security log does not need polling.
    log_table: Entity<TableState<ZedisTextTable>>,
    log_count: usize,
    log_loading: bool,
    pending_notification: Option<Notification>,
    _fetch_task: Option<Task<()>>,
    _log_task: Option<Task<()>>,
    _mutate_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ZedisAclManager {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut gpui::Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        let can_write = server_state.read(cx).can(Capability::AclWrite);
        subscriptions.push(cx.subscribe(&server_state, |this, _state, event, cx| match event {
            ServerEvent::ServerSelected(_) => {
                this.initial_loaded = false;
                this.fetch(cx);
            }
            ServerEvent::ServerInfoUpdated => {
                if !this.initial_loaded {
                    this.fetch(cx);
                } else {
                    let can_write = this.server_state.read(cx).can(Capability::AclWrite);
                    if can_write != this.can_write {
                        this.can_write = can_write;
                        cx.notify();
                    }
                }
            }
            _ => {}
        }));
        let log_table = cx.new(|cx| TableState::new(log_table(window, cx), window, cx));
        let mut this = Self {
            server_state,
            tab: AclTab::Users,
            users: Vec::new(),
            whoami: SharedString::default(),
            acl_file: None,
            error: None,
            unsupported: false,
            loading: false,
            initial_loaded: false,
            can_write,
            log_table,
            log_count: 0,
            log_loading: false,
            pending_notification: None,
            _fetch_task: None,
            _log_task: None,
            _mutate_task: None,
            _subscriptions: subscriptions,
        };
        this.fetch(cx);
        this
    }

    fn set_tab(&mut self, tab: AclTab, cx: &mut gpui::Context<Self>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        // First visit to the log tab pulls it; later visits keep what is
        // there until Refresh.
        if tab == AclTab::Log && self.log_count == 0 && !self.log_loading {
            self.fetch_log(cx);
        }
        cx.notify();
    }

    /// Whether `ACL LOG` is usable here — the log tab is otherwise a chip
    /// naming the reason.
    fn log_block(&self, cx: &gpui::App) -> Option<crate::connection::CommandStatus> {
        self.server_state.read(cx).command_block(ServerCommand::AclLog)
    }

    fn fetch_log(&mut self, cx: &mut gpui::Context<Self>) {
        if self.log_loading || self.log_block(cx).is_some() {
            return;
        }
        let server_id = self.server_state.read(cx).server_id().to_string();
        if server_id.is_empty() {
            return;
        }
        let db = self.server_state.read(cx).db();
        self.log_loading = true;
        cx.notify();
        self._log_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                acl_log(&at, LOG_FETCH_LIMIT).await
            });
            let result: Result<Vec<AclLogEntry>> = task.await.map_err(Into::into);
            let _ = handle.update(cx, |this, cx| {
                this.log_loading = false;
                match result {
                    Ok(entries) => {
                        let rows: Vec<Vec<SharedString>> = entries.iter().map(log_cells).collect();
                        this.log_count = rows.len();
                        this.log_table
                            .update(cx, |state, _| state.delegate_mut().set_rows(rows));
                    }
                    Err(e) => {
                        // A NOPERM / unknown-subcommand reply degrades the
                        // feature matrix (and explains itself once).
                        let explained = this
                            .server_state
                            .update(cx, |state, cx| state.note_command_error(&e, cx));
                        if !explained {
                            this.pending_notification = Some(Notification::error(e.to_string()));
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    fn fetch(&mut self, cx: &mut gpui::Context<Self>) {
        if self.loading {
            return;
        }
        let server_id = self.server_state.read(cx).server_id().to_string();
        if server_id.is_empty() {
            return;
        }
        let db = self.server_state.read(cx).db();
        self.loading = true;
        self.initial_loaded = true;
        self.can_write = self.server_state.read(cx).can(Capability::AclWrite);
        self._fetch_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                let listing = acl_list(&at).await?;
                let whoami = if listing.unsupported {
                    SharedString::default()
                } else {
                    acl_whoami(&at).await?.into()
                };
                let mut users = Vec::with_capacity(listing.usernames.len());
                for name in &listing.usernames {
                    match acl_get_user(&at, name.as_ref()).await {
                        Ok(u) => users.push(u),
                        Err(e) => {
                            error!(error = %e, user = name.as_str(), "ACL GETUSER failed");
                        }
                    }
                }
                // Whether edits made here survive a restart hangs on this.
                let file = if listing.unsupported {
                    None
                } else {
                    acl_file(&at).await?
                };
                Ok::<(Vec<AclUser>, SharedString, bool, Option<String>), Error>((
                    users,
                    whoami,
                    listing.unsupported,
                    file,
                ))
            });
            let result = task.await;
            let _ = handle.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok((users, whoami, unsupported, file)) => {
                        this.users = users;
                        this.whoami = whoami;
                        this.unsupported = unsupported;
                        this.acl_file = file.map(SharedString::from);
                        this.error = None;
                    }
                    Err(e) => {
                        this.error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        }));
    }

    fn open_editor(&mut self, target: AclUser, is_new: bool, window: &mut Window, cx: &mut gpui::Context<Self>) {
        let entity = cx.entity().downgrade();
        let server_state = self.server_state.clone();
        let caps = {
            let state = server_state.read(cx);
            AclEditorCapabilities {
                has_redis8_categories: state.supports(floors::REDIS8_ACL_CATEGORIES),
                has_array_category: state.supports(floors::ARRAY),
            }
        };
        let editor = cx.new(|cx| ZedisAclEditor::new(server_state, &target, is_new, caps, window, cx));

        let title = if is_new {
            i18n_acl(cx, "add_user_title")
        } else {
            i18n_acl(cx, "edit_user_title")
        };

        let body = editor.clone();
        ZedisDialog::new(title)
            .w(px(620.))
            .ok_text(i18n_common(cx, "save"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "save"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body.clone())
            .on_ok(move |_, _window, cx| {
                let Some(this) = entity.upgrade() else { return true };
                let form = editor.read(cx);
                let username = form.username_state.read(cx).value().trim().to_string();
                let rules = form.rules_state.read(cx).value().to_string();
                if username.is_empty() {
                    return true;
                }
                this.update(cx, |this, cx| {
                    this.submit_set_user(username, rules, cx);
                });
                true
            })
            .open(window, cx);
    }

    fn submit_set_user(&mut self, username: String, rules: String, cx: &mut gpui::Context<Self>) {
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        // Not a plain whitespace split: a `( … )` selector group must reach
        // SETUSER as one argument — splitting it used to break saving any
        // rules line that contained a selector.
        let rules_vec: Vec<String> = split_acl_rules(&rules);
        self._mutate_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                acl_set_user(&at, &username, &rules_vec).await
            });
            let result: Result<()> = task.await.map_err(Into::into);
            let _ = handle.update(cx, |this, cx| {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                this.pending_notification = Some(match result {
                    Ok(()) => {
                        let msg = t!("acl.set_user_success", locale = locale).to_string();
                        Notification::success(msg)
                    }
                    Err(e) => {
                        let msg = t!("acl.set_user_failed", error = e.to_string(), locale = locale).to_string();
                        Notification::error(msg)
                    }
                });
                this.fetch(cx);
            });
        }));
    }

    fn confirm_delete(&mut self, username: SharedString, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if !self.server_state.read(cx).can(Capability::AclWrite) {
            return;
        }
        let entity = cx.entity().downgrade();
        let server_id = self.server_state.read(cx).server_id().to_string();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let title = i18n_acl(cx, "delete_user_title");
        let message = t!("acl.delete_user_prompt", user = username.as_ref(), locale = locale).to_string();
        let message = escalate_dangerous_body(cx, &server_id, message);
        let username_for_run = username.clone();
        ZedisDialog::new_alert(title, message)
            .danger()
            .ok_text(i18n_common(cx, "delete"))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .on_ok(move |_, _, cx| {
                let Some(this) = entity.upgrade() else { return true };
                let user = username_for_run.clone();
                this.update(cx, |this, cx| this.submit_delete(user, cx));
                true
            })
            .open(window, cx);
    }

    fn submit_delete(&mut self, username: SharedString, cx: &mut gpui::Context<Self>) {
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        self._mutate_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                acl_del_user(&at, username.as_ref()).await
            });
            let result: Result<()> = task.await.map_err(Into::into);
            let _ = handle.update(cx, |this, cx| {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                this.pending_notification = Some(match result {
                    Ok(()) => Notification::success(t!("acl.delete_user_success", locale = locale).to_string()),
                    Err(e) => {
                        let msg = t!("acl.delete_user_failed", error = e.to_string(), locale = locale).to_string();
                        Notification::error(msg)
                    }
                });
                this.fetch(cx);
            });
        }));
    }

    /// `ACL SAVE` / `ACL LOAD` / `ACL LOG RESET` all share this: one
    /// command, one toast, then reload what it changed.
    fn run_acl_op(&mut self, op: AclOp, cx: &mut gpui::Context<Self>) {
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        if server_id.is_empty() {
            return;
        }
        self._mutate_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                match op {
                    AclOp::Save => acl_save(&at).await,
                    AclOp::Load => acl_load(&at).await,
                    AclOp::LogReset => acl_log_reset(&at).await,
                }
            });
            let result: Result<()> = task.await.map_err(Into::into);
            let _ = handle.update(cx, |this, cx| {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                match result {
                    Ok(()) => {
                        this.pending_notification =
                            Some(Notification::success(t!(op.done_key(), locale = &locale).to_string()));
                        match op {
                            AclOp::LogReset => {
                                this.log_count = 0;
                                this.log_table.update(cx, |state, _| state.delegate_mut().clear());
                            }
                            // LOAD replaces every user; SAVE leaves the
                            // running config alone but a reload costs
                            // nothing and confirms what landed.
                            AclOp::Save | AclOp::Load => this.fetch(cx),
                        }
                    }
                    Err(e) => {
                        let explained = this
                            .server_state
                            .update(cx, |state, cx| state.note_command_error(&e, cx));
                        if !explained {
                            let msg = t!("acl.op_failed", error = e.to_string(), locale = &locale).to_string();
                            this.pending_notification = Some(Notification::error(msg));
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    /// `ACL LOAD` throws away every runtime change, and `ACL LOG RESET`
    /// every recorded event — both ask first, escalated on a tagged server,
    /// with Return answering Cancel and the button named after the command.
    fn confirm_acl_op(&mut self, op: AclOp, window: &mut Window, cx: &mut gpui::Context<Self>) {
        let (Some(title_key), Some(body_key)) = (op.confirm_title_key(), op.confirm_body_key()) else {
            self.run_acl_op(op, cx);
            return;
        };
        let server_id = self.server_state.read(cx).server_id().to_string();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let title = t!(title_key, locale = locale).to_string();
        let body = t!(body_key, locale = locale).to_string();
        let body = escalate_dangerous_body(cx, &server_id, body);
        let entity = cx.entity().downgrade();
        ZedisDialog::new_alert(title, body)
            .danger()
            .ok_text(i18n_acl(cx, op.label_key()))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .on_ok(move |_, _window, cx| {
                if let Some(this) = entity.upgrade() {
                    this.update(cx, |this, cx| this.run_acl_op(op, cx));
                }
                true
            })
            .open(window, cx);
    }

    /// The `ACL DRYRUN` tester for one user: would they be allowed to run
    /// this command, without running it.
    fn open_dryrun(&mut self, username: SharedString, window: &mut Window, cx: &mut gpui::Context<Self>) {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let title = t!("acl.dryrun_title", user = username.as_ref(), locale = locale).to_string();
        let view = cx.new(|cx| ZedisAclDryRun::new(self.server_state.clone(), username, window, cx));
        ZedisDialog::new(title)
            .icon(IconName::CircleUser)
            .w(px(560.))
            .child(move || view.clone())
            .ok_text(i18n_common(cx, "close"))
            .open(window, cx);
    }
}

/// The three one-shot ACL commands the header offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AclOp {
    Save,
    Load,
    LogReset,
}

impl AclOp {
    /// The header button's label, which is also its confirm's OK.
    fn label_key(self) -> &'static str {
        match self {
            AclOp::Save => "save",
            AclOp::Load => "load",
            AclOp::LogReset => "log_reset",
        }
    }

    fn done_key(self) -> &'static str {
        match self {
            AclOp::Save => "acl.save_done",
            AclOp::Load => "acl.load_done",
            AclOp::LogReset => "acl.log_reset_done",
        }
    }

    /// `None` for the one that changes nothing a user can lose.
    fn confirm_title_key(self) -> Option<&'static str> {
        match self {
            AclOp::Save => None,
            AclOp::Load => Some("acl.load_confirm_title"),
            AclOp::LogReset => Some("acl.log_reset_confirm_title"),
        }
    }

    fn confirm_body_key(self) -> Option<&'static str> {
        match self {
            AclOp::Save => None,
            AclOp::Load => Some("acl.load_confirm_body"),
            AclOp::LogReset => Some("acl.log_reset_confirm_body"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::editor::toggle_rule_token;

    #[test]
    fn toggle_appends_when_absent() {
        assert_eq!(toggle_rule_token("on +@read", "~*"), "on +@read ~*");
        assert_eq!(toggle_rule_token("", "on"), "on");
    }

    #[test]
    fn toggle_removes_when_present() {
        assert_eq!(toggle_rule_token("on +@read ~*", "+@read"), "on ~*");
        assert_eq!(toggle_rule_token("on", "on"), "");
    }

    #[test]
    fn toggle_only_matches_whole_tokens() {
        // ~user:* and ~* are different tokens — toggling ~* should not touch ~user:*
        assert_eq!(toggle_rule_token("on ~user:* ~*", "~*"), "on ~user:*");
        assert_eq!(toggle_rule_token("on ~user:*", "~*"), "on ~user:* ~*");
    }
}
