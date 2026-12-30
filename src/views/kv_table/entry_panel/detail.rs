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

//! Element decoding, preview-mode switching (Decoded / JSON Tree / Text / Hex),
//! and read-only inspector rendering for [`ZedisKvTable`].

use super::super::*;
use gpui::ClipboardItem;
use gpui_kit::component::notification::Notification;

/// The entry panel's decoded preview: what a MessagePack / gzip / JSON
/// element decodes to, above the form that edits its bytes.
pub(in crate::views::kv_table) const KV_BINARY_HEX_HINT_ID: &str = "kv-binary-hex-hint";
const PREVIEW_HEIGHT: f32 = 220.0;
/// Cap on binary bytes formatted into the side panel's Hex dump or Text preview.
const PREVIEW_BINARY_MAX_BYTES: usize = 64 * 1024;
/// Conservative monospace glyph advance factor (matches `bytes_editor.rs`).
const PREVIEW_HEX_CHAR_WIDTH_RATIO: f32 = 0.64;

/// Which rendering of the open row's element the preview shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(in crate::views::kv_table) enum PreviewMode {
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
pub(in crate::views::kv_table) fn preview_modes(decodable: bool, json_shaped: bool, binary: bool) -> Vec<PreviewMode> {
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
pub(in crate::views::kv_table) fn opening_preview(decodable: bool, json_shaped: bool, view: JsonView) -> PreviewMode {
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
pub(in crate::views::kv_table) fn tree_editable(
    format: DataFormat,
    adding: bool,
    readonly: bool,
    readonly_on_edit: bool,
) -> bool {
    format == DataFormat::Json && !adding && !readonly_on_edit && Capability::MutateContainer.allowed(readonly)
}

/// The JSON document behind the element's preview: the stored text when the
/// bytes are JSON, otherwise what they decode to. `None` when neither
/// parses — a decoding clipped by `max_truncate_length` included, so a tree
/// is never built from a truncated payload.
pub(in crate::views::kv_table) fn element_json_document(
    element: &KvElement,
    max_truncate_length: usize,
) -> Option<Value> {
    match element.format() {
        DataFormat::Json => serde_json::from_str(element.edit_text().as_ref()).ok(),
        _ if element.is_decoded() => element.decode_detail("", "", None, false, max_truncate_length).json_doc,
        _ => None,
    }
}

fn is_detail_decodable(element: &KvElement, detail: &DecodedView, has_override: bool) -> bool {
    detail.view_as_error.is_none()
        && (element.is_decoded()
            || element.format() == DataFormat::Json
            || detail.is_custom_viewer()
            || detail.is_image()
            || (has_override && (detail.text.is_some() || detail.is_image() || detail.decoded_bytes.is_some())))
}

impl ZedisKvTable {
    pub(in crate::views::kv_table) fn refresh_element_detail(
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
            self.apply_decoded_detail(&element, detail, from_view_as_change, json_view, cx);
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
        self.apply_decoded_detail(&element, placeholder, from_view_as_change, json_view, cx);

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
                this.apply_decoded_detail(&current, detail, from_view_as_change, json_view, cx);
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
        cx: &mut Context<Self>,
    ) {
        let has_override = self.edit_element_view_as != DecodeFormat::Auto;
        let decodable = is_detail_decodable(element, &detail, has_override);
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
        let prev_decoded = self
            .edit_element_detail
            .as_ref()
            .and_then(DecodedView::decoded_edit_text)
            .cloned();
        let can_write_form = self.mode.contains(KvTableMode::UPDATE)
            && !self.projection.spec().readonly_on_edit
            && Capability::MutateContainer.allowed(self.readonly);
        let next_field_text = if let Some(decoded_text) = detail.decoded_edit_text().cloned() {
            (!self.edit_raw_mode
                && self
                    .editor_form
                    .as_ref()
                    .zip(self.edit_element_column.as_ref())
                    .is_some_and(|(form, col)| form.read(cx).get_field_value(col, cx) == element.raw_edit_text()))
            .then_some(decoded_text)
        } else {
            let restore_raw = (!self.edit_raw_mode
                && prev_decoded.is_some_and(|prev| {
                    self.editor_form
                        .as_ref()
                        .zip(self.edit_element_column.as_ref())
                        .is_some_and(|(form, col)| form.read(cx).get_field_value(col, cx) == prev)
                }))
            .then(|| element.raw_edit_text());
            self.edit_raw_mode = false;
            restore_raw
        };
        if can_write_form
            && let Some(next_text) = next_field_text
            && let (Some(form), Some(column)) = (&self.editor_form, &self.edit_element_column)
        {
            let column = column.clone();
            form.update(cx, |form, cx| {
                form.schedule_field_update(column, next_text);
                cx.notify();
            });
        }
        self.edit_element_detail = Some(detail);
        self.json_tree_stale = true;
    }

    /// Updates the session-scoped `"View as"` override for the selected collection element.
    pub(in crate::views::kv_table) fn set_element_view_as(&mut self, format: DecodeFormat, cx: &mut Context<Self>) {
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
    pub(super) fn inspected_element(&self) -> Option<&KvElement> {
        self.edit_element
            .as_ref()
            .filter(|_| self.edit_row.is_some_and(|row| row != usize::MAX))
    }

    /// The element whose decoding warrants the 220px preview box. Plain text
    /// without a script match or `"View as"` override shows only a compact
    /// `"View as"` strip above the edit form.
    pub(in crate::views::kv_table) fn previewed_element(&self) -> Option<&KvElement> {
        self.inspected_element().filter(|element| {
            element.format() != DataFormat::Text
                || self.edit_element_view_as != DecodeFormat::Auto
                || self
                    .edit_element_detail
                    .as_ref()
                    .is_some_and(|d| d.is_custom_viewer() || d.viewer_failure.is_some())
        })
    }

    /// Switch the preview's rendering. Entering the tree marks it stale, so
    /// it is rebuilt from the form's current text rather than from whatever
    /// it showed last.
    pub(in crate::views::kv_table) fn set_preview(&mut self, mode: PreviewMode, cx: &mut Context<Self>) {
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
    pub(super) fn sync_json_tree(&mut self, cx: &mut Context<Self>) {
        self.json_tree_stale = false;
        let Some(element) = self.edit_element.clone() else {
            return;
        };
        let detail_override = self.edit_element_view_as != DecodeFormat::Auto
            || self
                .edit_element_detail
                .as_ref()
                .is_some_and(DecodedView::is_custom_viewer);
        if detail_override || element.format() != DataFormat::Json {
            let doc = self
                .edit_element_detail
                .as_ref()
                .map(|d| d.json_doc.clone())
                .unwrap_or_else(|| {
                    let max_truncate_length = cx.global::<ZedisGlobalStore>().read(cx).max_truncate_length();
                    element_json_document(&element, max_truncate_length)
                });
            self.json_tree
                .update(cx, |tree, cx| tree.set_document(doc, JsonTreeTarget::Local, false, cx));
            return;
        }
        // A number a double cannot hold would be rewritten by any edit to
        // the document, which the tree re-serializes whole: read-only then.
        let (doc, exact) = match (&self.editor_form, &self.edit_element_column) {
            (Some(form), Some(column)) => {
                let text = form.read(cx).get_field_value(column, cx);
                (
                    serde_json::from_str::<Value>(text.as_ref()).ok(),
                    numbers_survive_round_trip(text.as_ref()),
                )
            }
            _ => {
                let text = element.edit_text();
                (
                    serde_json::from_str::<Value>(text.as_ref()).ok(),
                    numbers_survive_round_trip(text.as_ref()),
                )
            }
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
    pub(super) fn render_element_preview(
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
        let decodable = is_detail_decodable(element, &detail, has_override);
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
        let stored_json = !has_override && !detail.is_custom_viewer() && element.format() == DataFormat::Json;
        let skip_duplicate_text_preview = stored_json
            && mode == PreviewMode::Decoded
            && detail.view_as_error.is_none()
            && detail.viewer_failure.is_none();
        let body = (!skip_duplicate_text_preview)
            .then(|| self.render_element_preview_body(element, &detail, mode, window, cx));
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let show_binary_hex_hint = element.is_binary() && !has_override && !self.can_edit_decoded();
        let mut extra_height =
            if detail.view_as_error.is_some() || detail.viewer_failure.is_some() || detail.vector_stats.is_some() {
                40.0
            } else {
                0.0
            };
        if show_binary_hex_hint {
            extra_height += 28.0;
        }
        let header = self.render_preview_header(element, &detail, modes, mode, &locale, cx);
        let container = v_flex().w_full().mb_2().gap_1();
        let container = if body.is_some() {
            container.h(px(PREVIEW_HEIGHT + extra_height))
        } else {
            container
        };
        container
            .child(header)
            .when(show_binary_hex_hint, |this| {
                this.child(
                    div().id(KV_BINARY_HEX_HINT_ID).test_support().w_full().child(
                        Label::new(i18n_kv_table(cx, "binary_hex_hint"))
                            .text_xs()
                            .text_color(yellow)
                            .whitespace_normal(),
                    ),
                )
            })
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

    fn render_preview_header(
        &self,
        element: &KvElement,
        detail: &DecodedView,
        modes: Vec<PreviewMode>,
        mode: PreviewMode,
        locale: &str,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let has_override = self.edit_element_view_as != DecodeFormat::Auto;
        let stored_json = !has_override && !detail.is_custom_viewer() && element.format() == DataFormat::Json;
        let theme = cx.theme();
        let muted = theme.muted_foreground;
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
        let copy_value: SharedString = detail.text.clone().unwrap_or_else(|| element.edit_text());
        let format_label: SharedString = if has_override {
            let fmt_name = if detail.view_as_error.is_some() {
                self.edit_element_view_as.label()
            } else {
                detail.mime.as_deref().unwrap_or(detail.format.as_str())
            };
            t!("kv_table.view_as_format", format = fmt_name, locale = locale)
                .to_string()
                .into()
        } else {
            let fmt_name = detail.mime.as_deref().unwrap_or(detail.format.as_str());
            t!("kv_table.preview_format", format = fmt_name, locale = locale)
                .to_string()
                .into()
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
        h_flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .child(Label::new(format_label).text_xs().text_color(muted))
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
            })
    }

    pub(super) fn render_element_view_as_strip(&self, element: &KvElement, cx: &Context<Self>) -> impl IntoElement {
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
