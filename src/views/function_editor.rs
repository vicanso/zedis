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

//! Redis 7+ Functions library manager.
//!
//! Surfaces library lifecycle (`FUNCTION LIST/LOAD/DELETE/FLUSH/DUMP/
//! RESTORE/STATS`) plus per-function trial runs via `FCALL` /
//! `FCALL_RO`. New library and Edit share the same Lua editor; the
//! only difference is pre-fill and whether `REPLACE` defaults on.

use crate::helpers::{humanize_keystroke, kills_runaway_scripts, reads_clipboard_on_demand};
use crate::views::{bridge_danger, confirm_dangerous_command, unavailable_chip};
use crate::{
    connection::{
        Capability, FunctionLibrary, FunctionMeta, FunctionRestorePolicy, FunctionStats, KillTarget, ServerDb,
        function_delete, function_dump, function_fcall, function_flush, function_list, function_load, function_restore,
        function_stats, get_server, validate_library_source,
    },
    error::Error,
    helpers::{djb2_hash, get_mono_font_family, parse_lines},
    states::{ServerEvent, ZedisServerState, escalate_dangerous_body, i18n_common, i18n_functions},
};
use ahash::{AHashMap, AHashSet};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use gpui::{ClipboardItem, Entity, SharedString, Subscription, Task, Window, div, prelude::*, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, StyledExt, WindowExt,
    alert::Alert,
    button::{Button, ButtonVariants},
    empty::{Empty, EmptyContent, EmptyHeader, EmptyTitle},
    h_flex,
    input::{Editor, EditorState, Input, InputState, TabSize},
    label::Label,
    notification::Notification,
    scroll::ScrollableElement,
    v_flex,
};
use std::sync::Arc;
use tracing::info;
use zedis_ui::{ZedisDialog, panel_header};

mod form;
mod render;

use form::EditForm;

type Result<T, E = Error> = std::result::Result<T, E>;

const CODE_PREVIEW_MAX_HEIGHT: f32 = 280.0;

/// Inline FCALL trial-run form hanging off a function name.
struct RunForm {
    keys: Entity<InputState>,
    args: Entity<InputState>,
    /// Prefer `FCALL_RO` when true (function declared `no-writes`).
    readonly: bool,
    last: Option<RunResult>,
}

#[derive(Debug, Clone)]
struct RunResult {
    formatted: String,
    error: bool,
}

pub struct ZedisFunctionEditor {
    server_state: Entity<ZedisServerState>,
    /// Shared, so the filtered list a frame draws — and the Edit button of
    /// each card — holds a handle instead of a copy of every library with
    /// its source code.
    libraries: Vec<Arc<FunctionLibrary>>,
    stats: Option<FunctionStats>,
    /// Library names whose code panel is currently expanded inline.
    expanded: AHashSet<SharedString>,
    /// Function names whose FCALL panel is open.
    run_expanded: AHashSet<SharedString>,
    run_forms: AHashMap<SharedString, RunForm>,
    /// Lazily-created read-only Lua editors for inline code previews.
    code_editors: AHashMap<SharedString, Entity<EditorState>>,
    filter: Entity<InputState>,
    /// `true` when `FUNCTION LIST` reported unknown command.
    unsupported: bool,
    edit_form: Option<EditForm>,
    error: Option<SharedString>,
    loading: bool,
    submitting: bool,
    running: Option<SharedString>,
    deleting: Option<SharedString>,
    /// Toast deferred to `render` so async completions can notify without a `Window`.
    pending_notification: Option<Notification>,
    _fetch_task: Option<Task<()>>,
    _mutate_task: Option<Task<()>>,
    _run_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ZedisFunctionEditor {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut gpui::Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe(&server_state, |this, _state, event, cx| match event {
            ServerEvent::ServerSelected(_) => {
                this.libraries.clear();
                this.stats = None;
                this.expanded.clear();
                this.run_expanded.clear();
                this.run_forms.clear();
                this.code_editors.clear();
                this.error = None;
                this.unsupported = false;
                this.fetch(cx);
            }
            // Also sent on a write unlock, a lock running out or a read-only
            // toggle, where clearing lost the FCALL arguments and the last
            // result. Loads only what was never loaded; otherwise redraws.
            ServerEvent::ServerInfoUpdated => {
                if this.libraries.is_empty() && this.stats.is_none() {
                    this.fetch(cx);
                } else {
                    cx.notify();
                }
            }
            _ => {}
        }));
        let filter =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_functions(cx, "filter_placeholder").to_string()));
        let mut this = Self {
            server_state,
            libraries: Vec::new(),
            stats: None,
            expanded: AHashSet::new(),
            run_expanded: AHashSet::new(),
            run_forms: AHashMap::new(),
            code_editors: AHashMap::new(),
            filter,
            unsupported: false,
            edit_form: None,
            error: None,
            loading: false,
            submitting: false,
            running: None,
            deleting: None,
            pending_notification: None,
            _fetch_task: None,
            _mutate_task: None,
            _run_task: None,
            _subscriptions: subscriptions,
        };
        this.fetch(cx);
        this
    }

    /// Pull library list + engine stats. Always asks `WITHCODE` so the
    /// inline expand toggle is instant.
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
        self._fetch_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                let listing = function_list(&at, true).await?;
                let stats = if listing.unsupported {
                    None
                } else {
                    function_stats(&at).await.ok()
                };
                Ok::<_, Error>((listing, stats))
            });
            let result = task.await;
            let _ = handle.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok((listing, stats)) => {
                        this.unsupported = listing.unsupported;
                        this.libraries = listing.libraries.into_iter().map(Arc::new).collect();
                        this.stats = stats;
                        this.code_editors.clear();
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

    fn toggle_expanded(&mut self, name: SharedString, cx: &mut gpui::Context<Self>) {
        if !self.expanded.insert(name.clone()) {
            self.expanded.remove(&name);
        }
        cx.notify();
    }

    /// Focus the function library filter input when mounted (`⌘F`).
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if !self.unsupported && self.edit_form.is_none() && !self.libraries.is_empty() {
            self.filter.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    fn toggle_run(&mut self, fn_name: SharedString, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if !self.run_expanded.insert(fn_name.clone()) {
            self.run_expanded.remove(&fn_name);
            cx.notify();
            return;
        }
        if !self.run_forms.contains_key(&fn_name) {
            // Prefer RO when the listed flags include no-writes.
            let readonly = self
                .libraries
                .iter()
                .flat_map(|l| l.functions.iter())
                .find(|f| f.name == fn_name.as_ref())
                .map(|f| f.flags.iter().any(|flag| flag.eq_ignore_ascii_case("no-writes")))
                .unwrap_or(false);
            let keys = cx
                .new(|cx| InputState::new(window, cx).placeholder(i18n_functions(cx, "keys_placeholder").to_string()));
            let args = cx
                .new(|cx| InputState::new(window, cx).placeholder(i18n_functions(cx, "args_placeholder").to_string()));
            self.run_forms.insert(
                fn_name,
                RunForm {
                    keys,
                    args,
                    readonly,
                    last: None,
                },
            );
        }
        cx.notify();
    }

    /// Run the form's `FCALL`. In the browser a script to a guarded entry is
    /// asked about first (`bridge_danger`) and then sent with the answer —
    /// the bridge refuses it otherwise; on the desktop it just runs.
    fn run_fcall(&mut self, fn_name: SharedString, window: &mut Window, cx: &mut gpui::Context<Self>) {
        let Some(form) = self.run_forms.get(fn_name.as_ref()) else {
            return;
        };
        let command = if form.readonly { "FCALL_RO" } else { "FCALL" };
        let asked = get_server(self.server_state.read(cx).server_id())
            .ok()
            .and_then(|server| bridge_danger(&server, command).map(|kind| (server, kind)));
        let Some((server, kind)) = asked else {
            self.start_fcall(fn_name, false, cx);
            return;
        };
        let line = format!("{command} {fn_name}");
        let entity = cx.entity().downgrade();
        let db = self.server_state.read(cx).db();
        confirm_dangerous_command(&server, db, &kind, Some(&line), window, cx, move |_, cx| {
            let Some(this) = entity.upgrade() else { return };
            this.update(cx, |this, cx| this.start_fcall(fn_name.clone(), true, cx));
        });
    }

    fn start_fcall(&mut self, fn_name: SharedString, confirmed: bool, cx: &mut gpui::Context<Self>) {
        if !self.server_state.read(cx).can(Capability::EvalScript) {
            return;
        }
        if self.running.is_some() {
            return;
        }
        let Some(form) = self.run_forms.get(fn_name.as_ref()) else {
            return;
        };
        let keys = parse_lines(&form.keys.read(cx).value());
        let args = parse_lines(&form.args.read(cx).value());
        let readonly = form.readonly;
        let server_state = self.server_state.read(cx);
        let server_id = server_state.server_id().to_string();
        let at = if confirmed {
            server_state.at_confirmed()
        } else {
            server_state.at()
        };
        if server_id.is_empty() {
            self.error = Some(i18n_functions(cx, "no_server"));
            cx.notify();
            return;
        }
        let name_for_task = fn_name.to_string();
        self.running = Some(fn_name.clone());
        self.error = None;
        self._run_task = Some(cx.spawn(async move |handle, cx| {
            let task =
                cx.background_spawn(async move { function_fcall(&at, &name_for_task, &keys, &args, readonly).await });
            let result: Result<String> = task.await.map_err(Into::into);
            let _ = handle.update(cx, |this, cx| {
                this.running = None;
                if let Some(form) = this.run_forms.get_mut(fn_name.as_ref()) {
                    match result {
                        Ok(formatted) => {
                            form.last = Some(RunResult {
                                formatted,
                                error: false,
                            });
                        }
                        Err(e) => {
                            form.last = Some(RunResult {
                                formatted: e.to_string(),
                                error: true,
                            });
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    fn toggle_run_readonly(&mut self, fn_name: SharedString, cx: &mut gpui::Context<Self>) {
        if let Some(form) = self.run_forms.get_mut(&fn_name) {
            form.readonly = !form.readonly;
            cx.notify();
        }
    }

    fn confirm_delete(&mut self, library: SharedString, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if !self.server_state.read(cx).can(Capability::FunctionWrite) {
            return;
        }
        let entity = cx.entity().downgrade();
        let title = i18n_functions(cx, "delete_title");
        let message: SharedString = format!(
            "{}\n\n{}: {}",
            i18n_functions(cx, "delete_message"),
            i18n_functions(cx, "delete_library_label"),
            library,
        )
        .into();
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        let library_for_task = library.clone();
        ZedisDialog::new_alert(title, escalate_dangerous_body(cx, &server_id, message))
            .danger()
            .ok_text(i18n_functions(cx, "delete_confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .on_ok(move |_, _w, cx| {
                let Some(this) = entity.upgrade() else { return true };
                let lib = library_for_task.clone();
                let server_id_inner = server_id.clone();
                this.update(cx, |this, cx| {
                    this.deleting = Some(lib.clone());
                    this.error = None;
                    let log_name = lib.clone();
                    this._mutate_task = Some(cx.spawn(async move |handle, cx| {
                        let task = cx.background_spawn(async move {
                            let at = ServerDb::new(&*server_id_inner, db);
                            function_delete(&at, lib.as_ref()).await
                        });
                        let result: Result<()> = task.await.map_err(Into::into);
                        let _ = handle.update(cx, |this, cx| {
                            this.deleting = None;
                            match result {
                                Ok(()) => {
                                    info!(library = %log_name, "FUNCTION DELETE succeeded");
                                    this.fetch(cx);
                                }
                                Err(e) => {
                                    this.error = Some(e.to_string().into());
                                }
                            }
                            cx.notify();
                        });
                    }));
                });
                true
            })
            .open(window, cx);
    }

    fn confirm_flush(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if !self.server_state.read(cx).can(Capability::FunctionWrite) {
            return;
        }
        let entity = cx.entity().downgrade();
        let title = i18n_functions(cx, "flush_title");
        let message = i18n_functions(cx, "flush_message");
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        ZedisDialog::new_alert(title, escalate_dangerous_body(cx, &server_id, message))
            .danger()
            .ok_text(i18n_functions(cx, "flush_confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .on_ok(move |_, _w, cx| {
                let Some(this) = entity.upgrade() else { return true };
                let server_id_inner = server_id.clone();
                this.update(cx, |this, cx| {
                    this.error = None;
                    this._mutate_task = Some(cx.spawn(async move |handle, cx| {
                        let task = cx.background_spawn(async move {
                            let at = ServerDb::new(&*server_id_inner, db);
                            function_flush(&at, false).await
                        });
                        let result: Result<()> = task.await.map_err(Into::into);
                        let _ = handle.update(cx, |this, cx| match result {
                            Ok(()) => {
                                info!("FUNCTION FLUSH succeeded");
                                this.fetch(cx);
                            }
                            Err(e) => {
                                this.error = Some(e.to_string().into());
                                cx.notify();
                            }
                        });
                    }));
                });
                true
            })
            .open(window, cx);
    }

    fn dump_to_clipboard(&mut self, _window: &mut Window, cx: &mut gpui::Context<Self>) {
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        if server_id.is_empty() {
            return;
        }
        self.error = None;
        self._mutate_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                function_dump(&at).await
            });
            let result: Result<Vec<u8>> = task.await.map_err(Into::into);
            let _ = handle.update(cx, |this, cx| {
                match result {
                    Ok(bytes) => {
                        let encoded = B64.encode(bytes);
                        cx.write_to_clipboard(ClipboardItem::new_string(encoded));
                        this.pending_notification = Some(Notification::info(i18n_functions(cx, "dump_copied")));
                    }
                    Err(e) => {
                        this.error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        }));
    }

    fn restore_from_clipboard(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if !self.server_state.read(cx).can(Capability::FunctionWrite) {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            self.error = Some(i18n_functions(cx, "restore_empty_clipboard"));
            cx.notify();
            return;
        };
        let Some(text) = item.text() else {
            self.error = Some(i18n_functions(cx, "restore_empty_clipboard"));
            cx.notify();
            return;
        };
        let trimmed = text.trim();
        let payload = match B64.decode(trimmed) {
            Ok(b) => b,
            Err(_) => {
                self.error = Some(i18n_functions(cx, "restore_bad_payload"));
                cx.notify();
                return;
            }
        };
        let entity = cx.entity().downgrade();
        let title = i18n_functions(cx, "restore_title");
        let message = i18n_functions(cx, "restore_message");
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        ZedisDialog::new_alert(title, escalate_dangerous_body(cx, &server_id, message))
            .danger()
            .ok_text(i18n_functions(cx, "restore_confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .on_ok(move |_, _w, cx| {
                let Some(this) = entity.upgrade() else { return true };
                let server_id_inner = server_id.clone();
                let payload = payload.clone();
                this.update(cx, |this, cx| {
                    this.error = None;
                    this._mutate_task = Some(cx.spawn(async move |handle, cx| {
                        let task = cx.background_spawn(async move {
                            let at = ServerDb::new(&*server_id_inner, db);
                            function_restore(&at, &payload, FunctionRestorePolicy::Replace).await
                        });
                        let result: Result<()> = task.await.map_err(Into::into);
                        let _ = handle.update(cx, |this, cx| match result {
                            Ok(()) => {
                                info!("FUNCTION RESTORE succeeded");
                                this.fetch(cx);
                            }
                            Err(e) => {
                                this.error = Some(e.to_string().into());
                                cx.notify();
                            }
                        });
                    }));
                });
                true
            })
            .open(window, cx);
    }

    fn filtered_libraries(&self, cx: &gpui::Context<Self>) -> Vec<Arc<FunctionLibrary>> {
        let q = self.filter.read(cx).value().to_string();
        let q = q.trim().to_ascii_lowercase();
        if q.is_empty() {
            return self.libraries.clone();
        }
        self.libraries
            .iter()
            .filter(|lib| {
                lib.name.to_ascii_lowercase().contains(&q)
                    || lib.functions.iter().any(|f| f.name.to_ascii_lowercase().contains(&q))
            })
            .cloned()
            .collect()
    }
}

impl gpui::Render for ZedisFunctionEditor {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        if let Some(notification) = self.pending_notification.take() {
            window.push_notification(notification, cx);
        }
        let muted = cx.theme().muted_foreground;
        let header = self.render_header(cx).into_any_element();

        // Edit/New form takeover — sticky footer keeps Load visible.
        if self.edit_form.is_some() {
            let form_panel = self.render_form_panel(window, cx).into_any_element();
            return v_flex()
                .size_full()
                .overflow_hidden()
                .child(header)
                .child(form_panel)
                .into_any_element();
        }

        let can_write = self.server_state.read(cx).can(Capability::FunctionWrite);
        let filtered = self.filtered_libraries(cx);
        let body: gpui::AnyElement =
            if self.unsupported {
                Empty::new()
                    .size_full()
                    .header(EmptyHeader::new().title(
                        EmptyTitle::new().child(Label::new(i18n_functions(cx, "unsupported")).text_color(muted)),
                    ))
                    .into_any_element()
            } else if self.loading && self.libraries.is_empty() {
                Empty::new()
                    .size_full()
                    .header(
                        EmptyHeader::new()
                            .title(EmptyTitle::new().child(Label::new(i18n_common(cx, "loading")).text_color(muted))),
                    )
                    .into_any_element()
            } else if self.libraries.is_empty() {
                let mut empty = Empty::new().size_full().header(
                    EmptyHeader::new()
                        .title(EmptyTitle::new().child(Label::new(i18n_functions(cx, "empty")).text_color(muted))),
                );
                if can_write {
                    empty = empty.content(
                        EmptyContent::new().child(
                            Button::new("fn-empty-new")
                                .outline()
                                .small()
                                .icon(IconName::Plus)
                                .label(i18n_functions(cx, "new_library"))
                                .on_click(cx.listener(|this, _, w, cx| this.open_form(None, w, cx))),
                        ),
                    );
                }
                empty.into_any_element()
            } else if filtered.is_empty() {
                Empty::new()
                    .size_full()
                    .header(EmptyHeader::new().title(
                        EmptyTitle::new().child(Label::new(i18n_functions(cx, "filter_empty")).text_color(muted)),
                    ))
                    .content(
                        EmptyContent::new().child(
                            Button::new("fn-empty-clear-filter")
                                .outline()
                                .small()
                                .label(i18n_common(cx, "clear"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.filter.update(cx, |s, cx| s.set_value("", window, cx));
                                    cx.notify();
                                })),
                        ),
                    )
                    .into_any_element()
            } else {
                let mut rows: Vec<gpui::AnyElement> = Vec::with_capacity(filtered.len());
                for lib in filtered {
                    rows.push(self.render_library_card(lib, window, cx).into_any_element());
                }
                v_flex().gap_2().p_3().w_full().children(rows).into_any_element()
            };

        let error_banner: Option<gpui::AnyElement> = self.error.as_ref().map(|e| {
            div()
                .px_3()
                .pt_2()
                .child(Alert::error("fn-error-banner", e.clone()).small())
                .into_any_element()
        });

        let stats_bar = self.render_stats_bar(cx).into_any_element();
        let filter_bar = self.render_filter_bar(cx).into_any_element();

        v_flex()
            .size_full()
            .overflow_hidden()
            .child(header)
            .child(stats_bar)
            .child(filter_bar)
            .when_some(error_banner, |this, banner| this.child(banner))
            .child(div().flex_1().w_full().min_h_0().overflow_y_scrollbar().child(body))
            .into_any_element()
    }
}
