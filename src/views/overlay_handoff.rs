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

//! The focus the root's full-window overlays pass between them.
//!
//! The root keeps one of the four (⌘K palette, ⌘P quick open, ⌘⇧F multi
//! search, ⌘/ shortcuts) open at a time. When one opens over another, the
//! one leaving must not hand the focus back the usual way: overlays render
//! in a fixed order, so a later one restoring its opener's focus would take
//! it from the input the new one just focused. It yields instead, passing
//! on the focus it holds for its opener, and the one opening hands that
//! back when it closes — as if it had been opened from there.

use gpui::{FocusHandle, Pixels, Window, px};

/// Viewport-clamped `rems`-scaled geometry for the root's global overlays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OverlayLayout {
    pub(crate) width: Pixels,
    pub(crate) max_height: Pixels,
    pub(crate) top_margin: Pixels,
    rem: Pixels,
}

impl OverlayLayout {
    /// Compute panel bounds in `rems` clamped cleanly inside `window.viewport_size()`.
    pub(crate) fn for_viewport(window: &Window, width_rems: f32, max_height_rems: f32) -> Self {
        let viewport = window.viewport_size();
        let rem = window.rem_size();
        let margin_x = (rem * 2.0).min((viewport.width * 0.1).round());
        let width = (rem * width_rems).min((viewport.width - margin_x).max(px(0.))).round();
        let top_margin = (rem * 6.0).min((viewport.height * 0.12).round()).round();
        let bottom_margin = (rem * 1.5).min((viewport.height * 0.05).round()).round();
        let available_h = (viewport.height - top_margin - bottom_margin).max(px(120.).min(viewport.height));
        let max_height = (rem * max_height_rems).min(available_h).round();
        Self {
            width,
            max_height,
            top_margin,
            rem,
        }
    }

    /// Maximum height for a panel's scrollable body after subtracting `chrome_rems`
    /// for its header/input/footer chrome.
    pub(crate) fn list_max_h(&self, chrome_rems: f32) -> Pixels {
        (self.max_height - (self.rem * chrome_rems).round())
            .max((self.rem * 6.0).min(self.max_height))
            .round()
    }
}

/// The focus a yielding overlay held for its opener: `None` when it never
/// took one (closed, or opened but not yet rendered), `Some(None)` when its
/// opener had nothing focused.
pub(crate) type HeldFocus = Option<Option<FocusHandle>>;

/// The receiving and yielding halves of a hand-off, one per overlay.
#[derive(Default)]
pub(crate) struct OverlayHandoff {
    inherited: HeldFocus,
}

impl OverlayHandoff {
    /// Keep what a yielding overlay held, to hand back on close.
    pub(crate) fn inherit(&mut self, held: HeldFocus) {
        if held.is_some() {
            self.inherited = held;
        }
    }

    /// The focus to hand back on close, taken as the overlay first renders
    /// open: the inherited one, else what is focused now.
    pub(crate) fn opener_focus(&mut self, live: impl FnOnce() -> Option<FocusHandle>) -> Option<FocusHandle> {
        self.inherited.take().unwrap_or_else(live)
    }

    /// What a yielding overlay passes on: its opener's focus, or what it
    /// inherited itself when it closes before ever taking the focus.
    pub(crate) fn yield_held(&mut self, never_focused: bool, prev_focus: &mut Option<FocusHandle>) -> HeldFocus {
        if never_focused {
            self.inherited.take()
        } else {
            Some(prev_focus.take())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Render, TestAppContext, div, size};
    use gpui_kit::component::Root;

    struct LayoutProbe {
        width_rems: f32,
        max_height_rems: f32,
        recorded: std::rc::Rc<std::cell::RefCell<Option<OverlayLayout>>>,
    }

    impl Render for LayoutProbe {
        fn render(&mut self, window: &mut Window, _cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            *self.recorded.borrow_mut() = Some(OverlayLayout::for_viewport(
                window,
                self.width_rems,
                self.max_height_rems,
            ));
            div()
        }
    }

    #[gpui::test]
    fn overlay_layout_scales_with_rem_and_clamps_to_viewport(cx: &mut TestAppContext) {
        use crate::test_support::init_ui;
        use gpui::AppContext as _;
        use gpui_kit::component::Theme;
        use gpui_kit::test::TestWindowExt;

        init_ui(cx);
        let recorded = std::rc::Rc::new(std::cell::RefCell::new(None));
        let handle = cx.open_window(size(px(1400.), px(900.)), |window, cx| {
            let view = cx.new(|_| LayoutProbe {
                width_rems: 35.0,
                max_height_rems: 46.0,
                recorded: recorded.clone(),
            });
            Root::new(view, window, cx)
        });

        // At 14px rem on a generous viewport: scales directly from rems.
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(14.)));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("window open");
        let base = recorded.borrow().expect("recorded base");
        assert_eq!(base.width, px(490.));
        assert_eq!(base.max_height, px(644.));
        assert_eq!(base.top_margin, px(84.));

        // At 20px rem on 960x600: width scales (700px) and height clamps inside 600px.
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(20.)));
        cx.simulate_window_resize(*handle, size(px(960.), px(600.)));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("window resized");
        let large = recorded.borrow().expect("recorded large");
        assert_eq!(large.width, px(700.));
        assert!(large.top_margin + large.max_height <= px(570.), "{large:?}");
        assert!(large.list_max_h(3.2) < large.max_height);
    }

    #[gpui::test]
    fn the_opener_focus_passes_through_a_chain_of_overlays(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let opener = cx.focus_handle();
            let live = cx.focus_handle();

            // Nothing inherited: the live focus is the opener's.
            let mut first = OverlayHandoff::default();
            assert_eq!(first.opener_focus(|| Some(opener.clone())), Some(opener.clone()));

            // The first yields its opener's focus to the second.
            let mut prev = Some(opener.clone());
            let held = first.yield_held(false, &mut prev);
            assert_eq!(held, Some(Some(opener.clone())));
            assert!(prev.is_none(), "the yielding overlay no longer hands it back itself");

            let mut second = OverlayHandoff::default();
            second.inherit(held);
            assert_eq!(second.opener_focus(|| Some(live.clone())), Some(opener.clone()));

            // A third, opened before the second ever rendered, gets the
            // inherited focus passed straight on.
            let mut second = OverlayHandoff::default();
            second.inherit(Some(Some(opener.clone())));
            let mut never = None;
            let mut third = OverlayHandoff::default();
            third.inherit(second.yield_held(true, &mut never));
            assert_eq!(third.opener_focus(|| Some(live.clone())), Some(opener.clone()));

            // Yielding nothing changes nothing; an opener with no focus is kept as such.
            let mut fourth = OverlayHandoff::default();
            fourth.inherit(None);
            assert_eq!(fourth.opener_focus(|| Some(live.clone())), Some(live.clone()));
            fourth.inherit(Some(None));
            assert_eq!(fourth.opener_focus(|| Some(live.clone())), None);
        });
    }
}
