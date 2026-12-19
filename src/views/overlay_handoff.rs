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

use gpui::FocusHandle;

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
    use gpui::TestAppContext;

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
