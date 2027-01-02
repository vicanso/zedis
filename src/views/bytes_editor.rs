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

use crate::helpers::{JsonPathAction, JsonPathOutcome, get_mono_font_family};
use crate::states::{
    DataFormat, GlobalEvent, SOFT_WRAP_MAX_BYTES, ServerEvent, ViewMode, ZedisGlobalStore, ZedisServerState,
    dialog_button_props, i18n_common, i18n_editor, i18n_status_bar,
};
use crate::views::placeholders::Placeholders;
use gpui::{
    App, ClipboardItem, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Subscription, Window, div,
    prelude::*, px, rems,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants};
use gpui_kit::component::input::{
    CompletionProvider, Editor, EditorMode, EditorState, Enter, InputEvent, InputModeKind, RopeExt, TabSize,
};
use gpui_kit::component::label::Label;
use gpui_kit::component::list::ListState;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, Selectable, Sizable, WindowExt, h_flex};
use std::cell::RefCell;
use std::rc::Rc;

use super::bitmap_editor::bitmap_view_switch;
use super::jsonpath_completion::{JsonDoc, JsonPathCompletionProvider};
use super::{JsonTreeEvent, ZedisJsonTree};
use crate::views::confirm_unlock_writes;
mod bars;
mod data;
mod hex_dump;
mod json_mode;
mod render;
pub(crate) mod view_as;
pub(crate) mod view_as_rules;
use data::ByteEditorData;
use data::DEFAULT_LANGUAGE;
pub(crate) use data::{HistoryTextPayload, past_write_limit};
use hex_dump::HexViewerListDelegate;
pub use json_mode::json_invalid_message;
use json_mode::{DEFAULT_EDITOR_ROW_HEIGHT, JSONPATH_RESULT_MAX_ROWS, JSONPATH_RESULT_MIN_ROWS, opens_as_tree};
use view_as::{ViewAsOption, new_view_as_select};

use rust_i18n::t;
use tracing::info;
use zedis_core::codec::{DecodeFormat, VectorStats};
use zedis_core::json::check_json;
use zedis_ui::ZedisDialog;

// Constants for editor configuration
const DEFAULT_TAB_SIZE: usize = 2;

/// Events emitted by [`ZedisBytesEditor`] to its parent [`ZedisEditor`].
pub enum BytesEditorEvent {
    ViewBitmap,
    ModifiedChanged,
}

impl EventEmitter<BytesEditorEvent> for ZedisBytesEditor {}

/// String value editor component for Redis String data type
///
/// Features:
/// - Code editor with syntax highlighting (JSON by default)
/// - Line numbers and indent guides
/// - Search functionality
/// - Soft wrap support
/// - Automatic hex display for binary data
/// - Tracks modification state
pub struct ZedisBytesEditor {
    /// Reference to server state for Redis operations
    server_state: Entity<ZedisServerState>,

    /// Flag indicating if the value has been modified from original
    value_modified: bool,

    /// State for hex viewer list
    hex_viewer_state: Option<Entity<ListState<HexViewerListDelegate>>>,

    /// Code editor state with input handling
    editor: Entity<EditorState>,

    /// Whether to soft wrap the editor
    soft_wrap: bool,

    /// Whether the editor is readonly
    pub(super) readonly: bool,

    /// Whether to update the editor
    should_update_editor: bool,

    /// Whether the soft wrap has been changed
    soft_wrap_changed: bool,
    /// Whether the text in the editor is short enough to wrap
    /// (`soft_wrap_fits`); a large one is shown unwrapped whatever
    /// `soft_wrap` says.
    wrap_fits: bool,
    /// The editor is showing its text plain, not as `DEFAULT_LANGUAGE`: the
    /// value is past the size a highlighted one is worth.
    plain_text: bool,

    /// The data to display in the editor
    data: ByteEditorData,

    /// JSONPath query input (only relevant when `is_json_value` is true).
    jsonpath_input: Entity<EditorState>,
    /// Re-words the placeholders above after a language change (#198).
    placeholders: Placeholders,

    /// Lazily-parsed JSON document shared with the JSONPath completion
    /// provider. Fed (raw text only) by `update_editor_data`; the DOM
    /// is built on first completion and cached.
    jsonpath_doc: Rc<RefCell<JsonDoc>>,

    /// Last JSONPath outcome, populated after the user hits Enter / Run.
    /// `None` ⇒ no query has been issued yet on the current value.
    jsonpath_result: Option<JsonPathOutcome>,

    /// Whether the JSONPath query bar is expanded. Collapsed by default so
    /// the query UI doesn't permanently occupy a row above the value; a
    /// slim toggle in its place expands it on demand.
    jsonpath_open: bool,

    /// Read-only JSON viewer for the JSONPath result. Reused across queries
    /// so syntax highlighting / scroll position / search work like the main
    /// editor. Hidden until a query produces a non-trivial value.
    jsonpath_result_editor: Entity<EditorState>,

    /// True when the current value is detected as parseable JSON. Controls
    /// whether the JSONPath query bar is rendered above the editor.
    is_json_value: bool,

    /// True when the editor is showing the value as an editable hex dump.
    /// Save path then decodes the text back to raw bytes (see
    /// `value_bytes_for_save`).
    is_hex_text: bool,

    /// Formatted data format badge (e.g. `json`, `bytes(png)`) for the value sub-bar.
    data_format: Option<SharedString>,
    /// Wrapper + inner format chain shown as a muted edit notice when `wrapper_editable` is active.
    pub(super) wrapper_save_chain: Option<SharedString>,
    /// Whether the current value is eligible for the `Raw | Bitmap` switcher.
    bitmap_candidate: bool,
    /// Active viewer mode (`Auto` / `Plain` / `Hex`) mirrored from the loaded bytes value.
    view_mode: ViewMode,
    /// Session-scoped manual `"View as"` selection and its result state.
    pub(super) view_as: DecodeFormat,
    pub(super) view_as_error: Option<SharedString>,
    pub(super) vector_stats: Option<VectorStats>,
    pub(super) view_as_select: Entity<SelectState<Vec<ViewAsOption>>>,
    view_as_select_dirty: bool,

    /// The Hex format is asked for. It opens on the read-only dump —
    /// offset, bytes, ASCII — and the bytes are edited as hex text only
    /// after asking to (`hex_editing`, #215).
    hex_mode: bool,
    /// The Hex format is being edited as text rather than shown as a dump.
    hex_editing: bool,
    /// Whether the value may be edited as hex at all: not on a read-only
    /// connection, a module type's DUMP or a preview of a large string.
    hex_editable: bool,
    /// Reason `hex_editable` is false, surfaced as the Hex Edit button's tooltip.
    hex_disabled_reason: Option<SharedString>,

    /// The tree that stands in for the text of a JSON value in
    /// `json_tree_mode`.
    json_tree: Entity<ZedisJsonTree>,

    /// Whether a JSON value is shown as a tree instead of text. Each key
    /// opens as Settings says (`json_view`); the switch changes this one.
    json_tree_mode: bool,

    /// The text changed since the tree last read it. Rebuilt on the next
    /// tree render, not on every keystroke in the text.
    json_tree_stale: bool,

    /// Guards programmatic clears of the hidden `EditorState` against
    /// triggering the `InputEvent::Change` snap-back / modified tracker.
    suppress_editor_change: bool,

    /// Focus handle for the `ValueEditor` scope container.
    focus_handle: FocusHandle,

    /// Event subscriptions for reactive updates
    _subscriptions: Vec<Subscription>,
}

impl ZedisBytesEditor {
    fn subscribe_server_state(
        subscriptions: &mut Vec<Subscription>,
        server_state: &Entity<ZedisServerState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        subscriptions.push(cx.subscribe_in(
            server_state,
            window,
            |this, _server_state, event, window, cx| match event {
                ServerEvent::ValueLoaded | ServerEvent::ValueModeViewUpdated => {
                    // Another value, or another format: Hex opens on its dump.
                    this.hex_editing = false;
                    this.update_editor_data(cx);
                    this.should_update_editor = true;
                    cx.notify();
                }
                ServerEvent::ServerInfoUpdated => {
                    let server_readonly = _server_state.read(cx).readonly();
                    if server_readonly != this.readonly {
                        if !this.value_modified {
                            this.update_editor_data(cx);
                        } else {
                            this.readonly = server_readonly;
                            this.editor
                                .update(cx, |state, cx| state.set_readonly(server_readonly, cx));
                        }
                        cx.notify();
                    }
                }
                ServerEvent::ValueUpdated => {
                    this.leave_hex_editing_once_saved(cx);
                    this.update_editor_data(cx);
                    cx.notify();
                }
                ServerEvent::KeySelected(_) => {
                    // A key opens in the view Settings names, not in the
                    // one the last key was switched to.
                    this.json_tree_mode = opens_as_tree(cx);
                    // A different key invalidates the current JSONPath
                    // query — clear the input (and any stale result) so
                    // it doesn't carry over to an unrelated value.
                    this.jsonpath_result = None;
                    this.jsonpath_input.update(cx, |state, cx| {
                        state.set_value(SharedString::default(), window, cx);
                    });
                    if this.jsonpath_result_editor.read(cx).text().len() > 0 {
                        this.jsonpath_result_editor.update(cx, |state, cx| {
                            state.set_value(SharedString::default(), window, cx);
                        });
                    }
                }
                ServerEvent::SoftWrapToggled(soft_wrap) => {
                    this.soft_wrap_changed = true;
                    this.soft_wrap = *soft_wrap;
                    cx.notify();
                }
                _ => {}
            },
        ));

        let global_state = cx.global::<ZedisGlobalStore>().state();
        subscriptions.push(cx.subscribe(&global_state, |this, _, event, cx| {
            if matches!(
                event,
                GlobalEvent::ViewAsRulesChanged
                    | GlobalEvent::PageDataRefreshed {
                        view_as_rules: true,
                        ..
                    }
            ) {
                this.refresh_for_view_as_rules_change(cx);
            }
        }));
    }

    fn build_code_editor(
        subscriptions: &mut Vec<Subscription>,
        soft_wrap: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<EditorState> {
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(DEFAULT_LANGUAGE)
                .line_number(true)
                .indent_guides(true)
                .tab_size(TabSize {
                    tab_size: DEFAULT_TAB_SIZE,
                    hard_tabs: false,
                })
                .searchable(true)
                .soft_wrap(soft_wrap)
                .active_line_only_when_focused(true)
        });

        // Subscribe to editor changes to track modification state — and to
        // enforce read-only: `Input::disabled` renders the text at half
        // opacity (too dim for a value *viewer*), so the editor uses the
        // component's `readonly` flag instead (synced in
        // `update_editor_data`), and any edit that still gets through is
        // snapped back to the original here.
        subscriptions.push(cx.subscribe_in(&editor, window, |this, editor, event, window, cx| {
            if let InputEvent::Change = &event {
                if this.suppress_editor_change {
                    return;
                }
                let original = this.data.to_string().unwrap_or_default();
                let modified = *editor.read(cx).text() != *original.as_ref();

                if this.readonly && modified {
                    editor.update(cx, |state, cx| state.set_value(original, window, cx));
                    this.set_value_modified(false, cx);
                    return;
                }
                this.set_value_modified(modified, cx);
                this.json_tree_stale = true;
                cx.notify();
            }
        }));
        editor
    }

    fn build_json_tree(
        subscriptions: &mut Vec<Subscription>,
        server_state: Entity<ZedisServerState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ZedisJsonTree> {
        // The JSON tree edits a plain string's document locally and hands
        // the text back; for a RedisJSON key the server reloads instead.
        let json_tree = cx.new(|cx| ZedisJsonTree::new(server_state, cx));
        subscriptions.push(
            cx.subscribe_in(&json_tree, window, |this, _, event, window, cx| match event {
                JsonTreeEvent::DocEdited(text) => {
                    let text = text.clone();
                    this.suppress_editor_change = true;
                    this.editor.update(cx, |state, cx| state.set_value(text, window, cx));
                    this.suppress_editor_change = false;
                    this.should_update_editor = false;
                    this.set_value_modified(true, cx);
                    cx.notify();
                }
                JsonTreeEvent::QueryPath(path) => {
                    let path = path.clone();
                    this.jsonpath_open = true;
                    this.jsonpath_input
                        .update(cx, |state, cx| state.set_value(path, window, cx));
                    this.run_jsonpath_query(window, cx);
                }
            }),
        );
        json_tree
    }

    fn build_jsonpath_bar(
        subscriptions: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (
        Entity<EditorState>,
        Placeholders,
        Rc<RefCell<JsonDoc>>,
        Entity<EditorState>,
    ) {
        let jsonpath_doc: Rc<RefCell<JsonDoc>> = Rc::new(RefCell::new(JsonDoc::default()));
        let jsonpath_input = cx.new(|cx| {
            EditorState::new(window, cx)
                .line_number(false)
                .indent_guides(false)
                .folding(false)
                .auto_close(false)
                .searchable(false)
                .soft_wrap(false)
                .submit_on_enter(true)
                .clean_on_escape()
                .active_line_only_when_focused(true)
        });
        let mut placeholders = Placeholders::new(cx);
        placeholders.add(
            &jsonpath_input,
            |cx| i18n_editor(cx, "jsonpath_placeholder"),
            window,
            cx,
        );
        {
            let provider: Rc<dyn CompletionProvider> = Rc::new(JsonPathCompletionProvider::new(jsonpath_doc.clone()));
            jsonpath_input.update(cx, |state, _| {
                state.lsp_mut().completion_provider = Some(provider);
            });
        }
        subscriptions.push(cx.subscribe_in(&jsonpath_input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.run_jsonpath_query(window, cx);
            }
        }));
        let jsonpath_result_editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(DEFAULT_LANGUAGE)
                .line_number(true)
                .searchable(true)
                .soft_wrap(true)
                .active_line_only_when_focused(true)
        });
        (jsonpath_input, placeholders, jsonpath_doc, jsonpath_result_editor)
    }

    /// Create a new string editor with code editing capabilities.
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        Self::subscribe_server_state(&mut subscriptions, &server_state, window, cx);

        let (soft_wrap, readonly) = {
            let s = server_state.read(cx);
            (s.soft_wrap(), s.readonly())
        };
        let editor = Self::build_code_editor(&mut subscriptions, soft_wrap, window, cx);
        let json_tree = Self::build_json_tree(&mut subscriptions, server_state.clone(), window, cx);
        info!("Creating new string editor view");

        let (jsonpath_input, placeholders, jsonpath_doc, jsonpath_result_editor) =
            Self::build_jsonpath_bar(&mut subscriptions, window, cx);

        let view_as_select = new_view_as_select(DecodeFormat::Auto, window, cx);
        subscriptions.push(cx.subscribe_in(
            &view_as_select,
            window,
            |this, _state, event: &SelectEvent<Vec<ViewAsOption>>, _window, cx| {
                if let SelectEvent::Confirm(Some(format)) = event
                    && *format != this.view_as
                {
                    this.set_view_as(*format, cx);
                }
            },
        ));

        let mut this = Self {
            value_modified: false,
            soft_wrap,
            soft_wrap_changed: false,
            wrap_fits: true,
            plain_text: false,
            data: ByteEditorData::Text(SharedString::default()),
            hex_viewer_state: None,
            editor,
            should_update_editor: true,
            server_state,
            readonly,
            jsonpath_input,
            placeholders,
            jsonpath_doc,
            jsonpath_result: None,
            jsonpath_open: false,
            jsonpath_result_editor,
            is_json_value: false,
            json_tree,
            json_tree_mode: opens_as_tree(cx),
            json_tree_stale: true,
            suppress_editor_change: false,
            focus_handle: cx.focus_handle(),
            is_hex_text: false,
            data_format: None,
            wrapper_save_chain: None,
            bitmap_candidate: false,
            view_mode: ViewMode::Auto,
            view_as: DecodeFormat::Auto,
            view_as_error: None,
            vector_stats: None,
            view_as_select,
            view_as_select_dirty: false,
            hex_mode: false,
            hex_editing: false,
            hex_editable: false,
            hex_disabled_reason: None,
            _subscriptions: subscriptions,
        };
        this.update_editor_data(cx);
        this
    }

    /// Check if the current editor value differs from the original Redis value
    pub fn is_value_modified(&self) -> bool {
        self.value_modified
    }

    #[cfg(test)]
    pub(crate) fn editor_state_for_test(&self) -> Entity<EditorState> {
        self.editor.clone()
    }

    pub(super) fn set_value_modified(&mut self, modified: bool, cx: &mut Context<Self>) {
        if self.value_modified == modified {
            return;
        }
        self.value_modified = modified;
        cx.emit(BytesEditorEvent::ModifiedChanged);
    }

    /// Discard unsaved edits and restore the editor text to the last loaded value.
    pub fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(original) = self.data.to_string() else {
            return;
        };
        self.suppress_editor_change = true;
        self.editor
            .update(cx, |state, cx| state.set_value(original, window, cx));
        self.suppress_editor_change = false;
        self.should_update_editor = false;
        self.json_tree_stale = true;
        self.set_value_modified(false, cx);
        if self.is_json_value && self.json_tree_mode {
            self.sync_json_tree(cx);
        }
        cx.notify();
    }

    /// Open the search panel straight into replace mode — the key bar
    /// menu's entry point, because the component's own shortcut is not
    /// something anyone discovers. Does nothing on a read-only value: the
    /// component refuses replace mode there anyway.
    pub fn open_find_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Replacing is editing: the Hex format leaves its dump for its text.
        if self.hex_dump_editable() {
            self.set_hex_editing(true, cx);
        }
        if self.readonly {
            return;
        }
        // The search panel belongs to the text.
        self.json_tree_mode = false;
        self.flush_pending_editor_update(window, cx);
        self.editor.update(cx, |state, cx| {
            state.focus(window, cx);
            state.open_search(true, cx);
        });
    }

    /// Saves the active value when writable and dirty, returning `true` if a
    /// save command was issued.
    ///
    /// When `warn_if_readonly` is true, surfaces a warning toast if the
    /// connection or decoded preview is read-only.
    pub fn save(&mut self, warn_if_readonly: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.server_state.read(cx).is_write_locked() {
            if warn_if_readonly {
                let bytes_editor = cx.entity().downgrade();
                confirm_unlock_writes(self.server_state.clone(), None, None, window, cx, move |window, cx| {
                    if let Some(bytes_editor) = bytes_editor.upgrade() {
                        bytes_editor.update(cx, |this, cx| {
                            let _ = this.save(false, window, cx);
                        });
                    }
                });
            }
            return false;
        }
        if self.readonly {
            if warn_if_readonly {
                let reason_key = self.server_state.read(cx).readonly_reason_key();
                self.server_state.update(cx, |state, cx| {
                    state.emit_warning_notification(i18n_common(cx, reason_key), cx);
                });
            }
            return false;
        }
        let (is_busy, key_opt, is_redis_json, is_json_string) = {
            let server_state = self.server_state.read(cx);
            let is_busy = server_state.value().map(|v| v.is_busy()).unwrap_or(false);
            let (is_redis_json, is_json_string) = server_state
                .value()
                .map(|value| {
                    let json_string = value.bytes_value().is_some_and(|bytes| {
                        bytes.format == DataFormat::Json
                            || (bytes.wrapper_editable && bytes.inner_format == DataFormat::Json)
                    });
                    (value.is_redis_json(), json_string)
                })
                .unwrap_or((false, false));
            (is_busy, server_state.key(), is_redis_json, is_json_string)
        };
        if is_busy {
            return false;
        }
        let Some(key) = key_opt else {
            return false;
        };
        if self.shows_hex_dump() {
            return false;
        }
        if self.is_readonly() {
            if warn_if_readonly {
                self.server_state.update(cx, |state, cx| {
                    state.emit_warning_notification(i18n_editor(cx, "value_readonly"), cx);
                });
            }
            return false;
        }
        if !self.value_modified {
            return false;
        }
        match self.value_bytes_for_save(cx) {
            Some(Ok(bytes)) => {
                self.server_state.update(cx, move |state, cx| {
                    state.update_value_bytes(key, bytes, false, cx);
                });
                true
            }
            Some(Err(msg)) => {
                self.server_state.update(cx, |state, cx| {
                    state.emit_error_notification(format!("Hex parse error: {msg}").into(), cx);
                });
                false
            }
            None => {
                let value = self.value(cx);
                if (is_redis_json || is_json_string)
                    && let Err(error) = check_json(value.as_ref())
                {
                    let message = json_invalid_message(&error, cx);
                    if is_redis_json {
                        self.server_state
                            .update(cx, |state, cx| state.emit_error_notification(message, cx));
                        return false;
                    }
                    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                    let body = t!("editor.json_invalid_save_body", error = message, locale = locale).to_string();
                    let server_state = self.server_state.clone();
                    ZedisDialog::new_alert(i18n_editor(cx, "json_invalid_save_title"), body)
                        .button_props(dialog_button_props(cx).ok_text(i18n_editor(cx, "json_invalid_save_anyway")))
                        .on_ok(move |_, window, cx| {
                            let (key, value) = (key.clone(), value.clone());
                            server_state.update(cx, |state, cx| state.update_value(key, value, cx));
                            window.close_dialog(cx);
                            true
                        })
                        .open(window, cx);
                    return false;
                }
                self.server_state.update(cx, move |state, cx| {
                    state.update_value(key, value, cx);
                });
                true
            }
        }
    }

    /// Exits active search / JSONPath / hex-edit bars or leaves editor focus cleanly.
    fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            cx.propagate();
            return;
        }
        if self.editor.read(cx).search_session().open {
            self.editor.update(cx, |state, cx| {
                state.close_search(cx);
                state.focus(window, cx);
            });
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.jsonpath_result_editor.read(cx).search_session().open {
            self.jsonpath_result_editor.update(cx, |state, cx| {
                state.close_search(cx);
                state.focus(window, cx);
            });
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.jsonpath_open {
            self.jsonpath_open = false;
            if self.json_tree_mode {
                self.focus_handle.focus(window, cx);
            } else {
                self.editor.update(cx, |state, cx| state.focus(window, cx));
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.hex_editing {
            if !self.value_modified {
                self.set_hex_editing(false, cx);
            }
            if let Some(hex_list) = &self.hex_viewer_state {
                hex_list.focus_handle(cx).focus(window, cx);
            } else {
                self.focus_handle.focus(window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.editor.focus_handle(cx).is_focused(window) {
            self.focus_handle.focus(window, cx);
            cx.stop_propagation();
            return;
        }
        cx.propagate();
    }

    pub fn is_json_value(&self) -> bool {
        self.is_json_value
    }

    /// Whether the value cannot be edited here. The Hex format's dump is
    /// read-only on screen, but its bytes are a click from editable, so it
    /// does not count: a lock beside the size, or history and replace
    /// withheld, would say they are not.
    pub fn is_readonly(&self) -> bool {
        self.readonly && !self.hex_dump_editable()
    }

    /// The Hex format's dump is on screen. It has nothing to save: the
    /// bytes are edited in its text.
    pub fn shows_hex_dump(&self) -> bool {
        self.hex_mode && matches!(self.data, ByteEditorData::Hex(_))
    }

    /// The dump is on screen and the text behind it may be edited.
    fn hex_dump_editable(&self) -> bool {
        self.shows_hex_dump() && self.hex_editable
    }

    /// Get the current editor value
    pub fn value(&self, cx: &mut Context<Self>) -> SharedString {
        if self.should_update_editor && !self.value_modified {
            self.data.to_string().unwrap_or_default()
        } else {
            self.editor.read(cx).value()
        }
    }

    /// Displayed/decoded text value across Plain, Formatted, JSON tree, and Hex
    /// (both read-only dump and editable hex text), or `None` for images.
    pub(super) fn copy_value_text(&self, cx: &App) -> Option<SharedString> {
        match &self.data {
            ByteEditorData::Image(_) => None,
            ByteEditorData::Hex(delegate) => Some(delegate.hex_text()),
            ByteEditorData::Text(text) => {
                if self.should_update_editor && !self.value_modified {
                    Some(text.clone())
                } else {
                    Some(self.editor.read(cx).value())
                }
            }
        }
    }

    pub(super) fn copy_value_to_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.copy_value_text(cx) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        window.push_notification(Notification::info(i18n_editor(cx, "copied_value_to_clipboard")), cx);
    }

    #[cfg(test)]
    pub(super) fn is_hex_data(&self) -> bool {
        matches!(self.data, ByteEditorData::Hex(_))
    }

    #[cfg(test)]
    pub(super) fn data_text(&self) -> Option<SharedString> {
        self.data.to_string()
    }
}

#[cfg(test)]
mod tests;
