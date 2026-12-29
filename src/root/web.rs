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

//! Browser-target twin of `root/desktop.rs` for window-state tracking and
//! dialog focus hand-off (ADR 9).

use super::Zedis;
use gpui::{Bounds, Context, Pixels, Point, Window};

impl Zedis {
    /// The browser sizes the page, and a tab has no file to write a
    /// placement to: recording `last_bounds` is all there is (ADR 9).
    pub(super) fn persist_window_state(
        &mut self,
        new_bounds: Bounds<Pixels>,
        display: Option<(String, Point<Pixels>)>,
        maximized: bool,
        cx: &mut Context<Self>,
    ) {
        self.last_bounds = new_bounds;
        let _ = (display, maximized, cx);
    }

    /// In the browser Settings is a dialog, and a dialog hands the focus
    /// back to whatever held it when it opened. Opened from the title bar's
    /// menu that is the menu's button — outside the element these action
    /// handlers hang off — so once the dialog closed, ⌘, and every other
    /// focus-routed shortcut did nothing until the page was clicked. A field
    /// in the page that already holds the focus keeps it: that is where the
    /// caret should come back to.
    pub(super) fn keep_focus_in_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.active_content();
        if !content.read(cx).contains_focused(window, cx) {
            content.update(cx, |content, cx| content.reclaim_focus(window, cx));
        }
    }
}
