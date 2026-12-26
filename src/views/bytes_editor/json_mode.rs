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

//! JSON formatting, JSONPath evaluation, and JSON tree synchronization for
//! [`ZedisBytesEditor`].

use super::ZedisBytesEditor;
use crate::connection::Capability;
use crate::helpers::{JsonPathOutcome, run_jsonpath, run_jsonpath_value};
use crate::states::{JsonView, ZedisGlobalStore};
use crate::views::JsonTreeTarget;
use gpui::{App, SharedString, Window, prelude::*};
use rust_i18n::t;
use serde_json::Value;
use zedis_core::json::{JsonSyntaxError, format_json, minify_json, numbers_survive_round_trip};

// JSONPath result box: rows to size it to before it starts scrolling.
pub(super) const JSONPATH_RESULT_MIN_ROWS: usize = 2;
pub(super) const JSONPATH_RESULT_MAX_ROWS: usize = 13;
// Fallback row height used until the editor has laid out once and can report
// its own: the theme's 13px mono font at the editor's 1.5 line height.
pub(super) const DEFAULT_EDITOR_ROW_HEIGHT: f32 = 20.0;

/// Whether Settings opens a JSON value as a tree (`json_view`).
pub(super) fn opens_as_tree(cx: &App) -> bool {
    cx.global::<ZedisGlobalStore>().read(cx).json_view() == JsonView::Tree
}

/// A syntax error as the notifications show it.
pub fn json_invalid_message(error: &JsonSyntaxError, cx: &App) -> SharedString {
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
    t!(
        "editor.json_invalid",
        line = error.line,
        column = error.column,
        message = error.message,
        locale = locale
    )
    .to_string()
    .into()
}

impl ZedisBytesEditor {
    /// Evaluate the current JSONPath input against the current editor value.
    /// Results are stashed in `self.jsonpath_result` and re-rendered next
    /// frame. Empty paths reset the result instead of erroring.
    pub(super) fn run_jsonpath_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.jsonpath_input.read(cx).value().to_string();
        if path.trim().is_empty() {
            self.jsonpath_result = None;
            cx.notify();
            return;
        }
        let trimmed = path.trim();
        let outcome = if self.value_modified {
            let edited = self.editor.read(cx).text().to_string();
            run_jsonpath(edited.as_str(), trimmed)
        } else if let Some(doc) = self.jsonpath_doc.borrow_mut().value() {
            run_jsonpath_value(&doc, trimmed)
        } else {
            let raw = self.data.to_string().unwrap_or_default();
            run_jsonpath(raw.as_str(), trimmed)
        };
        // Push the matched payload into the read-only result editor when
        // there's something multi-line to scroll through. Status outcomes
        // (NoMatch / errors) render as a single label, not the editor.
        let editor_text = match &outcome {
            JsonPathOutcome::Single(s) | JsonPathOutcome::Multiple(s) => Some(SharedString::from(s.clone())),
            _ => None,
        };
        if let Some(text) = editor_text {
            self.jsonpath_result_editor.update(cx, |state, cx| {
                state.set_value(text, window, cx);
            });
        }
        self.jsonpath_result = Some(outcome);
        cx.notify();
    }

    /// Re-render the JSON in the editor: indented, or on one line. Text
    /// that is not JSON is reported with where it stops being JSON, and
    /// left alone.
    pub fn reformat_json(&mut self, pretty: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.readonly {
            return;
        }
        self.flush_pending_editor_update(window, cx);
        let text = self.editor.read(cx).value();
        let rendered = if pretty {
            format_json(text.as_ref())
        } else {
            minify_json(text.as_ref())
        };
        match rendered {
            Ok(rendered) if rendered != text.as_ref() => {
                self.editor
                    .update(cx, |state, cx| state.set_value(rendered, window, cx));
                self.json_tree_stale = true;
                cx.notify();
            }
            Ok(_) => {}
            Err(error) => {
                let message = json_invalid_message(&error, cx);
                self.server_state
                    .update(cx, |state, cx| state.emit_error_notification(message, cx));
            }
        }
    }

    pub(super) fn set_json_tree_mode(&mut self, tree: bool, cx: &mut Context<Self>) {
        if self.json_tree_mode == tree {
            return;
        }
        self.json_tree_mode = tree;
        if !tree {
            self.json_tree
                .update(cx, |tree, cx| tree.set_document(None, JsonTreeTarget::Local, false, cx));
            self.json_tree_stale = true;
        }
        cx.notify();
    }

    /// Hand the tree the current text — the editor's, so unsaved edits show
    /// — and tell it where its operations go.
    pub(super) fn sync_json_tree(&mut self, cx: &mut Context<Self>) {
        self.json_tree_stale = false;
        let text = if !self.value_modified {
            self.data.to_string().unwrap_or_else(|| self.editor.read(cx).value())
        } else {
            self.editor.read(cx).value()
        };
        let doc = serde_json::from_str::<Value>(text.as_ref()).ok();
        let server_state = self.server_state.read(cx);
        let target = if server_state.value().is_some_and(|value| value.is_redis_json()) {
            JsonTreeTarget::Server
        } else {
            JsonTreeTarget::Local
        };
        let editable = !self.readonly
            && match target {
                JsonTreeTarget::Server => server_state.can(Capability::JsonPathWrite),
                // A local edit re-serializes the whole document, rewriting
                // any number a double cannot hold: the tree stays read-only
                // for such a document (the text is still editable).
                JsonTreeTarget::Local => numbers_survive_round_trip(text.as_ref()),
            };
        self.json_tree
            .update(cx, |tree, cx| tree.set_document(doc, target, editable, cx));
    }

    #[cfg(test)]
    pub(super) fn json_tree_and_editor_state(&self, cx: &App) -> (bool, usize, usize) {
        let (has_doc, rows_len) = self.json_tree.read(cx).retention_counts();
        let editor_len = self.editor.read(cx).text().len();
        (has_doc, rows_len, editor_len)
    }
}
