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
#[cfg(test)]
use crate::states::{JsonView, RedisBytesValue};
use crate::views::placeholders::Placeholders;
use gpui::{
    Entity, EventEmitter, FocusHandle, Focusable, SharedString, Subscription, Window, div, prelude::*, px, rems,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants};
use gpui_kit::component::input::{
    CompletionProvider, Editor, EditorMode, EditorState, Enter, InputEvent, InputModeKind, RopeExt, TabSize,
};
use gpui_kit::component::label::Label;
use gpui_kit::component::list::ListState;
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, Selectable, Sizable, WindowExt, h_flex};
use std::cell::RefCell;
use std::rc::Rc;

use super::bitmap_editor::bitmap_view_switch;
use super::jsonpath_completion::{JsonDoc, JsonPathCompletionProvider};
use super::{JsonTreeEvent, ZedisJsonTree};
mod bars;
mod data;
mod hex_dump;
mod json_mode;
mod render;
pub(crate) mod view_as;
pub(crate) mod view_as_rules;
use data::ByteEditorData;
use data::DEFAULT_LANGUAGE;
pub(crate) use data::past_write_limit;
use hex_dump::HexViewerListDelegate;
#[cfg(test)]
use hex_dump::{HEX_ASCII_ID_PREFIX, HEX_HSCROLL_ID};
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
    /// Create a new string editor with code editing capabilities
    ///
    /// Initializes a code editor with:
    /// - JSON syntax highlighting by default
    /// - Line numbers and indent guides
    /// - Search functionality
    /// - Soft wrap for long lines
    /// - Automatic value updates when server state changes
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();

        // Subscribe to server state changes to update editor when value changes
        subscriptions.push(cx.subscribe_in(
            &server_state,
            window,
            |this, _server_state, event, window, cx| match event {
                ServerEvent::ValueLoaded | ServerEvent::ValueModeViewUpdated => {
                    // Another value, or another format: Hex opens on its dump.
                    this.hex_editing = false;
                    this.update_editor_data(cx);
                    this.should_update_editor = true;
                    cx.notify();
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

        let soft_wrap = server_state.read(cx).soft_wrap();

        // Configure code editor with JSON syntax highlighting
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
                // Compare with the original to determine if modified — as
                // the rope the editor holds: `value()` copied the whole text
                // (up to the 5 MiB inline cap) into a string per keystroke.
                let original = this.data.to_string().unwrap_or_default();
                let modified = *editor.read(cx).text() != *original.as_ref();

                if this.readonly && modified {
                    editor.update(cx, |state, cx| state.set_value(original, window, cx));
                    this.value_modified = false;
                    return;
                }
                this.value_modified = modified;
                this.json_tree_stale = true;
                cx.notify();
            }
        }));

        // The JSON tree edits a plain string's document locally and hands
        // the text back; for a RedisJSON key the server reloads instead.
        let json_tree = cx.new(|cx| ZedisJsonTree::new(server_state.clone(), cx));
        subscriptions.push(
            cx.subscribe_in(&json_tree, window, |this, _, event, window, cx| match event {
                JsonTreeEvent::DocEdited(text) => {
                    let text = text.clone();
                    this.suppress_editor_change = true;
                    this.editor.update(cx, |state, cx| state.set_value(text, window, cx));
                    this.suppress_editor_change = false;
                    this.should_update_editor = false;
                    this.value_modified = true;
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

        let readonly = server_state.read(cx).readonly();
        info!("Creating new string editor view");

        // JSONPath query bar — a one-line field that re-evaluates on Enter.
        // It is an `EditorState` rather than an `InputState` only because
        // completion lives on the editor engine: gpui-component moved the LSP
        // (and with it `CompletionProvider`) into the editor's extras, so a
        // single-line `Input` can no longer offer suggestions. Everything
        // below files the editor back down to a query bar — one row, no
        // gutter, no find panel, Enter submits instead of inserting a newline.
        // It stays a separate state from the main editor so it doesn't compete
        // for focus or share an undo stack.
        let jsonpath_doc: Rc<RefCell<JsonDoc>> = Rc::new(RefCell::new(JsonDoc::default()));
        // `clean_on_escape`: when the completion menu is closed, Esc
        // clears the query input. If the menu is open, the editor's own
        // escape handler closes the menu first and returns, so Esc
        // dismisses the menu before it ever clears the text.
        let jsonpath_input = cx.new(|cx| {
            EditorState::new(window, cx)
                .line_number(false)
                .indent_guides(false)
                // `folding` defaults to true and reserves the fold-icon
                // hitbox on the left even with line numbers off — the
                // cursor and placeholder floated ~a gutter's width from
                // the field's edge until this was switched off.
                .folding(false)
                // A one-line query, not code: no auto-closing `[` / `'` / `"`
                // pairs (gpui-kit 0.6.1 defaults them on for every
                // EditorState).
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
            // Context-aware key autocomplete. The provider shares the
            // lazily-parsed document with the editor via `jsonpath_doc`.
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

        // Read-only JSON editor for displaying query results. Lazily filled
        // by `run_jsonpath_query`. Same code-editor configuration as the main
        // editor so the result is syntax-highlighted, scrollable, and searchable.
        // Sizing to the content up to ~220px, then scrolling internally, is
        // measured in `render_jsonpath_result`: `auto_grow` belongs to the
        // textarea engine and a code editor has no equivalent.
        let jsonpath_result_editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(DEFAULT_LANGUAGE)
                .line_number(true)
                .searchable(true)
                .soft_wrap(true)
                .active_line_only_when_focused(true)
        });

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
        if self.readonly {
            if warn_if_readonly {
                self.server_state.update(cx, |state, cx| {
                    state.emit_warning_notification(i18n_common(cx, "disable_in_readonly"), cx);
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
                    let json_string = value
                        .bytes_value()
                        .is_some_and(|bytes| bytes.format == DataFormat::Json);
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
mod tests {
    use super::*;
    use crate::helpers::{apply_default_ui_font_size, apply_editor_font_size, new_hot_keys};
    use crate::states::{KeyType, RedisValue, RedisValueData};
    use crate::test_support::init_ui;
    use bytes::Bytes;
    use data::{BROKEN_JSON_HIGHLIGHT_MAX_BYTES, format_byte_editor_data, should_use_plain_highlighter};
    use gpui::{AnyWindowHandle, Keystroke, TestAppContext, px, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;
    use render::small_image_scale;
    use std::sync::Arc;

    fn json_value(text: &'static str) -> RedisValue {
        RedisValue {
            key_type: KeyType::Json,
            data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                format: DataFormat::Text,
                bytes: Bytes::from_static(text.as_bytes()),
                text: Some(SharedString::from(text)),
                ..Default::default()
            }))),
            ..Default::default()
        }
    }

    fn hex_value(bytes: &'static [u8]) -> RedisValue {
        RedisValue {
            key_type: KeyType::String,
            data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                format: DataFormat::Bytes,
                bytes: Bytes::from_static(bytes),
                view_mode: ViewMode::Hex,
                ..Default::default()
            }))),
            ..Default::default()
        }
    }

    /// The Hex format opens on the read-only dump — offset, bytes, ASCII —
    /// and edits the bytes as hex text only once asked to (#215). Once the
    /// stored bytes are the edited ones — the save landed — it is back on
    /// the dump; edits not saved stay on screen.
    #[gpui::test]
    fn hex_opens_on_its_dump_and_edits_on_request(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("blob".into(), cx));
        // The load that selecting starts finds no server and gives up; the
        // value goes on screen once it has.
        cx.run_until_parked();
        server_state.update(cx, |state, _| state.show_value_for_test(hex_value(b"\x00\x01zedis")));

        let mut view = None;
        let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            view = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = view.expect("the window built the editor");
        let frame = |cx: &mut TestAppContext| {
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .expect("the window is open");
        };
        editor.read_with(cx, |editor, _| {
            assert!(editor.shows_hex_dump(), "opens on the dump");
            assert!(editor.readonly && !editor.is_hex_text);
            // Read-only on screen, but not a value that cannot be edited: no
            // lock beside its size, history and replace still offered.
            assert!(!editor.is_readonly());
        });

        editor.update(cx, |editor, cx| editor.set_hex_editing(true, cx));
        frame(cx);
        editor.read_with(cx, |editor, cx| {
            assert!(!editor.readonly && editor.is_hex_text);
            assert_eq!(editor.editor.read(cx).value().as_ref(), "00 01 7a 65 64 69 73");
        });

        // Something else about the value changed, and the text holds edits
        // that are not saved: they stay.
        cx.update_window(handle.into(), |_, window, cx| {
            editor.update(cx, |editor, cx| {
                editor.editor.update(cx, |state, cx| state.set_value("ff", window, cx))
            })
        })
        .expect("the window is open");
        server_state.update(cx, |_, cx| cx.emit(ServerEvent::ValueUpdated));
        editor.read_with(cx, |editor, _| assert!(editor.hex_editing, "unsaved edits stay"));

        // Saved: the stored bytes are the edited ones.
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(hex_value(b"\xff"));
            cx.emit(ServerEvent::ValueUpdated);
        });
        frame(cx);
        editor.read_with(cx, |editor, _| {
            assert!(!editor.hex_editing, "back on the dump");
            assert!(matches!(editor.data, ByteEditorData::Hex(_)));
        });
    }

    /// A key opens in the JSON view Settings names (`json_view`), not in
    /// the one the last key was switched to; the switch changes only the
    /// value on screen.
    #[gpui::test]
    fn a_key_opens_in_the_json_view_settings_name(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut view = None;
        cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            view = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = view.expect("the window built the editor");
        editor.read_with(cx, |editor, _| assert!(!editor.json_tree_mode, "text by default"));

        // Switched to the tree, then another key: back to the default.
        editor.update(cx, |editor, cx| editor.set_json_tree_mode(true, cx));
        server_state.update(cx, |state, cx| state.select_key("orders:1".into(), cx));
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert!(!editor.json_tree_mode, "the next key opens as text")
        });

        // Settings says tree: the next key opens as one.
        cx.update(|cx| {
            let store = cx.global::<ZedisGlobalStore>().clone();
            store.update(cx, |state, _| state.set_json_view(JsonView::Tree));
        });
        server_state.update(cx, |state, cx| state.select_key("orders:2".into(), cx));
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert!(editor.json_tree_mode, "the next key opens as a tree")
        });
    }

    #[test]
    fn only_a_small_image_is_enlarged_and_by_a_whole_step() {
        assert_eq!(small_image_scale(16, 16), Some(16));
        assert_eq!(small_image_scale(100, 40), Some(2));
        assert_eq!(small_image_scale(128, 128), Some(2));
        // Already large enough to read, or nothing to draw.
        assert_eq!(small_image_scale(129, 10), None);
        assert_eq!(small_image_scale(0, 10), None);
    }

    #[gpui::test]
    fn editor_font_size_scales_rendered_editor(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("doc:1".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, _| state.show_value_for_test(json_value(r#"{"a":1}"#)));

        let mut view = None;
        let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            view = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = view.expect("the window built the editor");
        let frame = |cx: &mut TestAppContext| {
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .expect("the window is open");
        };

        cx.update(|cx| apply_editor_font_size(cx, Some(24.0)));
        frame(cx);
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.editor.read(cx).line_height()),
            Some(px(36.0))
        );

        cx.update(|cx| apply_editor_font_size(cx, None));
        frame(cx);
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.editor.read(cx).line_height()),
            Some(px(20.0))
        );
    }

    #[gpui::test]
    fn json_tree_releases_dom_on_key_switch_and_defers_hidden_text_editor(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| {
            let store = cx.global::<ZedisGlobalStore>().clone();
            store.update(cx, |state, _| state.set_json_view(JsonView::Tree));
        });
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut view = None;
        let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            view = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = view.expect("the window built the editor");
        let frame = |cx: &mut TestAppContext| {
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .expect("the window is open");
        };

        server_state.update(cx, |state, cx| {
            state.select_key("doc:json".into(), cx);
        });
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(json_value(r#"{"alpha":1,"nested":{"ok":true}}"#));
            cx.emit(ServerEvent::ValueLoaded);
        });
        frame(cx);

        editor.read_with(cx, |editor, cx| {
            let (has_doc, rows_len, editor_len) = editor.json_tree_and_editor_state(cx);
            assert!(has_doc && rows_len > 0, "tree mode should hold parsed DOM");
            assert_eq!(
                editor_len, 0,
                "hidden text editor should stay deferred while in Tree mode"
            );
        });
        editor.update(cx, |editor, cx| {
            assert_eq!(editor.value(cx).as_ref(), r#"{"alpha":1,"nested":{"ok":true}}"#);
        });

        // Toggling to Text materializes the editor immediately and releases the tree DOM.
        editor.update(cx, |editor, cx| editor.set_json_tree_mode(false, cx));
        frame(cx);
        editor.read_with(cx, |editor, cx| {
            let (has_doc, rows_len, editor_len) = editor.json_tree_and_editor_state(cx);
            assert!(!has_doc && rows_len == 0, "leaving tree mode clears DOM");
            assert!(editor_len > 0, "text mode populates editor on demand");
        });

        // Switch back to Tree then switch to plain text key: neither tree DOM nor old text remains.
        editor.update(cx, |editor, cx| editor.set_json_tree_mode(true, cx));
        frame(cx);
        server_state.update(cx, |state, cx| state.select_key("doc:plain".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::String,
                data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                    format: DataFormat::Text,
                    bytes: Bytes::from_static(b"plain"),
                    text: Some(SharedString::from("plain")),
                    ..Default::default()
                }))),
                ..Default::default()
            });
            cx.emit(ServerEvent::ValueLoaded);
        });
        frame(cx);
        editor.read_with(cx, |editor, cx| {
            let (has_doc, rows_len, _) = editor.json_tree_and_editor_state(cx);
            assert!(
                !has_doc && rows_len == 0,
                "switching to non-JSON key must clear stale tree DOM"
            );
        });
        editor.update(cx, |editor, cx| {
            assert_eq!(editor.value(cx).as_ref(), "plain");
        });
    }

    #[gpui::test]
    fn hex_dump_reflows_and_scales_row_height_with_editor_font_size(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(apply_default_ui_font_size);
        cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("hex:clip".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, _| {
            state.show_value_for_test(hex_value(b"Updated Zedis Value 0.18! 012345"))
        });

        let mut view = None;
        let handle = cx.open_window(size(px(1200.), px(640.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            view = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = view.expect("the window built the editor");

        let mut prev_height = px(0.0);
        for (font_size, expected_width, expected_rows) in [(13.0, 16, 2), (18.0, 8, 4), (20.0, 8, 4), (28.0, 4, 8)] {
            cx.update(|cx| apply_editor_font_size(cx, Some(font_size)));
            let ascii_bounds = cx
                .update_window(handle.into(), |_, window, cx| {
                    window.render_frame(cx);
                    window.find((HEX_ASCII_ID_PREFIX, 0usize)).bounds()
                })
                .expect("the window is open");

            editor.read_with(cx, |editor, _| match &editor.data {
                ByteEditorData::Hex(delegate) => {
                    assert_eq!(delegate.bytes_per_row, expected_width, "at {font_size}px");
                    assert_eq!(delegate.row_count(), expected_rows, "at {font_size}px");
                }
                _ => panic!("expected hex dump mode at {font_size}px"),
            });
            assert!(
                ascii_bounds.right() <= px(1200.),
                "ASCII column right edge ({:?}) must stay inside viewport at {font_size}px",
                ascii_bounds.right()
            );
            assert!(
                ascii_bounds.size.height >= px(font_size),
                "row height ({:?}) must not clip {font_size}px text",
                ascii_bounds.size.height
            );
            assert!(
                ascii_bounds.size.height > prev_height,
                "row height must grow with font size ({:?} > {:?} at {font_size}px)",
                ascii_bounds.size.height,
                prev_height
            );
            prev_height = ascii_bounds.size.height;
        }

        // Extreme narrow pane (e.g. 960px window with enlarged 20px UI font or wide key tree):
        // when even 4 bytes/row exceeds pane width, horizontal scroll container wraps the list
        // so the ASCII column still never clips.
        cx.update(|cx| {
            let store = cx.global::<ZedisGlobalStore>().clone();
            store.update(cx, |state, _| state.set_key_tree_width(px(620.0)));
            apply_editor_font_size(cx, Some(28.0));
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let ascii = window.find((HEX_ASCII_ID_PREFIX, 0usize));
            assert!(
                ascii.path().contains(&HEX_HSCROLL_ID.into()),
                "horizontal scroll wrapper should activate when 4 bytes/row exceeds pane width: {:?}",
                ascii.path()
            );
        })
        .expect("the window is open");

        cx.update(|cx| apply_editor_font_size(cx, None));
    }

    #[gpui::test]
    fn plain_view_renders_binary_bytes_with_escaped_control_and_readable_text(cx: &mut TestAppContext) {
        init_ui(cx);

        let mut binary_raw = vec![0x00, 0x0f, 0xfc, 0x07];
        binary_raw.extend_from_slice(b"EV-H606");
        binary_raw.extend_from_slice(&[0xff]);
        binary_raw.extend_from_slice("温度".as_bytes());
        let binary_value = Arc::new(RedisBytesValue {
            format: DataFormat::Bytes,
            bytes: Bytes::from(binary_raw),
            view_mode: ViewMode::Plain,
            ..Default::default()
        });

        let utf8_value = Arc::new(RedisBytesValue {
            format: DataFormat::Text,
            bytes: Bytes::from_static(b"line one\nline two"),
            view_mode: ViewMode::Plain,
            ..Default::default()
        });

        cx.read(|cx| {
            let binary_text = match format_byte_editor_data(&binary_value, 0, cx) {
                ByteEditorData::Text(t) => t,
                _ => panic!("expected text output in ViewMode::Plain"),
            };
            assert_eq!(binary_text.as_ref(), "\\x00\\x0f\\xfc\\x07EV-H606\\xff温度");

            let utf8_text = match format_byte_editor_data(&utf8_value, 0, cx) {
                ByteEditorData::Text(t) => t,
                _ => panic!("expected text output in ViewMode::Plain"),
            };
            assert_eq!(utf8_text.as_ref(), "line one\nline two");
        });
    }

    #[gpui::test]
    fn unified_value_bar_offers_viewer_wrap_json_and_hex_controls(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("doc:json".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(json_value(r#"{"a":1}"#));
            cx.emit(ServerEvent::ValueLoaded);
        });

        let mut view = None;
        let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            view = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let handle = handle.into();
        let editor = view.expect("the window built the editor");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for id in [
                "bytes-editor-data-format",
                "bytes-viewer-auto",
                "bytes-viewer-plain",
                "bytes-viewer-hex",
                "bytes-soft-wrap",
                "bytes-json-format",
                "bytes-json-minify",
                "jsonpath-expand",
                "json-view-text",
                "json-view-tree",
            ] {
                assert!(window.try_find(id).is_some(), "{id} must render on JSON key");
            }
        })
        .expect("the window is open");

        server_state.update(cx, |state, cx| {
            state.toggle_readonly(cx);
            state.show_value_for_test(hex_value(b"\x00\x01zedis"));
            cx.emit(ServerEvent::ValueLoaded);
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("bytes-json-format").is_none());
            assert!(window.try_find("bytes-soft-wrap").is_none());
            assert_eq!(window.find("hex-view-edit").disabled(), Some(true));
        })
        .expect("the window is open");
        editor.read_with(cx, |editor, _| {
            assert!(editor.hex_disabled_reason.is_some());
        });
    }

    #[gpui::test]
    fn json_code_folding_controls_fold_and_unfold_document(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("doc:fold".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(json_value("{\n  \"user\": {\n    \"name\": \"zedis\"\n  }\n}"));
            cx.emit(ServerEvent::ValueLoaded);
        });

        let mut view = None;
        let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            view = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let handle = handle.into();
        let editor = view.expect("the window built the editor");

        // Let the highlighter report fold candidates, then re-render so the toolbar picks them up.
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("bytes-fold-all").is_some(),
                "multi-line JSON should expose Fold all button"
            );
            assert!(
                window.try_find("bytes-unfold-all").is_some(),
                "multi-line JSON should expose Unfold all button"
            );
            window.click("bytes-fold-all", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        editor.read_with(cx, |editor, cx| {
            assert!(
                !editor.editor.read(cx).display_map().folded_ranges().is_empty(),
                "clicking Fold all should collapse foldable ranges"
            );
        });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("bytes-unfold-all", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        editor.read_with(cx, |editor, cx| {
            assert!(
                editor.editor.read(cx).display_map().folded_ranges().is_empty(),
                "clicking Unfold all should expand all folded ranges"
            );
        });
    }

    #[gpui::test]
    fn value_bar_wraps_without_clipping_on_narrow_pane(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("doc:narrow".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(json_value("{\n  \"user\": {\n    \"name\": \"zedis\"\n  }\n}"));
            cx.emit(ServerEvent::ValueLoaded);
        });

        let handle = cx.open_window(size(px(420.), px(500.)), |window, cx| {
            window.set_rem_size(px(18.0));
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            Root::new(editor, window, cx)
        });
        let handle = handle.into();

        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.set_rem_size(px(18.0));
            window.render_frame(cx);
            let format_btn = window.find("bytes-json-format");
            let tree_btn = window.find("json-view-tree");
            assert!(
                format_btn.bounds().right() <= px(420.0),
                "bytes-json-format right edge ({:?}) must stay inside 420px narrow pane",
                format_btn.bounds().right()
            );
            assert!(
                tree_btn.bounds().right() <= px(420.0),
                "json-view-tree right edge ({:?}) must stay inside 420px narrow pane",
                tree_btn.bounds().right()
            );
        })
        .expect("the window is open");
    }

    #[gpui::test]
    fn value_editor_key_context_handles_save_and_escape_without_hijacking_typing(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("doc:save".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(json_value(r#"{"a":1}"#));
            cx.emit(ServerEvent::ValueLoaded);
        });

        let mut view = None;
        let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            view = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = view.expect("the window built the editor");
        let handle: AnyWindowHandle = handle.into();
        let save_chord =
            Keystroke::parse(if cfg!(target_os = "macos") { "cmd-s" } else { "ctrl-s" }).expect("valid save keystroke");
        let escape_key = Keystroke::parse("escape").expect("valid escape keystroke");

        // Clean editor: cmd-s does nothing (value is not dirty).
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let ed = editor.read(cx).editor.clone();
            ed.update(cx, |state, cx| state.focus(window, cx));
            window.render_frame(cx);
            window.dispatch_keystroke(save_chord.clone(), cx);
        })
        .expect("clean cmd-s");
        cx.run_until_parked();
        assert!(
            !server_state.read_with(cx, |s, _| s.value().is_some_and(|v| v.is_busy())),
            "clean ValueEditor must not write on cmd-s"
        );
        assert!(
            server_state.read_with(cx, |s, _| s.value_history_for(&"doc:save".into()).is_none()),
            "clean cmd-s must not push save history"
        );

        // Read-only editor: cmd-s cannot write.
        editor.update(cx, |state, _| state.readonly = true);
        cx.update_window(handle, |_, window, cx| {
            window.dispatch_keystroke(save_chord.clone(), cx);
        })
        .expect("readonly cmd-s");
        cx.run_until_parked();
        assert!(
            !server_state.read_with(cx, |s, _| s.value().is_some_and(|v| v.is_busy())),
            "readonly ValueEditor must not write on cmd-s"
        );
        assert!(
            server_state.read_with(cx, |s, _| s.value_history_for(&"doc:save".into()).is_none()),
            "readonly cmd-s must not push save history"
        );

        // Writable & dirty: editor receives typing (Space/Backspace/text) cleanly and cmd-s saves.
        editor.update(cx, |state, _| state.readonly = false);
        cx.update_window(handle, |_, window, cx| {
            let ed = editor.read(cx).editor.clone();
            ed.update(cx, |state, cx| {
                state.set_value(r#"{"a":2}"#, window, cx);
                state.focus(window, cx);
            });
            window.render_frame(cx);
            window.input(" ", cx);
            window.press("backspace", cx);
        })
        .expect("typing space/backspace works in ValueEditor");
        cx.run_until_parked();
        assert!(editor.read_with(cx, |e, _| e.is_value_modified()));

        cx.update_window(handle, |_, window, cx| {
            window.dispatch_keystroke(save_chord, cx);
        })
        .expect("dirty cmd-s saves");
        let (is_updating, optimistic_bytes) = server_state.read_with(cx, |s, _| {
            let busy = s.value().is_some_and(|v| v.is_busy());
            let bytes = s.value().and_then(|v| v.bytes_value()).map(|b| b.bytes.clone());
            (busy, bytes)
        });
        assert!(is_updating, "dirty ValueEditor cmd-s must issue update_value");
        assert_eq!(optimistic_bytes.as_deref(), Some(&br#"{"a":2}"#[..]));
        cx.run_until_parked();
        assert!(
            server_state.read_with(cx, |s, _| s.value_history_for(&"doc:save".into()).is_some()),
            "dirty cmd-s recorded value history before network attempt"
        );

        // Escape closes open search bar and restores focus to editor, and closes JSONPath bar.
        cx.update_window(handle, |_, window, cx| {
            editor.update(cx, |state, cx| {
                state.editor.update(cx, |ed, cx| {
                    ed.focus(window, cx);
                    ed.open_search(false, cx);
                });
            });
            window.render_frame(cx);
            assert!(editor.read(cx).editor.read(cx).search_session().open);
            window.dispatch_keystroke(escape_key.clone(), cx);
            window.render_frame(cx);
            assert!(!editor.read(cx).editor.read(cx).search_session().open);
            assert!(editor.read(cx).editor.focus_handle(cx).is_focused(window));

            editor.update(cx, |state, cx| {
                state.jsonpath_open = true;
                cx.notify();
            });
            window.render_frame(cx);
            let jp = editor.read(cx).jsonpath_input.clone();
            jp.update(cx, |jp, cx| jp.focus(window, cx));
            window.render_frame(cx);
            window.input("$.a", cx);
            window.press("space", cx);
            window.press("backspace", cx);
            assert_eq!(editor.read(cx).jsonpath_input.read(cx).value(), "$.a");
            // First Escape clears/dismisses autocomplete and query text via `clean_on_escape`;
            // once empty, Escape propagates to `ValueEditor` to close the JSONPath bar and restore focus.
            for _ in 0..3 {
                if !editor.read(cx).jsonpath_open {
                    break;
                }
                window.dispatch_keystroke(escape_key.clone(), cx);
                window.render_frame(cx);
            }
            assert!(!editor.read(cx).jsonpath_open);
            assert!(editor.read(cx).editor.focus_handle(cx).is_focused(window));

            // Pressing Escape inside the focused code editor exits editor focus back to ValueEditor.
            window.dispatch_keystroke(escape_key, cx);
            window.render_frame(cx);
            assert!(editor.read(cx).focus_handle.is_focused(window));
        })
        .expect("escape closes search and jsonpath bars cleanly");
    }

    #[gpui::test]
    fn json_tree_mode_declutters_toolbar_and_folds_and_unfolds_tree(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("doc:tree".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(json_value(
                r#"{"user":{"profile":{"name":"zedis"}},"items":[{"id":1}]}"#,
            ));
            cx.emit(ServerEvent::ValueLoaded);
        });

        let mut view = None;
        let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            view = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let handle = handle.into();
        let editor = view.expect("editor created");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("bytes-soft-wrap").is_some());
            assert!(window.try_find("bytes-viewer-auto").is_some());
            window.click("json-view-tree", cx);
        })
        .expect("switch to tree");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("bytes-soft-wrap").is_none(),
                "Tree mode must hide text-only Soft wrap"
            );
            assert!(
                window.try_find("bytes-viewer-auto").is_none(),
                "Tree mode must hide raw/plain viewer switch"
            );
            assert!(
                window.try_find("bytes-viewer-plain").is_none(),
                "Tree mode must hide plain viewer option"
            );
            assert!(window.try_find("json-view-text").is_some());
            assert!(window.try_find("json-view-tree").is_some());
            assert!(window.try_find("json-view-hex").is_some());
            assert!(window.try_find("bytes-fold-all").is_some());
            assert!(window.try_find("bytes-unfold-all").is_some());
            window.click("bytes-unfold-all", cx);
        })
        .expect("unfold tree");
        cx.run_until_parked();

        editor.read_with(cx, |editor, cx| {
            assert!(
                editor.json_tree.read(cx).expanded_count() >= 3,
                "Unfold all should expand nested containers in ZedisJsonTree"
            );
        });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("bytes-fold-all", cx);
        })
        .expect("fold tree");
        cx.run_until_parked();

        editor.read_with(cx, |editor, cx| {
            assert_eq!(
                editor.json_tree.read(cx).expanded_count(),
                0,
                "Fold all should collapse nested containers in ZedisJsonTree"
            );
        });
    }

    #[test]
    fn plain_highlighter_skips_non_json_prose_and_hex_text() {
        assert!(
            !should_use_plain_highlighter(r#"{"ok":true}"#, true, false),
            "valid JSON under HIGHLIGHT_MAX_BYTES keeps JSON highlighting"
        );
        assert!(
            !should_use_plain_highlighter(r#"{"draft": "#, false, false),
            "small in-progress JSON drafts keep JSON highlighting"
        );
        assert!(
            should_use_plain_highlighter("2026-12-25 INFO server started", false, false),
            "plain log text skips JSON highlighting"
        );
        assert!(
            should_use_plain_highlighter("<root><item>1</item></root>", false, false),
            "XML text skips JSON highlighting"
        );
        assert!(
            should_use_plain_highlighter(r#"{"ok":true}"#, true, true),
            "editable hex text always uses plain highlighting"
        );
        let huge_broken = format!("{{{}", "a".repeat(BROKEN_JSON_HIGHLIGHT_MAX_BYTES + 16));
        assert!(
            should_use_plain_highlighter(&huge_broken, false, false),
            "large non-JSON text past 64 KiB drops to plain highlighting"
        );
    }

    #[gpui::test]
    fn view_as_controls_only_appear_on_full_strings_and_rule_updates_preserve_unsaved_drafts(cx: &mut TestAppContext) {
        use crate::db::{MatchMode, ViewAsRuleManager};

        init_ui(cx);
        let srv = "srv-bytes-editor-view-as-guard";
        let mut f32_bytes = Vec::new();
        f32_bytes.extend_from_slice(&3.0_f32.to_le_bytes());
        f32_bytes.extend_from_slice(&4.0_f32.to_le_bytes());
        let vec_bytes = Bytes::from(f32_bytes);

        let server_state = cx.new(|_| ZedisServerState::new_for_test(srv));
        server_state.update(cx, |state, cx| state.select_key("doc:item".into(), cx));
        cx.run_until_parked();

        let mut view = None;
        let handle = cx.open_window(size(px(1080.), px(640.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            view = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let handle: AnyWindowHandle = handle.into();
        let editor = view.expect("open editor");

        // 1) KeyType::Json, 256 kB GETRANGE preview, and KeyType::Module(_) hide ViewAs controls
        //    and stay untouched even when a matching ViewAsRule is added.
        let rule_id =
            ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "doc:", DecodeFormat::Float32Le).expect("save rule");

        for (label, val) in [
            ("json", json_value(r#"{"a":1}"#)),
            (
                "preview",
                RedisValue {
                    key_type: KeyType::String,
                    preview_of: Some(1_000_000),
                    data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                        format: DataFormat::Bytes,
                        bytes: vec_bytes.clone(),
                        ..Default::default()
                    }))),
                    ..Default::default()
                },
            ),
            (
                "module",
                RedisValue {
                    key_type: KeyType::from("TairHash"),
                    data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                        format: DataFormat::Bytes,
                        bytes: vec_bytes.clone(),
                        ..Default::default()
                    }))),
                    ..Default::default()
                },
            ),
        ] {
            server_state.update(cx, |state, cx| {
                state.show_value_for_test(val);
                cx.emit(ServerEvent::ValueLoaded);
            });
            cx.run_until_parked();
            cx.update(|cx| {
                cx.global::<ZedisGlobalStore>()
                    .state()
                    .update(cx, |_, cx| cx.emit(GlobalEvent::ViewAsRulesChanged));
            });
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert!(
                    window.try_find("bytes-view-as-select").is_none(),
                    "{label}: ViewAs select must stay hidden"
                );
                assert!(
                    window.try_find("bytes-view-as-rules").is_none(),
                    "{label}: ViewAs rule button must stay hidden"
                );
            })
            .expect("render non-full-string");
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.view_as, DecodeFormat::Auto, "{label}: view_as stays Auto");
            });
        }
        let _ = ViewAsRuleManager::delete(&rule_id);

        // 2) Full String key shows controls, and ViewAsRulesChanged / PageDataRefreshed
        //    preserves unsaved drafts and ignores unaffected keys.
        server_state.update(cx, |state, cx| state.select_key("draft:1".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::String,
                data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                    format: DataFormat::Text,
                    bytes: Bytes::from_static(b"original"),
                    text: Some(SharedString::from("original")),
                    ..Default::default()
                }))),
                ..Default::default()
            });
            cx.emit(ServerEvent::ValueLoaded);
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("bytes-view-as-select").is_some());
            assert!(window.try_find("bytes-view-as-rules").is_some());
            let ed = editor.read(cx).editor.clone();
            ed.update(cx, |state, cx| state.focus(window, cx));
            window.render_frame(cx);
            window.input("unsaved-", cx);
            window.render_frame(cx);
        })
        .expect("edit draft");
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert!(editor.is_value_modified());
        });

        // Even adding a matching rule + emitting both global events preserves the unsaved draft.
        let draft_rule_id = ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "draft:", DecodeFormat::Base64)
            .expect("save draft rule");
        cx.update(|cx| {
            let store = cx.global::<ZedisGlobalStore>().state();
            store.update(cx, |_, cx| {
                cx.emit(GlobalEvent::ViewAsRulesChanged);
                cx.emit(GlobalEvent::PageDataRefreshed {
                    key_notes_of: Vec::new(),
                    rows: false,
                    scripts: false,
                    protos: false,
                    view_as_rules: true,
                });
            });
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render after rule events");

        editor.read_with(cx, |editor, cx| {
            assert!(editor.is_value_modified(), "unsaved flag preserved");
            assert_eq!(editor.editor.read(cx).value().as_ref(), "unsaved-original");
        });

        // With no unsaved edits, an unrelated rule leaves editor untouched (no pending reset),
        // while a matching rule refreshes a clean full-String key live.
        let _ = ViewAsRuleManager::delete(&draft_rule_id);
        server_state.update(cx, |state, cx| state.select_key("text:clean".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::String,
                data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                    format: DataFormat::Text,
                    bytes: Bytes::from_static(b"hello"),
                    text: Some(SharedString::from("hello")),
                    ..Default::default()
                }))),
                ..Default::default()
            });
            cx.emit(ServerEvent::ValueLoaded);
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render clean text key");
        editor.read_with(cx, |editor, _| {
            assert!(!editor.should_update_editor, "text editor flushed initial load");
        });

        let unrelated_rule_id =
            ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "other:", DecodeFormat::Json).expect("unrelated");
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .state()
                .update(cx, |_, cx| cx.emit(GlobalEvent::ViewAsRulesChanged));
        });
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert!(!editor.should_update_editor, "unrelated rule must not reload editor");
            assert_eq!(editor.view_as, DecodeFormat::Auto);
        });

        server_state.update(cx, |state, cx| state.select_key("vec:clean".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::String,
                data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                    format: DataFormat::Bytes,
                    bytes: vec_bytes.clone(),
                    ..Default::default()
                }))),
                ..Default::default()
            });
            cx.emit(ServerEvent::ValueLoaded);
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render clean bytes key");

        let matching_rule_id =
            ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "vec:", DecodeFormat::Float32Le).expect("matching");
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>().state().update(cx, |_, cx| {
                cx.emit(GlobalEvent::PageDataRefreshed {
                    key_notes_of: Vec::new(),
                    rows: false,
                    scripts: false,
                    protos: false,
                    view_as_rules: true,
                });
            });
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render matching rule");
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.view_as, DecodeFormat::Float32Le);
            assert_eq!(editor.data_text().as_deref(), Some("[3, 4]"));
        });

        let _ = ViewAsRuleManager::delete(&unrelated_rule_id);
        let _ = ViewAsRuleManager::delete(&matching_rule_id);
    }
}
