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

//! Entry panel for viewing, previewing (Decoded / JSON Tree / Hex), and editing
//! a single collection row in [`ZedisKvTable`].

use super::dispatch::{STREAM_IDMP_IID_FIELD, STREAM_IDMP_MODE_FIELD, STREAM_IDMP_PRODUCER_FIELD};
use super::*;
use crate::connection::floors;
use crate::states::i18n_stream_editor;
use gpui::ClipboardItem;
use gpui_kit::component::notification::Notification;

/// The entry panel's decoded preview: what a MessagePack / gzip / JSON
/// element decodes to, above the form that edits its bytes.
const PREVIEW_HEIGHT: f32 = 220.0;
/// Cap on binary bytes formatted into the side panel's Hex dump or Text preview.
const PREVIEW_BINARY_MAX_BYTES: usize = 64 * 1024;
/// Conservative monospace glyph advance factor (matches `bytes_editor.rs`).
const PREVIEW_HEX_CHAR_WIDTH_RATIO: f32 = 0.64;

/// Which rendering of the open row's element the preview shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum PreviewMode {
    /// The decoded text — or, for an element whose bytes are JSON, that
    /// text as stored (the string editor's *Text*).
    #[default]
    Decoded,
    /// The document as a JSON tree, the string editor's *Tree*.
    Tree,
    /// Mixed readable plaintext (`\xNN` escapes + printable UTF-8) for
    /// undecoded binary elements.
    Text,
    /// The stored bytes as a hex + ASCII dump.
    Hex,
}

impl PreviewMode {
    fn id(self) -> &'static str {
        match self {
            Self::Decoded => "kv-preview-decoded",
            Self::Tree => "kv-preview-tree",
            Self::Text => "kv-preview-text",
            Self::Hex => "kv-preview-hex",
        }
    }
}

/// The renderings the preview offers:
/// - Decoded / JSON elements: Decoded (or Text), optional Tree, Hex
/// - Undecoded binary elements: Hex (+ ASCII dump), Text (mixed plaintext)
/// - Anything else: Hex
pub(super) fn preview_modes(decodable: bool, json_shaped: bool, binary: bool) -> Vec<PreviewMode> {
    if decodable {
        if json_shaped {
            vec![PreviewMode::Decoded, PreviewMode::Tree, PreviewMode::Hex]
        } else {
            vec![PreviewMode::Decoded, PreviewMode::Hex]
        }
    } else if binary {
        vec![PreviewMode::Hex, PreviewMode::Text]
    } else {
        vec![PreviewMode::Hex]
    }
}

/// The rendering a row's element opens in: a tree where it is JSON-shaped
/// and Settings opens JSON as one (`json_view`), as the string editor does;
/// decoded text for other decodable elements; hex dump for undecoded bytes.
pub(super) fn opening_preview(decodable: bool, json_shaped: bool, view: JsonView) -> PreviewMode {
    if !decodable {
        PreviewMode::Hex
    } else if json_shaped && view == JsonView::Tree {
        PreviewMode::Tree
    } else {
        PreviewMode::Decoded
    }
}

/// Whether the tree may edit the element. Only one whose stored bytes *are*
/// JSON, on a connection and a fetcher that let the row be edited: a tree
/// built from a decoding (MessagePack, a gzip of JSON) is a read-only view
/// of it — ADR 8 — and a row being added has no stored bytes yet.
pub(super) fn tree_editable(format: DataFormat, adding: bool, readonly: bool, readonly_on_edit: bool) -> bool {
    format == DataFormat::Json && !adding && !readonly_on_edit && Capability::MutateContainer.allowed(readonly)
}

/// The JSON document behind the element's preview: the stored text when the
/// bytes are JSON, otherwise what they decode to. `None` when neither
/// parses — a decoding clipped by `max_truncate_length` included, so a tree
/// is never built from a truncated payload.
pub(super) fn element_json_document(element: &KvElement, max_truncate_length: usize) -> Option<Value> {
    match element.format() {
        DataFormat::Json => serde_json::from_str(element.edit_text().as_ref()).ok(),
        _ if element.is_decoded() => element.decode_detail("", "", None, false, max_truncate_length).json_doc,
        _ => None,
    }
}

/// Whether a row still holds `original` — the value-column texts an editor
/// captured when it opened — given how to read the row's cell for a column
/// index. Every value column must match; a missing cell never does.
pub(super) fn row_holds(
    columns: &[KvTableColumn],
    original: &IndexMap<SharedString, SharedString>,
    cell: impl Fn(usize) -> Option<SharedString>,
) -> bool {
    columns
        .iter()
        .enumerate()
        .filter(|(_, column)| column.column_type == KvTableColumnType::Value)
        .all(|(index, column)| match (cell(index), original.get(&column.name)) {
            (Some(current), Some(opened)) => &current == opened,
            _ => false,
        })
}

impl ZedisKvTable {
    pub(super) fn is_adding_row(&self) -> bool {
        self.edit_row == Some(usize::MAX)
    }

    pub(super) fn close_row_editor(&mut self) {
        self.edit_decode_seq = self.edit_decode_seq.wrapping_add(1);
        self.edit_decode_task = None;
        self.edit_row = None;
        self.editor_form = None;
        self.edit_element = None;
        self.edit_element_detail = None;
        self.edit_element_id = None;
        self.edit_element_view_as_override = None;
        self.edit_element_view_as = DecodeFormat::Auto;
        self.element_view_as_dirty = true;
    }

    /// Close the row editor when the row it is addressed by no longer holds
    /// the element it opened on. Update and Remove act on `edit_row`, so an
    /// editor left open over a renumbered table writes to whatever element
    /// moved into that slot — a hash would even take it for a rename and
    /// delete that field. A row that still holds the same values keeps its
    /// editor, so a reload that changed nothing does not throw away typing.
    pub(super) fn close_editor_if_row_moved(&mut self) {
        let Some(row_ix) = self.edit_row.filter(|row| *row != usize::MAX) else {
            return;
        };
        let projection = &self.projection;
        let unchanged = row_ix < projection.rows_count()
            && row_holds(&self.columns, &self.original_values, |column_ix| {
                projection.get_edit(row_ix, column_ix + 1)
            });
        if !unchanged {
            self.close_row_editor();
        }
    }

    pub(super) fn handle_select_row(&mut self, row_ix: usize, cx: &mut Context<Self>) {
        // Open the detail panel on select. An action mode (UPDATE/REMOVE/ADD)
        // opens the editor; otherwise `Capability::ViewEntry` still allows a
        // view-only preview (entry contents — e.g. a stream entry's id +
        // message — stay inspectable on read-only connections; the form is
        // disabled and the update/remove actions are hidden below).
        if !Capability::ViewEntry.allowed(self.readonly)
            && !self
                .mode
                .intersects(KvTableMode::UPDATE | KvTableMode::REMOVE | KvTableMode::ADD)
        {
            return;
        }

        // if is add mode, clear the form
        if self.is_adding_row() {
            self.editor_form = None;
        } else {
            self.values_should_fill = true;
        }
        self.edit_row = Some(row_ix);
        self.original_values.clear();
        for (index, column) in self.columns.iter().enumerate() {
            if column.column_type != KvTableColumnType::Value {
                continue;
            }
            let value = self.projection.get_edit(row_ix, index + 1).unwrap_or_default();
            self.original_values.insert(column.name.clone(), value);
        }
        // The preview follows the main value column: the flexible one (a
        // hash's value, a member), or the first value column without one.
        let main_column = self
            .columns
            .iter()
            .position(|column| column.column_type == KvTableColumnType::Value && column.flex)
            .or_else(|| {
                self.columns
                    .iter()
                    .position(|column| column.column_type == KvTableColumnType::Value)
            });
        self.edit_element_column = main_column.map(|index| self.columns[index].name.clone());
        self.edit_element = main_column.and_then(|index| self.projection.element(row_ix, index + 1));
        self.edit_element_id = self
            .edit_element
            .as_ref()
            .map(|element| element_session_id(self.projection.key_type(), row_ix, self.projection.as_ref(), element));
        let (server_id, db, key_opt) = {
            let state = self.server_state.read(cx);
            (state.server_id().to_string(), state.db(), state.key())
        };
        let saved = match (key_opt.as_ref(), self.edit_element_id.as_ref()) {
            (Some(key), Some(el_id)) => session_element_view_as(
                cx,
                self.server_state.entity_id(),
                &server_id,
                db,
                key.as_str(),
                el_id.as_ref(),
            ),
            _ => None,
        };
        let rule_fmt = key_opt
            .as_deref()
            .and_then(|key| ViewAsRuleManager::match_format(&server_id, key));
        let view_as = saved.or(rule_fmt).unwrap_or(DecodeFormat::Auto);
        self.edit_element_view_as_override = saved;
        self.edit_element_view_as = view_as;
        self.element_view_as_dirty = self.element_view_as_select.read(cx).selected_value().copied() != Some(view_as);

        self.refresh_element_detail(&server_id, key_opt.as_deref().unwrap_or(""), false, cx);
        self.editor_form = None;
        self.values_modified = false;
    }

    pub(super) fn refresh_element_detail(
        &mut self,
        server_id: &str,
        key: &str,
        from_view_as_change: bool,
        cx: &mut Context<Self>,
    ) {
        self.edit_decode_seq = self.edit_decode_seq.wrapping_add(1);
        self.edit_decode_task = None;

        let (max_truncate_length, json_view) = {
            let store = cx.global::<ZedisGlobalStore>().read(cx);
            (store.max_truncate_length(), store.json_view())
        };
        let Some(element) = self.edit_element.clone() else {
            self.edit_element_json = false;
            self.edit_element_detail = None;
            self.preview = opening_preview(false, false, json_view);
            self.json_tree_stale = true;
            return;
        };

        let allow_script = matches!(
            self.projection.key_type(),
            KeyType::Hash | KeyType::List | KeyType::Set | KeyType::Zset
        );
        let view_as = self.edit_element_view_as;
        let view_as_override = self.edit_element_view_as_override;
        let use_background = (view_as == DecodeFormat::Auto && allow_script && has_script_viewer(server_id, key))
            || element.raw().len() > PREVIEW_BINARY_MAX_BYTES;

        if !use_background {
            let detail = element.decode_detail(server_id, key, view_as_override, allow_script, max_truncate_length);
            self.apply_decoded_detail(&element, detail, from_view_as_change, json_view);
            return;
        }

        let placeholder_format = if view_as == DecodeFormat::Auto && allow_script && has_script_viewer(server_id, key) {
            DataFormat::Script
        } else {
            element.format()
        };
        let placeholder = DecodedView {
            format: placeholder_format,
            text: Some(i18n_common(cx, "loading")),
            ..Default::default()
        };
        self.apply_decoded_detail(&element, placeholder, from_view_as_change, json_view);

        let seq = self.edit_decode_seq;
        let server_id = server_id.to_string();
        let key = key.to_string();
        self.edit_decode_task = Some(cx.spawn(async move |this, cx| {
            let detail = cx
                .background_spawn(async move {
                    element.decode_detail(&server_id, &key, view_as_override, allow_script, max_truncate_length)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.edit_decode_seq != seq {
                    return;
                }
                let Some(current) = this.edit_element.clone() else {
                    return;
                };
                let json_view = cx.global::<ZedisGlobalStore>().read(cx).json_view();
                this.apply_decoded_detail(&current, detail, from_view_as_change, json_view);
                cx.notify();
            });
        }));
    }

    fn apply_decoded_detail(
        &mut self,
        element: &KvElement,
        detail: DecodedView,
        from_view_as_change: bool,
        json_view: JsonView,
    ) {
        let has_override = self.edit_element_view_as != DecodeFormat::Auto;
        let decodable = detail.view_as_error.is_none()
            && (element.is_decoded()
                || element.format() == DataFormat::Json
                || detail.format == DataFormat::Script
                || detail.format == DataFormat::Protobuf
                || detail.is_image()
                || (has_override && (detail.text.is_some() || detail.is_image() || detail.decoded_bytes.is_some())));
        self.edit_element_json = detail.is_json;
        self.preview = if detail.view_as_error.is_some() {
            PreviewMode::Hex
        } else if from_view_as_change && has_override {
            if self.edit_element_json && json_view == JsonView::Tree {
                PreviewMode::Tree
            } else {
                PreviewMode::Decoded
            }
        } else {
            opening_preview(decodable, self.edit_element_json, json_view)
        };
        self.edit_element_detail = Some(detail);
        self.json_tree_stale = true;
    }

    /// Updates the session-scoped `"View as"` override for the selected collection element.
    pub(super) fn set_element_view_as(&mut self, format: DecodeFormat, cx: &mut Context<Self>) {
        if self.edit_element_view_as == format {
            return;
        }
        let (server_id, db, key_opt) = {
            let state = self.server_state.read(cx);
            (state.server_id().to_string(), state.db(), state.key())
        };
        let rule_fmt = key_opt
            .as_deref()
            .and_then(|key| ViewAsRuleManager::match_format(&server_id, key));
        let override_opt = if rule_fmt == Some(format) || (rule_fmt.is_none() && format == DecodeFormat::Auto) {
            None
        } else {
            Some(format)
        };
        self.edit_element_view_as_override = override_opt;
        self.edit_element_view_as = format;
        self.element_view_as_dirty = self.element_view_as_select.read(cx).selected_value().copied() != Some(format);

        if let (Some(key), Some(el_id)) = (key_opt.as_ref(), self.edit_element_id.as_ref()) {
            set_session_element_view_as(
                cx,
                self.server_state.entity_id(),
                &server_id,
                db,
                key.as_str(),
                el_id.as_ref(),
                override_opt,
            );
        }

        self.refresh_element_detail(&server_id, key_opt.as_deref().unwrap_or(""), true, cx);
        cx.notify();
    }

    /// The element whose detail section should render (`None` only when adding).
    fn inspected_element(&self) -> Option<&KvElement> {
        self.edit_element
            .as_ref()
            .filter(|_| self.edit_row.is_some_and(|row| row != usize::MAX))
    }

    /// The element whose decoding warrants the 220px preview box. Plain text
    /// without a script match or `"View as"` override shows only a compact
    /// `"View as"` strip above the edit form.
    fn previewed_element(&self) -> Option<&KvElement> {
        self.inspected_element().filter(|element| {
            element.format() != DataFormat::Text
                || self.edit_element_view_as != DecodeFormat::Auto
                || self.edit_element_detail.as_ref().is_some_and(|d| {
                    matches!(d.format, DataFormat::Script | DataFormat::Protobuf) || d.viewer_failure.is_some()
                })
        })
    }

    /// Switch the preview's rendering. Entering the tree marks it stale, so
    /// it is rebuilt from the form's current text rather than from whatever
    /// it showed last.
    pub(super) fn set_preview(&mut self, mode: PreviewMode, cx: &mut Context<Self>) {
        if self.preview == mode {
            return;
        }
        self.preview = mode;
        if mode == PreviewMode::Tree {
            self.json_tree_stale = true;
        }
        cx.notify();
    }

    /// Hand the tree its document. A JSON element's tree follows the form —
    /// unsaved edits show, and an operation starts from what the user typed
    /// — while a decoded element's tree is the decoding, read-only.
    fn sync_json_tree(&mut self, cx: &mut Context<Self>) {
        self.json_tree_stale = false;
        let Some(element) = self.edit_element.clone() else {
            return;
        };
        let max_truncate_length = cx.global::<ZedisGlobalStore>().read(cx).max_truncate_length();
        let detail_override = self.edit_element_view_as != DecodeFormat::Auto
            || self
                .edit_element_detail
                .as_ref()
                .is_some_and(|d| matches!(d.format, DataFormat::Script | DataFormat::Protobuf));
        if detail_override {
            let doc = self.edit_element_detail.as_ref().and_then(|d| d.json_doc.clone());
            self.json_tree
                .update(cx, |tree, cx| tree.set_document(doc, JsonTreeTarget::Local, false, cx));
            return;
        }
        // A number a double cannot hold would be rewritten by any edit to
        // the document, which the tree re-serializes whole: read-only then.
        let (doc, exact) = match (element.format(), &self.editor_form, &self.edit_element_column) {
            (DataFormat::Json, Some(form), Some(column)) => {
                let text = form.read(cx).get_field_value(column, cx);
                (
                    serde_json::from_str::<Value>(text.as_ref()).ok(),
                    numbers_survive_round_trip(text.as_ref()),
                )
            }
            _ => (
                element_json_document(&element, max_truncate_length),
                numbers_survive_round_trip(element.edit_text().as_ref()),
            ),
        };
        let editable = exact
            && tree_editable(
                element.format(),
                self.is_adding_row(),
                self.readonly,
                self.projection.spec().readonly_on_edit,
            );
        self.json_tree.update(cx, |tree, cx| {
            tree.set_document(doc, JsonTreeTarget::Local, editable, cx)
        });
    }

    /// A tree operation rewrote the document: the form's value field takes
    /// the new text, so Save writes it like any typed edit.
    pub(super) fn apply_tree_edit(&mut self, text: SharedString, cx: &mut Context<Self>) {
        let (Some(form), Some(column)) = (&self.editor_form, &self.edit_element_column) else {
            return;
        };
        let column = column.clone();
        form.update(cx, |form, cx| {
            form.schedule_field_update(column, text);
            cx.notify();
        });
        cx.notify();
    }

    fn preview_hex_bytes_per_row(&self, window: &Window, cx: &App) -> usize {
        let pane_width = self
            .pane_width
            .get()
            .or_else(|| cx.global::<ZedisGlobalStore>().read(cx).content_width())
            .unwrap_or_else(|| window.viewport_size().width * 0.5)
            .as_f32();
        let panel_width = entry_panel_split(pane_width, self.panel_width.map(|w| w.as_f32()))
            .map(|split| split.panel)
            .unwrap_or(pane_width);
        let mono_px = cx.theme().mono_font_size.as_f32().max(1.0);
        if panel_width >= 76.0 * mono_px * PREVIEW_HEX_CHAR_WIDTH_RATIO + 40.0 {
            16
        } else {
            8
        }
    }

    /// Lazily create and synchronize the shared read-only preview editor so
    /// users can select and copy decoded/hex text without `.disabled(true)` dimming.
    fn sync_preview_editor(
        &mut self,
        text: SharedString,
        soft_wrap: bool,
        json_highlight: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Entity<gpui_kit::component::input::EditorState> {
        let editor = match &mut self.preview_editor {
            Some(existing) => existing,
            slot @ None => {
                let created = ReadonlyPreviewEditor::new_inspector(soft_wrap, json_highlight, window, cx);
                slot.insert(created)
            }
        };
        editor.sync(text, soft_wrap, json_highlight, window, cx);
        editor.editor().clone()
    }

    /// The decoded rendering, the JSON tree, or the hex of the open row's
    /// element, above the form that edits its bytes.
    fn render_element_preview(
        &mut self,
        element: &KvElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let yellow = theme.yellow;
        let detail = self.edit_element_detail.clone().unwrap_or_else(|| DecodedView {
            format: element.format(),
            ..Default::default()
        });
        let has_override = self.edit_element_view_as != DecodeFormat::Auto;
        let decodable = detail.view_as_error.is_none()
            && (element.is_decoded()
                || element.format() == DataFormat::Json
                || detail.format == DataFormat::Script
                || detail.format == DataFormat::Protobuf
                || detail.is_image()
                || (has_override && (detail.text.is_some() || detail.is_image() || detail.decoded_bytes.is_some())));
        let modes = if detail.view_as_error.is_some() {
            vec![PreviewMode::Hex]
        } else {
            preview_modes(decodable, detail.is_json, element.is_binary())
        };
        let mode = if modes.contains(&self.preview) {
            self.preview
        } else {
            modes[0]
        };
        let stored_json = !has_override
            && !matches!(detail.format, DataFormat::Script | DataFormat::Protobuf)
            && element.format() == DataFormat::Json;
        let skip_duplicate_text_preview = stored_json
            && mode == PreviewMode::Decoded
            && detail.view_as_error.is_none()
            && detail.viewer_failure.is_none();
        let label_for = |mode: PreviewMode| -> SharedString {
            match mode {
                PreviewMode::Decoded if stored_json => i18n_editor(cx, "json_view_text"),
                PreviewMode::Decoded => i18n_kv_table(cx, "preview_decoded"),
                PreviewMode::Tree => i18n_editor(cx, "json_view_tree"),
                PreviewMode::Text => i18n_editor(cx, "json_view_text"),
                PreviewMode::Hex => i18n_kv_table(cx, "preview_hex"),
            }
        };
        let switch = modes.iter().fold(
            ButtonGroup::new("kv-preview-mode").compact().xsmall().outline(),
            |group, candidate| {
                group.child(
                    Button::new(candidate.id())
                        .label(label_for(*candidate))
                        .selected(*candidate == mode),
                )
            },
        );
        let body = (!skip_duplicate_text_preview)
            .then(|| self.render_element_preview_body(element, &detail, mode, window, cx));
        let copy_value: SharedString = detail.text.clone().unwrap_or_else(|| element.edit_text());
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let format_label: SharedString = if has_override {
            let fmt_name = if detail.view_as_error.is_some() {
                self.edit_element_view_as.label()
            } else {
                detail.mime.as_deref().unwrap_or(detail.format.as_str())
            };
            t!("kv_table.view_as_format", format = fmt_name, locale = &locale)
                .to_string()
                .into()
        } else {
            let fmt_name = detail.mime.as_deref().unwrap_or(detail.format.as_str());
            t!("kv_table.preview_format", format = fmt_name, locale = &locale)
                .to_string()
                .into()
        };
        let extra_height =
            if detail.view_as_error.is_some() || detail.viewer_failure.is_some() || detail.vector_stats.is_some() {
                40.0
            } else {
                0.0
            };
        let rule_ctx = build_view_as_rule_context(
            &self.server_state,
            self.edit_element_id.clone(),
            self.edit_element_view_as,
            Some(detail.format),
            cx,
        );
        let view_as_picker = render_view_as_controls(
            "kv-view-as-select",
            "kv-view-as-rules",
            &self.element_view_as_select,
            rule_ctx,
            true,
            cx,
        );
        let container = v_flex().w_full().mb_2().gap_1();
        let container = if body.is_some() {
            container.h(px(PREVIEW_HEIGHT + extra_height))
        } else {
            container
        };
        container
            .child(
                h_flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(Label::new(format_label).text_xs().text_color(muted))
                    .when(element.is_binary() && !has_override, |this| {
                        this.child(
                            Label::new(i18n_kv_table(cx, "binary_hex_hint"))
                                .text_xs()
                                .text_color(yellow),
                        )
                    })
                    .child(view_as_picker)
                    .child(copy_inspector_button(copy_value, cx))
                    .child(div().flex_1())
                    .when(modes.len() > 1, |this| {
                        this.child(
                            switch.on_click(cx.listener(move |this, clicks: &Vec<usize>, _window, cx| {
                                if let Some(mode) = clicks.first().and_then(|ix| modes.get(*ix)) {
                                    this.set_preview(*mode, cx);
                                }
                            })),
                        )
                    }),
            )
            .when_some(detail.view_as_error.clone(), |this, reason| {
                let message = view_as_error_text(self.edit_element_view_as, &reason, cx);
                this.child(Alert::error("kv-view-as-error", message).small())
            })
            .when_some(detail.viewer_failure.clone(), |this, failure| {
                let title_key = match failure.kind {
                    ViewerKind::Proto => "editor.proto_failed_title",
                    ViewerKind::Script => "editor.script_failed_title",
                };
                let title: SharedString = t!(title_key, name = failure.rule.as_ref(), locale = &locale)
                    .to_string()
                    .into();
                this.child(Alert::warning("kv-script-failed", failure.error).small().title(title))
            })
            .when_some(detail.vector_stats, |this, stats| {
                let summary = vector_stats_text(&stats, cx);
                this.child(
                    Label::new(summary)
                        .text_xs()
                        .text_color(muted)
                        .font_family(get_mono_font_family()),
                )
            })
            .children(body)
    }

    fn render_element_view_as_strip(&self, element: &KvElement, cx: &Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let format_label: SharedString = t!(
            "kv_table.preview_format",
            format = element.format().as_str(),
            locale = &locale
        )
        .to_string()
        .into();
        let rule_ctx = build_view_as_rule_context(
            &self.server_state,
            self.edit_element_id.clone(),
            self.edit_element_view_as,
            Some(element.format()),
            cx,
        );
        h_flex()
            .w_full()
            .mb_2()
            .items_center()
            .flex_wrap()
            .gap_2()
            .child(Label::new(format_label).text_xs().text_color(muted))
            .child(copy_inspector_button(element.edit_text(), cx))
            .child(div().flex_1())
            .child(render_view_as_controls(
                "kv-view-as-select",
                "kv-view-as-rules",
                &self.element_view_as_select,
                rule_ctx,
                true,
                cx,
            ))
    }

    fn render_element_preview_body(
        &mut self,
        element: &KvElement,
        detail: &DecodedView,
        mode: PreviewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let border_color = theme.border;
        let radius = theme.radius;
        if mode == PreviewMode::Tree {
            return v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .border_1()
                .border_color(border_color)
                .rounded(radius)
                .child(self.json_tree.clone())
                .into_any_element();
        }
        if mode == PreviewMode::Decoded && detail.is_image() {
            let raw_img = detail
                .decoded_bytes
                .as_deref()
                .unwrap_or_else(|| element.raw().as_ref());
            if let Some(image_box) = render_decoded_image_box(detail.format, raw_img, true, cx) {
                return image_box;
            }
        }
        let (text, soft_wrap, json_highlight): (SharedString, bool, bool) = match mode {
            PreviewMode::Hex => {
                let raw = element.raw();
                let shown = &raw[..raw.len().min(PREVIEW_BINARY_MAX_BYTES)];
                let mut dump = bytes_to_hex_dump(shown, self.preview_hex_bytes_per_row(window, cx));
                if shown.len() < raw.len() {
                    dump.push_str("\n…");
                }
                (dump.into(), false, false)
            }
            PreviewMode::Text => {
                let text: SharedString = bytes_to_readable_preview(element.raw(), PREVIEW_BINARY_MAX_BYTES).into();
                let wrap = soft_wrap_fits(text.len());
                (text, wrap, false)
            }
            PreviewMode::Decoded => {
                if let Some(decoded_text) = detail.text.clone() {
                    let wrap = soft_wrap_fits(decoded_text.len());
                    (decoded_text, wrap, detail.is_json)
                } else if let Some(decoded_bytes) = detail.decoded_bytes.as_ref() {
                    let shown = &decoded_bytes[..decoded_bytes.len().min(PREVIEW_BINARY_MAX_BYTES)];
                    let mut dump = bytes_to_hex_dump(shown, self.preview_hex_bytes_per_row(window, cx));
                    if shown.len() < decoded_bytes.len() {
                        dump.push_str("\n…");
                    }
                    (dump.into(), false, false)
                } else {
                    let text = element.edit_text();
                    let wrap = soft_wrap_fits(text.len());
                    (text, wrap, detail.is_json)
                }
            }
            PreviewMode::Tree => (SharedString::default(), false, false),
        };
        let editor = self.sync_preview_editor(text, soft_wrap, json_highlight, window, cx);
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .border_1()
            .border_color(border_color)
            .rounded(radius)
            .overflow_hidden()
            .child(
                Editor::new(&editor)
                    .h_full()
                    .w_full()
                    .bordered(false)
                    .appearance(false)
                    .p_0()
                    .font_family(get_mono_font_family()),
            )
            .into_any_element()
    }

    pub(super) fn enhance_handle_add_or_update_value(
        &mut self,
        data: IndexMap<SharedString, SharedString>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(row_ix) = self.edit_row else {
            return false;
        };

        // Check if the operation is allowed based on mode
        if row_ix == usize::MAX {
            // Adding new row
            if !self.mode.contains(KvTableMode::ADD) {
                return false;
            }
        } else {
            // Updating existing row
            if !self.mode.contains(KvTableMode::UPDATE) {
                return false;
            }
        }

        if row_ix == usize::MAX {
            let mut static_field_names = Vec::with_capacity(self.columns.len() + 1);
            if self.projection.key_type() == KeyType::List {
                static_field_names.push("position".into());
            }
            for column in &self.columns {
                if column.column_type == KvTableColumnType::Value {
                    static_field_names.push(column.name.clone());
                }
            }
            let batches = build_kv_add_batches(
                self.projection.key_type(),
                self.projection.spec().include_field_names,
                &static_field_names,
                &data,
            );
            if !self.dispatch_add_values(batches, cx) {
                return false;
            }
        } else {
            let mut values = Vec::with_capacity(data.len());
            let include_field_names = self.projection.spec().include_field_names;
            for (name, value) in data {
                if include_field_names {
                    values.push(name);
                }
                values.push(value);
            }
            if !self.dispatch_update_value(row_ix, values, cx) {
                return false;
            }
        }
        self.editor_form = None;
        self.edit_row = None;
        true
    }

    /// The entry panel: the decoded preview, when the element has one, above
    /// the edit form, which fills what is left.
    pub(super) fn enhance_render_edit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form = self.edit_form(window, cx);
        // The form exists now, so a stale tree can read its text.
        if self.preview == PreviewMode::Tree && self.json_tree_stale && self.previewed_element().is_some() {
            self.sync_json_tree(cx);
        }
        let preview = if let Some(element) = self.previewed_element().cloned() {
            Some(self.render_element_preview(&element, window, cx).into_any_element())
        } else {
            self.inspected_element()
                .map(|element| self.render_element_view_as_strip(element, cx).into_any_element())
        };
        v_flex()
            .size_full()
            .children(preview)
            .child(v_flex().flex_1().min_h_0().w_full().child(form))
    }

    fn edit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<ZedisForm> {
        if let Some(form) = &self.editor_form {
            if std::mem::take(&mut self.values_should_fill) {
                let original_values = &self.original_values;
                form.update(cx, move |form, cx| {
                    form.reset_form(original_values, window, cx);
                });
            }
            return form.clone();
        }
        let mut fields = Vec::with_capacity(4);
        let is_adding = self.is_adding_row();
        // A fixed-height editor (a column that is not the flexible one)
        // scales with the font; the flexible column takes whatever height
        // the form has left, so nothing is computed for it.
        let font_scale = window.rem_size().as_f32() / 14.0;
        let spec = self.projection.spec();
        if is_adding && self.projection.key_type() == KeyType::List {
            fields.push(
                ZedisFormField::new("position", i18n_list_editor(cx, "position"))
                    .field_type(ZedisFormFieldType::RadioGroup)
                    .options(vec!["RPUSH".into(), "LPUSH".into()]),
            );
        }

        let mut first = true;
        let readonly_on_edit =
            !is_adding && (!Capability::MutateContainer.allowed(self.readonly) || spec.readonly_on_edit);
        let pair_companion = is_adding
            .then(|| {
                if !matches!(self.projection.key_type(), KeyType::Hash | KeyType::Zset) {
                    return None;
                }
                self.columns
                    .iter()
                    .filter(|c| c.column_type == KvTableColumnType::Value)
                    .nth(1)
                    .map(|c| c.name.clone())
            })
            .flatten();
        for column in self.columns.iter() {
            if column.column_type != KvTableColumnType::Value {
                continue;
            }
            let value = self.original_values.get(&column.name);
            if readonly_on_edit && value.map(|item| item.is_empty()).unwrap_or(true) {
                continue;
            }
            let mut field =
                ZedisFormField::new(column.name.clone(), column.name.clone()).font_family(get_mono_font_family());
            if spec.fields_required && !column.optional {
                field = field.required();
            }
            if first {
                let single_paste = is_adding && matches!(self.projection.key_type(), KeyType::List | KeyType::Set);
                field = field
                    .focus()
                    .when_some(pair_companion.clone(), |this, companion| {
                        this.paste_pair_with(companion)
                    })
                    .when(single_paste, |this| this.paste_single_lines());
                first = false;
            }
            if !is_adding && column.flex {
                field = field.fill();
            }
            if column.verbatim {
                field = field.verbatim();
            }
            if let Some(placeholder) = column.placeholder.clone() {
                field = field.placeholder(placeholder);
            }
            if let Some(field_type) = column.field_type.clone() {
                let resolved_type = if is_adding && field_type == ZedisFormFieldType::Editor {
                    ZedisFormFieldType::AutoGrow(2, 6)
                } else {
                    if field_type == ZedisFormFieldType::Editor && !column.flex {
                        field = field.h(px(150. * font_scale));
                    }
                    field_type
                };
                field = field.field_type(resolved_type);
            }

            if !is_adding && let Some(value) = value {
                field = field.default_value(value.clone());
            }
            fields.push(field);
        }
        // When adding to a Hash with per-field TTL enabled, place the optional
        // TTL input at the top so the static Field/Value pair sits directly
        // above any dynamic (`+`) Field/Value rows.
        if is_adding
            && self.projection.key_type() == KeyType::Hash
            && self.columns.last().is_some_and(|col| col.optional)
            && let Some(ttl_field) = fields.pop()
        {
            fields.insert(0, ttl_field);
        }
        // When adding to a Stream on Redis 8.6+, offer optional IDMP / IDMPAUTO
        // fields right after Entry ID.
        if is_adding
            && self.projection.key_type() == KeyType::Stream
            && self.server_state.read(cx).supports(floors::STREAM_IDMP)
        {
            append_stream_idmp_fields(&mut fields, cx);
        }
        let submit_entity = cx.entity().clone();
        let cancel_entity = submit_entity.clone();
        let remove_entity = submit_entity.clone();
        let on_cancel = move |_window: &mut Window, cx: &mut Context<ZedisForm>| {
            cancel_entity.update(cx, |this, _| {
                this.edit_row = None;
            });
            true
        };
        let on_submit =
            move |values: IndexMap<SharedString, SharedString>, _window: &mut Window, cx: &mut Context<ZedisForm>| {
                submit_entity.update(cx, |this, cx| this.enhance_handle_add_or_update_value(values, cx))
            };
        let can_remove = self.mode.contains(KvTableMode::REMOVE);
        let can_update = self.mode.contains(KvTableMode::UPDATE);
        let key_type = self.projection.key_type();
        // When editing an existing row with a flexible column, the form fills
        // the panel and that column takes the rest; when adding row(s) or
        // viewing a stream entry, keep the scrolling grid so multiple added
        // rows stay compact and scrollable.
        let fills_panel = !is_adding
            && self
                .columns
                .iter()
                .any(|column| column.column_type == KvTableColumnType::Value && column.flex);
        let form_opts = ZedisFormOptions::new(fields)
            .when(fills_panel, |this| this.fill_height())
            .when(readonly_on_edit, |this| this.read_only())
            .on_cancel(on_cancel)
            .cancel_label(i18n_common(cx, "cancel"))
            .when(is_adding || can_update, |this| {
                this.on_submit(on_submit)
                    .when_some(hot_key_label("save"), |this, shortcut| this.confirm_tooltip(shortcut))
            })
            .when_else(
                is_adding,
                |this| this.confirm_label(i18n_common(cx, "save")),
                |this| this.confirm_label(i18n_common(cx, "update")),
            )
            .when(!is_adding && can_remove, |this| {
                let remove_label = i18n_common(cx, "remove");
                this.foot_actions(move |_window, _cx| {
                    vec![
                        Button::new("remove-edit-btn")
                            .danger()
                            .small()
                            .icon(IconName::FileXCorner)
                            .label(remove_label.clone())
                            .on_click({
                                let remove_entity = remove_entity.clone();
                                move |_, window, cx| {
                                    remove_entity.update(cx, |this, cx| {
                                        this.handle_remove_row(window, cx);
                                    });
                                }
                            }),
                    ]
                })
            })
            .when(!readonly_on_edit && spec.support_add_fields, |this| {
                this.support_add_fields()
                    .add_button_label(i18n_common(cx, "add_element"))
                    .add_button_tooltip(i18n_common(cx, "add_element"))
                    .remove_button_tooltip(i18n_common(cx, "remove_tooltip"))
            })
            .when(is_adding && !readonly_on_edit && key_type == KeyType::List, |this| {
                this.support_add_single_fields(i18n_common(cx, "value_placeholder"), 0)
                    .add_button_label(i18n_common(cx, "add_element"))
                    .add_button_tooltip(i18n_common(cx, "add_element"))
                    .remove_button_tooltip(i18n_common(cx, "remove_tooltip"))
            })
            .when(is_adding && !readonly_on_edit && key_type == KeyType::Set, |this| {
                this.support_add_single_fields(i18n_common(cx, "member_placeholder"), 0)
                    .add_button_label(i18n_common(cx, "add_element"))
                    .add_button_tooltip(i18n_common(cx, "add_element"))
                    .remove_button_tooltip(i18n_common(cx, "remove_tooltip"))
            })
            .when(is_adding && !readonly_on_edit && key_type == KeyType::Zset, |this| {
                this.support_add_pair_fields(
                    i18n_common(cx, "member_placeholder"),
                    i18n_common(cx, "score_placeholder"),
                    0,
                )
                .add_button_label(i18n_common(cx, "add_element"))
                .add_button_tooltip(i18n_common(cx, "add_element"))
                .remove_button_tooltip(i18n_common(cx, "remove_tooltip"))
            })
            .when(is_adding && !readonly_on_edit && key_type == KeyType::Hash, |this| {
                this.support_add_pair_fields(
                    i18n_common(cx, "field_placeholder"),
                    i18n_common(cx, "value_placeholder"),
                    0,
                )
                .add_button_label(i18n_common(cx, "add_element"))
                .add_button_tooltip(i18n_common(cx, "add_element"))
                .remove_button_tooltip(i18n_common(cx, "remove_tooltip"))
            });

        let form = cx.new(|cx| ZedisForm::new("kv-table-edit-form", form_opts, window, cx));
        self.editor_form = Some(form.clone());
        self.values_should_fill = false;
        form
    }
}

fn append_stream_idmp_fields(fields: &mut Vec<ZedisFormField>, cx: &App) {
    let idmp_fields = [
        ZedisFormField::new(STREAM_IDMP_MODE_FIELD, i18n_stream_editor(cx, "idmp_mode"))
            .field_type(ZedisFormFieldType::RadioGroup)
            .options(vec![
                i18n_stream_editor(cx, "idmp_mode_none"),
                "IDMPAUTO".into(),
                "IDMP".into(),
            ]),
        ZedisFormField::new(STREAM_IDMP_PRODUCER_FIELD, i18n_stream_editor(cx, "idmp_producer_id"))
            .placeholder(i18n_stream_editor(cx, "idmp_producer_placeholder"))
            .font_family(get_mono_font_family())
            .visible_on(STREAM_IDMP_MODE_FIELD, &[1, 2])
            .required(),
        ZedisFormField::new(STREAM_IDMP_IID_FIELD, i18n_stream_editor(cx, "idmp_iid"))
            .placeholder(i18n_stream_editor(cx, "idmp_iid_placeholder"))
            .font_family(get_mono_font_family())
            .visible_on(STREAM_IDMP_MODE_FIELD, &[2])
            .required(),
    ];
    let insert_at = usize::from(!fields.is_empty());
    fields.splice(insert_at..insert_at, idmp_fields);
}

fn copy_inspector_button(value: SharedString, cx: &App) -> Button {
    let copied_message = i18n_common(cx, "copied_to_clipboard");
    Button::new("kv-inspector-copy")
        .ghost()
        .xsmall()
        .icon(IconName::Copy)
        .tooltip(i18n_common(cx, "copy"))
        .on_click(move |_, window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()));
            window.push_notification(Notification::info(copied_message.clone()), cx);
        })
}

pub(super) fn build_kv_add_batches(
    key_type: KeyType,
    include_field_names: bool,
    static_field_names: &[SharedString],
    data: &IndexMap<SharedString, SharedString>,
) -> Vec<Vec<SharedString>> {
    if include_field_names {
        let mut values = Vec::with_capacity(data.len() * 2);
        for (name, value) in data {
            values.push(decode_extra_pair_key(name.as_ref()));
            values.push(value.clone());
        }
        return vec![values];
    }

    let primary: Vec<SharedString> = static_field_names
        .iter()
        .filter_map(|name| data.get(name).cloned())
        .collect();
    let mut batches = vec![primary];
    let static_refs: Vec<&str> = static_field_names.iter().map(|s| s.as_ref()).collect();

    match key_type {
        KeyType::List => {
            // One push for the whole block, so the rows stay in the order
            // they were entered. A push per row is a separate task, and
            // `LPUSH` of each row also reverses the block. The first batch
            // is already `[position, value]`.
            let mut row = batches.remove(0);
            for extra in extra_single_rows(data) {
                if !extra.is_empty() {
                    row.push(extra);
                }
            }
            return vec![row];
        }
        KeyType::Set => {
            for extra in extra_single_rows(data) {
                if !extra.is_empty() {
                    batches.push(vec![extra]);
                }
            }
        }
        KeyType::Zset => {
            for (member, score) in extra_pair_rows(data, &static_refs) {
                if !member.is_empty() {
                    let score_val = if score.trim().is_empty() {
                        "0".into()
                    } else {
                        score.trim().to_string().into()
                    };
                    batches.push(vec![member, score_val]);
                }
            }
        }
        KeyType::Hash => {
            let ttl = static_field_names
                .get(2)
                .and_then(|ttl_name| data.get(ttl_name))
                .cloned()
                .unwrap_or_default();
            for (field, value) in extra_pair_rows(data, &static_refs) {
                if !field.is_empty() {
                    batches.push(vec![field, value, ttl.clone()]);
                }
            }
        }
        _ => {}
    }

    batches
}

fn element_session_id(
    key_type: KeyType,
    row_ix: usize,
    projection: &CollectionProjection,
    element: &KvElement,
) -> SharedString {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in element.raw().as_ref() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    match key_type {
        KeyType::Hash | KeyType::Stream => {
            let field = projection.get_edit(row_ix, PRIMARY_COL_IX).unwrap_or_default();
            format!("{}:{field}:{hash:016x}", key_type.as_str()).into()
        }
        _ => format!("{}:{row_ix}:{hash:016x}", key_type.as_str()).into(),
    }
}
