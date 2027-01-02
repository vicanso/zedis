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

use gpui::{
    AnyElement, App, ClickEvent, FocusHandle, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels,
    SharedString, Styled, Window, div,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::dialog::{Confirm, DialogButtonProps, DialogFooter};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme, Icon, Theme, WindowExt, h_flex};
use std::cell::Cell;
use std::rc::Rc;

/// High-contrast `(bg, text, border)` colors for a dialog confirm button's
/// embedded shortcut [`Kbd`] chip.
///
/// In dark mode, `.danger()` buttons pair a light red fill with a red
/// `button_danger_foreground` fallback, so tinted transparent `Kbd` chips fall
/// well below 4.5:1 contrast. Using the theme's `background` / `foreground`
/// guarantees >= 4.5:1 legibility in both light and dark themes.
fn ok_shortcut_colors(danger: bool, theme: &Theme) -> (Hsla, Hsla, Hsla) {
    if danger {
        (theme.background, theme.foreground, theme.foreground.opacity(0.28))
    } else {
        let fg = theme.button_primary_foreground;
        (fg.opacity(0.18), fg, fg.opacity(0.32))
    }
}

type ZedisDialogOnOk = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static>;
type ZedisDialogOnCancel = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static>;
type ZedisDialogOnClose = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
type ZedisDialogOverlayClosableWhen = Rc<dyn Fn(&App) -> bool + 'static>;

fn run_danger_ok(
    on_ok: Option<&ZedisDialogOnOk>,
    on_close: Option<&ZedisDialogOnClose>,
    window: &mut Window,
    cx: &mut App,
) {
    cx.stop_propagation();
    window.prevent_default();
    let click = ClickEvent::default();
    let should_close = on_ok.map(|f| f(&click, window, cx)).unwrap_or(true);
    if should_close {
        window.close_dialog(cx);
        if let Some(f) = on_close {
            f(&click, window, cx);
        }
    }
}

fn wrap_danger_shortcuts(
    content: impl IntoElement,
    on_ok: Option<ZedisDialogOnOk>,
    on_close: Option<ZedisDialogOnClose>,
    full_width: bool,
) -> impl IntoElement {
    let ok_key = on_ok.clone();
    let close_key = on_close.clone();
    let wrapper = if full_width { div().w_full() } else { div() };
    wrapper
        .capture_action::<Confirm>(move |action, window, cx| {
            if !action.secondary {
                cx.propagate();
                return;
            }
            run_danger_ok(on_ok.as_ref(), on_close.as_ref(), window, cx);
        })
        .capture_key_down(move |e, window, cx| {
            let ks = &e.keystroke;
            if !ks.modifiers.secondary(cx)
                || ks.modifiers.alt
                || ks.modifiers.shift
                || !matches!(ks.key.as_str(), "enter" | "return")
            {
                return;
            }
            run_danger_ok(ok_key.as_ref(), close_key.as_ref(), window, cx);
        })
        .child(content)
}

struct OwnFooterSpec {
    ok_label: Option<SharedString>,
    cancel_label: Option<SharedString>,
    ok_shortcut: Option<SharedString>,
    danger: bool,
    on_ok: Option<ZedisDialogOnOk>,
    on_cancel: Option<ZedisDialogOnCancel>,
    on_close: Option<ZedisDialogOnClose>,
    danger_handles: Option<(FocusHandle, FocusHandle)>,
    plain_ok_focus: Option<FocusHandle>,
}

fn build_own_footer(spec: OwnFooterSpec, theme: &Theme) -> AnyElement {
    let OwnFooterSpec {
        ok_label,
        cancel_label,
        ok_shortcut,
        danger,
        on_ok,
        on_cancel,
        on_close,
        danger_handles,
        plain_ok_focus,
    } = spec;
    // Wire the buttons' `on_click` directly instead of using the stock
    // `DialogAction`/`DialogClose` wrappers: those fire by dispatching an
    // action along the window's focus path, and a dialog whose body holds no
    // focusable element (labels only) never receives it — the focus is still
    // behind the overlay, leaving the buttons dead (upstream FIXME in Dialog's
    // keyboard handling notes the same gap for Escape).
    let mut buttons = Vec::with_capacity(2);
    if let Some(cancel) = cancel_label {
        let cancel_cb = on_cancel;
        let close_cb = on_close.clone();
        let mut cancel_btn = Button::new("zedis-dialog-cancel").label(cancel).outline();
        if let Some((ref cancel_focus, _)) = danger_handles {
            cancel_btn = cancel_btn.track_focus(cancel_focus);
        }
        buttons.push(cancel_btn.on_click(move |e, window, cx| {
            let close = cancel_cb.as_ref().map(|f| f(e, window, cx)).unwrap_or(true);
            if close {
                window.close_dialog(cx);
                if let Some(cb) = &close_cb {
                    cb(e, window, cx);
                }
            }
        }));
    }
    if let Some(ok) = ok_label {
        let ok_cb = on_ok.clone();
        let close_cb = on_close.clone();
        let button = Button::new("zedis-dialog-ok").label(ok);
        let mut button = if danger { button.danger() } else { button.primary() };
        if let Some(ref hint) = ok_shortcut {
            let (bg, fg, border) = ok_shortcut_colors(danger, theme);
            button = button.child(
                Kbd::label(hint.clone())
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .text_color(fg),
            );
        }
        if let Some((_, ref ok_focus)) = danger_handles {
            button = button.track_focus(ok_focus);
        } else if let Some(ref ok_focus) = plain_ok_focus {
            button = button.track_focus(ok_focus);
        }
        buttons.push(button.on_click(move |e, window, cx| {
            // Mirror the ConfirmDialog contract: on_ok returning false keeps the dialog open.
            let close = ok_cb.as_ref().map(|f| f(e, window, cx)).unwrap_or(true);
            if close {
                window.close_dialog(cx);
                if let Some(cb) = &close_cb {
                    cb(e, window, cx);
                }
            }
        }));
    }
    let footer = DialogFooter::new().children(crate::form::platform_buttons(buttons));
    if danger {
        wrap_danger_shortcuts(footer, on_ok, on_close, true).into_any_element()
    } else {
        footer.into_any_element()
    }
}

/// A builder for creating confirmation dialogs with less boilerplate.
///
/// Supports both regular `Dialog` and `AlertDialog` via the `.alert()` method.
///
/// # Examples
///
/// ```ignore
/// ZedisDialog::new()
///     .title("Delete Key")
///     .message("Are you sure?")
///     .button_props(dialog_button_props(cx))
///     .on_ok(move |_, window, cx| {
///         // handle confirmation
///         true
///     })
///     .open(window, cx);
/// ```
#[derive(Default)]
pub struct ZedisDialog {
    title: SharedString,
    icon: Option<Icon>,
    message: Option<SharedString>,
    child: Option<Rc<dyn Fn() -> AnyElement>>,
    footer_child: Option<Rc<dyn Fn() -> AnyElement>>,
    on_ok: Option<ZedisDialogOnOk>,
    on_cancel: Option<ZedisDialogOnCancel>,
    on_close: Option<ZedisDialogOnClose>,
    button_props: Option<DialogButtonProps>,
    overlay_closable: Option<bool>,
    overlay_closable_when: Option<ZedisDialogOverlayClosableWhen>,
    width: Option<Pixels>,
    alert: bool,
    danger: bool,
    ok_text: Option<SharedString>,
    ok_shortcut: Option<SharedString>,
    cancel_text: Option<SharedString>,
}

impl gpui::prelude::FluentBuilder for ZedisDialog {}

impl ZedisDialog {
    /// Creates a new `ZedisDialog` builder with default settings.
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            ..Default::default()
        }
    }
    pub fn new_alert(title: impl Into<SharedString>, message: impl Into<SharedString>) -> Self {
        Self::new(title).alert().message(message).icon(IconName::Info)
    }

    /// Sets the dialog icon, displayed alongside the title.
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Sets a simple text message as the dialog content.
    pub fn message(mut self, message: impl Into<SharedString>) -> Self {
        self.message = Some(message.into());
        self
    }

    /// Sets a custom **footer** element builder, replacing the default
    /// ok/cancel footer built from [`Self::ok_text`] / [`Self::cancel_text`].
    ///
    /// The footer is a sibling of the dialog body, which is the scroll
    /// container — so anything here stays visible however long the body grows.
    /// Put the action row (and anything that must never scroll out of reach,
    /// e.g. a live progress bar) here rather than at the end of `child`.
    ///
    /// Like [`Self::child`], the builder runs on every render, so returning a
    /// view entity gives the footer live state.
    pub fn footer_child<F, E>(mut self, f: F) -> Self
    where
        F: Fn() -> E + 'static,
        E: IntoElement,
    {
        self.footer_child = Some(Rc::new(move || f().into_any_element()));
        self
    }

    /// Sets a custom child element builder for the dialog content.
    ///
    /// The builder is called each time the dialog renders, so it must be
    /// repeatable. Use this for rich content like scrollable containers.
    pub fn child<F, E>(mut self, f: F) -> Self
    where
        F: Fn() -> E + 'static,
        E: IntoElement,
    {
        self.child = Some(Rc::new(move || f().into_any_element()));
        self
    }

    /// Sets the OK button callback.
    ///
    /// Return `true` to close the dialog, `false` to keep it open.
    pub fn on_ok(mut self, on_ok: impl Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static) -> Self {
        self.on_ok = Some(Rc::new(on_ok));
        self
    }

    /// Sets the cancel callback (Escape, close button, or backdrop press).
    ///
    /// Return `true` to close the dialog, `false` to keep it open.
    pub fn on_cancel(mut self, on_cancel: impl Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static) -> Self {
        self.on_cancel = Some(Rc::new(on_cancel));
        self
    }

    /// Sets the callback for when the dialog is closed (after `on_ok` or `on_cancel`).
    pub fn on_close(mut self, on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(on_close));
        self
    }

    /// Sets the dialog button properties (labels, variants).
    pub fn button_props(mut self, button_props: DialogButtonProps) -> Self {
        self.button_props = Some(button_props);
        self
    }

    /// Sets the OK button label. Required for the default footer to render
    /// in non-alert mode (alert mode reads the label from `button_props`
    /// itself, which is render-only and not visible from here).
    pub fn ok_text(mut self, text: impl Into<SharedString>) -> Self {
        self.ok_text = Some(text.into());
        self
    }

    /// Sets the Cancel button label. When unset, no cancel button renders
    /// in the default non-alert footer.
    pub fn cancel_text(mut self, text: impl Into<SharedString>) -> Self {
        self.cancel_text = Some(text.into());
        self
    }

    /// Sets whether clicking the overlay closes the dialog.
    ///
    /// Ignored by an alert dialog: gpui-component deprecated backdrop
    /// dismissal there by design, so a confirm can only be answered by its
    /// buttons.
    pub fn overlay_closable(mut self, overlay_closable: bool) -> Self {
        self.overlay_closable = Some(overlay_closable);
        self
    }

    /// Evaluates whether clicking the backdrop closes the dialog on each render.
    /// Overrides [`Self::overlay_closable`] when set so modals showing one-time
    /// secrets can block backdrop dismissal dynamically.
    pub fn overlay_closable_when(mut self, predicate: impl Fn(&App) -> bool + 'static) -> Self {
        self.overlay_closable_when = Some(Rc::new(predicate));
        self
    }

    /// Override the dialog width. The underlying gpui_component dialog
    /// defaults to 448px, which is too narrow for chip-row layouts.
    pub fn w(mut self, width: impl Into<Pixels>) -> Self {
        self.width = Some(width.into());
        self
    }

    /// Switches to `AlertDialog` mode: a confirmation, answered by its
    /// buttons — OK and, always, Cancel. (gpui-component's alert shows OK
    /// alone unless asked, which left every confirm in the app with one
    /// button, the one that goes ahead.)
    pub fn alert(mut self) -> Self {
        self.alert = true;
        self
    }

    /// Marks an alert as the confirmation of a destructive action: OK is
    /// drawn in the danger colour, `Cancel` receives initial focus so an
    /// immediate `Return` cancels safely without running the destructive
    /// action, and tabbing to the OK button lets `Return` or `Space`
    /// confirm it (alongside pressing `secondary+Enter` or clicking directly).
    ///
    /// Needs [`Self::ok_text`] and [`Self::cancel_text`]: the buttons are
    /// this dialog's own, because an alert's stock buttons send Return and
    /// a click down one path and cannot tell them apart.
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    /// Shows a compact shortcut hint (e.g. `⌘⏎`) inside the confirm button.
    pub fn ok_shortcut(mut self, hint: impl Into<SharedString>) -> Self {
        self.ok_shortcut = Some(hint.into());
        self
    }
}

struct PreparedDialog {
    title: SharedString,
    icon: Option<Icon>,
    message: Option<SharedString>,
    child: Option<Rc<dyn Fn() -> AnyElement>>,
    footer_child: Option<Rc<dyn Fn() -> AnyElement>>,
    on_ok: Option<ZedisDialogOnOk>,
    on_cancel: Option<ZedisDialogOnCancel>,
    on_close: Option<ZedisDialogOnClose>,
    button_props: Option<DialogButtonProps>,
    width: Option<Pixels>,
    danger: bool,
    ignore_enter_confirm: bool,
    own_footer: Option<(Option<SharedString>, Option<SharedString>)>,
    ok_shortcut: Option<SharedString>,
    danger_handles: Option<(FocusHandle, FocusHandle)>,
    plain_ok_focus: Option<FocusHandle>,
}

impl PreparedDialog {
    fn render_body(&self) -> Option<AnyElement> {
        let body = if let Some(ref cf) = self.child {
            Some(cf())
        } else {
            self.message.as_ref().map(|msg| msg.to_string().into_any_element())
        }?;
        if self.danger {
            Some(wrap_danger_shortcuts(body, self.on_ok.clone(), self.on_close.clone(), false).into_any_element())
        } else {
            Some(body)
        }
    }

    fn resolve_on_ok(&self) -> Option<ZedisDialogOnOk> {
        if let Some((_, ref ok_focus)) = self.danger_handles {
            let ok_focus = ok_focus.clone();
            let ok_cb = self.on_ok.clone();
            let cancel_cb = self.on_cancel.clone();
            Some(Rc::new(move |e, window, cx| {
                if ok_focus.is_focused(window) {
                    ok_cb.as_ref().map(|f| f(e, window, cx)).unwrap_or(true)
                } else {
                    cancel_cb.as_ref().map(|f| f(e, window, cx)).unwrap_or(true)
                }
            }))
        } else if let Some(ref ok) = self.on_ok {
            Some(ok.clone())
        } else if self.ignore_enter_confirm {
            // Body-hosted panel modals (no ok button or ok callback) must ignore
            // Enter-triggered Confirm so Enter in a nested input never closes them.
            Some(Rc::new(|_, _, _| false))
        } else {
            None
        }
    }

    fn render_footer(&self, theme: &Theme) -> Option<AnyElement> {
        if let Some(ref ff) = self.footer_child {
            return Some(ff());
        }
        let (ok_label, cancel_label) = self.own_footer.clone()?;
        Some(build_own_footer(
            OwnFooterSpec {
                ok_label,
                cancel_label,
                ok_shortcut: self.ok_shortcut.clone(),
                danger: self.danger,
                on_ok: self.on_ok.clone(),
                on_cancel: self.on_cancel.clone(),
                on_close: self.on_close.clone(),
                danger_handles: self.danger_handles.clone(),
                plain_ok_focus: self.plain_ok_focus.clone(),
            },
            theme,
        ))
    }
}

macro_rules! apply_prepared_dialog {
    ($d:expr, $cfg:expr, $cx:expr) => {{
        let mut d = $d;
        if let Some(i) = &$cfg.icon {
            d = d.title(h_flex().gap_1().child(i.clone()).child($cfg.title.clone()));
        } else {
            d = d.title($cfg.title.clone());
        }
        if let Some(w) = $cfg.width {
            d = d.w(w);
        }
        if let Some(ref bp) = $cfg.button_props {
            d = d.button_props(bp.clone());
        }
        if let Some(body) = $cfg.render_body() {
            d = d.child(body);
        }
        if let Some(ok) = $cfg.resolve_on_ok() {
            d = d.on_ok(move |e, w, cx| ok(e, w, cx));
        }
        if let Some(ref cancel) = $cfg.on_cancel {
            let cancel = cancel.clone();
            d = d.on_cancel(move |e, w, cx| cancel(e, w, cx));
        }
        if let Some(ref cb) = $cfg.on_close {
            let cb = cb.clone();
            d = d.on_close(move |e, w, cx| cb(e, w, cx));
        }
        if let Some(footer) = $cfg.render_footer($cx.theme()) {
            d = d.footer(footer);
        }
        d
    }};
}

impl ZedisDialog {
    /// Opens the dialog on the given window.
    pub fn open(self, window: &mut Window, cx: &mut App) {
        debug_assert!(
            self.alert || self.on_ok.is_none() || self.ok_text.is_some() || self.footer_child.is_some(),
            "ZedisDialog \"{}\" has on_ok but no footer — set .ok_text(…) or .footer_child(…)",
            self.title
        );
        debug_assert!(
            !self.danger || (self.alert && self.ok_text.is_some() && self.cancel_text.is_some()),
            "ZedisDialog \"{}\" is .danger() — it must be an alert with .ok_text(…) and .cancel_text(…)",
            self.title
        );
        let danger = self.danger && self.alert;
        let button_props = if self.alert {
            let mut bp = self.button_props.unwrap_or_default().show_cancel(true);
            if !danger {
                if let Some(ref ok) = self.ok_text {
                    bp = bp.ok_text(ok.clone());
                }
                if let Some(ref cancel) = self.cancel_text {
                    bp = bp.cancel_text(cancel.clone());
                }
            }
            Some(bp)
        } else {
            self.button_props
        };
        let has_custom_body = self.child.is_some();
        let has_custom_footer = self.footer_child.is_some();
        let ignore_enter_confirm = !self.alert && self.on_ok.is_none() && self.ok_text.is_none();
        let own_footer = (self.ok_text.is_some() && (!self.alert || danger))
            .then(|| (self.ok_text.clone(), self.cancel_text.clone()));
        let danger_handles = danger.then(|| (cx.focus_handle(), cx.focus_handle()));
        let plain_ok_focus = (!self.alert && !has_custom_body && own_footer.is_some()).then(|| cx.focus_handle());
        let focus_stock_ok = !danger && !has_custom_body && !has_custom_footer && own_footer.is_none();
        let overlay_closable = self.overlay_closable;
        let overlay_closable_when = self.overlay_closable_when;
        let cfg = PreparedDialog {
            title: self.title,
            icon: self.icon,
            message: self.message,
            child: self.child,
            footer_child: self.footer_child,
            on_ok: self.on_ok,
            on_cancel: self.on_cancel,
            on_close: self.on_close,
            button_props,
            width: self.width,
            danger,
            ignore_enter_confirm,
            own_footer,
            ok_shortcut: self.ok_shortcut,
            danger_handles: danger_handles.clone(),
            plain_ok_focus: plain_ok_focus.clone(),
        };

        if self.alert {
            let initial_focus = Cell::new(true);
            let cancel_focus = danger_handles.map(|(cancel_focus, _)| cancel_focus);
            window.open_alert_dialog(cx, move |dialog, window, cx| {
                if initial_focus.replace(false) {
                    if let Some(ref cancel_focus) = cancel_focus {
                        cancel_focus.focus(window, cx);
                    } else if focus_stock_ok {
                        let shell_focus = window.focused(cx);
                        window.defer(cx, move |window, cx| {
                            if shell_focus.as_ref().is_some_and(|h| h.is_focused(window)) {
                                window.focus_next(cx);
                                window.focus_next(cx);
                            }
                        });
                    }
                }
                apply_prepared_dialog!(dialog, cfg, cx)
            });
        } else {
            let initial_focus = Cell::new(plain_ok_focus.is_some());
            window.open_dialog(cx, move |dialog, window, cx| {
                if initial_focus.replace(false)
                    && let Some(ref ok_focus) = plain_ok_focus
                {
                    ok_focus.focus(window, cx);
                }
                let mut d = apply_prepared_dialog!(dialog, cfg, cx);
                let closable = overlay_closable_when
                    .as_ref()
                    .map(|predicate| predicate(cx))
                    .or(overlay_closable);
                if let Some(oc) = closable {
                    d = d.overlay_closable(oc);
                }
                d
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AnyWindowHandle, AppContext, Context, Render, TestAppContext, div, px, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;
    use std::cell::{Cell, RefCell};

    struct Page;
    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    fn window(cx: &mut TestAppContext) -> AnyWindowHandle {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_reduce_motion(true);
        });
        let handle = cx.open_window(size(px(800.), px(600.)), |window, cx| {
            let page = cx.new(|_| Page);
            Root::new(page, window, cx)
        });
        handle.into()
    }

    /// Opens an alert whose OK records that it ran; `danger` picks the shape.
    fn ask(cx: &mut TestAppContext, handle: AnyWindowHandle, danger: bool) -> Rc<Cell<bool>> {
        let ran = Rc::new(Cell::new(false));
        let seen = ran.clone();
        cx.update_window(handle, |_, window, cx| {
            let dialog = ZedisDialog::new_alert("Delete \"k\"?", "It cannot be undone.")
                .ok_text("Delete")
                .cancel_text("Cancel")
                .on_ok(move |_, _, _| {
                    seen.set(true);
                    true
                });
            let dialog = if danger { dialog.danger() } else { dialog };
            dialog.open(window, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        ran
    }

    fn press_return(cx: &mut TestAppContext, handle: AnyWindowHandle) -> bool {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("enter", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.has_active_dialog(cx))
            .expect("the window is open")
    }

    /// A destructive confirm answers Return with Cancel: it closes and runs
    /// nothing, and only its own Delete button goes ahead. A plain alert's
    /// Return is its OK — which is why every confirm that destroys something
    /// is this shape.
    #[gpui::test]
    fn a_destructive_confirm_answers_return_with_cancel(cx: &mut TestAppContext) {
        let handle = window(cx);

        let ran = ask(cx, handle, true);
        assert!(!press_return(cx, handle), "Return closes it");
        assert!(!ran.get(), "and deletes nothing");

        let ran = ask(cx, handle, true);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(ran.get(), "its Delete button goes ahead");

        let ran = ask(cx, handle, false);
        assert!(!press_return(cx, handle), "Return closes a plain alert");
        assert!(ran.get(), "a plain alert's Return is its OK");

        let ran = Rc::new(Cell::new(false));
        let seen = ran.clone();
        cx.update_window(handle, |_, window, cx| {
            ZedisDialog::new("Accept host key?")
                .message("Fingerprint...")
                .ok_text("Accept")
                .cancel_text("Reject")
                .on_ok(move |_, _, _| {
                    seen.set(true);
                    true
                })
                .open(window, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(!press_return(cx, handle), "Return closes a bodyless message dialog");
        assert!(ran.get(), "a bodyless message dialog's Return is its OK");
    }

    #[gpui::test]
    fn tabbing_to_destructive_ok_confirms_on_return(cx: &mut TestAppContext) {
        let handle = window(cx);

        let ran = ask(cx, handle, true);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("tab", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(!press_return(cx, handle), "Return closes the dialog once OK is focused");
        assert!(ran.get(), "and runs the destructive action");

        // Space on the focused destructive button also confirms once.
        let ran = ask(cx, handle, true);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("tab", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("space", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        let still_open = cx
            .update_window(handle, |_, window, cx| window.has_active_dialog(cx))
            .expect("the window is open");
        assert!(!still_open, "Space closes the dialog");
        assert!(ran.get(), "and runs the destructive action");

        // Pressing Tab twice wraps cleanly back to Cancel with no extra stop
        // (such as a corner close button), regardless of button order.
        let ran = ask(cx, handle, true);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("tab", cx);
            window.render_frame(cx);
            window.press("tab", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(
            !press_return(cx, handle),
            "Return closes the dialog after wrapping to Cancel"
        );
        assert!(!ran.get(), "and does not run the destructive action");
    }

    #[gpui::test]
    fn secondary_enter_confirms_danger_dialog_while_plain_enter_cancels(cx: &mut TestAppContext) {
        let handle = window(cx);

        // Plain Enter on initial Cancel focus cancels without running on_ok.
        let ran = ask(cx, handle, true);
        assert!(!press_return(cx, handle), "plain Enter cancels the danger dialog");
        assert!(!ran.get(), "plain Enter must not run the destructive action");

        // secondary-enter confirms the danger dialog immediately while Cancel has initial focus,
        // and ok_shortcut renders the hint inside the OK button.
        let ran = Rc::new(Cell::new(false));
        let seen = ran.clone();
        cx.update_window(handle, |_, window, cx| {
            ZedisDialog::new_alert("Delete \"k\"?", "It cannot be undone.")
                .danger()
                .ok_text("Delete")
                .cancel_text("Cancel")
                .ok_shortcut("⌘⏎")
                .on_ok(move |_, _, _| {
                    seen.set(true);
                    true
                })
                .open(window, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        let still_open = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert!(
                    gpui_kit::base::test_support::texts(window)
                        .iter()
                        .any(|t| t.text() == "⌘⏎"),
                    "shortcut hint should be rendered on the danger confirm button"
                );
                window.press("secondary-enter", cx);
                window.has_active_dialog(cx)
            })
            .expect("the window is open");
        cx.run_until_parked();
        assert!(!still_open, "secondary-enter closes the danger dialog");
        assert!(ran.get(), "secondary-enter runs the destructive action");

        // When on_ok returns false, secondary-enter keeps the dialog open.
        cx.update_window(handle, |_, window, cx| {
            ZedisDialog::new_alert("Delete \"k\"?", "Hold on.")
                .danger()
                .ok_text("Delete")
                .cancel_text("Cancel")
                .on_ok(|_, _, _| false)
                .open(window, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        let still_open = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.press("secondary-enter", cx);
                window.has_active_dialog(cx)
            })
            .expect("the window is open");
        assert!(still_open, "returning false from on_ok keeps the dialog open");
    }

    fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
        let luminance = |color: Hsla| {
            let gpui::Rgba { r, g, b, .. } = gpui::Rgba::from(color);
            let linear = |c: f32| {
                if c <= 0.03928 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[gpui::test]
    fn danger_ok_shortcut_colors_meet_wcag_aa_contrast(cx: &mut TestAppContext) {
        use gpui_kit::component::ThemeMode;

        let handle = window(cx);
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            cx.update(|cx| Theme::change(mode, None, cx));
            let (bg, fg, _border) = cx.read(|cx| ok_shortcut_colors(true, cx.theme()));
            let ratio = contrast_ratio(fg, bg);
            assert!(
                ratio >= 4.5,
                "danger ok_shortcut contrast in {mode:?} must be >= 4.5:1, got {ratio:.2}"
            );

            cx.update_window(handle, |_, window, cx| {
                ZedisDialog::new_alert("Delete \"k\"?", "It cannot be undone.")
                    .danger()
                    .ok_text("Delete")
                    .cancel_text("Cancel")
                    .ok_shortcut("⌘⏎")
                    .open(window, cx);
            })
            .expect("the window is open");
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert!(
                    gpui_kit::base::test_support::texts(window)
                        .iter()
                        .any(|t| t.text() == "⌘⏎"),
                    "danger ok_shortcut should render in {mode:?}"
                );
                window.close_dialog(cx);
            })
            .expect("the window is open");
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn body_only_dialog_keeps_open_on_enter_in_input_and_emits_press_enter(cx: &mut TestAppContext) {
        use gpui::Subscription;
        use gpui_kit::component::input::{Input, InputEvent, InputState};

        let handle = window(cx);
        let enter_count = Rc::new(Cell::new(0usize));
        let input_entity: Rc<RefCell<Option<gpui::Entity<InputState>>>> = Rc::default();
        let sub_holder: Rc<RefCell<Option<Subscription>>> = Rc::default();

        let count_cb = enter_count.clone();
        let input_holder = input_entity.clone();
        let sub_slot = sub_holder.clone();
        cx.update_window(handle, |_, window, cx| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("name"));
            let sub = cx.subscribe(&input, move |_, event: &InputEvent, _| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    count_cb.set(count_cb.get() + 1);
                }
            });
            *sub_slot.borrow_mut() = Some(sub);
            *input_holder.borrow_mut() = Some(input.clone());
            ZedisDialog::new("Panel modal")
                .child(move || Input::new(&input).id("panel-modal-input"))
                .open(window, cx);
        })
        .expect("window is open");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("panel-modal-input", cx);
            window.input("alice", cx);
            window.press("enter", cx);
        })
        .expect("window is open");
        cx.run_until_parked();

        let still_open = cx
            .update_window(handle, |_, window, cx| window.has_active_dialog(cx))
            .expect("window is open");
        assert!(still_open, "Enter in body-only dialog input must not close modal");
        assert_eq!(enter_count.get(), 1, "InputEvent::PressEnter must still fire");

        // A footer_child-only dialog without ok_text/on_ok (like Export) also stays open on Enter,
        // and on_cancel can block Escape when returning false.
        let allow_close = Rc::new(Cell::new(false));
        let allow_flag = allow_close.clone();
        cx.update_window(handle, |_, window, cx| {
            window.close_dialog(cx);
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("filter"));
            let sub = cx.subscribe(&input, move |_, event: &InputEvent, _| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    enter_count.set(count_cb_val(&enter_count) + 1);
                }
            });
            *sub_slot.borrow_mut() = Some(sub);
            *input_holder.borrow_mut() = Some(input.clone());
            ZedisDialog::new("Footer-child modal")
                .footer_child(|| {
                    DialogFooter::new().child(
                        Button::new("custom-close")
                            .outline()
                            .label("Close")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                })
                .on_cancel(move |_, _, _| allow_flag.get())
                .child(move || Input::new(&input).id("footer-modal-input"))
                .open(window, cx);
        })
        .expect("window is open");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("footer-modal-input", cx);
            window.press("enter", cx);
            assert!(
                window.has_active_dialog(cx),
                "footer_child-only dialog stays open on Enter"
            );
            window.press("escape", cx);
            assert!(
                window.has_active_dialog(cx),
                "on_cancel returning false keeps dialog open"
            );
            allow_close.set(true);
            window.press("escape", cx);
        })
        .expect("window is open");
        cx.run_until_parked();
        let still_open = cx
            .update_window(handle, |_, window, cx| window.has_active_dialog(cx))
            .expect("window is open");
        assert!(!still_open, "on_cancel returning true lets Escape close the dialog");
    }

    fn count_cb_val(cell: &Rc<Cell<usize>>) -> usize {
        cell.get()
    }
}
