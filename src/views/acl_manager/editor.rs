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

//! Dialog sub-views for [`ZedisAclManager`]: the ACL user rules editor
//! (`ZedisAclEditor`) and the `ACL DRYRUN` permission tester
//! (`ZedisAclDryRun`).

use super::*;

/// Add/remove `token` in a whitespace-separated rule string. Used by the
/// chip buttons in the editor — clicking the same chip twice undoes itself.
/// Tokens are expected to be whitespace-free literals like `+@read`, `~*`,
/// `nopass`. Order is preserved otherwise.
pub(super) fn toggle_rule_token(current: &str, token: &str) -> String {
    let mut tokens: Vec<&str> = current.split_whitespace().collect();
    if let Some(idx) = tokens.iter().position(|t| *t == token) {
        tokens.remove(idx);
    } else {
        tokens.push(token);
    }
    tokens.join(" ")
}

/// Server-version capabilities governing optional ACL category chips.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct AclEditorCapabilities {
    pub(super) has_redis8_categories: bool,
    pub(super) has_array_category: bool,
}

/// The add/edit form for one ACL user, as a **view entity** rather than
/// elements built inline in the dialog's `child` closure — `InputState` is
/// itself a view, so it wants a stable host (this is the shape
/// `key_tag_dialog` uses).
///
/// The chip rows are laid out as fixed rows instead of one `flex_wrap()` row:
/// a wrapping flex container in the dialog body left the sibling `Input`s
/// unable to render their text or hold a click.
pub(super) struct ZedisAclEditor {
    server_state: Entity<ZedisServerState>,
    pub(super) username_state: Entity<InputState>,
    pub(super) rules_state: Entity<TextareaState>,
    /// Username is the identity of an ACL user, so it is only editable while
    /// creating one.
    is_new: bool,
    caps: AclEditorCapabilities,
    _genpass_task: Option<Task<()>>,
}

impl ZedisAclEditor {
    pub(super) fn new(
        server_state: Entity<ZedisServerState>,
        target: &AclUser,
        is_new: bool,
        caps: AclEditorCapabilities,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> Self {
        let username_state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n_acl(cx, "username_placeholder"))
                .default_value(target.username.clone())
        });
        let rules_state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder(i18n_acl(cx, "rules_placeholder"))
                .default_value(target.to_rules_text())
        });
        Self {
            server_state,
            username_state,
            rules_state,
            is_new,
            caps,
            _genpass_task: None,
        }
    }

    /// `ACL GENPASS` — append the server's own CSPRNG password to the rules
    /// as a `>secret` token. It lands in the textarea in plaintext on
    /// purpose: this is the one moment the password can still be copied,
    /// since `GETUSER` only ever returns its digest.
    fn generate_password(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        let server_id = self.server_state.read(cx).server_id().to_string();
        if server_id.is_empty() {
            return;
        }
        let db = self.server_state.read(cx).db();
        self._genpass_task = Some(cx.spawn_in(window, async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                acl_genpass(&at, None).await
            });
            let result: Result<String> = task.await.map_err(Into::into);
            let _ = handle.update_in(cx, |this, window, cx| match result {
                Ok(password) => this.rules_state.update(cx, |state, cx| {
                    let current = state.value().to_string();
                    let next = if current.trim().is_empty() {
                        format!(">{password}")
                    } else {
                        format!("{} >{password}", current.trim_end())
                    };
                    state.set_value(SharedString::from(next), window, cx);
                }),
                Err(e) => {
                    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                    let msg = t!("acl.op_failed", error = e.to_string(), locale = &locale).to_string();
                    window.push_notification(Notification::error(msg), cx);
                }
            });
        }));
    }

    /// Toggle a literal token on the rules textarea — clicking the same chip
    /// twice undoes itself. Order is otherwise preserved.
    fn chip(&self, id: &'static str, token: &'static str) -> Button {
        let rules = self.rules_state.clone();
        Button::new(id)
            .small()
            .ghost()
            .label(token)
            .on_click(move |_, window, cx| {
                rules.update(cx, |state, cx| {
                    let current = state.value().to_string();
                    let next = toggle_rule_token(&current, token);
                    state.set_value(SharedString::from(next), window, cx);
                });
            })
    }

    /// Replace the whole rules textarea with a templated rule string.
    fn preset(&self, id: &'static str, label: SharedString, rules_text: &'static str) -> Button {
        let rules = self.rules_state.clone();
        Button::new(id)
            .small()
            .outline()
            .label(label)
            .on_click(move |_, window, cx| {
                rules.update(cx, |state, cx| {
                    state.set_value(SharedString::from(rules_text), window, cx);
                });
            })
    }

    fn chip_row(&self, chips: impl IntoIterator<Item = Button>) -> impl IntoElement {
        h_flex().w_full().gap_2().children(chips)
    }
}

impl gpui::Render for ZedisAclEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_3()
            .w_full()
            .child(Label::new(i18n_acl(cx, "username")))
            .child(Input::new(&self.username_state).appearance(true).disabled(!self.is_new))
            .child(Label::new(i18n_acl(cx, "presets")).text_xs())
            .child(self.chip_row([
                self.preset("acl-preset-full", i18n_acl(cx, "preset_full"), "on +@all ~* &*"),
                self.preset(
                    "acl-preset-ro",
                    i18n_acl(cx, "preset_readonly"),
                    "on -@all +@read ~* &*",
                ),
                self.preset("acl-preset-off", i18n_acl(cx, "preset_disabled"), "off"),
                self.preset("acl-preset-clear", i18n_acl(cx, "preset_clear"), ""),
            ]))
            .child(Label::new(i18n_acl(cx, "status_chips")).text_xs())
            .child(self.chip_row([
                self.chip("acl-chip-on", "on"),
                self.chip("acl-chip-off", "off"),
                self.chip("acl-chip-nopass", "nopass"),
                self.chip("acl-chip-sanitize", "sanitize-payload"),
                self.chip("acl-chip-skip-sanitize", "skip-sanitize-payload"),
                self.chip("acl-chip-resetpass", "resetpass"),
            ]))
            .child(Label::new(i18n_acl(cx, "category_chips")).text_xs())
            .child(self.chip_row([
                self.chip("acl-chip-all", "+@all"),
                self.chip("acl-chip-read", "+@read"),
                self.chip("acl-chip-write", "+@write"),
                self.chip("acl-chip-keyspace", "+@keyspace"),
                self.chip("acl-chip-pubsub", "+@pubsub"),
                self.chip("acl-chip-scripting", "+@scripting"),
            ]))
            .child(self.chip_row([
                self.chip("acl-chip-no-dangerous", "-@dangerous"),
                self.chip("acl-chip-no-admin", "-@admin"),
            ]))
            .when(self.caps.has_redis8_categories, |this| {
                let mut second_row = vec![
                    self.chip("acl-chip-cuckoo", "+@cuckoo"),
                    self.chip("acl-chip-topk", "+@topk"),
                    self.chip("acl-chip-cms", "+@cms"),
                    self.chip("acl-chip-tdigest", "+@tdigest"),
                ];
                if self.caps.has_array_category {
                    second_row.push(self.chip("acl-chip-array", "+@array"));
                }
                this.child(self.chip_row([
                    self.chip("acl-chip-json", "+@json"),
                    self.chip("acl-chip-search", "+@search"),
                    self.chip("acl-chip-timeseries", "+@timeseries"),
                    self.chip("acl-chip-bloom", "+@bloom"),
                ]))
                .child(self.chip_row(second_row))
            })
            .child(Label::new(i18n_acl(cx, "wildcards")).text_xs())
            .child(self.chip_row([
                self.chip("acl-chip-allkeys", "~*"),
                self.chip("acl-chip-allchans", "&*"),
                self.chip("acl-chip-resetkeys", "resetkeys"),
                self.chip("acl-chip-resetchans", "resetchannels"),
            ]))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(Label::new(i18n_acl(cx, "rules_help")))
                    .child(
                        Button::new("acl-genpass")
                            .small()
                            .outline()
                            .icon(IconName::Asterisk)
                            .label(i18n_acl(cx, "genpass"))
                            .tooltip(i18n_acl(cx, "genpass_tooltip"))
                            .on_click(cx.listener(|this, _, window, cx| this.generate_password(window, cx))),
                    ),
            )
            .child(Textarea::new(&self.rules_state).appearance(true))
    }
}

/// The `ACL DRYRUN` tester: one user, one command, and the server's own
/// verdict — without running the command. A view entity because it holds an
/// `Input` (see CLAUDE.md's dialog note).
pub(super) struct ZedisAclDryRun {
    server_state: Entity<ZedisServerState>,
    username: SharedString,
    command_state: Entity<InputState>,
    /// `Some(Ok(()))` allowed, `Some(Err(reason))` refused, `None` before
    /// the first run.
    verdict: Option<std::result::Result<(), SharedString>>,
    running: bool,
    _task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ZedisAclDryRun {
    pub(super) fn new(
        server_state: Entity<ZedisServerState>,
        username: SharedString,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> Self {
        let command_state = cx.new(|cx| {
            let input = InputState::new(window, cx).placeholder(i18n_acl(cx, "dryrun_command_placeholder"));
            input.focus(window, cx);
            input
        });
        let subscription = cx.subscribe_in(&command_state, window, |this, _state, event, _window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.run(cx);
            }
        });
        Self {
            server_state,
            username,
            command_state,
            verdict: None,
            running: false,
            _task: None,
            _subscriptions: vec![subscription],
        }
    }

    fn run(&mut self, cx: &mut gpui::Context<Self>) {
        let command = self.command_state.read(cx).value().trim().to_string();
        if command.is_empty() || self.running {
            return;
        }
        let server_id = self.server_state.read(cx).server_id().to_string();
        if server_id.is_empty() {
            return;
        }
        let db = self.server_state.read(cx).db();
        let username = self.username.to_string();
        // The command line as `ACL DRYRUN` wants it: the command and its
        // arguments, already split.
        let args: Vec<String> = command.split_whitespace().map(str::to_string).collect();
        self.running = true;
        self.verdict = None;
        cx.notify();
        self._task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                acl_dryrun(&at, &username, &args).await
            });
            let result: Result<AclDryRun> = task.await.map_err(Into::into);
            let _ = handle.update(cx, |this, cx| {
                this.running = false;
                this.verdict = Some(match result {
                    Ok(AclDryRun::Allowed) => Ok(()),
                    Ok(AclDryRun::Denied(reason)) => Err(reason.into()),
                    Err(e) => Err(e.to_string().into()),
                });
                cx.notify();
            });
        }));
    }
}

impl gpui::Render for ZedisAclDryRun {
    fn render(&mut self, _window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, success, danger) = (theme.muted_foreground, theme.success, theme.danger);
        let verdict = self.verdict.clone().map(|result| match result {
            Ok(()) => (i18n_acl(cx, "dryrun_allowed"), success),
            Err(reason) if reason.is_empty() => (i18n_acl(cx, "dryrun_denied"), danger),
            Err(reason) => (reason, danger),
        });

        v_flex()
            .gap_3()
            .w_full()
            .child(
                Label::new(i18n_acl(cx, "dryrun_hint"))
                    .text_xs()
                    .text_color(muted)
                    .whitespace_normal(),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Input::new(&self.command_state).appearance(true).flex_1())
                    .child(
                        Button::new("acl-dryrun-run")
                            .outline()
                            .icon(IconName::Play)
                            .label(i18n_acl(cx, "dryrun_run"))
                            .loading(self.running)
                            .disabled(self.running)
                            .on_click(cx.listener(|this, _, _window, cx| this.run(cx))),
                    ),
            )
            .children(verdict.map(|(text, color)| {
                Label::new(text)
                    .text_sm()
                    .text_color(color)
                    .whitespace_normal()
                    .font_family(get_mono_font_family())
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_ui;
    use gpui::{AppContext, TestAppContext, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;

    const REDIS8_CHIP_IDS: &[(&str, &str)] = &[
        ("acl-chip-json", "+@json"),
        ("acl-chip-search", "+@search"),
        ("acl-chip-timeseries", "+@timeseries"),
        ("acl-chip-bloom", "+@bloom"),
        ("acl-chip-cuckoo", "+@cuckoo"),
        ("acl-chip-topk", "+@topk"),
        ("acl-chip-cms", "+@cms"),
        ("acl-chip-tdigest", "+@tdigest"),
    ];

    fn open_editor_window(
        cx: &mut TestAppContext,
        caps: AclEditorCapabilities,
    ) -> (gpui::AnyWindowHandle, Entity<ZedisAclEditor>) {
        let server_state = cx.new(|_| ZedisServerState::new_for_test("acl-editor-test"));
        let target = AclUser {
            flags: vec!["on".into()],
            enabled: true,
            ..Default::default()
        };
        let mut editor_slot = None;
        let handle = cx.open_window(size(px(700.), px(640.)), |window, cx| {
            let editor = cx.new(|cx| ZedisAclEditor::new(server_state.clone(), &target, true, caps, window, cx));
            editor_slot = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        cx.run_until_parked();
        (handle.into(), editor_slot.expect("editor created"))
    }

    #[gpui::test]
    fn acl_editor_hides_redis8_chips_below_floor(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _) = open_editor_window(cx, AclEditorCapabilities::default());
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for (id, _) in REDIS8_CHIP_IDS {
                assert!(window.try_find(*id).is_none(), "{id} should be hidden below Redis 8");
            }
            assert!(window.try_find("acl-chip-array").is_none());
        })
        .expect("window rendered");
    }

    #[gpui::test]
    fn acl_editor_toggles_redis8_and_array_chips_by_capability(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, editor) = open_editor_window(
            cx,
            AclEditorCapabilities {
                has_redis8_categories: true,
                has_array_category: false,
            },
        );
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for (id, token) in REDIS8_CHIP_IDS {
                assert_eq!(window.find(*id).label(), Some(*token));
            }
            assert!(window.try_find("acl-chip-vectorset").is_none());
            assert!(window.try_find("acl-chip-array").is_none());
            window.click("acl-chip-json", cx);
        })
        .expect("redis8 chips rendered");
        cx.run_until_parked();

        editor.read_with(cx, |ed, cx| {
            assert_eq!(
                ed.rules_state.read(cx).value().as_ref(),
                "on resetkeys resetchannels +@json"
            );
        });

        // Clicking again removes the token while leaving other rules intact.
        cx.update_window(handle, |_, window, cx| {
            window.click("acl-chip-json", cx);
        })
        .expect("toggle off works");
        cx.run_until_parked();
        editor.read_with(cx, |ed, cx| {
            assert_eq!(ed.rules_state.read(cx).value().as_ref(), "on resetkeys resetchannels");
        });

        // Verify sibling inputs stay interactive alongside the added chip rows.
        cx.update_window(handle, |_, window, cx| {
            let username_id = ("input", editor.read(cx).username_state.entity_id());
            window.click(username_id, cx);
            window.input("reader", cx);
        })
        .expect("username input interactive");
        cx.run_until_parked();
        editor.read_with(cx, |ed, cx| {
            assert_eq!(ed.username_state.read(cx).value().as_ref(), "reader");
        });

        let (handle_88, editor_88) = open_editor_window(
            cx,
            AclEditorCapabilities {
                has_redis8_categories: true,
                has_array_category: true,
            },
        );
        cx.update_window(handle_88, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("acl-chip-array").label(), Some("+@array"));
            window.click("acl-chip-array", cx);
            window.click("acl-chip-search", cx);
        })
        .expect("redis8.8 chips rendered");
        cx.run_until_parked();

        editor_88.read_with(cx, |ed, cx| {
            assert_eq!(
                ed.rules_state.read(cx).value().as_ref(),
                "on resetkeys resetchannels +@array +@search"
            );
        });
    }
}
