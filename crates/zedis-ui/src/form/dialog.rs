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

//! Modal dialog integration for [`ZedisForm`].

use super::{ZedisForm, ZedisFormOptions};
use gpui::{App, Context, Empty, Entity, Pixels, Render, SharedString, Subscription, Window, div, prelude::*};
use gpui_kit::component::WindowExt;
use indexmap::IndexMap;
use std::rc::Rc;

/// Handler closure invoked on dialog form submission.
/// Receives field values as an `IndexMap`, and should return `true` if the
/// submission was handled successfully (the dialog will be closed automatically).
pub(super) type ZedisFormDialogSubmitHandler =
    Rc<dyn Fn(IndexMap<SharedString, SharedString>, &mut Window, &mut App) -> bool + 'static>;

/// Cleanup hook invoked when a form dialog is cancelled or closed (e.g. to
/// abort an in-flight connection test).
pub(super) type ZedisFormDialogCancelHandler = Rc<dyn Fn(&mut App) + 'static>;

/// Reactive banner pinned above the dialog's scroll body so validation errors
/// appear immediately on `form.notify()` without scrolling or refreshing `Root`.
struct DialogAlertBanner {
    form: Entity<ZedisForm>,
    _subscription: Subscription,
}

impl DialogAlertBanner {
    fn new(form: Entity<ZedisForm>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&form, |_, _, cx| cx.notify());
        Self {
            form,
            _subscription: subscription,
        }
    }
}

impl Render for DialogAlertBanner {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.form
            .read(cx)
            .render_error_alert(cx)
            .unwrap_or_else(|| Empty.into_any_element())
    }
}

/// Reactive dialog footer wrapper so action-bar updates (e.g. `Test` loading
/// state, Sentinel master candidates) redraw as soon as `ZedisForm` notifies.
struct DialogFooterHost {
    form: Entity<ZedisForm>,
    _subscription: Subscription,
}

impl DialogFooterHost {
    fn new(form: Entity<ZedisForm>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&form, |_, _, cx| cx.notify());
        Self {
            form,
            _subscription: subscription,
        }
    }
}

impl Render for DialogFooterHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.form
            .update(cx, |form, cx| form.render_action_bar(window, cx))
            .unwrap_or_else(|| div().into_any_element())
    }
}

impl ZedisFormOptions {
    /// Opens this form inside a modal dialog overlay.
    ///
    /// This is a convenience method that wraps the form in a `window.open_dialog`
    /// call, automatically handling dialog close on submit/cancel.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// ZedisFormOptions::new(vec![
    ///     ZedisFormField::new("name", "Name").placeholder("Enter name").focus(),
    ///     ZedisFormField::new("age", "Age").field_type(ZedisFormFieldType::InputNumber),
    /// ])
    /// .title("Add User")
    /// .on_dialog_submit(move |values, window, cx| {
    ///     let name = values.get("name").cloned().unwrap_or_default();
    ///     // ... handle submission ...
    ///     true
    /// })
    /// .open_dialog(window, cx);
    /// ```
    pub fn on_dialog_submit(
        mut self,
        handler: impl Fn(IndexMap<SharedString, SharedString>, &mut Window, &mut App) -> bool + 'static,
    ) -> Self {
        self.dialog_submit = Some(Rc::new(handler));
        self
    }

    /// Run `handler` when the dialog is cancelled or closed without saving.
    pub fn on_dialog_cancel(mut self, handler: impl Fn(&mut App) + 'static) -> Self {
        self.dialog_cancel = Some(Rc::new(handler));
        self
    }

    /// Set the width of the dialog.
    pub fn dialog_width(mut self, width: Pixels) -> Self {
        self.dialog_width = Some(width);
        self
    }

    /// Cap the **entire dialog panel** (title + scroll body + footer), not just
    /// the form fields. The dialog body already scrolls; this only sets `max_h`
    /// on the panel so that scrollbar can engage.
    pub fn dialog_max_height(mut self, max_height: Pixels) -> Self {
        self.dialog_max_height = Some(max_height);
        self
    }

    pub fn open_dialog(mut self, window: &mut Window, cx: &mut App) {
        let cancel_hook = self.dialog_cancel.take();
        // Wrap the dialog-level submit handler into a form-level on_submit.
        // The wrapper auto-closes the dialog when the handler returns true.
        if let Some(dialog_handler) = self.dialog_submit.take() {
            let cancel_for_submit = cancel_hook.clone();
            self.on_submit = Some(Rc::new(move |values, window, cx| {
                if dialog_handler(values, window, cx) {
                    if let Some(hook) = &cancel_for_submit {
                        hook(cx);
                    }
                    window.close_dialog(cx);
                    return true;
                }
                false
            }));
        }

        // Set on_cancel to run any cleanup hook and close the dialog.
        let cancel_for_btn = cancel_hook.clone();
        self.on_cancel = Some(Rc::new(move |window, cx| {
            if let Some(hook) = &cancel_for_btn {
                hook(cx);
            }
            window.close_dialog(cx);
            true
        }));

        let title = self.title.clone();
        self.title = None;
        let dialog_width = self.dialog_width.take();
        let max_height = self.dialog_max_height.take();
        // Create the form and reactive dialog chrome entities once; the dialog
        // builder closure only clones entity handles.
        let form = cx.new(|cx| {
            let mut f = ZedisForm::new("dialog-form", self, window, cx);
            f.in_dialog = true;
            f
        });
        let alert_banner = cx.new(|cx| DialogAlertBanner::new(form.clone(), cx));
        let footer_host = cx.new(|cx| DialogFooterHost::new(form.clone(), cx));

        window.open_dialog(cx, move |dialog, _window, cx| {
            let form_ref = form.read(cx);
            // Multi-tab forms and edited forms stay open when clicking outside
            // the dialog so users don't lose unsaved progress by accident.
            let overlay_closable = form_ref.tabs.is_none() && !form_ref.is_dirty(cx);

            let mut d = dialog.overlay(true).overlay_closable(overlay_closable);
            if let Some(w) = dialog_width {
                d = d.width(w);
            }
            // Apply max_h on the *dialog panel* so its built-in body
            // `overflow_y_scrollbar` can engage.
            if let Some(mh) = max_height {
                d = d.max_h(mh);
            }
            if let Some(t) = &title {
                d = d.title(t.clone());
            }
            // Pin reactive validation errors above the scroll body so they stay
            // visible immediately without scrolling. `flex_none()` keeps it
            // 0px when clean instead of splitting height with the scroll body.
            let alert_for_content = alert_banner.clone();
            let d = d.content(move |content, _, _| content.flex_none().gap_0().child(alert_for_content.clone()));
            let form_for_ok = form.clone();
            let cancel_for_close = cancel_hook.clone();
            d.footer(footer_host.clone())
                .child(form.clone())
                .on_ok(move |_, window, cx| {
                    form_for_ok.update(cx, |form, cx| {
                        form.submit(window, cx);
                    });
                    // Don't close here — the submit handler closes on success.
                    false
                })
                .on_close(move |_, _, cx| {
                    if let Some(hook) = &cancel_for_close {
                        hook(cx);
                    }
                })
        });
    }
}
