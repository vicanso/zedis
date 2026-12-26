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

//! Inline right-pane preview for a selected value-search match: samples bounded
//! key payloads via [`sample_key_value`], decodes compressed/serialized formats
//! through `zedis_core::codec`, and renders via [`ReadonlyPreviewEditor`],
//! [`ZedisJsonTree`], or [`render_decoded_image_box`].

use super::*;
use crate::connection::SampledPayload;
use crate::helpers::bytes_to_hex_dump;
use crate::states::{
    ConfiguredViewer, DataFormat, JsonView, SOFT_WRAP_MAX_BYTES, i18n_editor, into_decoded_view, soft_wrap_fits,
};
use crate::views::JsonTreeTarget;
use crate::views::value_preview::{format_chain_badge_label, render_decoded_image_box, render_format_badge};
use bytes::Bytes;
use gpui_kit::component::{Selectable, button::ButtonGroup, input::Editor};
use serde_json::Value;
use zedis_core::codec::{DecodeFormat, decode_value};

/// Maximum bytes of a value rendered in the preview editor before truncating.
/// Matches `SOFT_WRAP_MAX_BYTES` (and the web build's highlight cap) so every
/// preview can be highlighted and wrapped without stalling a frame.
pub(super) const PREVIEW_MAX_BYTES: usize = SOFT_WRAP_MAX_BYTES;
const HEX_PREVIEW_MAX_BYTES: usize = 64 * 1024;
const HEX_BYTES_PER_ROW: usize = 16;

/// Formatted value payload ready for the preview editor, JSON tree, or image box.
#[derive(Clone, Debug)]
pub(super) struct PreviewPayload {
    pub(super) text: SharedString,
    /// Parsed JSON container when `text` is complete (never populated from a
    /// truncated payload so the tree view never renders partial JSON).
    pub(super) json_doc: Option<Value>,
    pub(super) is_json: bool,
    pub(super) format_label: Option<SharedString>,
    pub(super) image: Option<(DataFormat, Bytes)>,
}

/// State of the inline value preview for the selected match.
pub(super) enum Preview {
    Loading,
    Value(PreviewPayload),
    Error(SharedString),
}

pub(super) fn opens_as_tree(cx: &App) -> bool {
    cx.global::<ZedisGlobalStore>().read(cx).json_view() == JsonView::Tree
}

fn truncate_preview(mut text: String) -> (SharedString, bool) {
    if text.len() > PREVIEW_MAX_BYTES {
        let mut idx = PREVIEW_MAX_BYTES;
        while idx > 0 && !text.is_char_boundary(idx) {
            idx -= 1;
        }
        text.truncate(idx);
        text.push_str("\n… (truncated)");
        return (text.into(), true);
    }
    (text.into(), false)
}

fn format_hex_dump_preview(bytes: &[u8], force_truncated_suffix: bool) -> String {
    let shown = &bytes[..bytes.len().min(HEX_PREVIEW_MAX_BYTES)];
    let mut dump = bytes_to_hex_dump(shown, HEX_BYTES_PER_ROW);
    if shown.len() < bytes.len() || force_truncated_suffix {
        dump.push_str("\n… (truncated)");
    }
    dump
}

fn partial_bytes_preview(bytes: &[u8]) -> String {
    if !bytes.contains(&0) {
        match std::str::from_utf8(bytes) {
            Ok(text) => return format!("{text}\n… (truncated)"),
            Err(err) if err.error_len().is_none() => {
                let valid = std::str::from_utf8(&bytes[..err.valid_up_to()]).unwrap_or("");
                return format!("{valid}\n… (truncated)");
            }
            Err(_) => {}
        }
    }
    format_hex_dump_preview(bytes, true)
}

/// Format a bounded [`KeySample`] for the inline preview pane using
/// `zedis_core::codec::decode_value` and [`ConfiguredViewer`].
pub(super) fn prepare_sampled_preview(sample: &KeySample, server_id: &str) -> PreviewPayload {
    if !sample.exists {
        return PreviewPayload {
            text: format_key_sample_text(sample).into(),
            json_doc: None,
            is_json: false,
            format_label: None,
            image: None,
        };
    }

    match &sample.payload {
        SampledPayload::String(bytes) if !sample.partial => {
            let viewer = ConfiguredViewer {
                server_id,
                key: &sample.key,
                allow_script: true,
            };
            let view = into_decoded_view(decode_value(bytes, DecodeFormat::Auto, usize::MAX, true, &viewer));
            let format_label = format_chain_badge_label(view.format, view.mime.as_deref());
            if view.is_image() {
                let raw_img = view.decoded_bytes.unwrap_or_else(|| Bytes::copy_from_slice(bytes));
                return PreviewPayload {
                    text: SharedString::default(),
                    json_doc: None,
                    is_json: false,
                    format_label,
                    image: Some((view.format, raw_img)),
                };
            }
            if let Some(decoded_text) = view.text {
                let (text, was_truncated) = truncate_preview(decoded_text.to_string());
                return PreviewPayload {
                    text,
                    json_doc: (!was_truncated).then_some(view.json_doc).flatten(),
                    is_json: view.is_json,
                    format_label,
                    image: None,
                };
            }
            let raw_source = view.decoded_bytes.as_deref().unwrap_or(bytes);
            PreviewPayload {
                text: format_hex_dump_preview(raw_source, false).into(),
                json_doc: None,
                is_json: false,
                format_label,
                image: None,
            }
        }
        SampledPayload::String(bytes) => PreviewPayload {
            text: partial_bytes_preview(bytes).into(),
            json_doc: None,
            is_json: false,
            format_label: None,
            image: None,
        },
        SampledPayload::Json(bytes) => {
            let format_label = Some(SharedString::from("json"));
            if !sample.partial
                && let Ok(doc) = serde_json::from_slice::<Value>(bytes)
                && let Ok(pretty) = serde_json::to_string_pretty(&doc)
            {
                let (text, was_truncated) = truncate_preview(pretty);
                return PreviewPayload {
                    text,
                    json_doc: (!was_truncated).then_some(doc),
                    is_json: true,
                    format_label,
                    image: None,
                };
            }
            let text = if sample.partial {
                partial_bytes_preview(bytes).into()
            } else {
                truncate_preview(String::from_utf8_lossy(bytes).into_owned()).0
            };
            PreviewPayload {
                text,
                json_doc: None,
                is_json: false,
                format_label,
                image: None,
            }
        }
        SampledPayload::InfoPairs(_) => {
            let raw = format_key_sample_text(sample);
            let doc = serde_json::from_str::<Value>(&raw).ok();
            let is_json = doc.is_some();
            let (text, was_truncated) = truncate_preview(raw);
            PreviewPayload {
                text,
                json_doc: (!was_truncated).then_some(doc).flatten(),
                is_json,
                format_label: Some(SharedString::from("json")),
                image: None,
            }
        }
        SampledPayload::Hash(_)
        | SampledPayload::List(_)
        | SampledPayload::Set(_)
        | SampledPayload::Zset(_)
        | SampledPayload::Stream(_)
        | SampledPayload::Array(_)
        | SampledPayload::Unsupported(_) => {
            let (mut text, was_truncated) = truncate_preview(format_key_sample_text(sample));
            if sample.partial && !was_truncated {
                text = format!("{text}\n… (truncated)").into();
            }
            PreviewPayload {
                text,
                json_doc: None,
                is_json: false,
                format_label: None,
                image: None,
            }
        }
    }
}

/// Convenience helper formatting a raw UTF-8 string through [`prepare_sampled_preview`].
#[cfg(test)]
pub(super) fn prepare_preview_payload(raw: String) -> PreviewPayload {
    let bytes = raw.into_bytes();
    let len = bytes.len() as i64;
    let sample = KeySample {
        key: String::new(),
        exists: true,
        key_type: "string".to_string(),
        ttl_seconds: None,
        memory_bytes: None,
        encoding: None,
        length: Some(len),
        partial: false,
        payload: SampledPayload::String(bytes),
    };
    prepare_sampled_preview(&sample, "")
}

impl ZedisValueSearch {
    /// Preview a matched key's value inline (right pane), without leaving.
    pub(super) fn select_result(
        &mut self,
        key: SharedString,
        key_type: SharedString,
        location: MatchLocation,
        cx: &mut Context<Self>,
    ) {
        self.selected = Some(key.clone());
        self.selected_type = Some(key_type);
        self.selected_location = Some(location);
        self.preview_json_tree_mode = opens_as_tree(cx);
        self.preview = Some(Preview::Loading);
        self.preview_pending_sync = false;
        cx.notify();
        self.load_preview(key, cx);
    }

    /// Read a bounded sample of `key`'s value and decode it off the UI thread
    /// before handing it to the editor, tree, or image viewer.
    pub(super) fn load_preview(&mut self, key: SharedString, cx: &mut Context<Self>) {
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let limits = KeySampleLimits {
                max_string_bytes: PREVIEW_MAX_BYTES,
                ..KeySampleLimits::default()
            };
            let fetched = sample_key_value(&ServerDb::new(&*server_id, db), &key, limits).await;
            let prepared = match fetched {
                Ok(sample) => Ok(cx
                    .background_spawn(async move { prepare_sampled_preview(&sample, &server_id) })
                    .await),
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |this, cx| {
                // Ignore stale previews if the user already clicked another row.
                if this.selected.as_deref() != Some(key.as_ref()) {
                    return;
                }
                match prepared {
                    Ok(payload) => this.apply_preview_payload(payload, cx),
                    Err(e) => {
                        this.preview = Some(Preview::Error(e.to_string().into()));
                        this.preview_pending_sync = false;
                    }
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn apply_preview_payload(&mut self, payload: PreviewPayload, cx: &mut Context<Self>) {
        let doc = payload.json_doc.clone();
        self.preview_json_tree
            .update(cx, |tree, cx| tree.set_document(doc, JsonTreeTarget::Local, false, cx));
        self.preview = Some(Preview::Value(payload));
        self.preview_pending_sync = true;
    }

    fn set_preview_json_tree_mode(&mut self, tree: bool, cx: &mut Context<Self>) {
        if self.preview_json_tree_mode == tree {
            return;
        }
        self.preview_json_tree_mode = tree;
        cx.notify();
    }

    pub(super) fn copy_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Preview::Value(payload)) = &self.preview else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(payload.text.to_string()));
        window.push_notification(Notification::info(i18n_common(cx, "copied_to_clipboard")), cx);
    }

    pub(super) fn copy_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = &self.selected else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(key.to_string()));
        window.push_notification(Notification::info(i18n_common(cx, "copied_to_clipboard")), cx);
    }

    fn sync_preview_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.preview_pending_sync {
            return;
        }
        self.preview_pending_sync = false;
        let Some(Preview::Value(payload)) = &self.preview else {
            return;
        };
        if payload.image.is_some() {
            return;
        }
        let text = payload.text.clone();
        let wrap = self.preview_soft_wrap && soft_wrap_fits(text.len());
        self.preview_editor.sync(text, wrap, payload.is_json, window, cx);
    }

    fn render_json_view_switch(&self, cx: &Context<Self>) -> impl IntoElement {
        let tree_mode = self.preview_json_tree_mode;
        ButtonGroup::new("vs-json-view-switch")
            .compact()
            .small()
            .outline()
            .child(
                Button::new("vs-json-view-text")
                    .label(i18n_editor(cx, "json_view_text"))
                    .selected(!tree_mode),
            )
            .child(
                Button::new("vs-json-view-tree")
                    .label(i18n_editor(cx, "json_view_tree"))
                    .selected(tree_mode),
            )
            .on_click(cx.listener(|this, clicks: &Vec<usize>, _window, cx| {
                if let Some(ix) = clicks.first() {
                    this.set_preview_json_tree_mode(*ix == 1, cx);
                }
            }))
    }

    pub(super) fn render_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        self.sync_preview_editor(window, cx);
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        match &self.preview {
            None => div()
                .size_full()
                .p_4()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Label::new(i18n_value_search(cx, "preview_hint"))
                        .text_sm()
                        .text_color(muted)
                        .text_center(),
                )
                .into_any_element(),
            Some(Preview::Loading) => div()
                .p_4()
                .child(Label::new(i18n_value_search(cx, "loading")).text_sm().text_color(muted))
                .into_any_element(),
            Some(Preview::Error(e)) => div()
                .p_4()
                .child(Label::new(e.clone()).text_sm().text_color(cx.theme().danger))
                .into_any_element(),
            Some(Preview::Value(payload)) => {
                let has_json_tree = payload.json_doc.is_some();
                let show_tree = has_json_tree && self.preview_json_tree_mode;
                let key = self.selected.clone().unwrap_or_default();
                let key_open = key.clone();
                let key_type = self
                    .selected_type
                    .as_deref()
                    .map(KeyType::from)
                    .unwrap_or(KeyType::Unknown);
                let loc_label: Option<SharedString> = match &self.selected_location {
                    Some(MatchLocation::Field(f)) => {
                        Some(format!("{}: {f}", i18n_value_search(cx, "loc_field")).into())
                    }
                    Some(MatchLocation::Index(i)) => Some(format!("[{i}]").into()),
                    Some(MatchLocation::Member(m)) => {
                        Some(format!("{}: {m}", i18n_value_search(cx, "loc_member")).into())
                    }
                    _ => None,
                };
                let format_badge = payload.format_label.clone().map(|label| render_format_badge(label, cx));
                let body: gpui::AnyElement = if let Some((fmt, ref bytes)) = payload.image
                    && let Some(image_box) = render_decoded_image_box(fmt, bytes.as_ref(), false, cx)
                {
                    image_box
                } else if show_tree {
                    v_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(self.preview_json_tree.clone())
                        .into_any_element()
                } else {
                    Editor::new(self.preview_editor.editor())
                        .flex_1()
                        .h_full()
                        .w_full()
                        .bordered(false)
                        .appearance(false)
                        .p_0()
                        .font_family(get_mono_font_family())
                        .into_any_element()
                };

                v_flex()
                    .size_full()
                    .min_h_0()
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .items_center()
                            .px_3()
                            .py_1()
                            .border_b_1()
                            .border_color(border)
                            .child(KeyTypeBadge::new(key_type).plain(true))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Label::new(key).text_xs().font_semibold().truncate()),
                            )
                            .when_some(loc_label, |row, loc| {
                                row.child(Label::new(loc).text_xs().text_color(muted))
                            })
                            .when_some(format_badge, |row, badge| row.child(badge))
                            .when(has_json_tree, |row| row.child(self.render_json_view_switch(cx)))
                            .when(payload.image.is_none(), |row| {
                                row.child(
                                    Button::new("vs-copy-key")
                                        .ghost()
                                        .small()
                                        .icon(IconName::Copy)
                                        .tooltip(i18n_value_search(cx, "copy_key_tooltip"))
                                        .on_click(cx.listener(|this, _, w, cx| this.copy_key(w, cx))),
                                )
                                .child(
                                    Button::new("vs-copy-value")
                                        .ghost()
                                        .small()
                                        .icon(IconName::Copy)
                                        .tooltip(i18n_value_search(cx, "copy_value_tooltip"))
                                        .on_click(cx.listener(|this, _, w, cx| this.copy_preview(w, cx))),
                                )
                            })
                            .when(payload.image.is_some(), |row| {
                                row.child(
                                    Button::new("vs-copy-key")
                                        .ghost()
                                        .small()
                                        .icon(IconName::Copy)
                                        .tooltip(i18n_value_search(cx, "copy_key_tooltip"))
                                        .on_click(cx.listener(|this, _, w, cx| this.copy_key(w, cx))),
                                )
                            })
                            .child(
                                Button::new("vs-open")
                                    .small()
                                    .outline()
                                    .label(i18n_value_search(cx, "open"))
                                    .on_click(cx.listener(move |this, _, _w, cx| this.open_key(key_open.clone(), cx))),
                            ),
                    )
                    .child(body)
                    .into_any_element()
            }
        }
    }
}
