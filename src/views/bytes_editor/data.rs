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

//! Data synchronization, byte/hex/plain formatting, view-mode switching, and
//! size-gate helpers for [`ZedisBytesEditor`].

use super::ZedisBytesEditor;
use super::hex_dump::{HexViewerListDelegate, hex_bytes_per_row, hex_dump_data};
use crate::db::ViewAsRuleManager;
use crate::helpers::{bytes_to_hex_text, bytes_to_readable_text, is_json_container, parse_hex_text, value_write_limit};
#[cfg(not(target_family = "wasm"))]
use crate::states::MAX_INLINE_VALUE_SIZE;
use crate::states::{
    DataFormat, KeyType, RedisBytesValue, ViewMode, ZedisGlobalStore, get_session_option, i18n_common, i18n_editor,
    save_session_option, session_view_as, soft_wrap_fits,
};
use crate::views::JsonTreeTarget;
use crate::views::bitmap_editor::is_bitmap_candidate;
use crate::views::value_preview::image_format_for;
use bytes::Bytes;
use gpui::{App, Image, SharedString, Window, prelude::*};
use std::sync::Arc;
use zedis_core::codec::{DecodeFormat, format_wrapper_save_chain};

/// Named as a string, not through `highlighter::Language`: without the
/// tree-sitter feature (the browser build) that type is a stub whose every
/// name is `unknown`, and the page's highlighter (syntect) then found no
/// grammar for the values.
pub(super) const DEFAULT_LANGUAGE: &str = "json";
/// The language of a value too large to highlight: no grammar, no tree.
const PLAIN_LANGUAGE: &str = "text";
/// The largest text shown highlighted. On the desktop, every value the size
/// gate lets in (`MAX_INLINE_VALUE_SIZE`): tree-sitter reparses what an edit
/// touched. A page highlights with syntect, which parses the whole document
/// again after each pause in typing, on the page's one thread — about a
/// third of a second a megabyte in a release build (64 kB 45 ms, 256 kB
/// 125 ms, 1 MB 330 ms) — so past 512 kB a value is shown plain there.
#[cfg(not(target_family = "wasm"))]
const HIGHLIGHT_MAX_BYTES: u64 = MAX_INLINE_VALUE_SIZE;
#[cfg(target_family = "wasm")]
const HIGHLIGHT_MAX_BYTES: u64 = 512 * 1024;
/// Maximum byte length for keeping JSON syntax highlighting on malformed/draft
/// `{` / `[` / `"` text when `is_json_value` is false. Larger non-JSON text
/// falls back to `PLAIN_LANGUAGE` to avoid multi-MB error-recovery CSTs.
pub(super) const BROKEN_JSON_HIGHLIGHT_MAX_BYTES: usize = 64 * 1024;

pub(super) fn should_use_plain_highlighter(value: &str, is_json_value: bool, is_hex_text: bool) -> bool {
    if is_hex_text || value.len() as u64 > HIGHLIGHT_MAX_BYTES {
        return true;
    }
    if is_json_value {
        return false;
    }
    value.len() > BROKEN_JSON_HIGHLIGHT_MAX_BYTES
        || !matches!(value.trim_start().as_bytes().first(), Some(b'{' | b'[' | b'"'))
}

pub(super) enum ByteEditorData {
    Image(Arc<Image>),
    Text(SharedString),
    Hex(HexViewerListDelegate),
}

impl ByteEditorData {
    pub(super) fn to_string(&self) -> Option<SharedString> {
        match self {
            ByteEditorData::Text(value) => Some(value.clone()),
            _ => None,
        }
    }
}

/// Extract string value from Redis value, with hex fallback for binary data.
///
/// If the value is a string, returns `Text(SharedString)`.
/// If the value is binary data, formats it as a hex dump with appropriate width
/// based on viewport size and returns `Hex(...)`.
pub(super) fn format_byte_editor_data(value: &Arc<RedisBytesValue>, display_offset: usize, cx: &App) -> ByteEditorData {
    if value.bytes.is_empty() {
        return ByteEditorData::Text(value.text.clone().unwrap_or_default());
    }

    let create_hex_view = || hex_dump_data(value.bytes.clone(), display_offset, cx);

    match value.view_mode {
        ViewMode::Hex => ByteEditorData::Text(bytes_to_hex_text(&value.bytes, hex_bytes_per_row(cx)).into()),

        ViewMode::Plain => {
            let text = if value.bytes.contains(&0) || std::str::from_utf8(&value.bytes).is_err() {
                bytes_to_readable_text(&value.bytes).into()
            } else {
                SharedString::new(String::from_utf8_lossy(&value.bytes))
            };
            ByteEditorData::Text(text)
        }

        _ => {
            if value.view_as_error.is_some() {
                return create_hex_view();
            }

            if let Some(format) = image_format_for(value.format) {
                let data = Image::from_bytes(format, value.display_bytes().to_vec());
                return ByteEditorData::Image(Arc::new(data));
            }

            if let Some(text) = &value.text {
                return ByteEditorData::Text(text.clone());
            }

            if let Some(decoded_bytes) = &value.decoded_bytes {
                return hex_dump_data(decoded_bytes.clone(), 0, cx);
            }

            create_hex_view()
        }
    }
}

/// Whether a value of `len` bytes is more than this build can write back in
/// one command (`value_write_limit` — only a page has a limit): it opens
/// read-only, and the editor says why above it.
pub(crate) fn past_write_limit(len: usize) -> bool {
    value_write_limit().is_some_and(|max| len > max)
}

struct ViewAsTarget {
    server_id: String,
    db: usize,
    key: SharedString,
    current_override: Option<DecodeFormat>,
    current_rule: Option<DecodeFormat>,
}

impl ViewAsTarget {
    fn pending_override(&self, state_id: gpui::EntityId, cx: &mut App) -> Option<Option<DecodeFormat>> {
        let saved = session_view_as(cx, state_id, &self.server_id, self.db, self.key.as_str());
        let matched_rule = ViewAsRuleManager::match_format(&self.server_id, self.key.as_str());
        (saved != self.current_override || matched_rule != self.current_rule).then_some(saved)
    }
}

impl ZedisBytesEditor {
    fn current_view_as_target(&self, cx: &App) -> Option<ViewAsTarget> {
        let server_state = self.server_state.read(cx);
        let value = server_state.value()?;
        if !value.supports_view_as_rules() {
            return None;
        }
        let key = server_state.key()?;
        let bytes_value = value.bytes_value()?;
        Some(ViewAsTarget {
            server_id: server_state.server_id().to_string(),
            db: server_state.db(),
            key,
            current_override: bytes_value.view_as_override,
            current_rule: bytes_value.view_as_rule,
        })
    }

    /// Update editor data when server state changes.
    ///
    /// Skips update if value is currently loading to prevent flickering.
    /// Resets the modification flag after updating to the new value.
    pub(super) fn update_editor_data(&mut self, cx: &mut Context<Self>) {
        // Prevent editor flickering by skipping value updates while loading
        if self.server_state.read(cx).value().is_some_and(|v| v.is_loading()) {
            return;
        }
        if let Some(saved) = self
            .current_view_as_target(cx)
            .and_then(|target| target.pending_override(self.server_state.entity_id(), cx))
        {
            self.server_state
                .update(cx, |state, cx| state.restore_bytes_value_view_as(saved, cx));
        }

        let (readonly, reason_key, bitmap_candidate) = {
            let server_state = self.server_state.read(cx);
            if server_state.value().is_some_and(|v| v.is_loading()) {
                return;
            }
            (
                server_state.readonly(),
                server_state.readonly_reason_key(),
                server_state.value().is_some_and(is_bitmap_candidate),
            )
        };

        // Reset modification flag since we're loading a new value
        self.set_value_modified(false, cx);

        let value = self.server_state.read(cx).value();
        let redis_bytes_value = value.and_then(|v| v.bytes_value());
        self.bitmap_candidate = bitmap_candidate;

        // Hex text mode is determined by the *requested* view mode, not the
        // resulting `ByteEditorData` (which is `Text` in both Plain and Hex
        // modes after the recent refactor). Capture it before formatting.
        let hex_mode = redis_bytes_value
            .as_ref()
            .map(|v| matches!(v.view_mode, ViewMode::Hex))
            .unwrap_or(false);

        if let Some(redis_bytes_value) = &redis_bytes_value {
            let mut format = redis_bytes_value.format.as_str().to_string();
            if let Some(mime) = &redis_bytes_value.mime {
                format = format!("{format}({mime})");
            }
            self.data_format = Some(format.into());
            self.view_mode = redis_bytes_value.view_mode.clone();
            self.view_as = redis_bytes_value.view_as;
            self.view_as_error = redis_bytes_value.view_as_error.clone();
            self.vector_stats = redis_bytes_value.vector_stats;
            self.view_as_select_dirty = self.view_as_select.read(cx).selected_value().copied() != Some(self.view_as);

            // Hex mode is always editable — even for binary keys — because
            // we round-trip through hex text on save.
            // A module type's DUMP bytes are a read-only view: written back
            // with SET they would turn the key into a string.
            let module_dump = value.is_some_and(|v| matches!(v.key_type(), KeyType::Module(_)));
            // Nor is a preview's: saved, the first bytes would replace the
            // whole value.
            let preview = value.is_some_and(|v| v.preview_of().is_some());
            // Nor, in a page, is one too large to send back to the bridge:
            // the editor says so above it (`past_write_limit`).
            let unsendable = past_write_limit(redis_bytes_value.bytes.len());
            self.hex_editable = !(readonly || module_dump || preview || unsendable);
            self.hex_disabled_reason = if readonly {
                Some(i18n_common(cx, reason_key))
            } else if unsendable {
                Some(i18n_editor(cx, "read_only_past_write_limit_title"))
            } else if module_dump || preview {
                Some(i18n_editor(cx, "value_readonly"))
            } else {
                None
            };
            // The Hex format shows its dump, read-only, until asked to edit.
            let hex_dump = hex_mode && !self.hex_editing && !redis_bytes_value.bytes.is_empty();
            self.readonly = readonly
                || module_dump
                || preview
                || unsendable
                || hex_dump
                || (!hex_mode && !redis_bytes_value.is_text_editable());
            self.wrapper_save_chain = (!self.readonly
                && !hex_mode
                && redis_bytes_value.view_mode == ViewMode::Auto
                && redis_bytes_value.wrapper_editable)
                .then(|| {
                    SharedString::from(format_wrapper_save_chain(
                        &redis_bytes_value.wrapper_layers,
                        redis_bytes_value.inner_format,
                    ))
                });
            let display_offset = value.map_or(0, |v| v.preview_offset() as usize);
            self.data = if hex_dump {
                hex_dump_data(redis_bytes_value.bytes.clone(), display_offset, cx)
            } else {
                format_byte_editor_data(redis_bytes_value, display_offset, cx)
            };
        } else {
            self.data_format = None;
            self.view_mode = ViewMode::Auto;
            self.view_as = DecodeFormat::Auto;
            self.view_as_error = None;
            self.vector_stats = None;
            self.view_as_select_dirty =
                self.view_as_select.read(cx).selected_value().copied() != Some(DecodeFormat::Auto);
            self.hex_editable = false;
            self.hex_disabled_reason = None;
            self.readonly = readonly;
            self.wrapper_save_chain = None;
            self.data = ByteEditorData::Text(SharedString::default());
        }

        // Keep the editor component's own read-only flag in step with ours.
        // gpui-component's search panel offers Replace only when
        // `replaceable && is_editable()`, so without this a read-only value
        // would show a Replace that the snap-back above silently undoes.
        // Unlike `disabled`, `readonly` does not dim the text.
        let component_readonly = self.readonly;
        self.editor
            .update(cx, |state, cx| state.set_readonly(component_readonly, cx));

        // The hex list holds its own copy of the bytes, so a new value —
        // another binary key included — needs a new list.
        self.hex_viewer_state = None;

        self.hex_mode = hex_mode;
        self.is_hex_text = hex_mode && (self.hex_editing || matches!(self.data, ByteEditorData::Text(_)));

        // JSON detection is meaningless on hex-encoded text — skip it.
        self.is_json_value = if hex_mode || self.view_as_error.is_some() {
            false
        } else {
            match &redis_bytes_value {
                Some(v) if v.format == DataFormat::Json => true,
                _ => match &self.data {
                    ByteEditorData::Text(t) => is_json_container(t.as_ref()),
                    _ => false,
                },
            }
        };
        // Clear stale results when switching to a different value.
        self.jsonpath_result = None;

        // Feed the autocomplete provider: only the raw text, and only
        // when the value is JSON-shaped (or RedisJSON). Parsing the DOM
        // stays lazy inside the provider, so this keeps the
        // "no DOM at detection" cost profile.
        let json_text = if self.is_json_value {
            match &self.data {
                ByteEditorData::Text(t) => Some(t.clone()),
                _ => None,
            }
        } else {
            None
        };
        self.jsonpath_doc.borrow_mut().set_raw(json_text);
        self.json_tree
            .update(cx, |tree, cx| tree.set_document(None, JsonTreeTarget::Local, false, cx));
        self.json_tree_stale = true;
    }

    /// Refreshes editor data after `ViewAsRulesChanged` / `PageDataRefreshed`
    /// only when no unsaved edits exist and the loaded full-String key's
    /// effective `(session_override, matched_rule)` actually changed.
    pub(super) fn refresh_for_view_as_rules_change(&mut self, cx: &mut Context<Self>) {
        if self.value_modified || self.server_state.read(cx).value().is_some_and(|v| v.is_loading()) {
            return;
        }
        let changed = self
            .current_view_as_target(cx)
            .and_then(|target| target.pending_override(self.server_state.entity_id(), cx))
            .is_some();
        if changed {
            self.update_editor_data(cx);
            self.should_update_editor = true;
            cx.notify();
        }
    }

    pub(super) fn clear_hidden_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.read(cx).text().len() == 0 {
            return;
        }
        self.suppress_editor_change = true;
        self.editor.update(cx, |state, cx| {
            state.set_value(SharedString::default(), window, cx);
        });
        self.suppress_editor_change = false;
    }

    pub(super) fn flush_pending_editor_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.should_update_editor {
            return;
        }
        self.should_update_editor = false;
        let value = self.data.to_string().unwrap_or_default();
        // A large text is not wrapped, whatever the preference
        // (`SOFT_WRAP_MAX_BYTES`). The editor works the wrap out
        // when it next paints, from the text it then holds — so
        // the switch goes off *before* a large text arrives, and
        // back on only after a small one has replaced it.
        self.wrap_fits = soft_wrap_fits(value.len());
        let wrap = self.soft_wrap && self.wrap_fits;
        // Past `HIGHLIGHT_MAX_BYTES` — or on plain logs, CSV, XML, hex dumps
        // and large non-JSON text — the text is shown plain so the JSON parser
        // never builds an error-recovery CST over megabytes of prose.
        let plain = should_use_plain_highlighter(value.as_ref(), self.is_json_value, self.is_hex_text);
        let language = (plain != self.plain_text).then_some(if plain { PLAIN_LANGUAGE } else { DEFAULT_LANGUAGE });
        self.plain_text = plain;
        self.editor.update(cx, move |this, cx| {
            if let Some(language) = language {
                this.set_highlighter(language, cx);
            }
            if !wrap {
                this.set_soft_wrap(false, window, cx);
            }
            this.set_value(value, window, cx);
            if wrap {
                this.set_soft_wrap(true, window, cx);
            }
        });
    }

    /// When the editor is in hex-text mode, decode the user's input back to
    /// raw bytes for the save path. Returns:
    ///   * `None` ⇒ not in hex mode, caller should use the text save path.
    ///   * `Some(Ok(bytes))` ⇒ parsed successfully, send via `update_value_bytes`.
    ///   * `Some(Err(msg))` ⇒ invalid hex, caller should surface the error.
    pub fn value_bytes_for_save(&self, cx: &mut Context<Self>) -> Option<Result<Vec<u8>, String>> {
        if !self.is_hex_text {
            return None;
        }
        let text = self.editor.read(cx).value();
        Some(parse_hex_text(text.as_ref()))
    }

    /// Switch the Hex format between its dump and editing the bytes as hex
    /// text. Leaving the text is offered only with nothing unsaved in it.
    pub(super) fn set_hex_editing(&mut self, editing: bool, cx: &mut Context<Self>) {
        if self.hex_editing == editing || (editing && !self.hex_editable) || (!editing && self.value_modified) {
            return;
        }
        self.hex_editing = editing;
        self.update_editor_data(cx);
        // The text is the bytes as they are now, not as editing last left it.
        self.should_update_editor = true;
        cx.notify();
    }

    /// Switch the bytes viewer mode (`Auto` / `Plain` / `Hex`).
    pub(super) fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if self.view_mode == mode {
            return;
        }
        let name: SharedString = mode.as_str().into();
        self.server_state.update(cx, |state, cx| {
            state.update_bytes_value_view_mode(name, cx);
        });
    }

    /// Apply a manual `"View as"` format for the active string key.
    pub(super) fn set_view_as(&mut self, format: DecodeFormat, cx: &mut Context<Self>) {
        if self.view_as == format {
            return;
        }
        self.server_state.update(cx, |state, cx| {
            state.update_bytes_value_view_as(format, cx);
        });
    }

    /// Toggle soft wrap on the value editor and remember it for the server.
    pub(super) fn toggle_soft_wrap(&mut self, cx: &mut Context<Self>) {
        let soft_wrap = !self.soft_wrap;
        self.soft_wrap = soft_wrap;
        self.soft_wrap_changed = true;
        let server_id = self.server_state.read(cx).server_id().to_string();
        self.server_state.update(cx, |state, cx| {
            state.set_soft_wrap(soft_wrap, cx);
        });
        cx.notify();
        if let Ok(mut option) = get_session_option(server_id.as_str()) {
            option.soft_wrap = Some(soft_wrap);
            save_session_option(server_id.as_str(), option, cx);
        }
    }

    /// Back to the dump once the bytes being edited are the stored ones: a
    /// save that landed, or a change elsewhere (the TTL) with nothing edited.
    /// A save that failed, or one still on its way, keeps the edits on
    /// screen.
    pub(super) fn leave_hex_editing_once_saved(&mut self, cx: &mut Context<Self>) {
        if !self.hex_editing {
            return;
        }
        let stored = self
            .server_state
            .read(cx)
            .value()
            .and_then(|value| value.bytes_value())
            .map(|value| value.bytes.clone());
        let edited = parse_hex_text(self.editor.read(cx).value().as_ref());
        if let (Some(stored), Ok(edited)) = (stored, edited)
            && stored.as_ref() == edited.as_slice()
        {
            self.hex_editing = false;
            self.should_update_editor = true;
        }
    }

    /// Decodes `raw` historical bytes into editor text when the active key is
    /// in `Auto` `wrapper_editable` text mode (not hex).
    pub(crate) fn decode_wrapped_history(&self, raw: &[u8], cx: &App) -> HistoryTextPayload {
        if self.is_hex_text || self.view_mode != ViewMode::Auto {
            return HistoryTextPayload::Raw;
        }
        let server_state = self.server_state.read(cx);
        let Some(bv) = server_state.value().and_then(|v| v.bytes_value()) else {
            return HistoryTextPayload::Raw;
        };
        if !bv.wrapper_editable {
            return HistoryTextPayload::Raw;
        }
        let key = server_state.key().unwrap_or_default();
        let max_truncate_length = cx
            .try_global::<ZedisGlobalStore>()
            .map_or(1000, |store| store.read(cx).max_truncate_length());
        match bv.decode_compatible_wrapped_bytes(server_state.server_id(), key.as_str(), raw, max_truncate_length) {
            Some(decoded) => HistoryTextPayload::Decoded(decoded),
            None => HistoryTextPayload::Incompatible,
        }
    }

    /// Replace the editor's current text with `bytes`, rendered according to
    /// the active view mode. Used by the value-history rollback UI: the user
    /// picks an old version, we surface it in the editor, and the existing
    /// Save flow takes over from there.
    ///
    /// In hex mode we round-trip through `bytes_to_hex_text` so non-UTF8
    /// payloads stay losslessly editable. For editable wrapped keys in `Auto`
    /// mode we decode the historical bytes back to the inner text (refusing
    /// incompatible snapshots rather than double-wrapping raw Base64 or
    /// binary gzip bytes).
    ///
    /// Marks the editor as modified so the Save button enables itself.
    pub fn load_bytes_into_editor(&mut self, bytes: Bytes, window: &mut Window, cx: &mut Context<Self>) {
        // The Hex format takes an old version in its text, not its dump.
        if self.hex_dump_editable() {
            self.set_hex_editing(true, cx);
        }
        if self.readonly {
            return;
        }
        let text: SharedString = if self.is_hex_text {
            bytes_to_hex_text(&bytes, hex_bytes_per_row(cx)).into()
        } else {
            match self.decode_wrapped_history(bytes.as_ref(), cx) {
                HistoryTextPayload::Decoded(decoded) => decoded,
                HistoryTextPayload::Incompatible => {
                    self.server_state.update(cx, |state, cx| {
                        state.emit_warning_notification(i18n_editor(cx, "wrapper_history_mismatch"), cx);
                    });
                    return;
                }
                HistoryTextPayload::Raw => String::from_utf8_lossy(&bytes).to_string().into(),
            }
        };
        self.editor.update(cx, |state, cx| {
            state.set_value(text, window, cx);
        });
        // The text is the old version now; the next frame must not put the
        // current bytes back over it (leaving the dump asked for that).
        self.should_update_editor = false;
        self.set_value_modified(true, cx);
        self.json_tree_stale = true;
        cx.notify();
    }
}

/// Outcome of decoding a `ValueHistoryEntry` for text-mode history restore or diff.
pub(crate) enum HistoryTextPayload {
    /// Active key is not in `Auto` wrapper-editable mode; use raw/plain bytes.
    Raw,
    /// Decoded UTF-8 payload ready for the editor or diff view.
    Decoded(SharedString),
    /// Active key is an editable wrapped value, but the historical bytes do not
    /// decode cleanly with a compatible, untruncated wrapper chain.
    Incompatible,
}
