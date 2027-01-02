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

//! Self-service TOTP two-factor authentication section (ADR 17).

use super::*;
use crate::connection::BridgeMfaSetup;
use crate::helpers::qr_code_colors;
use gpui::{Bounds, Pixels, Subscription, canvas, fill, point, size};
use gpui_kit::TestSupportExt;
use gpui_kit::base::SelectableText;
use gpui_kit::component::{
    input::{Input, InputEvent, InputState},
    tag::Tag,
};
use qrcodegen::{QrCode, QrCodeEcc};
use std::rc::Rc;

const QR_BOX_SIZE: f32 = 176.;
const QR_QUIET_MODULES: i32 = 4;

pub(super) const MFA_SETUP_START_ID: &str = "account-mfa-setup-start";
pub(super) const MFA_SETUP_CANCEL_ID: &str = "account-mfa-setup-cancel";
pub(super) const MFA_QR_CODE_ID: &str = "account-mfa-qr-code";
pub(super) const MFA_SECRET_COPY_ID: &str = "account-mfa-secret-copy";
pub(super) const MFA_URI_COPY_ID: &str = "account-mfa-uri-copy";
pub(super) const MFA_ENABLE_CODE_ID: &str = "account-mfa-enable-code";
pub(super) const MFA_ENABLE_CONFIRM_ID: &str = "account-mfa-enable-confirm";
pub(super) const MFA_RECOVERY_COPY_ID: &str = "account-mfa-recovery-copy";
pub(super) const MFA_DISABLE_PASSWORD_ID: &str = "account-mfa-disable-password";
pub(super) const MFA_DISABLE_CODE_ID: &str = "account-mfa-disable-code";
pub(super) const MFA_DISABLE_BUTTON_ID: &str = "account-mfa-disable-submit";

pub(super) struct MfaForm {
    pub(super) pending: Option<BridgeMfaSetup>,
    pub(super) recovery_codes: Option<Vec<String>>,
    enable_code: Entity<InputState>,
    disable_password: Entity<InputState>,
    disable_code: Entity<InputState>,
    busy: bool,
    pub(super) status: Option<Status>,
    clear_enable: bool,
    clear_disable: bool,
    _subscriptions: Vec<Subscription>,
}

impl MfaForm {
    pub(super) fn new(window: &mut Window, cx: &mut Context<ZedisAccount>) -> Self {
        let placeholder = i18n_account(cx, "mfa_code_placeholder");
        let enable_code = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()));
        let disable_password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let disable_code = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let mut subscriptions = vec![
            cx.subscribe_in(&enable_code, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && !this.mfa.busy {
                    this.confirm_enable_mfa(cx);
                }
            }),
        ];
        for input in [&disable_password, &disable_code] {
            subscriptions.push(cx.subscribe_in(input, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && !this.mfa.busy {
                    this.confirm_disable_mfa(cx);
                }
            }));
        }
        Self {
            pending: None,
            recovery_codes: None,
            enable_code,
            disable_password,
            disable_code,
            busy: false,
            status: None,
            clear_enable: false,
            clear_disable: false,
            _subscriptions: subscriptions,
        }
    }
}

fn copyable_mono_box(
    cx: &App,
    text_id: &'static str,
    copy_id: &'static str,
    value: impl Into<SharedString>,
) -> AnyElement {
    let value: SharedString = value.into();
    h_flex()
        .gap_2()
        .items_center()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px_2()
                .py_1()
                .rounded(cx.theme().radius)
                .bg(cx.theme().muted)
                .font_family(get_mono_font_family())
                .text_xs()
                .child(SelectableText::new(text_id, value.clone())),
        )
        .child(Clipboard::new(copy_id).value(value).tooltip(i18n_account(cx, "copy")))
        .into_any_element()
}

fn recovery_codes_card(cx: &App, codes: &[String]) -> AnyElement {
    let joined: SharedString = codes.join("\n").into();
    v_flex()
        .gap_2()
        .p_3()
        .border_1()
        .border_color(cx.theme().warning)
        .rounded(cx.theme().radius_lg)
        .child(
            Label::new(i18n_account(cx, "mfa_recovery_title"))
                .text_sm()
                .font_semibold(),
        )
        .child(note(cx, i18n_account(cx, "mfa_recovery_shown_once")))
        .child(
            h_flex()
                .gap_2()
                .items_start()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px_2()
                        .py_1p5()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().muted)
                        .font_family(get_mono_font_family())
                        .text_xs()
                        .child(SelectableText::new("account-mfa-recovery-codes", joined.clone())),
                )
                .child(
                    Clipboard::new(MFA_RECOVERY_COPY_ID)
                        .value(joined)
                        .tooltip(i18n_account(cx, "copy")),
                ),
        )
        .into_any_element()
}

fn qr_code_element(uri: &str, cx: &App) -> Option<AnyElement> {
    let qr = QrCode::encode_text(uri, QrCodeEcc::Medium).ok()?;
    let modules = qr.size();
    let total = modules + QR_QUIET_MODULES * 2;
    let (fg, bg) = qr_code_colors();
    let label = i18n_account(cx, "mfa_qr_label");
    let qr_rc = Rc::new(qr);
    let view = canvas(
        move |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window, _cx| {
            window.paint_quad(fill(bounds, bg));
            let side = bounds.size.width.min(bounds.size.height);
            let cell = px((side.as_f32() / total as f32).floor().max(2.));
            let drawn = cell * total as f32;
            let origin_x = bounds.origin.x + (bounds.size.width - drawn) * 0.5;
            let origin_y = bounds.origin.y + (bounds.size.height - drawn) * 0.5;
            for y in 0..modules {
                for x in 0..modules {
                    if qr_rc.get_module(x, y) {
                        let module = Bounds::new(
                            point(
                                origin_x + cell * (x + QR_QUIET_MODULES) as f32,
                                origin_y + cell * (y + QR_QUIET_MODULES) as f32,
                            ),
                            size(cell, cell),
                        );
                        window.paint_quad(fill(module, fg));
                    }
                }
            }
        },
    )
    .size_full();

    Some(
        v_flex()
            .flex_none()
            .gap_1()
            .child(
                Label::new(label.clone())
                    .text_xs()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                div()
                    .id(MFA_QR_CODE_ID)
                    .test_support()
                    .size(px(QR_BOX_SIZE))
                    .p_1()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(bg)
                    .child(view),
            )
            .into_any_element(),
    )
}

impl ZedisAccount {
    pub(super) fn render_mfa(
        &mut self,
        me: &BridgeOwnAccount,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if std::mem::take(&mut self.mfa.clear_enable) {
            self.mfa.enable_code.update(cx, |s, cx| s.set_value("", window, cx));
        }
        if std::mem::take(&mut self.mfa.clear_disable) {
            self.mfa
                .disable_password
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.mfa.disable_code.update(cx, |s, cx| s.set_value("", window, cx));
        }
        if me.account.locked {
            return note(cx, i18n_account(cx, "mfa_locked")).into_any_element();
        }

        let enabled = me.account.mfa_enabled;
        let status_label = i18n_account(cx, if enabled { "mfa_status_on" } else { "mfa_status_off" });
        let status_tag = if enabled {
            Tag::custom(
                cx.theme().success.opacity(0.15),
                cx.theme().success,
                cx.theme().success.opacity(0.35),
            )
            .small()
            .child(Label::new(status_label).text_xs())
        } else {
            Tag::secondary().small().child(Label::new(status_label).text_xs())
        };

        let mut root = v_flex()
            .gap_3()
            .child(h_flex().gap_2().items_center().child(status_tag))
            .child(note(cx, i18n_account(cx, "mfa_intro")));

        if let Some(codes) = &self.mfa.recovery_codes {
            root = root.child(recovery_codes_card(cx, codes));
        }

        if enabled {
            root = root.child(self.render_mfa_disable(me, cx));
        } else if let Some(setup) = self.mfa.pending.clone() {
            root = root.child(self.render_mfa_pending(&setup, cx));
        } else {
            root = root.child(
                h_flex().child(
                    Button::new(MFA_SETUP_START_ID)
                        .primary()
                        .icon(IconName::KeyRound)
                        .label(i18n_account(cx, "mfa_setup_start"))
                        .loading(self.mfa.busy)
                        .disabled(self.mfa.busy)
                        .on_click(cx.listener(|this, _, _, cx| this.start_mfa_setup(cx))),
                ),
            );
        }

        root.children(status_line(cx, &self.mfa.status)).into_any_element()
    }

    fn render_mfa_pending(&self, setup: &BridgeMfaSetup, cx: &mut Context<Self>) -> AnyElement {
        let form = &self.mfa;
        let qr = qr_code_element(&setup.otpauth_uri, cx);
        let text_fields = v_flex()
            .flex_1()
            .min_w_0()
            .gap_3()
            .child(field(
                cx,
                i18n_account(cx, "mfa_secret_label"),
                copyable_mono_box(cx, "account-mfa-secret-text", MFA_SECRET_COPY_ID, setup.secret.clone()),
            ))
            .child(field(
                cx,
                i18n_account(cx, "mfa_uri_label"),
                copyable_mono_box(cx, "account-mfa-uri-text", MFA_URI_COPY_ID, setup.otpauth_uri.clone()),
            ));
        v_flex()
            .gap_3()
            .p_3()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius_lg)
            .child(note(cx, i18n_account(cx, "mfa_setup_hint")))
            .child(h_flex().gap_4().items_start().children(qr).child(text_fields))
            .child(div().max_w(px(260.)).child(field(
                cx,
                i18n_account(cx, "mfa_code_label"),
                Input::new(&form.enable_code).id(MFA_ENABLE_CODE_ID),
            )))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        submit(MFA_ENABLE_CONFIRM_ID, i18n_account(cx, "mfa_enable_confirm"), form.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_enable_mfa(cx))),
                    )
                    .child(
                        Button::new(MFA_SETUP_CANCEL_ID)
                            .outline()
                            .label(i18n_account(cx, "mfa_setup_cancel"))
                            .disabled(form.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_mfa_setup(cx))),
                    ),
            )
            .into_any_element()
    }

    fn render_mfa_disable(&self, me: &BridgeOwnAccount, cx: &mut Context<Self>) -> AnyElement {
        let form = &self.mfa;
        v_flex()
            .gap_3()
            .max_w(px(360.))
            .child(note(cx, i18n_account(cx, "mfa_disable_intro")))
            .when(me.account.has_password, |col| {
                col.child(field(
                    cx,
                    i18n_account(cx, "current_password"),
                    Input::new(&form.disable_password)
                        .id(MFA_DISABLE_PASSWORD_ID)
                        .mask_toggle(),
                ))
            })
            .child(field(
                cx,
                i18n_account(cx, "mfa_disable_code_label"),
                Input::new(&form.disable_code).id(MFA_DISABLE_CODE_ID),
            ))
            .child(
                h_flex().child(
                    Button::new(MFA_DISABLE_BUTTON_ID)
                        .danger()
                        .label(i18n_account(cx, "mfa_disable_action"))
                        .loading(form.busy)
                        .disabled(form.busy)
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_disable_mfa(cx))),
                ),
            )
            .into_any_element()
    }

    fn start_mfa_setup(&mut self, cx: &mut Context<Self>) {
        self.mfa.busy = true;
        self.mfa.status = None;
        self.mfa.recovery_codes = None;
        cx.notify();
        let request = self.bridge.setup_mfa();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                this.mfa.busy = false;
                match result {
                    Ok(setup) => {
                        this.mfa.pending = Some(setup);
                        this.mfa.clear_enable = true;
                    }
                    Err(e) => this.mfa.status = Status::bad(refusal(cx, &e, &[])),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel_mfa_setup(&mut self, cx: &mut Context<Self>) {
        self.mfa.pending = None;
        self.mfa.status = None;
        self.mfa.clear_enable = true;
        cx.notify();
    }

    fn confirm_enable_mfa(&mut self, cx: &mut Context<Self>) {
        if self.mfa.busy {
            return;
        }
        let code = self.mfa.enable_code.read(cx).value().trim().to_string();
        if code.is_empty() {
            return;
        }
        self.mfa.busy = true;
        self.mfa.status = None;
        cx.notify();
        let request = self.bridge.enable_mfa(code);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                this.mfa.busy = false;
                match result {
                    Ok(codes) => {
                        this.mfa.pending = None;
                        this.mfa.recovery_codes = Some(codes);
                        this.mfa.clear_enable = true;
                        this.mfa.status = Status::good(i18n_account(cx, "mfa_enabled_msg"));
                        this.load_me(cx);
                    }
                    Err(e) => {
                        let known = [(BridgeAccountErrorKind::Invalid, "mfa_code_wrong")];
                        if e.kind == BridgeAccountErrorKind::Invalid {
                            this.mfa.clear_enable = true;
                        }
                        this.mfa.status = Status::bad(refusal(cx, &e, &known));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_disable_mfa(&mut self, cx: &mut Context<Self>) {
        if self.mfa.busy {
            return;
        }
        let has_password = self.me.as_ref().is_some_and(|me| me.account.has_password);
        let password = if has_password {
            self.mfa.disable_password.read(cx).value().to_string()
        } else {
            String::new()
        };
        let code = self.mfa.disable_code.read(cx).value().trim().to_string();
        if code.is_empty() {
            return;
        }
        self.mfa.busy = true;
        self.mfa.status = None;
        cx.notify();
        let request = self.bridge.disable_mfa(password, code);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                this.mfa.busy = false;
                match result {
                    Ok(()) => {
                        this.mfa.recovery_codes = None;
                        this.mfa.clear_disable = true;
                        this.mfa.status = Status::good(i18n_account(cx, "mfa_disabled_msg"));
                        this.load_me(cx);
                    }
                    Err(e) => {
                        let known = [
                            (BridgeAccountErrorKind::Refused, "current_password_wrong"),
                            (BridgeAccountErrorKind::Invalid, "mfa_code_wrong"),
                        ];
                        this.mfa.status = Status::bad(refusal(cx, &e, &known));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
