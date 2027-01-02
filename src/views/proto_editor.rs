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
use crate::db::{ProtoConfig, ProtoManager};
use crate::error::Error;
use crate::helpers::{
    PickFailure, SubEditorEditAction, get_mono_font_family, has_file_dialogs, humanize_keystroke, opens_files,
};
use crate::states::{
    GlobalEvent, Route, ServerView, ZedisGlobalStore, ZedisServerState, content_area_width, i18n_common,
    i18n_proto_editor,
};
use crate::views::open_file;
#[cfg(not(target_family = "wasm"))]
use crate::views::secondary_window::{active_window_display, open_secondary_window};
use gpui::{
    App, Entity, FocusHandle, Focusable, Pixels, Role, SharedString, Subscription, Window, div, prelude::*, px,
};
#[cfg(not(target_family = "wasm"))]
use gpui::{Bounds, TitlebarOptions, WindowBounds, WindowOptions, size};
use gpui_kit::assets::IconName;
#[cfg(any(target_family = "wasm", test))]
use gpui_kit::component::WindowExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::label::Label;
use gpui_kit::component::radio::RadioGroup;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableState};
use gpui_kit::component::{
    ActiveTheme, Icon, IndexPath, StyledExt,
    alert::Alert,
    form::{field, v_form},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    select::{Select, SelectEvent, SelectItem, SelectState},
    text::TextView,
    v_flex,
};
use gpui_kit::component::{Sizable, h_flex};
use rust_i18n::t;
use std::collections::HashMap;
use std::sync::Arc;
use tracing::error;
use uuid::Uuid;
use zedis_ui::{ZedisDialog, panel_header};

/// The schema file picker, in a page.
const SCHEMA_FILE_BUTTON_ID: &str = "proto-editor-choose-schema";
pub(crate) const PROTO_EDITOR_BACK_ID: &str = "proto-editor-back";
pub(crate) const PROTO_EDITOR_CLOSE_ID: &str = "proto-editor-close";
/// The largest `.proto` file the picker reads: a schema is text, and the
/// bridge keeps a viewer in one row of at most 256 KB.
const MAX_SCHEMA_FILE_BYTES: u64 = 200 * 1024;
#[cfg(any(target_family = "wasm", test))]
const PROTO_DIALOG_WIDTH: f32 = 760.;
#[cfg(any(target_family = "wasm", test))]
const PROTO_DIALOG_MAX_HEIGHT: f32 = 560.;
#[cfg(any(target_family = "wasm", test))]
const PROTO_DIALOG_MIN_HEIGHT: f32 = 320.;
#[cfg(any(target_family = "wasm", test))]
const PROTO_DIALOG_CHROME: f32 = 160.;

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

type OnProtoAction = Arc<dyn Fn(usize, &mut Window, &mut Context<TableState<ProtoTableDelegate>>) + Send + Sync>;

struct ProtoTableDelegate {
    data: Arc<Vec<(String, ProtoConfig)>>,
    columns: Vec<Column>,
    servers: Vec<KeyValueOption>,
    on_edit: OnProtoAction,
    on_delete: OnProtoAction,
}

impl ProtoTableDelegate {
    fn new<F1, F2>(
        data: Arc<Vec<(String, ProtoConfig)>>,
        servers: Vec<KeyValueOption>,
        columns: Vec<Column>,
        on_edit: F1,
        on_delete: F2,
    ) -> Self
    where
        F1: Fn(usize, &mut Window, &mut Context<TableState<ProtoTableDelegate>>) + Send + Sync + 'static,
        F2: Fn(usize, &mut Window, &mut Context<TableState<ProtoTableDelegate>>) + Send + Sync + 'static,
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

impl TableDelegate for ProtoTableDelegate {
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
        let proto = self.data.get(row_ix);
        if col_ix == self.columns_count(cx) - 1 {
            let on_edit = self.on_edit.clone();
            let on_delete = self.on_delete.clone();
            return div().size_full().flex().items_center().child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new(("edit-proto-btn", row_ix))
                            .icon(IconName::FilePenLine)
                            .ghost()
                            .small()
                            .tooltip(i18n_common(cx, "edit"))
                            .on_click(cx.listener(move |_this, _, window, cx| {
                                (on_edit)(row_ix, window, cx);
                            })),
                    )
                    .child(
                        Button::new(("delete-proto-btn", row_ix))
                            .icon(IconName::X)
                            .ghost()
                            .small()
                            .tooltip(i18n_common(cx, "delete"))
                            .on_click(cx.listener(move |_this, _, window, cx| {
                                (on_delete)(row_ix, window, cx);
                            })),
                    ),
            );
        }

        let text = if let Some((_, proto)) = proto {
            match col_ix {
                0 => {
                    // Convert server_id to server_name
                    self.servers
                        .iter()
                        .find(|s| s.value.as_ref() == proto.server_id)
                        .map(|s| s.key.to_string())
                        .unwrap_or_else(|| proto.server_id.clone())
                }
                1 => proto.name.clone(),
                2 => proto.match_pattern.clone(),
                3 => format!("{:?}", proto.mode),
                4 => proto.target_message.clone().unwrap_or_default(),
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
    #[cfg(not(target_family = "wasm"))]
    Standalone,
    #[cfg(any(target_family = "wasm", test))]
    Dialog,
}

impl HostMode {
    const fn is_standalone(self) -> bool {
        #[cfg(not(target_family = "wasm"))]
        {
            matches!(self, Self::Standalone)
        }
        #[cfg(target_family = "wasm")]
        {
            false
        }
    }

    const fn is_dialog(self) -> bool {
        #[cfg(any(target_family = "wasm", test))]
        {
            matches!(self, Self::Dialog)
        }
        #[cfg(not(any(target_family = "wasm", test)))]
        {
            false
        }
    }
}

pub struct ZedisProtoEditor {
    focus_handle: FocusHandle,
    host_mode: HostMode,
    server_select_state: Entity<SelectState<Vec<KeyValueOption>>>,
    name_state: Entity<InputState>,
    match_pattern_state: Entity<InputState>,
    match_mode_select_state: Entity<usize>,
    includes_state: Entity<InputState>,
    content_state: Entity<TextareaState>,
    target_message_state: Entity<SelectState<Vec<String>>>,
    field_errors: Entity<HashMap<String, SharedString>>,

    target_messages: Option<Vec<String>>,
    target_message_selected_index: Option<Option<IndexPath>>,

    protos: Arc<Vec<(String, ProtoConfig)>>,
    servers: Vec<KeyValueOption>,
    server_id: SharedString,
    edit_proto_id: Option<String>,
    view_mode: ViewMode,
    table_state: Entity<TableState<ProtoTableDelegate>>,
    needs_table_recreate: Option<bool>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for ZedisProtoEditor {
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

#[cfg(not(target_family = "wasm"))]
fn close_standalone_host(window: &mut Window, _cx: &mut App) {
    window.remove_window();
}

#[cfg(target_family = "wasm")]
fn close_standalone_host(_window: &mut Window, _cx: &mut App) {}

fn available_table_width(host_mode: HostMode, window: &Window, cx: &App) -> Pixels {
    match host_mode {
        HostMode::Route => content_area_width(window, cx),
        #[cfg(not(target_family = "wasm"))]
        HostMode::Standalone => window.viewport_size().width,
        #[cfg(any(target_family = "wasm", test))]
        HostMode::Dialog => window.viewport_size().width.min(px(PROTO_DIALOG_WIDTH)),
    }
}

impl ZedisProtoEditor {
    fn create_table_state(
        protos: Arc<Vec<(String, ProtoConfig)>>,
        servers: Vec<KeyValueOption>,
        host_mode: HostMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TableState<ProtoTableDelegate>> {
        let view_update_entity = cx.entity();
        let view_delete_entity = cx.entity();

        let on_edit = move |row_ix: usize, window: &mut Window, cx: &mut Context<TableState<ProtoTableDelegate>>| {
            view_update_entity.update(cx, |this, cx| {
                this.handle_update(row_ix, window, cx);
            });
        };

        let on_delete = move |row_ix: usize, window: &mut Window, cx: &mut Context<TableState<ProtoTableDelegate>>| {
            view_delete_entity.update(cx, |this, cx| {
                this.handle_delete(row_ix, window, cx);
            });
        };
        let available = available_table_width(host_mode, window, cx);
        let total = (available - px(32.)).max(px(640.));
        let mode_w = px(88.);
        let actions_w = px(88.);
        let flex_w = (total - mode_w - actions_w).max(px(400.));
        let columns = vec![
            Column::new("server_name", i18n_proto_editor(cx, "server_name")).width(flex_w * 0.18),
            Column::new("name", i18n_proto_editor(cx, "name")).width(flex_w * 0.20),
            Column::new("match_pattern", i18n_proto_editor(cx, "match_pattern")).width(flex_w * 0.30),
            Column::new("mode", i18n_proto_editor(cx, "mode")).width(mode_w),
            Column::new("target_message", i18n_proto_editor(cx, "target_message")).width(flex_w * 0.32),
            Column::new("actions", i18n_proto_editor(cx, "actions")).width(actions_w),
        ];

        let delegate = ProtoTableDelegate::new(protos, servers, columns, on_edit, on_delete);
        cx.new(|cx| TableState::new(delegate, window, cx))
    }

    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(server_state, HostMode::Route, window, cx)
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn new_standalone(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(server_state, HostMode::Standalone, window, cx)
    }

    #[cfg(any(target_family = "wasm", test))]
    pub fn new_dialog(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(server_state, HostMode::Dialog, window, cx)
    }

    fn bind_form_subscriptions(
        server_select_state: &Entity<SelectState<Vec<KeyValueOption>>>,
        name_state: &Entity<InputState>,
        match_pattern_state: &Entity<InputState>,
        content_state: &Entity<TextareaState>,
        field_errors: &Entity<HashMap<String, SharedString>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let mut subscriptions = Vec::new();
        let field_errors_clone = field_errors.clone();
        subscriptions.push(cx.subscribe(server_select_state, move |this, view, event, cx| {
            if let SelectEvent::Confirm(Some(server_id)) = event {
                this.server_id = server_id.clone();
                let id = view.entity_id().to_string();
                if field_errors_clone.read(cx).get(&id).is_some() {
                    field_errors_clone.update(cx, |state, _cx| {
                        state.remove(&id);
                    });
                }
            }
        }));
        for item in [name_state.clone(), match_pattern_state.clone()] {
            subscriptions.push(cx.subscribe_in(&item, window, move |view, state, event, _window, cx| {
                if let InputEvent::Blur = event {
                    let id = state.entity_id().to_string();
                    if view.field_errors.read(cx).get(&id).is_some() {
                        view.field_errors.update(cx, |state, _cx| {
                            state.remove(&id);
                        });
                    }
                }
            }));
        }
        subscriptions.push(
            cx.subscribe_in(content_state, window, move |view, state, event, window, cx| {
                let id = state.entity_id().to_string();
                match event {
                    InputEvent::Blur => {
                        view.update_target_message_select_state("".to_string(), window, cx);
                    }
                    InputEvent::Focus if view.field_errors.read(cx).get(&id).is_some() => {
                        view.field_errors.update(cx, |state, _cx| {
                            state.remove(&id);
                        });
                    }
                    _ => {}
                }
            }),
        );

        // In the browser, what this account saved in another browser (ADR
        // 17). An open form keeps what is typed into it.
        let global_state = cx.global::<ZedisGlobalStore>().state();
        subscriptions.push(cx.subscribe(&global_state, |this, _global, event, cx| {
            if let GlobalEvent::PageDataRefreshed { protos: true, .. } = event {
                this.protos = Arc::new(ProtoManager::list_protos_with_id());
                this.needs_table_recreate = Some(true);
                cx.notify();
            }
        }));
        subscriptions
    }

    fn build(
        server_state: Entity<ZedisServerState>,
        host_mode: HostMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        if host_mode.is_standalone() {
            focus_handle.focus(window, cx);
        }
        let server_id = server_state.read(cx).server_id().to_string();
        let protos = ProtoManager::list_protos_with_id();
        let servers = get_servers()
            .unwrap_or_default()
            .iter()
            .map(|server| KeyValueOption::new(server.name.clone().into(), server.id.clone().into()))
            .collect::<Vec<_>>();
        let name_state =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_proto_editor(cx, "name_placeholder")));
        let match_pattern_state =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_proto_editor(cx, "match_pattern_placeholder")));
        let includes_state =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_proto_editor(cx, "includes_placeholder")));
        // A page has no path to name: the schema is the text itself.
        let content_placeholder = if has_file_dialogs() {
            "content_placeholder"
        } else {
            "content_placeholder_web"
        };
        let content_state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(i18n_proto_editor(cx, content_placeholder))
                .auto_grow(2, 10)
        });
        let target_message_state = cx.new(|cx| SelectState::new(vec![], None, window, cx));
        let match_mode_select_state = cx.new(|_cx| 0_usize);
        let found = servers
            .iter()
            .position(|item| item.value == server_id)
            .map(IndexPath::new);
        let servers_for_delegate = servers.clone();
        let server_select_state = cx.new(|cx| SelectState::new(servers, found, window, cx));
        let field_errors = cx.new(|_cx| HashMap::new());
        let subscriptions = Self::bind_form_subscriptions(
            &server_select_state,
            &name_state,
            &match_pattern_state,
            &content_state,
            &field_errors,
            window,
            cx,
        );

        let protos = Arc::new(protos);
        let table_state = Self::create_table_state(protos.clone(), servers_for_delegate.clone(), host_mode, window, cx);

        Self {
            focus_handle,
            host_mode,
            server_select_state,
            name_state,
            match_pattern_state,
            match_mode_select_state,
            includes_state,
            content_state,
            target_message_state,
            view_mode: ViewMode::Table,
            table_state,
            protos,
            servers: servers_for_delegate,
            server_id: server_id.into(),
            needs_table_recreate: None,
            edit_proto_id: None,
            field_errors,
            target_message_selected_index: None,
            target_messages: None,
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
        let match_pattern = self.match_pattern_state.read(cx).value();
        let match_mode = self.match_mode_select_state.read(cx).to_owned();
        let content = self.content_state.read(cx).value();
        let includes = self.includes_state.read(cx).value();
        let target_message = self
            .target_message_state
            .read(cx)
            .selected_value()
            .map(|item| item.to_string())
            .unwrap_or_default();
        let field_errors = self.field_errors.clone();
        field_errors.update(cx, |state, _cx| {
            state.clear();
        });

        if server_id.is_empty() {
            let msg = i18n_common(cx, "server_required");
            field_errors.update(cx, |state, _cx| {
                state.insert(self.server_select_state.entity_id().to_string(), msg);
            });
        }
        if name.is_empty() {
            let msg = i18n_common(cx, "name_required");
            field_errors.update(cx, |state, _cx| {
                state.insert(self.name_state.entity_id().to_string(), msg);
            });
        }
        if match_pattern.is_empty() {
            let msg = i18n_common(cx, "match_pattern_required");
            field_errors.update(cx, |state, _cx| {
                state.insert(self.match_pattern_state.entity_id().to_string(), msg);
            });
        }
        if content.trim().is_empty() {
            let msg = i18n_proto_editor(cx, "content_required");
            field_errors.update(cx, |state, _cx| {
                state.insert(self.content_state.entity_id().to_string(), msg);
            });
        }
        if !field_errors.read(cx).is_empty() {
            return;
        }

        let includes_opt = (!includes.is_empty()).then(|| includes.to_string());
        let id = self.edit_proto_id.clone().unwrap_or_else(|| Uuid::now_v7().to_string());
        let config = ProtoConfig {
            server_id: server_id.to_string(),
            name: name.to_string(),
            match_pattern: match_pattern.to_string(),
            mode: match_mode.into(),
            includes: includes_opt,
            content: Some(content.to_string()),
            target_message: Some(target_message.clone()),
        };

        enum ProtoSaveOutcome {
            Saved((String, ProtoConfig)),
            InvalidSchema(String),
            InvalidTarget(Vec<String>),
            Failed(Error),
        }

        cx.spawn_in(window, async move |handle, cx| {
            let outcome = cx
                .background_spawn(async move {
                    let (_, messages) = match ProtoManager::parse_protobuf(&content, &includes) {
                        Ok(parsed) => parsed,
                        Err(e) => return ProtoSaveOutcome::InvalidSchema(e.to_string()),
                    };
                    if target_message.is_empty() || !messages.iter().any(|m| m == &target_message) {
                        return ProtoSaveOutcome::InvalidTarget(messages);
                    }
                    match ProtoManager::upsert_proto(&id, config.clone()) {
                        Ok(()) => ProtoSaveOutcome::Saved((id, config)),
                        Err(e) => ProtoSaveOutcome::Failed(e.into()),
                    }
                })
                .await;
            match outcome {
                ProtoSaveOutcome::Saved((id, config)) => {
                    let _ = handle.update_in(cx, |this, window, cx| {
                        let mut new_protos = this.protos.as_ref().clone();
                        if let Some(pos) = new_protos.iter().position(|(existing_id, _)| existing_id == &id) {
                            new_protos[pos] = (id, config);
                        } else {
                            new_protos.push((id, config));
                        }
                        this.protos = Arc::new(new_protos);
                        this.needs_table_recreate = Some(true);
                        this.go_back_to_table(window, cx);
                    });
                }
                ProtoSaveOutcome::InvalidSchema(err_text) => {
                    let _ = handle.update_in(cx, |this, _window, cx| {
                        this.set_schema_error(err_text, cx);
                    });
                }
                ProtoSaveOutcome::InvalidTarget(messages) => {
                    let _ = handle.update_in(cx, |this, _window, cx| {
                        let msg = i18n_proto_editor(cx, "target_message_required");
                        let target_id = this.target_message_state.entity_id().to_string();
                        this.target_messages = Some(messages);
                        this.target_message_selected_index = Some(None);
                        this.field_errors.update(cx, |errors, _| {
                            errors.insert(target_id, msg);
                        });
                        cx.notify();
                    });
                }
                ProtoSaveOutcome::Failed(e) => {
                    error!(error = %e, "add proto fail",);
                }
            }
        })
        .detach();
    }
    fn reset_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_proto_id = None;
        self.field_errors.update(cx, |errors, _| errors.clear());
        self.name_state.update(cx, |state, cx| {
            state.set_value(String::new(), window, cx);
        });
        self.match_pattern_state.update(cx, |state, cx| {
            state.set_value(String::new(), window, cx);
        });
        self.match_mode_select_state.update(cx, |state, _cx| {
            *state = 0;
        });
        self.target_message_state.update(cx, |state, cx| {
            state.set_items(Vec::new(), window, cx);
            state.set_selected_index(None, window, cx);
        });
        self.content_state.update(cx, |state, cx| {
            state.set_value(String::new(), window, cx);
        });
        // Every field, the include paths too: a new viewer kept the last
        // one's and compiled its schema against them.
        self.includes_state.update(cx, |state, cx| {
            state.set_value(String::new(), window, cx);
        });
    }
    fn set_schema_error(&mut self, err_text: String, cx: &mut Context<Self>) {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let message: SharedString = t!("proto_editor.invalid_protobuf", error = err_text, locale = &locale)
            .to_string()
            .into();
        let content_id = self.content_state.entity_id().to_string();
        self.target_messages = Some(Vec::new());
        self.target_message_selected_index = Some(None);
        self.field_errors.update(cx, |errors, _| {
            errors.insert(content_id, message);
        });
        cx.notify();
    }
    /// Load a picked `.proto` file into the schema box and list its messages.
    fn choose_schema_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = open_file(cx, ".proto", MAX_SCHEMA_FILE_BYTES);
        cx.spawn_in(window, async move |this, cx| {
            let Some(picked) = picked.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let text = picked.map_err(|failure| match failure {
                    PickFailure::TooLarge { .. } => i18n_proto_editor(cx, "schema_file_too_large").to_string(),
                    PickFailure::Unreadable(e) => e,
                });
                let text = text.and_then(|file| {
                    String::from_utf8(file.bytes).map_err(|_| i18n_proto_editor(cx, "schema_file_not_text").to_string())
                });
                match text {
                    Ok(text) => {
                        this.content_state
                            .update(cx, |state, cx| state.set_value(text, window, cx));
                        this.update_target_message_select_state(String::new(), window, cx);
                    }
                    Err(message) => {
                        let id = this.content_state.entity_id().to_string();
                        this.field_errors.update(cx, |errors, _| {
                            errors.insert(id, message.into());
                        });
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
    fn update_target_message_select_state(
        &mut self,
        target_message: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = self.content_state.read(cx).value();
        let includes = self.includes_state.read(cx).value();
        let content_id = self.content_state.entity_id().to_string();
        let target_id = self.target_message_state.entity_id().to_string();
        if content.trim().is_empty() {
            self.target_messages = Some(Vec::new());
            self.target_message_selected_index = Some(None);
            self.field_errors.update(cx, |errors, _| {
                errors.remove(&content_id);
                errors.remove(&target_id);
            });
            cx.notify();
            return;
        }
        cx.spawn(async move |handle, cx| {
            let result = cx
                .background_spawn(async move { ProtoManager::parse_protobuf(&content, &includes) })
                .await;
            match result {
                Ok((_, messages)) => {
                    let found = messages
                        .iter()
                        .position(|item| *item == target_message)
                        .map(IndexPath::new);
                    let _ = handle.update(cx, move |this, cx| {
                        this.field_errors.update(cx, |errors, _| {
                            errors.remove(&content_id);
                            if found.is_some() {
                                errors.remove(&target_id);
                            }
                        });
                        this.target_messages = Some(messages);
                        this.target_message_selected_index = Some(found);
                        cx.notify();
                    });
                }
                Err(e) => {
                    error!(error = %e, "invalid protobuf",);
                    let err_text = e.to_string();
                    let _ = handle.update(cx, move |this, cx| {
                        this.set_schema_error(err_text, cx);
                    });
                }
            };
        })
        .detach();
    }
    fn handle_update(&mut self, row_ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, _)) = self.protos.get(row_ix) else {
            return;
        };
        let Ok(proto) = ProtoManager::get_proto(id) else {
            return;
        };
        self.field_errors.update(cx, |errors, _| errors.clear());
        self.edit_proto_id = Some(id.clone());
        let selected_index = self
            .servers
            .iter()
            .position(|s| s.value == proto.server_id)
            .map(IndexPath::new);
        self.server_id = proto.server_id.into();
        self.server_select_state.update(cx, |state, cx| {
            state.set_selected_index(selected_index, window, cx);
        });
        self.name_state.update(cx, |state, cx| {
            state.set_value(proto.name.clone(), window, cx);
        });
        self.match_pattern_state.update(cx, |state, cx| {
            state.set_value(proto.match_pattern.clone(), window, cx);
        });
        self.match_mode_select_state.update(cx, |state, _cx| {
            *state = proto.mode.clone().into();
        });
        let includes = proto.includes.clone().unwrap_or_default();
        self.includes_state.update(cx, |state, cx| {
            state.set_value(includes, window, cx);
        });
        let content = proto.content.clone().unwrap_or_default();

        let target_message = proto.target_message.clone().unwrap_or_default();
        self.content_state.update(cx, |state, cx| {
            state.set_value(content, window, cx);
        });
        self.enter_edit_mode(window, cx);

        self.update_target_message_select_state(target_message, window, cx);
    }
    fn handle_delete(&mut self, row_ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, proto)) = self.protos.get(row_ix) else {
            return;
        };
        let name = proto.name.clone();

        let id = id.to_string();
        let view_handle = cx.entity();
        let text = t!(
            "proto_editor.remove_proto_prompt",
            name = name,
            locale = cx.global::<ZedisGlobalStore>().read(cx).locale()
        )
        .to_string();

        ZedisDialog::new_alert(i18n_proto_editor(cx, "remove_proto_title"), text)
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
                                ProtoManager::delete_proto(&id)?;
                                Ok(id)
                            }
                        })
                        .await;
                    match result {
                        Ok(deleted_id) => {
                            view_handle.update(cx, |this, cx| {
                                // Remove deleted proto from the list
                                let new_protos: Vec<_> = this
                                    .protos
                                    .iter()
                                    .filter(|(id, _)| id != &deleted_id)
                                    .cloned()
                                    .collect();
                                this.protos = Arc::new(new_protos);

                                // Mark for recreation of table on next render
                                this.needs_table_recreate = Some(true);
                                cx.notify();
                            });
                        }
                        Err(e) => {
                            error!(error = %e, "delete proto fail",);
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
        let show_close = self.host_mode.is_standalone();
        let show_title = !self.host_mode.is_dialog();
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
                            Button::new(PROTO_EDITOR_BACK_ID)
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
                    .when(show_title, |this| {
                        this.child(Icon::new(IconName::SwatchBook).small())
                            .child(Label::new(i18n_proto_editor(cx, "title")).font_semibold())
                    }),
            )
            .when(show_close, |this| {
                this.child(
                    Button::new(PROTO_EDITOR_CLOSE_ID)
                        .ghost()
                        .small()
                        .icon(IconName::X)
                        .label(i18n_common(cx, "close"))
                        .tooltip(humanize_keystroke("escape"))
                        .on_click(|_, window, cx| close_standalone_host(window, cx)),
                )
            })
    }

    fn render_edit_fields(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let match_mode_select_state_clone = self.match_mode_select_state.clone();
        let match_mode_select_state = self.match_mode_select_state.read(cx);
        v_form()
            .w_full()
            .columns(2)
            .child(
                field()
                    .label(i18n_proto_editor(cx, "server_name"))
                    .required(true)
                    .child(Select::new(&self.server_select_state)),
            )
            .child(
                field()
                    .label(i18n_proto_editor(cx, "name"))
                    .required(true)
                    .child(Input::new(&self.name_state)),
            )
            .child(
                field()
                    .label(i18n_proto_editor(cx, "match_pattern"))
                    .required(true)
                    .child(Input::new(&self.match_pattern_state)),
            )
            .child(
                field().label(i18n_proto_editor(cx, "mode")).required(true).child(
                    RadioGroup::horizontal("match-mode-group")
                        .mt_2()
                        .children(vec!["Prefix", "Suffix", "Regex", "Exact"])
                        .selected_index(Some(*match_mode_select_state))
                        .on_click(move |index, _, cx| {
                            match_mode_select_state_clone.update(cx, |state, _cx| {
                                *state = *index;
                            });
                        }),
                ),
            )
            // Directories to import from: a page has none.
            .when(has_file_dialogs(), |form| {
                form.child(
                    field()
                        .col_span(2)
                        .label(i18n_proto_editor(cx, "includes"))
                        .child(Input::new(&self.includes_state)),
                )
            })
            .child(
                field()
                    .col_span(2)
                    .label(i18n_proto_editor(cx, "content"))
                    .required(true)
                    .child(
                        v_flex()
                            .w_full()
                            .gap_2()
                            // A page cannot be given a path: the file
                            // itself instead, read into the box.
                            .when(has_file_dialogs() || opens_files(), |column| {
                                column.child(
                                    h_flex().child(
                                        Button::new(SCHEMA_FILE_BUTTON_ID)
                                            .small()
                                            .outline()
                                            .icon(IconName::FolderOpen)
                                            .label(i18n_proto_editor(cx, "choose_schema_file"))
                                            .on_click(
                                                cx.listener(|this, _, window, cx| this.choose_schema_file(window, cx)),
                                            ),
                                    ),
                                )
                            })
                            .child(
                                Textarea::new(&self.content_state)
                                    .w_full()
                                    .font_family(get_mono_font_family()),
                            ),
                    ),
            )
            .child(
                field()
                    .label(i18n_proto_editor(cx, "target_message"))
                    .child(Select::new(&self.target_message_state)),
            )
    }

    fn render_edit_errors(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let errors = self.field_errors.read(cx);
        if errors.is_empty() {
            return None;
        }
        let title = i18n_proto_editor(cx, "field_errors_title");
        let list = errors
            .values()
            .map(|value| format!("- {value}"))
            .collect::<Vec<String>>()
            .join("\n");
        let markdown = t!("proto_editor.field_errors_message", errors = list);
        Some(
            Alert::error(
                "proto-editor-form-errors",
                TextView::markdown("proto-editor-form-errors-message", markdown),
            )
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
                Button::new("proto-editor-btn-cancel")
                    .outline()
                    .icon(IconName::CircleX)
                    .label(i18n_proto_editor(cx, "cancel"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.go_back_to_table(window, cx);
                    })),
            )
            .child(
                Button::new("proto-editor-btn-save")
                    .primary()
                    .icon(IconName::Save)
                    .label(i18n_proto_editor(cx, "save"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.handle_save(window, cx);
                    })),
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

    fn render_table_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(true) = self.needs_table_recreate.take() {
            self.table_state =
                Self::create_table_state(self.protos.clone(), self.servers.clone(), self.host_mode, window, cx);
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
                h_flex().w_full().flex_none().justify_end().child(
                    Button::new("add-proto-bottom-btn")
                        .outline()
                        .icon(IconName::FilePlusCorner)
                        .label(i18n_proto_editor(cx, "add"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.reset_form(window, cx);
                            this.enter_edit_mode(window, cx);
                        })),
                ),
            )
            .into_any_element()
    }
}

impl Render for ZedisProtoEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.host_mode.is_standalone()
            && let Some(rem) = cx.global::<ZedisGlobalStore>().read(cx).font_rem_px()
        {
            window.set_rem_size(rem);
        }
        if let Some(target_messages) = self.target_messages.take() {
            self.target_message_state.update(cx, |state, cx| {
                state.set_items(target_messages, window, cx);
            });
        }
        if let Some(target_message_selected_index) = self.target_message_selected_index.take() {
            self.target_message_state.update(cx, |state, cx| {
                state.set_selected_index(target_message_selected_index, window, cx);
            });
        }
        let body = match self.view_mode {
            ViewMode::Table => self.render_table_view(window, cx).into_any_element(),
            ViewMode::Edit => self.render_edit_form(window, cx).into_any_element(),
        };
        let show_header = !self.host_mode.is_dialog() || self.view_mode == ViewMode::Edit;

        v_flex()
            .id("proto-editor")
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
            .when(show_header, |this| this.child(self.render_header(cx)))
            .child(body)
    }
}

#[cfg(any(target_family = "wasm", test))]
pub(crate) fn open_protos_dialog(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut App) {
    if window.has_active_dialog(cx) {
        return;
    }
    let height = (window.viewport_size().height - px(PROTO_DIALOG_CHROME))
        .min(px(PROTO_DIALOG_MAX_HEIGHT))
        .max(px(PROTO_DIALOG_MIN_HEIGHT));
    let view = cx.new(|cx| ZedisProtoEditor::new_dialog(server_state, window, cx));
    ZedisDialog::new(i18n_proto_editor(cx, "title"))
        .w(px(PROTO_DIALOG_WIDTH))
        .child(move || div().w_full().h(height).child(view.clone()))
        .open(window, cx);
}

/// Open the Protobuf editor from the main window: a secondary window on desktop
/// or a modal dialog in the browser.
#[cfg(not(target_family = "wasm"))]
pub fn open_protos(server_state: Entity<ZedisServerState>, _window: &mut Window, cx: &mut App) {
    let window_size = size(px(860.), px(620.));
    let display = active_window_display(cx);
    open_secondary_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(display, window_size, cx))),
            titlebar: Some(TitlebarOptions::default()),
            window_min_size: Some(size(px(720.), px(480.))),
            focus: true,
            ..Default::default()
        },
        |cx| i18n_proto_editor(cx, "title"),
        cx,
        move |window, cx| cx.new(|cx| ZedisProtoEditor::new_standalone(server_state, window, cx)),
    );
}

#[cfg(target_family = "wasm")]
pub fn open_protos(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut App) {
    open_protos_dialog(server_state, window, cx);
}

#[cfg(test)]
mod tests;
