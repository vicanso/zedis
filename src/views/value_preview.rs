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

//! Shared read-only value preview primitives for [`ZedisBytesEditor`],
//! [`ZedisKvTable`], and [`ZedisValueSearch`]: non-dimming read-only code
//! editor synchronization, decoded image framing, and wrapper-chain badges.

use crate::states::DataFormat;
use gpui::{
    AnyElement, App, Context, Entity, Image, ImageFormat, ObjectFit, SharedString, Subscription, Window, div, img,
    prelude::*,
};
use gpui_kit::component::{
    ActiveTheme,
    input::{EditorState, InputEvent, TabSize},
    label::Label,
    tag::Tag,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

const DEFAULT_TAB_SIZE: usize = 2;

fn language_for(json_highlight: bool) -> &'static str {
    if json_highlight { "json" } else { "text" }
}

/// Shared read-only [`EditorState`] wrapper that prevents `.disabled(true)`
/// opacity dimming by subscribing to `InputEvent::Change` and snapping back
/// any accidental edit to the expected preview text.
pub(crate) struct ReadonlyPreviewEditor {
    editor: Entity<EditorState>,
    expected_text: Rc<RefCell<SharedString>>,
    reverting: Rc<Cell<bool>>,
    soft_wrap: bool,
    json_highlight: bool,
    _subscription: Subscription,
}

impl ReadonlyPreviewEditor {
    /// Compact inspector editor (no line numbers, folding, or search bar).
    pub(crate) fn new_inspector<V: 'static>(
        soft_wrap: bool,
        json_highlight: bool,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        Self::build(false, false, false, soft_wrap, json_highlight, window, cx)
    }

    /// Full code preview editor with line numbers, indent guides, and search.
    pub(crate) fn new_code_preview<V: 'static>(soft_wrap: bool, window: &mut Window, cx: &mut Context<V>) -> Self {
        Self::build(true, true, true, soft_wrap, true, window, cx)
    }

    fn build<V: 'static>(
        line_number: bool,
        indent_guides: bool,
        searchable: bool,
        soft_wrap: bool,
        json_highlight: bool,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let language = language_for(json_highlight);
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language(language)
                .line_number(line_number)
                .folding(false)
                .indent_guides(indent_guides)
                .soft_wrap(soft_wrap)
                .show_whitespaces(false)
                .searchable(searchable)
                .tab_size(TabSize {
                    tab_size: DEFAULT_TAB_SIZE,
                    hard_tabs: false,
                })
                .active_line_only_when_focused(true);
            state.set_readonly(true, cx);
            state
        });
        let expected_text = Rc::new(RefCell::new(SharedString::default()));
        let reverting = Rc::new(Cell::new(false));
        let expected_sub = expected_text.clone();
        let reverting_sub = reverting.clone();
        let subscription = cx.subscribe_in(&editor, window, move |_this, state, event: &InputEvent, window, cx| {
            if !matches!(event, InputEvent::Change) || reverting_sub.get() {
                return;
            }
            let expected = expected_sub.borrow().clone();
            if state.read(cx).value().as_ref() == expected.as_ref() {
                return;
            }
            reverting_sub.set(true);
            state.update(cx, |s, cx| {
                s.set_value(expected, window, cx);
            });
            reverting_sub.set(false);
        });
        Self {
            editor,
            expected_text,
            reverting,
            soft_wrap,
            json_highlight,
            _subscription: subscription,
        }
    }

    /// Synchronize text, soft-wrap, and syntax highlighting. Disables
    /// soft-wrap before replacing text to avoid costly line-shaping frames.
    pub(crate) fn sync(
        &mut self,
        text: SharedString,
        soft_wrap: bool,
        json_highlight: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let wrap_changed = self.soft_wrap != soft_wrap;
        let highlight_changed = self.json_highlight != json_highlight;
        let text_changed = *self.expected_text.borrow() != text;
        if !wrap_changed && !highlight_changed && !text_changed {
            return;
        }
        if text_changed {
            *self.expected_text.borrow_mut() = text.clone();
            self.reverting.set(true);
        }
        let language = language_for(json_highlight);
        self.editor.update(cx, |state, cx| {
            if highlight_changed {
                state.set_highlighter(language, cx);
            }
            if wrap_changed && !soft_wrap {
                state.set_soft_wrap(false, window, cx);
            }
            if text_changed {
                state.set_value(text, window, cx);
            }
            if wrap_changed && soft_wrap {
                state.set_soft_wrap(true, window, cx);
            }
        });
        self.reverting.set(false);
        self.soft_wrap = soft_wrap;
        self.json_highlight = json_highlight;
    }

    pub(crate) fn editor(&self) -> &Entity<EditorState> {
        &self.editor
    }

    #[cfg(test)]
    pub(crate) fn text(&self) -> SharedString {
        self.expected_text.borrow().clone()
    }

    #[cfg(test)]
    pub(crate) fn soft_wrap(&self) -> bool {
        self.soft_wrap
    }
}

/// Maps image [`DataFormat`] variants onto GPUI's [`ImageFormat`].
pub(crate) fn image_format_for(format: DataFormat) -> Option<ImageFormat> {
    match format {
        DataFormat::Png => Some(ImageFormat::Png),
        DataFormat::Jpeg => Some(ImageFormat::Jpeg),
        DataFormat::Webp => Some(ImageFormat::Webp),
        DataFormat::Gif => Some(ImageFormat::Gif),
        DataFormat::Svg => Some(ImageFormat::Svg),
        _ => None,
    }
}

/// Renders raw or unwrapped image bytes inside a `ScaleDown` preview box.
pub(crate) fn render_decoded_image_box(
    format: DataFormat,
    bytes: &[u8],
    bordered: bool,
    cx: &App,
) -> Option<AnyElement> {
    let img_fmt = image_format_for(format)?;
    let image = Arc::new(Image::from_bytes(img_fmt, bytes.to_vec()));
    let mut box_div = div().flex_1().min_h_0().w_full().overflow_hidden();
    if bordered {
        let theme = cx.theme();
        box_div = box_div.border_1().border_color(theme.border).rounded(theme.radius);
    }
    Some(
        box_div
            .child(img(image).size_full().object_fit(ObjectFit::ScaleDown))
            .into_any_element(),
    )
}

/// Returns a display label for non-plain decoded formats and wrapper chains
/// (e.g. `"gzip → json"`, `"messagepack"`, `"base64 → png"`).
pub(crate) fn format_chain_badge_label(format: DataFormat, mime: Option<&str>) -> Option<SharedString> {
    if let Some(mime) = mime {
        return Some(SharedString::from(mime.to_string()));
    }
    if matches!(format, DataFormat::Text | DataFormat::Bytes) {
        return None;
    }
    Some(SharedString::from(format.as_str()))
}

/// Renders a quiet secondary format pill for preview toolbars.
pub(crate) fn render_format_badge(label: SharedString, cx: &App) -> AnyElement {
    Tag::secondary()
        .outline()
        .px_2()
        .py_0p5()
        .rounded(cx.theme().radius)
        .child(Label::new(label).text_xs().text_color(cx.theme().muted_foreground))
        .into_any_element()
}
