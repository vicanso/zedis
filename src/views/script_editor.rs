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

use crate::connection::{get_server, get_servers};
use crate::db::{MatchMode, ScriptConfig, ScriptManager};
use crate::error::Error;
use crate::helpers::{SubEditorEditAction, get_mono_font_family, humanize_keystroke, opens_files, saves_files};
use crate::states::{
    GlobalEvent, NotificationAction, Route, ServerView, ZedisGlobalStore, ZedisServerState, content_area_width,
    i18n_common, i18n_script_editor,
};
use crate::views::secondary_window::{active_window_display, open_secondary_window};
use crate::views::{export_filename, export_to_file_global, open_file};
use gpui::{
    App, Bounds, Entity, FocusHandle, Focusable, Role, SharedString, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, size,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::label::Label;
use gpui_kit::component::radio::RadioGroup;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableState};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable, StyledExt, h_flex};
use gpui_kit::component::{
    alert::Alert,
    form::{field, v_form},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    select::{Select, SelectEvent, SelectItem, SelectState},
    text::TextView,
    v_flex,
};
use rust_i18n::t;
use std::collections::HashMap;
use std::sync::Arc;
use tracing::error;
use uuid::Uuid;
use zedis_ui::{ZedisDialog, panel_header};

pub(crate) const SCRIPT_EDITOR_BACK_ID: &str = "script-editor-back";
pub(crate) const SCRIPT_EDITOR_CLOSE_ID: &str = "script-editor-close";

#[derive(Debug, Clone)]
struct KeyValueOption {
    key: SharedString,
    value: SharedString,
}

impl KeyValueOption {
    pub fn new(key: SharedString, value: SharedString) -> Self {
        Self { key, value }
    }
}

impl SelectItem for KeyValueOption {
    type Value = SharedString;
    fn title(&self) -> SharedString {
        self.key.clone()
    }
    fn value(&self) -> &Self::Value {
        &self.value
    }
}

type OnAction = Arc<dyn Fn(usize, &mut Window, &mut Context<TableState<ScriptTableDelegate>>) + Send + Sync>;

struct ScriptTableDelegate {
    data: Arc<Vec<(String, ScriptConfig)>>,
    columns: Vec<Column>,
    servers: Vec<KeyValueOption>,
    on_edit: OnAction,
    on_delete: OnAction,
}

impl ScriptTableDelegate {
    fn new<F1, F2>(
        data: Arc<Vec<(String, ScriptConfig)>>,
        servers: Vec<KeyValueOption>,
        columns: Vec<Column>,
        on_edit: F1,
        on_delete: F2,
    ) -> Self
    where
        F1: Fn(usize, &mut Window, &mut Context<TableState<ScriptTableDelegate>>) + Send + Sync + 'static,
        F2: Fn(usize, &mut Window, &mut Context<TableState<ScriptTableDelegate>>) + Send + Sync + 'static,
    {
        Self {
            data,
            columns,
            servers,
            on_edit: Arc::new(on_edit),
            on_delete: Arc::new(on_delete),
        }
    }
}

impl TableDelegate for ScriptTableDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.data.len()
    }

    fn column(&self, index: usize, _: &App) -> Column {
        self.columns[index].clone()
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let item = self.data.get(row_ix);
        if col_ix == self.columns_count(cx) - 1 {
            let on_edit = self.on_edit.clone();
            let on_delete = self.on_delete.clone();
            return div().size_full().flex().items_center().child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new(("edit-sv-btn", row_ix))
                            .icon(IconName::FilePenLine)
                            .ghost()
                            .small()
                            .tooltip(i18n_common(cx, "edit"))
                            .on_click(cx.listener(move |_, _, window, cx| {
                                (on_edit)(row_ix, window, cx);
                            })),
                    )
                    .child(
                        Button::new(("delete-sv-btn", row_ix))
                            .icon(IconName::X)
                            .ghost()
                            .small()
                            .tooltip(i18n_common(cx, "delete"))
                            .on_click(cx.listener(move |_, _, window, cx| {
                                (on_delete)(row_ix, window, cx);
                            })),
                    ),
            );
        }

        let text = if let Some((_, cfg)) = item {
            match col_ix {
                0 => self
                    .servers
                    .iter()
                    .find(|s| s.value.as_ref() == cfg.server_id)
                    .map(|s| s.key.to_string())
                    .unwrap_or_else(|| cfg.server_id.clone()),
                1 => cfg.name.clone(),
                2 => cfg.shell_command.clone(),
                3 => {
                    if cfg.has_encoder() {
                        cfg.encode_command.clone()
                    } else {
                        i18n_script_editor(cx, "decode_only").to_string()
                    }
                }
                4 => cfg.match_pattern.clone(),
                5 => format!("{:?}", cfg.mode),
                _ => String::new(),
            }
        } else {
            String::new()
        };

        div().size_full().flex().items_center().child(Label::new(text))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Table,
    Edit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HostMode {
    Route,
    Standalone,
}

/// `(label, command)` starter templates for the shell-command field, covering
/// serialization formats that have no built-in decoder. Labels are tool names
/// (not translated); commands assume the tool is on PATH — the row's i18n
/// label says so. Invocations differ per platform where the stock tooling
/// does (`python3` vs `python`, `xxd` vs PowerShell's `Format-Hex`).
fn decode_templates() -> [(&'static str, &'static str); 9] {
    let base64 = if cfg!(windows) {
        "powershell -command \"[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String((Get-Content -Raw '{RAW_FILE}')))\""
    } else {
        "base64 --decode {RAW_FILE}"
    };
    let pickle = if cfg!(windows) {
        "python -c \"import pickle,pprint;pprint.pprint(pickle.load(open('{RAW_FILE}','rb')))\""
    } else {
        "python3 -c \"import pickle,pprint;pprint.pprint(pickle.load(open('{RAW_FILE}','rb')))\""
    };
    let hex_dump = if cfg!(windows) {
        "powershell -command \"Format-Hex '{RAW_FILE}'\""
    } else {
        "xxd {RAW_FILE}"
    };
    // ZIP is an archive, not a stream — native decode can't know which entry
    // to show, so it stays a viewer concern. `-p`/`-O` cat every entry to
    // stdout; Windows 10+ ships bsdtar (`tar`), which reads zip natively.
    let unzip = if cfg!(windows) {
        "tar -xOf {RAW_FILE}"
    } else {
        "unzip -p {RAW_FILE}"
    };
    [
        ("Base64", base64),
        ("Python Pickle", pickle),
        (
            // Rails puts Marshal-dumped objects in Redis caches/sessions.
            "Ruby Marshal",
            "ruby -e \"require 'pp'; pp Marshal.load(File.binread('{RAW_FILE}'))\"",
        ),
        (
            "PHP serialize",
            "php -r \"print_r(unserialize(file_get_contents('{RAW_FILE}')));\"",
        ),
        ("Protobuf (decode_raw)", "protoc --decode_raw < {RAW_FILE}"),
        ("ZIP", unzip),
        // Brotli has no built-in decoder (unlike gzip/zstd/snappy/LZ4).
        ("Brotli", "brotli -dc {RAW_FILE}"),
        ("Hex dump", hex_dump),
        ("Java serialized", "jdeserialize {RAW_FILE}"),
    ]
}

pub struct ZedisScriptEditor {
    focus_handle: FocusHandle,
    host_mode: HostMode,
    server_select_state: Entity<SelectState<Vec<KeyValueOption>>>,
    name_state: Entity<InputState>,
    shell_command_state: Entity<TextareaState>,
    encode_command_state: Entity<TextareaState>,
    match_pattern_state: Entity<InputState>,
    match_mode_select_state: Entity<usize>,
    field_errors: Entity<HashMap<String, SharedString>>,

    items: Arc<Vec<(String, ScriptConfig)>>,
    servers: Vec<KeyValueOption>,
    server_id: SharedString,
    edit_id: Option<String>,
    view_mode: ViewMode,
    table_state: Entity<TableState<ScriptTableDelegate>>,
    needs_table_recreate: Option<bool>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for ZedisScriptEditor {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn navigate_back_from_route(cx: &mut App) {
    cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
        store.update(cx, |state, cx| {
            let has_valid_server = state.selected_server().is_some_and(|(id, _)| get_server(id).is_ok());
            if has_valid_server {
                state.go_to_view(ServerView::Editor, cx);
            } else {
                state.go_to(Route::Home, cx);
            }
        });
    });
}

/// A rule that could not be written or removed is said, not only logged: the
/// form would otherwise go on sitting there as if Save had not been pressed.
fn notify_store_error(error: &Error, cx: &mut App) {
    let message: SharedString = error.to_string().into();
    cx.global::<ZedisGlobalStore>().clone().update(cx, |_, cx| {
        cx.emit(GlobalEvent::Notification(NotificationAction::new_error(message)));
    });
}

impl ZedisScriptEditor {
    fn create_table_state(
        items: Arc<Vec<(String, ScriptConfig)>>,
        servers: Vec<KeyValueOption>,
        host_mode: HostMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TableState<ScriptTableDelegate>> {
        let view_edit = cx.entity();
        let view_delete = cx.entity();

        let on_edit = move |row_ix: usize, window: &mut Window, cx: &mut Context<TableState<ScriptTableDelegate>>| {
            view_edit.update(cx, |this, cx| this.handle_update(row_ix, window, cx));
        };
        let on_delete = move |row_ix: usize, window: &mut Window, cx: &mut Context<TableState<ScriptTableDelegate>>| {
            view_delete.update(cx, |this, cx| this.handle_delete(row_ix, window, cx));
        };

        let available = match host_mode {
            HostMode::Route => content_area_width(window, cx),
            HostMode::Standalone => window.viewport_size().width,
        };
        let total = (available - px(32.)).max(px(680.));
        let mode_w = px(80.);
        let actions_w = px(88.);
        let flex_w = (total - mode_w - actions_w).max(px(450.));
        let columns = vec![
            Column::new("server_name", i18n_script_editor(cx, "server_name")).width(flex_w * 0.15),
            Column::new("name", i18n_script_editor(cx, "name")).width(flex_w * 0.15),
            Column::new("shell_command", i18n_script_editor(cx, "shell_command")).width(flex_w * 0.28),
            Column::new("encode_command", i18n_script_editor(cx, "encode_command")).width(flex_w * 0.22),
            Column::new("match_pattern", i18n_script_editor(cx, "match_pattern")).width(flex_w * 0.20),
            Column::new("mode", i18n_script_editor(cx, "mode")).width(mode_w),
            Column::new("actions", i18n_script_editor(cx, "actions")).width(actions_w),
        ];

        let delegate = ScriptTableDelegate::new(items, servers, columns, on_edit, on_delete);
        cx.new(|cx| TableState::new(delegate, window, cx))
    }

    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(server_state, HostMode::Route, window, cx)
    }

    pub fn new_standalone(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(server_state, HostMode::Standalone, window, cx)
    }

    fn build(
        server_state: Entity<ZedisServerState>,
        host_mode: HostMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        if host_mode == HostMode::Standalone {
            focus_handle.focus(window, cx);
        }
        let server_id = server_state.read(cx).server_id().to_string();
        let items = ScriptManager::list_with_id();
        let mut subscriptions = Vec::new();

        let servers: Vec<KeyValueOption> = get_servers()
            .unwrap_or_default()
            .iter()
            .map(|s| KeyValueOption::new(s.name.clone().into(), s.id.clone().into()))
            .collect();

        let name_state =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_script_editor(cx, "name_placeholder")));
        let shell_command_state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(i18n_script_editor(cx, "shell_command_placeholder"))
                .auto_grow(2, 6)
        });
        let encode_command_state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(i18n_script_editor(cx, "encode_command_placeholder"))
                .auto_grow(2, 6)
        });
        let match_pattern_state =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_script_editor(cx, "match_pattern_placeholder")));

        let match_mode_select_state = cx.new(|_| 0_usize);
        let found = servers
            .iter()
            .position(|s| s.value == server_id)
            .map(gpui_kit::component::IndexPath::new);
        let servers_for_delegate = servers.clone();
        let server_select_state = cx.new(|cx| SelectState::new(servers, found, window, cx));
        let field_errors = cx.new(|_| HashMap::new());

        let field_errors_clone = field_errors.clone();
        subscriptions.push(cx.subscribe(&server_select_state, move |this, view, event, cx| {
            if let SelectEvent::Confirm(Some(server_id)) = event {
                this.server_id = server_id.clone();
                let id = view.entity_id().to_string();
                if field_errors_clone.read(cx).get(&id).is_some() {
                    field_errors_clone.update(cx, |s, _| {
                        s.remove(&id);
                    });
                }
            }
        }));

        // Clear a field's error once the user leaves it. The shell command is
        // a `TextareaState` and the other two are `InputState`s — three
        // different types since gpui-component split the input engines — so
        // the shared body goes through a macro instead of a loop over an
        // array.
        macro_rules! clear_error_on_blur {
            ($state:expr) => {
                subscriptions.push(
                    cx.subscribe_in(&$state, window, move |view, state, event, _window, cx| {
                        if let InputEvent::Blur = event {
                            let id = state.entity_id().to_string();
                            if view.field_errors.read(cx).get(&id).is_some() {
                                view.field_errors.update(cx, |s, _| {
                                    s.remove(&id);
                                });
                            }
                        }
                    }),
                );
            };
        }
        clear_error_on_blur!(name_state);
        clear_error_on_blur!(shell_command_state);
        clear_error_on_blur!(match_pattern_state);

        let items = Arc::new(items);
        let table_state = Self::create_table_state(items.clone(), servers_for_delegate.clone(), host_mode, window, cx);

        Self {
            focus_handle,
            host_mode,
            server_select_state,
            name_state,
            shell_command_state,
            encode_command_state,
            match_pattern_state,
            match_mode_select_state,
            field_errors,
            items,
            servers: servers_for_delegate,
            server_id: server_id.into(),
            edit_id: None,
            view_mode: ViewMode::Table,
            table_state,
            needs_table_recreate: None,
            _subscriptions: subscriptions,
        }
    }

    fn enter_edit_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.view_mode = ViewMode::Edit;
        self.name_state.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn go_back_to_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.view_mode = ViewMode::Table;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn handle_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server_id = self.server_id.clone();
        let name = self.name_state.read(cx).value();
        let shell_command = self.shell_command_state.read(cx).value();
        let encode_command = self.encode_command_state.read(cx).value();
        let match_pattern = self.match_pattern_state.read(cx).value();
        let match_mode = *self.match_mode_select_state.read(cx);
        let field_errors = self.field_errors.clone();

        field_errors.update(cx, |s, _| s.clear());

        if server_id.is_empty() {
            let msg = i18n_common(cx, "server_required");
            field_errors.update(cx, |s, _| {
                s.insert(self.server_select_state.entity_id().to_string(), msg);
            });
        }
        if name.is_empty() {
            let msg = i18n_common(cx, "name_required");
            field_errors.update(cx, |s, _| {
                s.insert(self.name_state.entity_id().to_string(), msg);
            });
        }
        if shell_command.is_empty() {
            let msg = i18n_script_editor(cx, "shell_command_required");
            field_errors.update(cx, |s, _| {
                s.insert(self.shell_command_state.entity_id().to_string(), msg);
            });
        }
        if match_pattern.is_empty() {
            let msg = i18n_common(cx, "match_pattern_required");
            field_errors.update(cx, |s, _| {
                s.insert(self.match_pattern_state.entity_id().to_string(), msg);
            });
        }
        if !field_errors.read(cx).is_empty() {
            return;
        }

        let id = self.edit_id.clone().unwrap_or_else(|| Uuid::now_v7().to_string());
        let config = ScriptConfig {
            server_id: server_id.to_string(),
            name: name.to_string(),
            shell_command: shell_command.to_string(),
            encode_command: encode_command.trim().to_string(),
            match_pattern: match_pattern.to_string(),
            mode: MatchMode::from(match_mode),
        };

        cx.spawn_in(window, async move |handle, cx| {
            let result: Result<(String, ScriptConfig), Error> = cx
                .background_spawn(async move {
                    ScriptManager::upsert(&id, config.clone())?;
                    Ok((id, config))
                })
                .await;
            match result {
                Ok((id, config)) => {
                    let _ = handle.update_in(cx, |this, window, cx| {
                        let mut items = this.items.as_ref().clone();
                        if let Some(pos) = items.iter().position(|(eid, _)| eid == &id) {
                            items[pos] = (id, config);
                        } else {
                            items.push((id, config));
                        }
                        this.items = Arc::new(items);
                        this.needs_table_recreate = Some(true);
                        this.go_back_to_table(window, cx);
                    });
                }
                Err(e) => {
                    error!(error = %e, "save script viewer fail");
                    let _ = handle.update(cx, |_, cx| notify_store_error(&e, cx));
                }
            }
        })
        .detach();
    }

    fn reset_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_id = None;
        self.name_state
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.shell_command_state
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.encode_command_state
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.match_pattern_state
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.match_mode_select_state.update(cx, |s, _| *s = 0);
        self.field_errors.update(cx, |s, _| s.clear());
    }

    fn handle_update(&mut self, row_ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, cfg)) = self.items.get(row_ix).cloned() else {
            return;
        };
        self.edit_id = Some(id.clone());

        let selected_index = self
            .servers
            .iter()
            .position(|s| s.value == cfg.server_id)
            .map(gpui_kit::component::IndexPath::new);
        self.server_id = cfg.server_id.clone().into();
        self.server_select_state
            .update(cx, |s, cx| s.set_selected_index(selected_index, window, cx));
        self.name_state
            .update(cx, |s, cx| s.set_value(cfg.name.clone(), window, cx));
        self.shell_command_state
            .update(cx, |s, cx| s.set_value(cfg.shell_command.clone(), window, cx));
        self.encode_command_state
            .update(cx, |s, cx| s.set_value(cfg.encode_command.clone(), window, cx));
        self.match_pattern_state
            .update(cx, |s, cx| s.set_value(cfg.match_pattern.clone(), window, cx));
        self.match_mode_select_state
            .update(cx, |s, _| *s = cfg.mode.clone().into());
        self.field_errors.update(cx, |s, _| s.clear());
        self.enter_edit_mode(window, cx);
    }

    fn handle_delete(&mut self, row_ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, cfg)) = self.items.get(row_ix).cloned() else {
            return;
        };
        let name = cfg.name.clone();
        let view_handle = cx.entity();
        let text = t!(
            "script_editor.remove_prompt",
            name = name,
            locale = cx.global::<ZedisGlobalStore>().read(cx).locale()
        )
        .to_string();

        ZedisDialog::new_alert(i18n_script_editor(cx, "remove_title"), text)
            .danger()
            .ok_text(i18n_common(cx, "delete"))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .on_ok(move |_, _window, cx| {
                let id = id.clone();
                let view_handle = view_handle.clone();
                cx.spawn(async move |cx| {
                    let result: Result<String, Error> = cx
                        .background_spawn({
                            let id = id.clone();
                            async move {
                                ScriptManager::delete(&id)?;
                                Ok(id)
                            }
                        })
                        .await;
                    match result {
                        Ok(deleted_id) => {
                            view_handle.update(cx, |this, cx| {
                                let new_items: Vec<_> =
                                    this.items.iter().filter(|(id, _)| id != &deleted_id).cloned().collect();
                                this.items = Arc::new(new_items);
                                this.needs_table_recreate = Some(true);
                                cx.notify();
                            });
                        }
                        Err(e) => {
                            error!(error = %e, "delete script viewer fail");
                            view_handle.update(cx, |_, cx| notify_store_error(&e, cx));
                        }
                    }
                })
                .detach();
                true
            })
            .open(window, cx);
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let is_edit = self.view_mode == ViewMode::Edit;
        let show_back = is_edit || self.host_mode == HostMode::Route;
        let show_close = self.host_mode == HostMode::Standalone;
        let has_server = cx
            .global::<ZedisGlobalStore>()
            .read(cx)
            .selected_server()
            .is_some_and(|(id, _)| get_server(id).is_ok());
        let back_tooltip = if !is_edit && has_server {
            i18n_common(cx, "back_to_editor")
        } else {
            SharedString::from(humanize_keystroke("escape"))
        };

        panel_header()
            .justify_between()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .when(show_back, |this| {
                        this.child(
                            Button::new(SCRIPT_EDITOR_BACK_ID)
                                .ghost()
                                .small()
                                .icon(IconName::ArrowLeft)
                                .label(i18n_common(cx, "back"))
                                .tooltip(back_tooltip)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if this.view_mode == ViewMode::Edit {
                                        this.go_back_to_table(window, cx);
                                    } else {
                                        navigate_back_from_route(cx);
                                    }
                                })),
                        )
                    })
                    .child(Icon::new(IconName::Binary).small())
                    .child(Label::new(i18n_script_editor(cx, "title")).font_semibold()),
            )
            .when(show_close, |this| {
                this.child(
                    Button::new(SCRIPT_EDITOR_CLOSE_ID)
                        .ghost()
                        .small()
                        .icon(IconName::X)
                        .label(i18n_common(cx, "close"))
                        .tooltip(humanize_keystroke("escape"))
                        .on_click(|_, window, _cx| window.remove_window()),
                )
            })
    }

    fn render_edit_fields(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let match_mode_state = self.match_mode_select_state.clone();
        let match_mode = *self.match_mode_select_state.read(cx);
        v_form()
            .w_full()
            .columns(2)
            .child(
                field()
                    .label(i18n_script_editor(cx, "server_name"))
                    .required(true)
                    .child(Select::new(&self.server_select_state)),
            )
            .child(
                field()
                    .label(i18n_script_editor(cx, "name"))
                    .required(true)
                    .child(Input::new(&self.name_state)),
            )
            .child(
                field()
                    .label(i18n_script_editor(cx, "match_pattern"))
                    .required(true)
                    .child(Input::new(&self.match_pattern_state).font_family(get_mono_font_family())),
            )
            .child(
                field().label(i18n_script_editor(cx, "mode")).required(true).child(
                    RadioGroup::horizontal("script-viewer-mode-group")
                        .mt_2()
                        .children(vec!["Prefix", "Suffix", "Regex", "Exact"])
                        .selected_index(Some(match_mode))
                        .on_click(move |index, _, cx| {
                            match_mode_state.update(cx, |s, _| *s = *index);
                        }),
                ),
            )
            .child(
                field()
                    .col_span(2)
                    .label(i18n_script_editor(cx, "shell_command"))
                    .required(true)
                    .description(i18n_script_editor(cx, "shell_command_hint"))
                    .child(
                        v_flex()
                            .w_full()
                            .gap_2()
                            .child(
                                Textarea::new(&self.shell_command_state)
                                    .w_full()
                                    // Shell command text reads like code — mono.
                                    .font_family(get_mono_font_family()),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Label::new(i18n_script_editor(cx, "templates"))
                                            .text_sm()
                                            .text_color(cx.theme().muted_foreground),
                                    )
                                    .children(decode_templates().into_iter().map(|(label, command)| {
                                        Button::new(SharedString::from(format!("script-template-{label}")))
                                            .outline()
                                            .xsmall()
                                            .label(label)
                                            // Show what will be inserted before clicking.
                                            .tooltip(command)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.shell_command_state
                                                    .update(cx, |s, cx| s.set_value(command, window, cx));
                                            }))
                                    })),
                            ),
                    ),
            )
            .child(
                field()
                    .col_span(2)
                    .label(i18n_script_editor(cx, "encode_command"))
                    .description(i18n_script_editor(cx, "encode_command_hint"))
                    .child(
                        Textarea::new(&self.encode_command_state)
                            .w_full()
                            .font_family(get_mono_font_family()),
                    ),
            )
    }

    fn render_edit_errors(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let errors = self.field_errors.read(cx);
        if errors.is_empty() {
            return None;
        }
        let title = i18n_script_editor(cx, "field_errors_title");
        let list = errors.values().map(|v| format!("- {v}")).collect::<Vec<_>>().join("\n");
        let markdown = t!("script_editor.field_errors_message", errors = list);
        Some(
            Alert::error("sv-form-errors", TextView::markdown("sv-form-errors-msg", markdown))
                .title(title)
                .mt_4(),
        )
    }

    fn render_edit_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        h_flex()
            .w_full()
            .flex_none()
            .justify_end()
            .gap_2()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("sv-btn-cancel")
                    .outline()
                    .icon(IconName::CircleX)
                    .label(i18n_script_editor(cx, "cancel"))
                    .on_click(cx.listener(|this, _, window, cx| this.go_back_to_table(window, cx))),
            )
            .child(
                Button::new("sv-btn-save")
                    .primary()
                    .icon(IconName::Save)
                    .label(i18n_script_editor(cx, "save"))
                    .on_click(cx.listener(|this, _, window, cx| this.handle_save(window, cx))),
            )
    }

    fn render_edit_form(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let errors = self.render_edit_errors(cx);
        let form = self.render_edit_fields(cx);
        let footer = self.render_edit_footer(cx);
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scrollbar()
                    .child(v_flex().w_full().p_4().gap_3().child(form).children(errors)),
            )
            .child(footer)
    }

    fn handle_export(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let configs = ScriptManager::export_all();
        let Ok(json) = serde_json::to_string_pretty(&configs) else {
            return;
        };
        let suggested = export_filename("script-viewers");
        let success = i18n_common(cx, "json_exported");
        let failure = i18n_common(cx, "json_export_failed");
        export_to_file_global(cx, json.into_bytes(), &suggested, success, failure);
    }

    fn handle_import(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let fallback_server_id = self.server_id.to_string();
        let valid_server_ids: Vec<String> = self.servers.iter().map(|s| s.value.to_string()).collect();
        let pick = open_file(cx, ".json", 4 * 1024 * 1024);
        cx.spawn(async move |handle, cx| {
            let Some(picked) = pick.await else {
                return;
            };
            let bytes = match picked {
                Ok(file) => file.bytes,
                Err(err) => {
                    let _ = handle.update(cx, |_, cx| {
                        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                        let msg = t!(
                            "script_editor.import_failed",
                            error = format!("{err:?}"),
                            locale = locale
                        )
                        .to_string();
                        cx.global::<ZedisGlobalStore>().clone().update(cx, |_, cx| {
                            cx.emit(GlobalEvent::Notification(NotificationAction::new_error(msg.into())));
                        });
                    });
                    return;
                }
            };
            let imported = cx
                .background_spawn(async move {
                    let configs = parse_imported_scripts(&bytes, &fallback_server_id, &valid_server_ids)?;
                    let mut count = 0usize;
                    for config in configs {
                        let id = Uuid::now_v7().to_string();
                        ScriptManager::upsert(&id, config).map_err(|e| e.to_string())?;
                        count += 1;
                    }
                    Ok::<usize, String>(count)
                })
                .await;
            let _ = handle.update(cx, |this, cx| {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                match imported {
                    Ok(count) => {
                        this.items = Arc::new(ScriptManager::list_with_id());
                        this.needs_table_recreate = Some(true);
                        let msg = t!("script_editor.import_success", count = count, locale = locale).to_string();
                        cx.global::<ZedisGlobalStore>().clone().update(cx, |_, cx| {
                            cx.emit(GlobalEvent::Notification(NotificationAction::new_success(msg.into())));
                        });
                        cx.notify();
                    }
                    Err(error) => {
                        let msg = t!("script_editor.import_failed", error = error, locale = locale).to_string();
                        cx.global::<ZedisGlobalStore>().clone().update(cx, |_, cx| {
                            cx.emit(GlobalEvent::Notification(NotificationAction::new_error(msg.into())));
                        });
                    }
                }
            });
        })
        .detach();
    }

    fn render_table_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(true) = self.needs_table_recreate.take() {
            self.table_state =
                Self::create_table_state(self.items.clone(), self.servers.clone(), self.host_mode, window, cx);
        }
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .p_4()
            .gap_3()
            .child(
                div().flex_1().w_full().relative().child(
                    div().absolute().inset_0().size_full().overflow_hidden().child(
                        DataTable::new(&self.table_state)
                            .bordered(true)
                            .scrollbar_visible(true, true),
                    ),
                ),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_none()
                    .justify_end()
                    .gap_2()
                    .when(opens_files(), |this| {
                        this.child(
                            Button::new("import-sv-btn")
                                .outline()
                                .icon(IconName::Upload)
                                .label(i18n_script_editor(cx, "import"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.handle_import(window, cx);
                                })),
                        )
                    })
                    .when(saves_files(), |this| {
                        this.child(
                            Button::new("export-sv-btn")
                                .outline()
                                .icon(IconName::Download)
                                .label(i18n_script_editor(cx, "export"))
                                .disabled(self.items.is_empty())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.handle_export(window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("add-sv-btn")
                            .outline()
                            .icon(IconName::FilePlusCorner)
                            .label(i18n_script_editor(cx, "add"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.reset_form(window, cx);
                                this.enter_edit_mode(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

/// Parses a JSON array (or single object) of [`ScriptConfig`] entries and
/// normalizes missing/foreign `server_id`s to `fallback_server_id`.
fn parse_imported_scripts(
    bytes: &[u8],
    fallback_server_id: &str,
    valid_server_ids: &[String],
) -> Result<Vec<ScriptConfig>, String> {
    let raw: Vec<ScriptConfig> = serde_json::from_slice::<Vec<ScriptConfig>>(bytes)
        .or_else(|_| serde_json::from_slice::<ScriptConfig>(bytes).map(|single| vec![single]))
        .map_err(|e| e.to_string())?;
    let mut valid = Vec::new();
    for mut cfg in raw {
        cfg.name = cfg.name.trim().to_string();
        cfg.shell_command = cfg.shell_command.trim().to_string();
        cfg.encode_command = cfg.encode_command.trim().to_string();
        cfg.match_pattern = cfg.match_pattern.trim().to_string();
        if cfg.name.is_empty() || cfg.shell_command.is_empty() || cfg.match_pattern.is_empty() {
            continue;
        }
        if (cfg.server_id.is_empty() || !valid_server_ids.iter().any(|id| id == &cfg.server_id))
            && !fallback_server_id.is_empty()
        {
            cfg.server_id = fallback_server_id.to_string();
        }
        if !cfg.server_id.is_empty() {
            valid.push(cfg);
        }
    }
    if valid.is_empty() {
        return Err("no valid script viewer entries found in JSON".to_string());
    }
    Ok(valid)
}

impl Render for ZedisScriptEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.host_mode == HostMode::Standalone
            && let Some(rem) = cx.global::<ZedisGlobalStore>().read(cx).font_rem_px()
        {
            window.set_rem_size(rem);
        }
        let body = match self.view_mode {
            ViewMode::Table => self.render_table_view(window, cx).into_any_element(),
            ViewMode::Edit => self.render_edit_form(window, cx).into_any_element(),
        };

        v_flex()
            .id("script-editor")
            .role(Role::Region)
            .size_full()
            .track_focus(&self.focus_handle)
            .when(self.view_mode == ViewMode::Edit, |this| {
                this.key_context("SubEditorEdit")
            })
            .on_action(cx.listener(|this, _: &SubEditorEditAction, window, cx| {
                if this.view_mode == ViewMode::Edit {
                    this.go_back_to_table(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .child(self.render_header(cx))
            .child(body)
    }
}

/// Open the Custom Decoders editor in a secondary desktop window.
pub fn open_scripts(server_state: Entity<ZedisServerState>, _window: &mut Window, cx: &mut App) {
    let window_size = size(px(900.), px(640.));
    let display = active_window_display(cx);
    open_secondary_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(display, window_size, cx))),
            titlebar: Some(TitlebarOptions::default()),
            window_min_size: Some(size(px(740.), px(500.))),
            focus: true,
            ..Default::default()
        },
        |cx| i18n_script_editor(cx, "title"),
        cx,
        move |window, cx| cx.new(|cx| ZedisScriptEditor::new_standalone(server_state, window, cx)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::set_servers_cache;
    use crate::helpers::new_hot_keys;
    use crate::test_support::{hold_the_server_list, init_ui};
    use gpui::{AppContext, TestAppContext};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;

    #[test]
    fn parse_imported_scripts_accepts_array_and_normalizes_server_id() {
        let json = br#"[
            {
                "server_id": "foreign-srv",
                "name": " base64-bi ",
                "shell_command": " base64 --decode {RAW_FILE} ",
                "encode_command": " base64 < {RAW_FILE} ",
                "match_pattern": " b64: ",
                "mode": "Prefix"
            },
            {
                "server_id": "local-srv",
                "name": "ro-viewer",
                "shell_command": "cat {RAW_FILE}",
                "match_pattern": "ro:"
            },
            {
                "server_id": "local-srv",
                "name": "",
                "shell_command": "cat {RAW_FILE}",
                "match_pattern": "skip:"
            }
        ]"#;
        let valid_servers = vec!["local-srv".to_string()];
        let parsed = parse_imported_scripts(json, "local-srv", &valid_servers).expect("parse");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "base64-bi");
        assert_eq!(parsed[0].server_id, "local-srv");
        assert_eq!(parsed[0].encode_command, "base64 < {RAW_FILE}");
        assert!(parsed[0].has_encoder());
        assert_eq!(parsed[1].name, "ro-viewer");
        assert!(!parsed[1].has_encoder());
    }

    #[gpui::test]
    fn route_and_standalone_modes_support_back_close_and_edit_escape(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
        let _list = hold_the_server_list();
        set_servers_cache(Vec::new());

        let server_state = cx.new(|_| ZedisServerState::default());
        let mut editor = None;
        let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let view = cx.new(|cx| ZedisScriptEditor::new(server_state.clone(), window, cx));
            editor = Some(view.clone());
            Root::new(view, window, cx)
        });
        let editor = editor.expect("script editor built");
        cx.run_until_parked();

        // Route mode table shows Back button (no Close button).
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(SCRIPT_EDITOR_BACK_ID).is_some());
            assert!(window.try_find(SCRIPT_EDITOR_CLOSE_ID).is_none());
            window.click("add-sv-btn", cx);
        })
        .expect("window open");
        cx.run_until_parked();

        // Edit mode focuses name_state; Escape returns to Table without clearing text.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            editor.update(cx, |view, cx| {
                assert!(matches!(view.view_mode, ViewMode::Edit));
                view.name_state
                    .update(cx, |input, cx| input.set_value("my-decoder", window, cx));
            });
            window.press("escape", cx);
        })
        .expect("window open");
        cx.run_until_parked();

        editor.read_with(cx, |view, cx| {
            assert!(matches!(view.view_mode, ViewMode::Table));
            assert_eq!(view.name_state.read(cx).value(), "my-decoder");
        });

        // Header <- Back in Table mode falls back to Route::Home when no server is selected.
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .clone()
                .update(cx, |state, cx| state.go_to(Route::Scripts, cx));
        });
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(SCRIPT_EDITOR_BACK_ID, cx);
        })
        .expect("window open");
        cx.run_until_parked();
        cx.read(|cx| {
            assert_eq!(cx.global::<ZedisGlobalStore>().read(cx).route(), Route::Home);
        });

        // Standalone secondary window shows Close button; Edit Escape returns to Table,
        // and second Escape closes the secondary window.
        let before_windows = cx.windows().len();
        cx.update_window(handle.into(), |_, window, cx| {
            open_scripts(server_state, window, cx);
        })
        .expect("window open");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), before_windows + 1);
        let secondary = *cx.windows().last().expect("secondary window opened");
        cx.update_window(secondary, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(SCRIPT_EDITOR_CLOSE_ID).is_some());
            assert!(window.try_find(SCRIPT_EDITOR_BACK_ID).is_none());
            window.click("add-sv-btn", cx);
        })
        .expect("secondary open");
        cx.run_until_parked();

        cx.update_window(secondary, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(SCRIPT_EDITOR_BACK_ID).is_some());
            window.press("escape", cx);
        })
        .expect("secondary open");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), before_windows + 1, "first Escape exits Edit only");

        cx.update_window(secondary, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(SCRIPT_EDITOR_BACK_ID).is_none());
            window.press("escape", cx);
        })
        .expect("secondary open");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), before_windows, "second Escape closes window");
    }
}
