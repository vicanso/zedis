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

//! Consumer-group, entry-claim, stream-ID, and XTRIM modal dialogs and forms
//! for [`ZedisStreamEditor`].

use super::ZedisStreamEditor;
use crate::connection::{IDMP_MAX_DURATION_SEC, IDMP_MAX_SIZE};
use crate::helpers::humanize_keystroke;
use crate::states::{
    StreamRefPolicy, StreamTrim, ZedisGlobalStore, dialog_button_props, escalate_dangerous_body, i18n_common,
    i18n_stream_editor,
};
use gpui::{Context, Entity, Render, SharedString, Window, div, prelude::*, rems};
use gpui_kit::TestSupportExt;
use gpui_kit::component::{
    ActiveTheme, Selectable, Sizable, WindowExt,
    alert::Alert,
    button::Button,
    h_flex,
    input::{Input, InputState},
    label::Label,
    v_flex,
};
use rust_i18n::t;
use zedis_ui::ZedisDialog;

pub(super) const IDMP_DURATION_INPUT_ID: &str = "stream-idmp-duration-input";
pub(super) const IDMP_MAXSIZE_INPUT_ID: &str = "stream-idmp-maxsize-input";
pub(super) const IDMP_ERROR_ID: &str = "stream-idmp-error";

pub(super) fn parse_idmp_cfg_inputs(
    duration_raw: &str,
    maxsize_raw: &str,
) -> Result<(Option<u64>, Option<u64>), &'static str> {
    let duration_str = duration_raw.trim();
    let maxsize_str = maxsize_raw.trim();
    let duration_sec = if duration_str.is_empty() {
        None
    } else {
        let val = duration_str
            .parse::<u64>()
            .map_err(|_| "configure_idmp_duration_invalid")?;
        if !(1..=IDMP_MAX_DURATION_SEC).contains(&val) {
            return Err("configure_idmp_duration_invalid");
        }
        Some(val)
    };
    let maxsize = if maxsize_str.is_empty() {
        None
    } else {
        let val = maxsize_str
            .parse::<u64>()
            .map_err(|_| "configure_idmp_maxsize_invalid")?;
        if !(1..=IDMP_MAX_SIZE).contains(&val) {
            return Err("configure_idmp_maxsize_invalid");
        }
        Some(val)
    };
    if duration_sec.is_none() && maxsize.is_none() {
        return Err("configure_idmp_empty");
    }
    Ok((duration_sec, maxsize))
}

impl ZedisStreamEditor {
    /// XGROUP CREATE dialog: group name + start ID (defaults to `$`).
    pub(super) fn create_group_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name_state =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_stream_editor(cx, "group_name_placeholder")));
        let id_state = cx.new(|cx| InputState::new(window, cx).default_value("$"));
        let name_label = i18n_stream_editor(cx, "group_name");
        let id_label = i18n_stream_editor(cx, "start_id");
        let id_hint = i18n_stream_editor(cx, "start_id_hint");
        let body = cx.new(|_| StreamCreateGroupForm {
            name: name_state.clone(),
            id: id_state.clone(),
            name_label,
            id_label,
            id_hint,
        });
        let focus_name = name_state.clone();
        let submit_name = name_state;
        let submit_id = id_state;
        let server_state = self.server_state.clone();

        ZedisDialog::new(i18n_stream_editor(cx, "create_group_title"))
            .w(rems(30.).to_pixels(window.rem_size()))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body.clone())
            .on_ok(move |_, _window, cx| {
                let name = submit_name.read(cx).value().to_string();
                if name.trim().is_empty() {
                    // Keep the dialog open until a group name is given.
                    return false;
                }
                let raw_id = submit_id.read(cx).value().to_string();
                let id = if raw_id.trim().is_empty() {
                    "$".to_string()
                } else {
                    raw_id
                };
                server_state.update(cx, |state, cx| {
                    state.create_stream_group(name.trim().to_string().into(), id.into(), cx);
                });
                true
            })
            .open(window, cx);
        focus_name.update(cx, |state, cx| state.focus(window, cx));
    }

    /// XGROUP SETID dialog for a specific group.
    pub(super) fn setid_group_dialog(&mut self, group: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let id_state = cx.new(|cx| InputState::new(window, cx).default_value("$"));
        let id_hint = i18n_stream_editor(cx, "setid_hint");
        let body = cx.new(|_| StreamSingleInputForm {
            input: id_state.clone(),
            hint: id_hint,
        });
        let focus_id = id_state.clone();
        let submit_id = id_state;
        let server_state = self.server_state.clone();

        ZedisDialog::new(i18n_stream_editor(cx, "setid_title"))
            .w(rems(30.).to_pixels(window.rem_size()))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body.clone())
            .on_ok(move |_, _window, cx| {
                let raw_id = submit_id.read(cx).value().to_string();
                if raw_id.trim().is_empty() {
                    return false;
                }
                let group = group.clone();
                server_state.update(cx, |state, cx| {
                    state.set_stream_group_id(group, raw_id.trim().to_string().into(), cx);
                });
                true
            })
            .open(window, cx);
        focus_id.update(cx, |state, cx| state.focus(window, cx));
    }

    /// XGROUP CREATECONSUMER dialog: a consumer name (Redis 6.2+).
    pub(super) fn create_consumer_dialog(&mut self, group: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let name_state =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_stream_editor(cx, "create_consumer_placeholder")));
        let hint = i18n_stream_editor(cx, "create_consumer_hint");
        let body = cx.new(|_| StreamSingleInputForm {
            input: name_state.clone(),
            hint,
        });
        let focus_name = name_state.clone();
        let submit_name = name_state;
        let server_state = self.server_state.clone();

        ZedisDialog::new(i18n_stream_editor(cx, "create_consumer_title"))
            .w(rems(30.).to_pixels(window.rem_size()))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body.clone())
            .on_ok(move |_, _window, cx| {
                let name = submit_name.read(cx).value().trim().to_string();
                if name.is_empty() {
                    return false;
                }
                let group = group.clone();
                server_state.update(cx, |state, cx| {
                    state.create_stream_consumer(group, name.into(), cx);
                });
                true
            })
            .open(window, cx);
        focus_name.update(cx, |state, cx| state.focus(window, cx));
    }

    /// XGROUP DELCONSUMER: pick one of the group's consumers.
    ///
    /// A picker rather than a name field, unlike its create counterpart:
    /// deleting the wrong consumer silently discards its pending entries,
    /// and a typo would have to be *right* to be safe. Each choice carries
    /// its pending count, so the cost is on screen at the moment of the
    /// decision rather than in the toast afterwards.
    pub(super) fn delete_consumer_dialog(
        &mut self,
        group: SharedString,
        consumers: Vec<(SharedString, u64)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if consumers.is_empty() {
            return;
        }
        let hint = i18n_stream_editor(cx, "delete_consumer_hint");
        let picker = cx.new(|_| StreamDeleteConsumerPicker {
            consumers,
            selected: None,
            hint,
        });
        let body = picker.clone();
        let server_state = self.server_state.clone();

        ZedisDialog::new(i18n_stream_editor(cx, "delete_consumer_title"))
            .alert()
            .danger()
            .w(rems(30.).to_pixels(window.rem_size()))
            .ok_text(i18n_common(cx, "delete"))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .child(move || body.clone())
            .on_ok(move |_, _window, cx| {
                let Some(consumer) = picker.read(cx).selected.clone() else {
                    return false;
                };
                let group = group.clone();
                server_state.update(cx, |state, cx| {
                    state.delete_stream_consumer(group, consumer, cx);
                });
                true
            })
            .open(window, cx);
    }

    /// XSETID: the stream's own last-generated id.
    ///
    /// Two steps on purpose. The form takes the id; the confirmation then
    /// says what lowering it means — `XADD` can mint ids that already
    /// existed, and consumer groups keep positions that no longer line up.
    pub(super) fn set_stream_id_dialog(
        &mut self,
        current_last_id: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id_state = cx.new(|cx| InputState::new(window, cx).default_value(current_last_id.to_string()));
        let hint = i18n_stream_editor(cx, "setid_stream_hint");
        let body = cx.new(|_| StreamSingleInputForm {
            input: id_state.clone(),
            hint,
        });
        let focus_id = id_state.clone();
        let submit_id = id_state;
        let server_state = self.server_state.clone();
        let server_id = self.server_state.read(cx).server_id().to_string();

        ZedisDialog::new(i18n_stream_editor(cx, "setid_stream_title"))
            .w(rems(30.).to_pixels(window.rem_size()))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body.clone())
            .on_ok(move |_, window, cx| {
                let id = submit_id.read(cx).value().trim().to_string();
                if id.is_empty() {
                    return false;
                }
                let server_state = server_state.clone();
                let message = i18n_stream_editor(cx, "setid_stream_prompt").to_string();
                // Close this form, then ask. Answering `true` after opening
                // the confirm closed the confirm instead — it is the top of
                // the stack by then — so the form stayed, the question was
                // never seen and `XSETID` never sent (the same bug
                // `open_key_op_form` records for the pops).
                window.close_dialog(cx);
                ZedisDialog::new_alert(
                    i18n_stream_editor(cx, "setid_stream_title"),
                    escalate_dangerous_body(cx, &server_id, message),
                )
                .button_props(dialog_button_props(cx).ok_text(i18n_stream_editor(cx, "setid_stream")))
                .on_ok(move |_, window, cx| {
                    server_state.update(cx, |state, cx| {
                        state.set_stream_id(id.clone().into(), cx);
                    });
                    window.close_dialog(cx);
                    true
                })
                .open(window, cx);
                false
            })
            .open(window, cx);
        focus_id.update(cx, |state, cx| state.focus(window, cx));
    }

    /// XGROUP DESTROY confirmation. Destructive — drops the group and
    /// its entire PEL, so it routes through the standard alert dialog.
    pub(super) fn confirm_destroy_group(&mut self, group: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let message = t!(
            "stream_editor.destroy_group_prompt",
            group = group.as_ref(),
            locale = locale
        )
        .to_string();
        let server_state = self.server_state.clone();
        let server_id = self.server_state.read(cx).server_id().to_string();
        let group_for_ok = group.clone();

        ZedisDialog::new_alert(
            i18n_stream_editor(cx, "destroy_group_title"),
            escalate_dangerous_body(cx, &server_id, message),
        )
        .danger()
        .ok_text(i18n_common(cx, "delete"))
        .cancel_text(i18n_common(cx, "cancel"))
        .ok_shortcut(humanize_keystroke("secondary-enter"))
        .on_ok(move |_, window, cx| {
            let group = group_for_ok.clone();
            server_state.update(cx, |state, cx| {
                state.destroy_stream_group(group, cx);
            });
            window.close_dialog(cx);
            true
        })
        .open(window, cx);
    }

    /// XCLAIM dialog for one pending entry: target consumer name (with quick-pick chips for existing consumers).
    pub(super) fn claim_entry_dialog(
        &mut self,
        group: SharedString,
        entry_id: SharedString,
        consumers: Vec<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = cx.new(|cx| StreamClaimForm::new(consumers, window, cx));
        let focus_consumer = form.read(cx).consumer.clone();
        let body = form.clone();
        let server_state = self.server_state.clone();

        ZedisDialog::new(i18n_stream_editor(cx, "claim_title"))
            .w(rems(30.).to_pixels(window.rem_size()))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body.clone())
            .on_ok(move |_, _window, cx| {
                let consumer = form.read(cx).consumer.read(cx).value().to_string();
                if consumer.trim().is_empty() {
                    return false;
                }
                let group = group.clone();
                let entry_id = entry_id.clone();
                server_state.update(cx, |state, cx| {
                    state.claim_stream_entry(group, consumer.trim().to_string().into(), entry_id, cx);
                });
                true
            })
            .open(window, cx);
        focus_consumer.update(cx, |state, cx| state.focus(window, cx));
    }

    /// XAUTOCLAIM dialog for one group: target consumer, minimum idle
    /// time and how many entries to claim at most.
    pub(super) fn autoclaim_dialog(
        &mut self,
        group: SharedString,
        consumers: Vec<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = cx.new(|cx| StreamAutoclaimForm::new(consumers, window, cx));
        let focus_consumer = form.read(cx).consumer.clone();
        let body = form.clone();
        let server_state = self.server_state.clone();

        ZedisDialog::new(i18n_stream_editor(cx, "autoclaim_title"))
            .w(rems(30.).to_pixels(window.rem_size()))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body.clone())
            .on_ok(move |_, _window, cx| {
                let form_ref = form.read(cx);
                let consumer = form_ref.consumer.read(cx).value().to_string();
                if consumer.trim().is_empty() {
                    return false;
                }
                let Ok(min_idle_ms) = form_ref.min_idle.read(cx).value().trim().parse::<u64>() else {
                    return false;
                };
                let Ok(count) = form_ref.count.read(cx).value().trim().parse::<usize>() else {
                    return false;
                };
                if count == 0 {
                    return false;
                }
                let group = group.clone();
                server_state.update(cx, |state, cx| {
                    state.autoclaim_stream_entries(
                        group,
                        consumer.trim().to_string().into(),
                        min_idle_ms,
                        count.min(1000),
                        cx,
                    );
                });
                true
            })
            .open(window, cx);
        focus_consumer.update(cx, |state, cx| state.focus(window, cx));
    }

    /// XTRIM dialog: one input — a plain number trims by MAXLEN (keep
    /// the newest n), an `ms-seq` id trims by MINID (drop older) — plus,
    /// on Redis 8.2+, the reference-policy toggle (KEEPREF / DELREF /
    /// ACKED) — then the standard destructive confirm with the exact
    /// command spelled out (PROD-escalated).
    pub(super) fn trim_stream_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let show_policy = self.server_state.read(cx).supports_stream_ref_policies();
        let form = cx.new(|cx| StreamTrimForm::new(show_policy, window, cx));
        let focus_threshold = form.read(cx).threshold.clone();
        let body = form.clone();
        let server_state = self.server_state.clone();
        let server_id = self.server_state.read(cx).server_id().to_string();

        ZedisDialog::new(i18n_stream_editor(cx, "trim_title"))
            .w(rems(30.).to_pixels(window.rem_size()))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body.clone())
            .on_ok(move |_, window, cx| {
                let (raw, policy) = {
                    let form = form.read(cx);
                    (
                        form.threshold.read(cx).value().trim().to_string(),
                        form.policy_to_send(),
                    )
                };
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                let (trim, mut message) = if raw.contains('-') {
                    let message = t!("stream_editor.trim_confirm_minid", id = raw.as_str(), locale = locale);
                    (StreamTrim::MinId(raw.clone()), message.to_string())
                } else if let Ok(n) = raw.parse::<u64>() {
                    let message = t!("stream_editor.trim_confirm_maxlen", n = n, locale = locale);
                    (StreamTrim::MaxLen(n), message.to_string())
                } else {
                    // Neither a count nor an id — keep the dialog open.
                    return false;
                };
                // A non-default reference policy changes what the trim does
                // to consumer groups — spell it in the confirm (the option
                // word is the command syntax, deliberately untranslated).
                if let Some(policy) = policy.filter(|p| *p != StreamRefPolicy::KeepRef) {
                    message = format!("{message} · {}", policy.word());
                }
                // Close the form ourselves before stacking the confirm on
                // top — returning true would auto-close the *topmost*
                // dialog, i.e. the alert we are about to open.
                window.close_dialog(cx);
                let server_state = server_state.clone();
                ZedisDialog::new_alert(
                    i18n_stream_editor(cx, "trim_title"),
                    escalate_dangerous_body(cx, &server_id, message),
                )
                .danger()
                .ok_text(i18n_stream_editor(cx, "trim"))
                .cancel_text(i18n_common(cx, "cancel"))
                .ok_shortcut(humanize_keystroke("secondary-enter"))
                .on_ok(move |_, window, cx| {
                    let trim = trim.clone();
                    server_state.update(cx, |state, cx| state.trim_stream(trim, policy, cx));
                    window.close_dialog(cx);
                    true
                })
                .open(window, cx);
                false
            })
            .open(window, cx);
        focus_threshold.update(cx, |state, cx| state.focus(window, cx));
    }

    /// `XCFGSET` dialog: configure stream IDMP retention duration and per-producer
    /// max tracked IDs (Redis 8.6+, `floors::STREAM_IDMP`).
    pub(super) fn configure_idmp_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let duration_default = self
            .idmp_config
            .as_ref()
            .and_then(|cfg| cfg.duration_sec)
            .map(|d| d.to_string())
            .unwrap_or_default();
        let maxsize_default = self
            .idmp_config
            .as_ref()
            .and_then(|cfg| cfg.maxsize)
            .map(|m| m.to_string())
            .unwrap_or_default();
        let form = cx.new(|cx| StreamIdmpConfigForm::new(duration_default, maxsize_default, window, cx));
        let focus_duration = form.read(cx).duration.clone();
        let body = form.clone();
        let editor_weak = cx.weak_entity();
        let server_state = self.server_state.clone();

        ZedisDialog::new(i18n_stream_editor(cx, "configure_idmp_title"))
            .w(rems(30.).to_pixels(window.rem_size()))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body.clone())
            .on_ok(move |_, _window, cx| {
                let (duration_raw, maxsize_raw) = {
                    let f = form.read(cx);
                    (
                        f.duration.read(cx).value().to_string(),
                        f.maxsize.read(cx).value().to_string(),
                    )
                };
                match parse_idmp_cfg_inputs(&duration_raw, &maxsize_raw) {
                    Ok((duration_sec, maxsize)) => {
                        if let Some(editor) = editor_weak.upgrade() {
                            editor.update(cx, |this, _cx| {
                                this.idmp_config_dirty = true;
                            });
                        }
                        server_state.update(cx, |state, cx| {
                            state.configure_stream_idmp(duration_sec, maxsize, cx);
                        });
                        true
                    }
                    Err(err_key) => {
                        let msg = i18n_stream_editor(cx, err_key);
                        form.update(cx, |this, cx| {
                            this.error = Some(msg);
                            cx.notify();
                        });
                        false
                    }
                }
            })
            .open(window, cx);
        focus_duration.update(cx, |state, cx| state.focus(window, cx));
    }
}

struct StreamIdmpConfigForm {
    duration: Entity<InputState>,
    maxsize: Entity<InputState>,
    error: Option<SharedString>,
}

impl StreamIdmpConfigForm {
    fn new(duration_default: String, maxsize_default: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let duration = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("100");
            if !duration_default.is_empty() {
                state.set_value(duration_default, window, cx);
            }
            state
        });
        let maxsize = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("100");
            if !maxsize_default.is_empty() {
                state.set_value(maxsize_default, window, cx);
            }
            state
        });
        Self {
            duration,
            maxsize,
            error: None,
        }
    }
}

impl Render for StreamIdmpConfigForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_2()
            .w_full()
            .when_some(self.error.clone(), |this, err| {
                this.child(
                    div()
                        .id(IDMP_ERROR_ID)
                        .test_support()
                        .child(Alert::error("stream-idmp-alert", err).small()),
                )
            })
            .child(
                Label::new(i18n_stream_editor(cx, "configure_idmp_duration_label"))
                    .text_xs()
                    .text_color(muted),
            )
            .child(Input::new(&self.duration).id(IDMP_DURATION_INPUT_ID))
            .child(
                Label::new(i18n_stream_editor(cx, "configure_idmp_maxsize_label"))
                    .text_xs()
                    .text_color(muted),
            )
            .child(Input::new(&self.maxsize).id(IDMP_MAXSIZE_INPUT_ID))
            .child(
                Label::new(i18n_stream_editor(cx, "configure_idmp_hint"))
                    .text_xs()
                    .text_color(muted)
                    .whitespace_normal(),
            )
    }
}

/// The XTRIM dialog body as a **view entity** (a dialog body holding an
/// `InputState` must be one — see the CLAUDE.md dialog gotcha, and the
/// policy toggle needs `cx.notify` to repaint anyway): the threshold input
/// plus, on Redis 8.2+, the reference-policy toggle row.
struct StreamTrimForm {
    threshold: Entity<InputState>,
    /// Offer the KEEPREF / DELREF / ACKED toggle (Redis 8.2+ only).
    show_policy: bool,
    policy: StreamRefPolicy,
}

impl StreamTrimForm {
    fn new(show_policy: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let threshold =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_stream_editor(cx, "trim_placeholder")));
        Self {
            threshold,
            show_policy,
            policy: StreamRefPolicy::default(),
        }
    }

    /// What the dialog submits: `None` when the server predates the
    /// option words (nothing extra is sent on the wire).
    fn policy_to_send(&self) -> Option<StreamRefPolicy> {
        self.show_policy.then_some(self.policy)
    }
}

impl Render for StreamTrimForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        // Option words are command syntax — shown verbatim, tooltips carry
        // the localized meaning.
        let policies: [(StreamRefPolicy, &'static str); 3] = [
            (StreamRefPolicy::KeepRef, "trim_policy_keepref_tooltip"),
            (StreamRefPolicy::DelRef, "trim_policy_delref_tooltip"),
            (StreamRefPolicy::Acked, "trim_policy_acked_tooltip"),
        ];
        v_flex()
            .gap_2()
            .w_full()
            .child(Input::new(&self.threshold))
            .child(Label::new(i18n_stream_editor(cx, "trim_hint")).text_xs())
            .when(self.show_policy, |this| {
                let mut row = h_flex().gap_1().items_center().child(
                    Label::new(i18n_stream_editor(cx, "trim_policy_label"))
                        .text_xs()
                        .text_color(muted),
                );
                for (policy, tooltip_key) in policies {
                    let active = self.policy == policy;
                    row = row.child(
                        Button::new(SharedString::from(format!("stream-trim-{}", policy.word())))
                            .xsmall()
                            .outline()
                            .selected(active)
                            .label(policy.word())
                            .tooltip(i18n_stream_editor(cx, tooltip_key))
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                this.policy = policy;
                                cx.notify();
                            })),
                    );
                }
                this.child(row)
            })
    }
}

/// View entity for the `XCLAIM` dialog body (target consumer input + optional
/// quick-pick consumer chips).
struct StreamClaimForm {
    consumer: Entity<InputState>,
    consumers: Vec<SharedString>,
}

impl StreamClaimForm {
    fn new(consumers: Vec<SharedString>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let consumer =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_stream_editor(cx, "claim_consumer_placeholder")));
        Self { consumer, consumers }
    }
}

impl Render for StreamClaimForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_2()
            .w_full()
            .when(!self.consumers.is_empty(), |this| {
                let mut row = h_flex().gap_1().flex_wrap();
                for name in &self.consumers {
                    let pick = name.clone();
                    row = row.child(
                        Button::new(SharedString::from(format!("stream-claim-pick-{name}")))
                            .xsmall()
                            .outline()
                            .label(name.clone())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let pick = pick.clone();
                                this.consumer.update(cx, |input, cx| {
                                    input.set_value(pick, window, cx);
                                });
                                cx.notify();
                            })),
                    );
                }
                this.child(row)
            })
            .child(Input::new(&self.consumer))
            .child(Label::new(i18n_stream_editor(cx, "claim_hint")).text_xs())
    }
}

/// View entity for the `XAUTOCLAIM` dialog body (target consumer input +
/// quick-pick chips, min idle ms, and count).
struct StreamAutoclaimForm {
    consumer: Entity<InputState>,
    min_idle: Entity<InputState>,
    count: Entity<InputState>,
    consumers: Vec<SharedString>,
}

impl StreamAutoclaimForm {
    fn new(consumers: Vec<SharedString>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let consumer =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_stream_editor(cx, "claim_consumer_placeholder")));
        let min_idle = cx.new(|cx| InputState::new(window, cx).default_value("60000"));
        let count = cx.new(|cx| InputState::new(window, cx).default_value("100"));
        Self {
            consumer,
            min_idle,
            count,
            consumers,
        }
    }
}

impl Render for StreamAutoclaimForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_2()
            .w_full()
            .when(!self.consumers.is_empty(), |this| {
                let mut row = h_flex().gap_1().flex_wrap();
                for name in &self.consumers {
                    let pick = name.clone();
                    row = row.child(
                        Button::new(SharedString::from(format!("stream-autoclaim-pick-{name}")))
                            .xsmall()
                            .outline()
                            .label(name.clone())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let pick = pick.clone();
                                this.consumer.update(cx, |input, cx| {
                                    input.set_value(pick, window, cx);
                                });
                                cx.notify();
                            })),
                    );
                }
                this.child(row)
            })
            .child(Input::new(&self.consumer))
            .child(Label::new(i18n_stream_editor(cx, "autoclaim_min_idle")).text_xs())
            .child(Input::new(&self.min_idle))
            .child(Label::new(i18n_stream_editor(cx, "autoclaim_count")).text_xs())
            .child(Input::new(&self.count))
            .child(Label::new(i18n_stream_editor(cx, "autoclaim_hint")).text_xs())
    }
}

struct StreamCreateGroupForm {
    name: Entity<InputState>,
    id: Entity<InputState>,
    name_label: SharedString,
    id_label: SharedString,
    id_hint: SharedString,
}

impl Render for StreamCreateGroupForm {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_2()
            .w_full()
            .child(Label::new(self.name_label.clone()).text_xs())
            .child(Input::new(&self.name))
            .child(Label::new(self.id_label.clone()).text_xs())
            .child(Input::new(&self.id))
            .child(Label::new(self.id_hint.clone()).text_xs())
    }
}

struct StreamSingleInputForm {
    input: Entity<InputState>,
    hint: SharedString,
}

impl Render for StreamSingleInputForm {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_2()
            .w_full()
            .child(Input::new(&self.input))
            .child(Label::new(self.hint.clone()).text_xs())
    }
}

struct StreamDeleteConsumerPicker {
    consumers: Vec<(SharedString, u64)>,
    selected: Option<SharedString>,
    hint: SharedString,
}

impl Render for StreamDeleteConsumerPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut row = h_flex().gap_2().flex_wrap();
        for (name, pending) in &self.consumers {
            let active = self.selected.as_ref() == Some(name);
            let choose = name.clone();
            row = row.child(
                Button::new(SharedString::from(format!("stream-del-consumer-{name}")))
                    .small()
                    .outline()
                    .selected(active)
                    .label(format!("{name} ({pending})"))
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.selected = Some(choose.clone());
                        cx.notify();
                    })),
            );
        }
        v_flex()
            .gap_2()
            .w_full()
            .child(row)
            .child(Label::new(self.hint.clone()).text_xs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::states::ZedisServerState;
    use crate::test_support::init_ui;
    use gpui::{AppContext, TestAppContext, px, size};
    use gpui_kit::component::{Root, Theme};
    use gpui_kit::test::TestWindowExt;

    #[test]
    fn idmp_config_validation_enforces_bounds_and_at_least_one_field() {
        assert_eq!(parse_idmp_cfg_inputs("", ""), Err("configure_idmp_empty"));
        assert_eq!(parse_idmp_cfg_inputs("0", ""), Err("configure_idmp_duration_invalid"));
        assert_eq!(
            parse_idmp_cfg_inputs("86401", ""),
            Err("configure_idmp_duration_invalid")
        );
        assert_eq!(
            parse_idmp_cfg_inputs("abc", "100"),
            Err("configure_idmp_duration_invalid")
        );
        assert_eq!(parse_idmp_cfg_inputs("", "0"), Err("configure_idmp_maxsize_invalid"));
        assert_eq!(
            parse_idmp_cfg_inputs("", "10001"),
            Err("configure_idmp_maxsize_invalid")
        );
        assert_eq!(parse_idmp_cfg_inputs("300", ""), Ok((Some(300), None)));
        assert_eq!(parse_idmp_cfg_inputs("", "500"), Ok((None, Some(500))));
        assert_eq!(
            parse_idmp_cfg_inputs(" 86400 ", " 10000 "),
            Ok((Some(86400), Some(10000)))
        );
    }

    #[gpui::test]
    fn stream_dialogs_scale_width_with_enlarged_rem_size(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut editor_slot = None;
        let handle = cx.open_window(size(px(1000.), px(720.)), |window, cx| {
            let view = cx.new(|cx| ZedisStreamEditor::new(server_state.clone(), window, cx));
            editor_slot = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        let editor = editor_slot.expect("stream editor created");

        cx.update_window(handle.into(), |_, window, cx| {
            editor.update(cx, |this, cx| this.configure_idmp_dialog(window, cx));
        })
        .expect("window is open");
        cx.run_until_parked();

        let width_14 = cx
            .update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                let input = window.find(IDMP_DURATION_INPUT_ID);
                assert!(input.visible());
                let w = input.bounds().size.width;
                window.close_dialog(cx);
                w
            })
            .expect("window is open");
        cx.run_until_parked();

        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(20.)));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            editor.update(cx, |this, cx| this.configure_idmp_dialog(window, cx));
        })
        .expect("window is open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let duration_input = window.find(IDMP_DURATION_INPUT_ID);
            let maxsize_input = window.find(IDMP_MAXSIZE_INPUT_ID);
            assert!(duration_input.visible());
            assert!(maxsize_input.visible());
            assert!(
                duration_input.bounds().size.width > width_14,
                "dialog input width should scale from {width_14:?} to {:?} at 20px rem",
                duration_input.bounds().size.width
            );
            window.close_dialog(cx);
        })
        .expect("window is open");
    }
}
