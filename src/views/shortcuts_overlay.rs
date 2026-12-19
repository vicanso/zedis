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

//! ⌘/ keyboard-shortcuts reference overlay: a read-only, grouped table
//! of the user-facing hotkeys. Mirrors the command-palette overlay
//! (absolute, full-size backdrop + centred panel; Esc / backdrop-click
//! to close). Data comes from [`shortcut_reference`]; keystrokes render
//! through [`humanize_keystroke`] for per-platform symbols.

use crate::helpers::{humanize_keystroke, overlay_backdrop_color, shortcut_reference};
use crate::states::i18n_shortcuts;
use crate::views::OverlayLayout;
use crate::views::overlay_handoff::{HeldFocus, OverlayHandoff};
use gpui::{Context, FocusHandle, Focusable, KeyDownEvent, ScrollHandle, Window, div, prelude::*};
use gpui_kit::TestSupportExt;
use gpui_kit::base::FocusTrapElement;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{ActiveTheme, StyledExt, h_flex, kbd::Kbd, label::Label, v_flex};

/// The dim layer behind the panel; a click on it closes the overlay.
const SHORTCUTS_BACKDROP_ID: &str = "shortcuts-overlay-backdrop";
const SHORTCUTS_PANEL_ID: &str = "shortcuts-overlay-panel";
const SHORTCUTS_LIST_ID: &str = "zedis-shortcuts-list";

pub struct ZedisShortcutsOverlay {
    open: bool,
    focus_handle: FocusHandle,
    /// Set when opened; the next `render` consumes it to focus the
    /// backdrop so it captures Esc. `toggle` runs from a focus-
    /// independent global action handler with no `Window`, so focusing
    /// is deferred to render (same pattern as the command palette).
    pending_focus: bool,
    /// What had the focus when the overlay opened: it gets it back.
    prev_focus: Option<FocusHandle>,
    /// The page under the overlay — where the focus goes when nothing had
    /// it. Handed over by the root with the active tab (`bind_to_page`).
    page_focus: FocusHandle,
    /// Set by a close that has no `Window` (⌘/ again); the next render
    /// hands the focus back.
    pending_restore: bool,
    /// The focus another overlay held for its opener when it yielded to
    /// this one ([`OverlayHandoff`]).
    handoff: OverlayHandoff,
    /// Scroll handle for the (possibly overflowing) shortcuts list.
    scroll_handle: ScrollHandle,
}

impl ZedisShortcutsOverlay {
    pub fn new(page_focus: FocusHandle, cx: &mut Context<Self>) -> Self {
        Self {
            open: false,
            focus_handle: cx.focus_handle(),
            pending_focus: false,
            prev_focus: None,
            page_focus,
            pending_restore: false,
            handoff: OverlayHandoff::default(),
            scroll_handle: ScrollHandle::new(),
        }
    }

    /// Follow the active tab: its page is where a close leaves the focus.
    pub fn bind_to_page(&mut self, page_focus: FocusHandle) {
        self.page_focus = page_focus;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Close without handing the focus back, because another overlay is
    /// opening in its place ([`OverlayHandoff`]).
    pub fn yield_focus(&mut self, cx: &mut Context<Self>) -> HeldFocus {
        if !self.open {
            return None;
        }
        self.open = false;
        self.pending_restore = false;
        cx.notify();
        self.handoff
            .yield_held(std::mem::take(&mut self.pending_focus), &mut self.prev_focus)
    }

    /// Hand back what a yielding overlay held, instead of the live focus.
    pub fn inherit_focus(&mut self, held: HeldFocus) {
        self.handoff.inherit(held);
    }

    /// Open the overlay (or close it if already open). Invoked from the
    /// global `ShortcutsAction` handler (no `Window`), so the focus grab
    /// is deferred to the next render via `pending_focus`.
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        if self.open {
            self.pending_focus = true;
            // The ScrollHandle keeps its offset across open/close; reset
            // so the list starts at the top each time.
            self.scroll_handle.set_offset(gpui::Point::default());
        } else {
            self.pending_restore = true;
        }
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        self.hand_focus_back(window, cx);
        cx.notify();
    }

    /// The open overlay holds the focus and the closed one draws nothing,
    /// so a close has to put the focus somewhere: back where it was, or on
    /// the page. It used to blur, which left the window with nothing
    /// focused — Esc, ⌘J and the rest had no path to a handler until
    /// something was clicked (the ⌘K palette's rule, `hand_focus_on`).
    fn hand_focus_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.prev_focus.take() {
            Some(prev) => prev.focus(window, cx),
            None => self.page_focus.focus(window, cx),
        }
    }
}

impl Focusable for ZedisShortcutsOverlay {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ZedisShortcutsOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            if std::mem::take(&mut self.pending_restore) {
                self.hand_focus_back(window, cx);
            }
            // Zero-footprint when closed.
            return div().into_any_element();
        }

        // Deferred from `toggle` (global action handler has no Window):
        // focus the backdrop so it captures Esc on the first render.
        if self.pending_focus {
            self.pending_focus = false;
            self.prev_focus = self.handoff.opener_focus(|| window.focused(cx));
            self.focus_handle.focus(window, cx);
        }

        let theme = cx.theme();
        let panel_bg = theme.background;
        let border = theme.border;
        let muted = theme.muted_foreground;
        let fg = theme.foreground;
        let radius_lg = theme.radius_lg;

        let layout = OverlayLayout::for_viewport(window, 35.0, 46.0);

        // Grouped list: a muted section heading, then a row per binding
        // (description on the left, keystroke chip on the right).
        let mut list = v_flex()
            .id(SHORTCUTS_LIST_ID)
            .test_support()
            .w_full()
            .gap_3()
            .p_3()
            // Clear of the scrollbar laid over the list's right edge (its
            // track is 16px): at `p_3` the key chips sat under it.
            .pr_6()
            .max_h(layout.list_max_h(3.2))
            .overflow_y_scroll()
            .track_scroll(&self.scroll_handle);
        for (g_ix, group) in shortcut_reference().into_iter().enumerate() {
            let mut section = v_flex().id(("shortcuts-group", g_ix)).w_full().gap_1().child(
                Label::new(i18n_shortcuts(cx, group.title_key))
                    .text_xs()
                    .text_color(muted),
            );
            for (i_ix, (keystroke, desc_key)) in group.items.into_iter().enumerate() {
                section = section.child(
                    h_flex()
                        .id(("shortcuts-item", i_ix))
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .py_0p5()
                        .child(
                            Label::new(i18n_shortcuts(cx, desc_key))
                                .text_sm()
                                .text_color(fg)
                                .flex_1()
                                .min_w_0()
                                .truncate(),
                        )
                        .child(Kbd::label(humanize_keystroke(&keystroke)).outline().flex_none()),
                );
            }
            list = list.child(section);
        }

        div()
            .id(SHORTCUTS_BACKDROP_ID)
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            // Top-align so the panel stays content-sized rather than
            // stretching to its max height (mirrors the palette).
            .items_start()
            .bg(overlay_backdrop_color())
            // The page under the dim layer must not see the wheel. `occlude`
            // keeps the hit on this overlay, so the shortcut list scrolls.
            .occlude()
            .track_focus(&self.focus_handle)
            .focus_trap("shortcuts-overlay-focus-trap", &self.focus_handle)
            // A click (down and up) on the dim backdrop closes; the panel
            // swallows its own mouse-downs, so a drag out of it is not one.
            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx)))
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key.as_str() == "escape" {
                    this.close(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                v_flex()
                    .id(SHORTCUTS_PANEL_ID)
                    .test_support()
                    .mt(layout.top_margin)
                    .w(layout.width)
                    .max_h(layout.max_height)
                    .bg(panel_bg)
                    .border_1()
                    .border_color(border)
                    .rounded(radius_lg)
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx: &mut gpui::App| {
                        // Clicks inside the panel must not bubble to the
                        // backdrop close handler.
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(border)
                            .child(Label::new(i18n_shortcuts(cx, "title")).font_semibold()),
                    )
                    .child(
                        // Relative wrapper so the absolutely-positioned
                        // scrollbar overlays the list and stays a sibling
                        // of the scroller (doesn't scroll with content).
                        div().relative().child(list).child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .child(Scrollbar::vertical(&self.scroll_handle).mode(ScrollbarMode::Always)),
                        ),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_ui;
    use gpui::{Role, TestAppContext, px, size};
    use gpui_kit::component::{Root, Theme};
    use gpui_kit::test::{TestQueryExt, TestWindowExt};

    #[gpui::test]
    fn shortcuts_overlay_scales_with_large_font_and_fits_narrow_viewport(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(14.)));
        let mut overlay = None;
        let window_handle = cx.open_window(size(px(1280.), px(800.)), |window, cx| {
            let page_focus = cx.focus_handle();
            let view = cx.new(|cx| ZedisShortcutsOverlay::new(page_focus, cx));
            overlay = Some(view.clone());
            Root::new(view, window, cx)
        });
        let handle: gpui::AnyWindowHandle = window_handle.into();
        let overlay = overlay.expect("overlay built");
        overlay.update(cx, |o, cx| o.toggle(cx));
        cx.run_until_parked();

        // At 14px rem on 1280x800: panel fits inside viewport and keeps all labels inside list bounds.
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let panel_14 = window.find(SHORTCUTS_PANEL_ID).bounds();
            let list_14 = window.find(SHORTCUTS_LIST_ID).bounds();
            assert_eq!(panel_14.size.width, px(490.));
            assert!(panel_14.bottom() <= px(800.));
            assert!(list_14.bottom() <= panel_14.bottom());
        })
        .expect("14px frame");

        // At 20px rem on 960x600: panel scales width, clamps inside 960x600, and clips nothing outside.
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(20.)));
        cx.simulate_window_resize(handle, size(px(960.), px(600.)));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let panel_20 = window.find(SHORTCUTS_PANEL_ID).bounds();
            let list_20 = window.find(SHORTCUTS_LIST_ID).bounds();
            assert_eq!(panel_20.size.width, px(700.));
            assert!(panel_20.right() <= px(960.), "panel overflows width: {panel_20:?}");
            assert!(panel_20.bottom() <= px(600.), "panel overflows height: {panel_20:?}");
            assert!(list_20.bottom() <= panel_20.bottom());
            // Visible labels within the list stay strictly inside the panel's right edge.
            for label in window.find_all_by_role(Role::Label) {
                let b = label.bounds();
                assert!(b.right() <= panel_20.right(), "label {label:?} overflows panel");
            }
        })
        .expect("20px 960x600 frame");
    }
}
