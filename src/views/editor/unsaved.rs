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

//! Unsaved-edit detection, reload confirmation, revert handling, and shared
//! discard-confirmation dialogs for workspace editors and navigation guards.

use super::{EditorEvent, ZedisEditor};
use crate::helpers::humanize_keystroke;
use crate::states::i18n_common;
#[cfg(test)]
use crate::views::ZedisBytesEditor;
#[cfg(test)]
use gpui::Entity;
use gpui::{App, Context, EventEmitter, Window};
use gpui_kit::component::WindowExt;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use zedis_ui::ZedisDialog;

/// Shared predicate used by sibling navigation views (key tree, DB selector)
/// to check whether the active value editor holds unsaved changes.
pub(crate) type UnsavedChecker = Rc<dyn Fn(&App) -> bool>;

/// Prompt to discard unsaved edits when `is_dirty` is `true`, or run `proceed` immediately.
///
/// Only use when `proceed` does not re-entrantly update an already-borrowed GPUI entity.
pub(crate) fn guard_unsaved_edits(
    is_dirty: bool,
    window: &mut Window,
    cx: &mut App,
    proceed: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    if !is_dirty {
        proceed(window, cx);
        return;
    }
    confirm_discard_unsaved_edits(window, cx, proceed);
}

/// Open a destructive confirmation alert before discarding unsaved edits.
pub(crate) fn confirm_discard_unsaved_edits(
    window: &mut Window,
    cx: &mut App,
    proceed: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    confirm_discard_unsaved_edits_with_cancel(window, cx, proceed, |_, _| {});
}

/// Open a destructive confirmation alert with an optional cancel/close callback
/// invoked only if the user dismisses or cancels without confirming.
pub(crate) fn confirm_discard_unsaved_edits_with_cancel(
    window: &mut Window,
    cx: &mut App,
    proceed: impl FnOnce(&mut Window, &mut App) + 'static,
    on_cancel: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    if window.has_active_dialog(cx) {
        return;
    }
    let confirmed = Rc::new(Cell::new(false));
    let confirmed_on_close = confirmed.clone();
    let proceed = Rc::new(RefCell::new(Some(proceed)));
    let on_cancel = Rc::new(RefCell::new(Some(on_cancel)));
    ZedisDialog::new_alert(
        i18n_common(cx, "discard_unsaved_title"),
        i18n_common(cx, "discard_unsaved_body"),
    )
    .danger()
    .ok_text(i18n_common(cx, "discard_unsaved_confirm"))
    .ok_shortcut(humanize_keystroke("secondary-enter"))
    .cancel_text(i18n_common(cx, "cancel"))
    .on_ok(move |_, window, cx| {
        confirmed.set(true);
        if let Some(action) = proceed.borrow_mut().take() {
            action(window, cx);
        }
        true
    })
    .on_close(move |_, window, cx| {
        if !confirmed_on_close.get()
            && let Some(cancel) = on_cancel.borrow_mut().take()
        {
            cancel(window, cx);
        }
    })
    .open(window, cx);
}

impl EventEmitter<EditorEvent> for ZedisEditor {}

impl ZedisEditor {
    /// Returns `true` when the active value editor or collection drawer holds unsaved edits.
    pub fn has_unsaved_edits(&self, cx: &App) -> bool {
        self.bytes_editor
            .as_ref()
            .is_some_and(|editor| editor.read(cx).is_value_modified())
            || self
                .collection_table
                .as_ref()
                .is_some_and(|(_, table)| table.read(cx).is_form_dirty(cx))
    }

    #[cfg(test)]
    pub(crate) fn bytes_editor_for_test(&self) -> Option<Entity<ZedisBytesEditor>> {
        self.bytes_editor.clone()
    }

    /// Returns `true` when auto-refresh is configured and currently paused due to unsaved edits.
    pub(super) fn auto_refresh_paused(&self, cx: &App) -> bool {
        self.auto_refresh_interval_sec > 0 && self.has_unsaved_edits(cx)
    }

    pub(super) fn emit_dirty_changed_if_toggled(&mut self, cx: &mut Context<Self>) {
        let dirty = self.has_unsaved_edits(cx);
        if dirty != self.last_dirty_emitted {
            self.last_dirty_emitted = dirty;
            cx.emit(EditorEvent::DirtyChanged);
        }
    }

    pub(super) fn request_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_unsaved_edits(cx) {
            self.confirm_reload(window, cx);
        } else {
            self.reload(cx);
        }
    }

    pub(super) fn confirm_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.entity().downgrade();
        confirm_discard_unsaved_edits(window, cx, move |_window, cx| {
            let Some(editor) = editor.upgrade() else {
                return;
            };
            editor.update(cx, |this, cx| {
                this.reload(cx);
            });
        });
    }

    pub(super) fn revert_bytes_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bytes_editor) = self.bytes_editor.clone() else {
            return;
        };
        bytes_editor.update(cx, |editor, cx| editor.revert(window, cx));
        self.emit_dirty_changed_if_toggled(cx);
        cx.notify();
    }
}
