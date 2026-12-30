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

//! Focusable, Render, and value-pane rendering for [`ZedisBytesEditor`].

use super::ZedisBytesEditor;
use super::data::ByteEditorData;
use super::view_as::{render_vector_stats_bar, render_view_as_error_banner, sync_view_as_select};
use crate::helpers::{EditorAction, ValueEditorAction, get_mono_font_family};
use gpui::{AnyElement, App, FocusHandle, Focusable, ObjectFit, Render, Role, Window, div, img, prelude::*, px};
use gpui_kit::component::input::{Editor, Escape};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme, v_flex};

/// The longest side, in pixels, an image may have and still be drawn enlarged.
const SMALL_IMAGE_MAX: i32 = 128;
/// What an enlarged image's longest side is brought up to, at most.
const SMALL_IMAGE_TARGET: i32 = 256;

/// The whole multiple a `width` x `height` image is drawn at, or `None` when
/// it is shown at its own size: one already large enough to read, or one that
/// would not gain a whole step.
pub(super) fn small_image_scale(width: i32, height: i32) -> Option<i32> {
    let longest = width.max(height);
    if width <= 0 || height <= 0 || longest > SMALL_IMAGE_MAX {
        return None;
    }
    Some(SMALL_IMAGE_TARGET / longest).filter(|scale| *scale > 1)
}

impl Focusable for ZedisBytesEditor {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ZedisBytesEditor {
    /// Main render method - displays code editor with monospace font
    ///
    /// Renders a full-width, full-height code editor with:
    /// - No borders for seamless integration
    /// - Monospace font for code readability
    /// - Customizable font size
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.placeholders.follow(window, cx);
        if self.view_as_select_dirty {
            sync_view_as_select(&self.view_as_select, self.view_as, window, cx);
            self.view_as_select_dirty = false;
        }
        if self.soft_wrap_changed {
            let wrap = self.soft_wrap && self.wrap_fits;
            self.editor.update(cx, |this, cx| {
                this.set_soft_wrap(wrap, window, cx);
            });
            self.soft_wrap_changed = false;
        }
        let value = self.render_value(window, cx);
        v_flex()
            .id("value-editor")
            .role(Role::Region)
            .key_context("ValueEditor")
            .track_focus(&self.focus_handle)
            .size_full()
            .child(self.render_value_bar(cx))
            .when_some(self.view_as_error.clone(), |this, reason| {
                this.child(render_view_as_error_banner(
                    "bytes-view-as-error",
                    self.view_as,
                    &reason,
                    cx,
                ))
            })
            .when_some(self.vector_stats, |this, stats| {
                this.child(render_vector_stats_bar("bytes-vector-stats", &stats, cx))
            })
            .when_some(self.wrapper_save_chain.clone(), |this, chain| {
                this.child(self.render_wrapper_save_notice(chain.as_ref(), cx))
            })
            .when(self.is_json_value && !self.hex_mode && self.jsonpath_open, |this| {
                this.child(self.render_jsonpath_bar(cx))
                    .when_some(self.jsonpath_result.clone(), |this, outcome| {
                        this.child(self.render_jsonpath_result(outcome, cx))
                    })
            })
            .child(v_flex().flex_1().min_h_0().w_full().child(value))
            .on_action(cx.listener(|this, event: &EditorAction, window, cx| match event {
                EditorAction::Save => {
                    let _ = this.save(true, window, cx);
                    cx.stop_propagation();
                }
                _ => {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, event: &ValueEditorAction, window, cx| match event {
                ValueEditorAction::Save => {
                    let _ = this.save(false, window, cx);
                    cx.stop_propagation();
                }
                ValueEditorAction::Escape => {
                    this.handle_escape(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                this.handle_escape(window, cx);
            }))
            .into_any_element()
    }
}

impl ZedisBytesEditor {
    /// The value itself: an image, the hex dump, or the text in the editor.
    fn render_value(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match &self.data {
            ByteEditorData::Image(value) => {
                let value = value.clone();
                if !self.value_modified {
                    self.clear_hidden_editor(window, cx);
                }
                // Known once the image has decoded; the frame before that it
                // is drawn like any other.
                let pixels = value
                    .clone()
                    .use_render_image(window, cx)
                    .map(|image| image.size(0))
                    .map(|size| (i32::from(size.width), i32::from(size.height)));
                if let Some((width, height, scale)) = pixels.and_then(|(w, h)| Some((w, h, small_image_scale(w, h)?))) {
                    // An icon, an avatar, a sprite: at its own size it is a
                    // speck in the pane. A whole multiple keeps its pixels
                    // square; the caption says it is not shown at 1:1.
                    let muted = cx.theme().muted_foreground;
                    return v_flex()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .overflow_hidden()
                        .child(
                            img(value)
                                .w(px((width * scale) as f32))
                                .h(px((height * scale) as f32))
                                .object_fit(ObjectFit::Fill),
                        )
                        .child(
                            Label::new(format!("{width} × {height} px · ×{scale}"))
                                .text_xs()
                                .text_color(muted),
                        )
                        .into_any_element();
                }
                div()
                    .size_full()
                    .overflow_hidden()
                    // `img()` sizes itself to the bitmap when width/height are Auto,
                    // so object-fit is a no-op and the parent clips the overflow.
                    // Pin the element to the panel; ScaleDown letterboxes a large
                    // image inside those bounds and leaves a small image at its
                    // intrinsic size (Contain would upscale it).
                    .child(img(value).size_full().object_fit(ObjectFit::ScaleDown))
                    .into_any_element()
            }
            ByteEditorData::Hex(_) => {
                if !self.value_modified {
                    self.clear_hidden_editor(window, cx);
                }
                self.render_hex_viewer(window, cx)
            }
            _ => {
                let build_editor = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    this.flush_pending_editor_update(window, cx);
                    Editor::new(&this.editor)
                        .flex_1()
                        .bordered(false)
                        // Deliberately NOT `.disabled(self.readonly)`: disabled
                        // renders the text at half opacity, too dim for a value
                        // viewer. Read-only is enforced by the InputEvent::Change
                        // subscription instead (edits snap back to the original).
                        .appearance(false)
                        .p_0()
                        .w_full()
                        .font_family(get_mono_font_family())
                };
                if !self.is_json_value || !self.json_tree_mode {
                    return build_editor(self, window, cx).h_full().into_any_element();
                }
                if !self.value_modified && self.should_update_editor {
                    self.clear_hidden_editor(window, cx);
                }
                if self.json_tree_stale {
                    self.sync_json_tree(cx);
                }
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.json_tree.clone())
                    .into_any_element()
            }
        }
    }
}
