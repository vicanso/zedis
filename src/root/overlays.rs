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

//! The root's four full-window overlays — ⌘K palette, ⌘P quick open, ⌘⇧F
//! multi search, ⌘/ shortcuts — of which at most one is open at a time.
//!
//! Each is toggled by a global (focus-independent) action handler, so its
//! shortcut works even when nothing is focused. Opening one closes whichever
//! other is open; the one closing yields the focus it holds for its opener
//! to the one opening ([`crate::views::overlay_handoff`]), so dismissing the
//! new one returns the focus to where the first was opened from.

use super::Zedis;
use crate::dialogs::config_recovery_message;
use crate::helpers::ConfigRecovery;
use crate::views::HeldFocus;
#[cfg(test)]
use gpui::App;
use gpui::{Context, Window};
use gpui_kit::component::{WindowExt, notification::Notification};

/// One of the root's global overlays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Overlay {
    CommandPalette,
    RecentKeys,
    MultiSearch,
    Shortcuts,
}

impl Zedis {
    /// Drain any queued toast notification and startup config-recovery notices
    /// onto `window`.
    pub(super) fn flush_pending_notifications(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(notification) = self.pending_notification.take() {
            window.push_notification(notification, cx);
        }
        for recovery in std::mem::take(&mut self.pending_config_recoveries) {
            let message = config_recovery_message(&recovery, cx);
            // Losing the server list (secrets included) is an error; a
            // successful restore from `.bak` is only worth a warning.
            let notification = match recovery {
                ConfigRecovery::Reset { .. } => Notification::error(message),
                ConfigRecovery::RestoredFromBackup { .. } => Notification::warning(message),
            };
            window.push_notification(notification, cx);
        }
    }

    /// Toggle the command palette (⌘K).
    pub fn toggle_command_palette(&mut self, cx: &mut Context<Self>) {
        let held = self.close_other_overlays(Overlay::CommandPalette, cx);
        self.command_palette.update(cx, |palette, cx| {
            palette.inherit_focus(held);
            palette.toggle(cx);
        });
    }

    /// Toggle the recent-keys Quick Open palette (⌘P).
    pub fn toggle_recent_keys_palette(&mut self, cx: &mut Context<Self>) {
        let held = self.close_other_overlays(Overlay::RecentKeys, cx);
        self.recent_keys_palette.update(cx, |palette, cx| {
            palette.inherit_focus(held);
            palette.toggle(cx);
        });
    }

    /// Toggle the multi-database search palette (⌘⇧F).
    pub fn toggle_multi_search(&mut self, cx: &mut Context<Self>) {
        let held = self.close_other_overlays(Overlay::MultiSearch, cx);
        self.multi_search.update(cx, |palette, cx| {
            palette.inherit_focus(held);
            palette.toggle(cx);
        });
    }

    /// Toggle the keyboard-shortcuts overlay (⌘/). The command palette
    /// hands off to it through a dispatched action.
    pub fn toggle_shortcuts(&mut self, cx: &mut Context<Self>) {
        let held = self.close_other_overlays(Overlay::Shortcuts, cx);
        self.shortcuts_overlay.update(cx, |overlay, cx| {
            overlay.inherit_focus(held);
            overlay.toggle(cx);
        });
    }

    /// Close every overlay but `keep`, returning the focus the one that was
    /// open held for its opener (at most one is ever open).
    fn close_other_overlays(&mut self, keep: Overlay, cx: &mut Context<Self>) -> HeldFocus {
        let mut held = None;
        if keep != Overlay::CommandPalette {
            held = held.or(self.command_palette.update(cx, |o, cx| o.yield_focus(cx)));
        }
        if keep != Overlay::RecentKeys {
            held = held.or(self.recent_keys_palette.update(cx, |o, cx| o.yield_focus(cx)));
        }
        if keep != Overlay::MultiSearch {
            held = held.or(self.multi_search.update(cx, |o, cx| o.yield_focus(cx)));
        }
        if keep != Overlay::Shortcuts {
            held = held.or(self.shortcuts_overlay.update(cx, |o, cx| o.yield_focus(cx)));
        }
        held
    }

    /// Which overlays are open, for tests.
    #[cfg(test)]
    pub(super) fn open_overlays(&self, cx: &App) -> Vec<Overlay> {
        let mut open = Vec::new();
        if self.command_palette.read(cx).is_open() {
            open.push(Overlay::CommandPalette);
        }
        if self.recent_keys_palette.read(cx).is_open() {
            open.push(Overlay::RecentKeys);
        }
        if self.multi_search.read(cx).is_open() {
            open.push(Overlay::MultiSearch);
        }
        if self.shortcuts_overlay.read(cx).is_open() {
            open.push(Overlay::Shortcuts);
        }
        open
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_ui;
    use gpui::{AnyWindowHandle, AppContext, Entity, TestAppContext, px, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;

    type Toggle = fn(&mut Zedis, &mut Context<Zedis>);

    const TOGGLES: [(Overlay, Toggle); 4] = [
        (Overlay::CommandPalette, Zedis::toggle_command_palette),
        (Overlay::RecentKeys, Zedis::toggle_recent_keys_palette),
        (Overlay::MultiSearch, Zedis::toggle_multi_search),
        (Overlay::Shortcuts, Zedis::toggle_shortcuts),
    ];

    fn open_root(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Zedis>) {
        let mut root = None;
        let handle = cx.open_window(size(px(1280.), px(800.)), |window, cx| {
            let view = cx.new(|cx| Zedis::new(window, cx));
            root = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        (handle.into(), root.expect("the window built the root"))
    }

    /// Toggle one overlay and draw, returning what is open and what has the focus.
    fn toggle(
        cx: &mut TestAppContext,
        handle: AnyWindowHandle,
        root: &Entity<Zedis>,
        toggle: Toggle,
    ) -> (Vec<Overlay>, Option<gpui::FocusHandle>) {
        root.update(cx, toggle);
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            (root.read(cx).open_overlays(cx), window.focused(cx))
        })
        .expect("the window is open")
    }

    /// Opening any overlay over another leaves exactly one open, whichever
    /// order they render in; the new one takes the focus, and closing it
    /// hands the focus back to where the first was opened from.
    #[gpui::test]
    fn one_global_overlay_is_open_at_a_time_and_the_opener_keeps_its_focus(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, root) = open_root(cx);
        let page = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let page = root.read(cx).active_content().read(cx).focus_handle();
                page.focus(window, cx);
                window.render_frame(cx);
                window.focused(cx)
            })
            .expect("the window is open");
        assert!(page.is_some(), "the page holds the focus before any overlay opens");

        for (first, open_first) in TOGGLES {
            for (second, open_second) in TOGGLES {
                if first == second {
                    continue;
                }
                let (open, _) = toggle(cx, handle, &root, open_first);
                assert_eq!(open, vec![first]);

                let (open, focused) = toggle(cx, handle, &root, open_second);
                assert_eq!(open, vec![second], "{second:?} over {first:?}");
                assert_ne!(focused, page, "{second:?} takes the focus from the page");

                let (open, focused) = toggle(cx, handle, &root, open_second);
                assert!(open.is_empty(), "{second:?} closed: {open:?}");
                assert_eq!(
                    focused, page,
                    "closing {second:?} (opened over {first:?}) hands the focus back to the page"
                );
            }
        }
    }

    #[gpui::test]
    fn global_overlays_animate_entrance_and_survive_rapid_switching(cx: &mut TestAppContext) {
        use crate::helpers::{MOTION_FAST, overlay_backdrop_color};
        use gpui_kit::component::{Theme, ThemeMode};

        init_ui(cx);
        let (handle, root) = open_root(cx);
        cx.update(|cx| {
            Theme::change(ThemeMode::Dark, None, cx);
            cx.set_reduce_motion(false);
        });
        cx.run_until_parked();

        // Rapidly open -> switch across all 4 overlays -> close -> reopen without panicking.
        for (_, open_fn) in TOGGLES {
            root.update(cx, open_fn);
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .expect("animated switch frame");
        }
        // Close currently open (Shortcuts), reopen CommandPalette, advance past MOTION_FAST.
        root.update(cx, Zedis::toggle_shortcuts);
        root.update(cx, Zedis::toggle_command_palette);
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("initial palette frame");
        cx.background_executor.advance_clock(MOTION_FAST);
        cx.run_until_parked();

        let dark_scrim = cx.read(overlay_backdrop_color);
        let expected_bg: gpui::Background = dark_scrim.into();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(root.read(cx).open_overlays(cx), vec![Overlay::CommandPalette]);
            let scrim_quad = window
                .painted_quads()
                .into_iter()
                .any(|quad| quad.background == expected_bg);
            assert!(
                scrim_quad,
                "expected settled dark scrim {dark_scrim:?} among painted quads"
            );
        })
        .expect("settled animated frame");

        // Reopening with reduce_motion = true jumps to full scrim opacity on the very first frame.
        cx.update(|cx| cx.set_reduce_motion(true));
        root.update(cx, Zedis::toggle_command_palette);
        root.update(cx, Zedis::toggle_multi_search);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(root.read(cx).open_overlays(cx), vec![Overlay::MultiSearch]);
            let scrim_quad = window
                .painted_quads()
                .into_iter()
                .any(|quad| quad.background == expected_bg);
            assert!(
                scrim_quad,
                "expected immediate reduced-motion dark scrim {dark_scrim:?}"
            );
        })
        .expect("reduced motion immediate frame");
    }

    #[gpui::test]
    fn clicking_esc_kbd_dismisses_every_global_overlay_and_restores_focus(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, root) = open_root(cx);
        let page = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let page = root.read(cx).active_content().read(cx).focus_handle();
                page.focus(window, cx);
                window.render_frame(cx);
                window.focused(cx)
            })
            .expect("the window is open");
        assert!(page.is_some());

        let dismiss_ids: [(Overlay, Toggle, &'static str); 4] = [
            (
                Overlay::CommandPalette,
                Zedis::toggle_command_palette,
                "command-palette-esc-dismiss",
            ),
            (
                Overlay::RecentKeys,
                Zedis::toggle_recent_keys_palette,
                "recent-keys-esc-dismiss",
            ),
            (
                Overlay::MultiSearch,
                Zedis::toggle_multi_search,
                "multi-search-esc-dismiss",
            ),
            (Overlay::Shortcuts, Zedis::toggle_shortcuts, "shortcuts-esc-dismiss"),
        ];

        for (overlay, open_fn, dismiss_id) in dismiss_ids {
            let (open, focused) = toggle(cx, handle, &root, open_fn);
            assert_eq!(open, vec![overlay]);
            assert_ne!(focused, page, "{overlay:?} takes focus from the opener");

            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.click(dismiss_id, cx);
            })
            .expect("overlay open for Esc click");
            cx.run_until_parked();

            let (open, focused) = cx
                .update_window(handle, |_, window, cx| {
                    window.render_frame(cx);
                    (root.read(cx).open_overlays(cx), window.focused(cx))
                })
                .expect("overlay closed after Esc click");
            assert!(open.is_empty(), "{overlay:?} remained open after clicking {dismiss_id}");
            assert_eq!(
                focused, page,
                "clicking {dismiss_id} must restore focus back to the opener"
            );
        }
    }
}
