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

//! Render implementation for [`ZedisAclManager`] (Users tab, Security Log
//! tab, and per-user cards).

use super::*;

impl gpui::Render for ZedisAclManager {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        // ACL SETUSER / DELUSER are server writes (Capability::AclWrite);
        // read-only keeps the list and whoami visible but hides the editors.
        let can_write = self.server_state.read(cx).can(Capability::AclWrite);
        if let Some(notification) = self.pending_notification.take() {
            window.push_notification(notification, cx);
        }

        let muted = cx.theme().muted_foreground;
        let title = i18n_acl(cx, "title");
        let count_label = if self.users.is_empty() {
            String::new()
        } else {
            format!("({})", self.users.len())
        };
        let on_users = self.tab == AclTab::Users;
        let tab_button = |id: &'static str, key: &'static str, tab: AclTab, cx: &mut gpui::Context<Self>| {
            let active = self.tab == tab;
            Button::new(id)
                .xsmall()
                .outline()
                .selected(active)
                .label(i18n_acl(cx, key))
                .on_click(cx.listener(move |this, _, _w, cx| this.set_tab(tab, cx)))
        };
        let header = panel_header()
            .justify_between()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new("acl-back")
                            .ghost()
                            .small()
                            .icon(IconName::ArrowLeft)
                            .tooltip(back_to_editor_tooltip(cx))
                            .on_click(|_, _w, cx| {
                                cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                                    store.update(cx, |state, cx| state.go_to_view(ServerView::Editor, cx));
                                });
                            }),
                    )
                    .child(Icon::new(IconName::CircleUser))
                    .child(Label::new(title).text_color(cx.theme().foreground))
                    .when(!self.unsupported, |this| {
                        this.child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(tab_button("acl-tab-users", "tab_users", AclTab::Users, cx))
                                .child(tab_button("acl-tab-log", "tab_log", AclTab::Log, cx)),
                        )
                    })
                    .when(on_users, |this| {
                        this.child(Label::new(count_label.clone()).text_color(muted).text_sm())
                            .when(!self.whoami.is_empty(), |this| {
                                this.child(
                                    Label::new(format!("WHOAMI = {}", self.whoami))
                                        .text_color(muted)
                                        .text_xs(),
                                )
                            })
                    })
                    .when(!on_users && self.log_count > 0, |this| {
                        this.child(Label::new(format!("({})", self.log_count)).text_color(muted).text_sm())
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .when(on_users && can_write, |this| {
                        this.child(
                            Button::new("acl-add-user")
                                .outline()
                                .small()
                                .icon(IconName::Plus)
                                .label(i18n_acl(cx, "add_user"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let target = AclUser {
                                        flags: vec!["on".into()],
                                        enabled: true,
                                        ..Default::default()
                                    };
                                    this.open_editor(target, true, window, cx);
                                })),
                        )
                    })
                    // Only a server with an aclfile can save or load one;
                    // elsewhere the hint under the header says why not.
                    .when(on_users && can_write && self.acl_file.is_some(), |this| {
                        this.child(
                            Button::new("acl-save")
                                .outline()
                                .small()
                                .icon(Icon::new(IconName::Save))
                                .label(i18n_acl(cx, AclOp::Save.label_key()))
                                .tooltip(i18n_acl(cx, "save_tooltip"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_acl_op(AclOp::Save, window, cx);
                                })),
                        )
                        .child(
                            Button::new("acl-load")
                                .outline()
                                .small()
                                .icon(Icon::new(IconName::Undo2))
                                .label(i18n_acl(cx, AclOp::Load.label_key()))
                                .tooltip(i18n_acl(cx, "load_tooltip"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_acl_op(AclOp::Load, window, cx);
                                })),
                        )
                    })
                    .when(on_users, |this| {
                        this.when_some(
                            self.server_state.read(cx).blocked_by(Capability::AclWrite),
                            |this, (command, status)| this.child(unavailable_chip(cx, command, status)),
                        )
                    })
                    .when(!on_users && can_write && self.log_count > 0, |this| {
                        this.child(
                            Button::new("acl-log-reset")
                                .outline()
                                .small()
                                .icon(IconName::CircleX)
                                .label(i18n_acl(cx, AclOp::LogReset.label_key()))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_acl_op(AclOp::LogReset, window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("acl-refresh")
                            .outline()
                            .small()
                            .icon(Icon::new(IconName::RotateCw))
                            .tooltip(if on_users {
                                i18n_acl(cx, "refresh_tooltip")
                            } else {
                                i18n_acl(cx, "log_refresh_tooltip")
                            })
                            .loading(if on_users { self.loading } else { self.log_loading })
                            .on_click(cx.listener(|this, _, _window, cx| {
                                if this.tab == AclTab::Users {
                                    this.fetch(cx);
                                } else {
                                    this.fetch_log(cx);
                                }
                            })),
                    ),
            );

        // Where the users actually live. `ACL SETUSER` only changes the
        // running configuration, so a server with an aclfile needs a SAVE
        // and one without needs to say that a restart undoes this page.
        let persistence_hint: Option<SharedString> =
            (on_users && !self.unsupported && self.error.is_none()).then(|| match &self.acl_file {
                Some(path) => {
                    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                    t!("acl.file_label", path = path.as_ref(), locale = locale)
                        .to_string()
                        .into()
                }
                None => i18n_acl(cx, "runtime_only_hint"),
            });

        if !on_users {
            let log_body = if let Some(status) = self.log_block(cx) {
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size_full()
                    .child(unavailable_chip(cx, ServerCommand::AclLog, status))
                    .into_any_element()
            } else if self.log_count == 0 {
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size_full()
                    .px_6()
                    .child(
                        Label::new(if self.log_loading {
                            i18n_common(cx, "loading")
                        } else {
                            i18n_acl(cx, "log_empty")
                        })
                        .text_color(muted)
                        .whitespace_normal(),
                    )
                    .into_any_element()
            } else {
                div()
                    .size_full()
                    .font_family(get_mono_font_family())
                    .child(fitted_table(
                        &self.log_table,
                        DataTable::new(&self.log_table)
                            .stripe(true)
                            .bordered(false)
                            .scrollbar_visible(true, true),
                    ))
                    .into_any_element()
            };
            return v_flex()
                .size_full()
                .overflow_hidden()
                .child(header)
                .child(v_flex().flex_1().w_full().min_h_0().child(log_body))
                .into_any_element();
        }

        let body = if self.unsupported {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size_full()
                .child(Label::new(i18n_acl(cx, "unsupported")).text_color(muted))
                .into_any_element()
        } else if let Some(err) = &self.error {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size_full()
                .child(Label::new(err.clone()).text_color(cx.theme().red))
                .into_any_element()
        } else if self.users.is_empty() {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size_full()
                .child(
                    Label::new(if self.loading {
                        i18n_common(cx, "loading")
                    } else {
                        i18n_acl(cx, "empty")
                    })
                    .text_color(muted),
                )
                .into_any_element()
        } else {
            // Borrowed: every row used to be a deep copy of its user — rules,
            // keys, selectors — made again on each repaint.
            let mut rows: Vec<gpui::AnyElement> = Vec::with_capacity(self.users.len());
            for user in &self.users {
                rows.push(self.render_user_row(user, cx).into_any_element());
            }
            v_flex().gap_2().p_4().w_full().children(rows).into_any_element()
        };

        v_flex()
            .size_full()
            .overflow_hidden()
            .child(header)
            .children(persistence_hint.map(|hint| {
                div()
                    .w_full()
                    .flex_none()
                    .px_4()
                    .py_1()
                    .child(Label::new(hint).text_xs().text_color(muted).whitespace_normal())
            }))
            .child(div().flex_1().w_full().min_h_0().overflow_y_scrollbar().child(body))
            .into_any_element()
    }
}

impl ZedisAclManager {
    fn render_user_row(&self, user: &AclUser, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let can_write = self.server_state.read(cx).can(Capability::AclWrite);
        let muted = cx.theme().muted_foreground;
        let bg = cx.theme().background;
        let border = cx.theme().border;
        let primary = cx.theme().primary;
        let red = cx.theme().red;
        let user_for_edit = user.username.clone();
        let user_for_delete = user.username.clone();
        let user_for_dryrun = user.username.clone();
        let is_default = user.username.as_str() == "default";
        // `ACL DRYRUN` is Redis 7.0 (ACL v2).
        let supports_dryrun = self.server_state.read(cx).supports(floors::ACL_V2);

        let flags_label = if user.flags.is_empty() {
            "—".to_string()
        } else {
            user.flags.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(" ")
        };
        let commands = if user.commands.is_empty() {
            "—".into()
        } else {
            user.commands.clone()
        };
        let keys_summary: SharedString = if user.keys.is_empty() {
            "—".into()
        } else {
            user.keys
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .join(" ")
                .into()
        };
        let channels_summary: SharedString = if user.channels.is_empty() {
            "—".into()
        } else {
            user.channels
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .join(" ")
                .into()
        };

        let status_color = if user.enabled { primary } else { red };

        let username = &user.username;
        v_flex()
            .id(SharedString::from(format!("acl-row-{username}")))
            .gap_1()
            .p_3()
            .rounded_md()
            .bg(bg)
            .border_1()
            .border_color(border)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div().px_1p5().rounded_sm().bg(status_color).child(
                                    Label::new(if user.enabled { "on" } else { "off" })
                                        .text_xs()
                                        .text_color(bg),
                                ),
                            )
                            .child(Label::new(user.username.clone()).text_color(cx.theme().foreground))
                            .child(Label::new(flags_label).text_color(muted).text_xs()),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            // Read-only, so it stays available on a locked
                            // connection — "would this user be allowed to"
                            // is exactly what you ask before granting.
                            .when(supports_dryrun, |this| {
                                let dryrun_id = SharedString::from(format!("acl-dryrun-{username}"));
                                this.child(
                                    Button::new(dryrun_id)
                                        .ghost()
                                        .small()
                                        .icon(IconName::Check)
                                        // Labelled, unlike the edit / delete
                                        // glyphs beside it: a check mark on
                                        // its own reads as "confirm", not
                                        // "test this user's permissions".
                                        .label(i18n_acl(cx, "dryrun_run"))
                                        .tooltip(i18n_acl(cx, "dryrun_tooltip"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.open_dryrun(user_for_dryrun.clone().into(), window, cx);
                                        })),
                                )
                            })
                            .when(can_write, |this| {
                                let edit_id = SharedString::from(format!("acl-edit-{username}"));
                                let delete_id = SharedString::from(format!("acl-delete-{username}"));
                                this.child(
                                    Button::new(edit_id)
                                        .ghost()
                                        .small()
                                        .icon(IconName::FilePenLine)
                                        .tooltip(i18n_acl(cx, "edit_tooltip"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            // Looked up at the click: the list may have
                                            // been reloaded since this row was drawn.
                                            let user =
                                                this.users.iter().find(|user| user.username == user_for_edit).cloned();
                                            if let Some(user) = user {
                                                this.open_editor(user, false, window, cx);
                                            }
                                        })),
                                )
                                .child(
                                    Button::new(delete_id)
                                        .ghost()
                                        .small()
                                        .disabled(is_default)
                                        .icon(IconName::FileXCorner)
                                        .tooltip(i18n_acl(cx, "delete_tooltip"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.confirm_delete(user_for_delete.clone().into(), window, cx);
                                        })),
                                )
                            }),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(Label::new(i18n_acl(cx, "commands")).text_color(muted).text_xs())
                    .child(Label::new(commands).text_xs().whitespace_normal()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(Label::new(i18n_acl(cx, "keys")).text_color(muted).text_xs())
                    .child(Label::new(keys_summary).text_xs().whitespace_normal()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(Label::new(i18n_acl(cx, "channels")).text_color(muted).text_xs())
                    .child(Label::new(channels_summary).text_xs().whitespace_normal()),
            )
            // ACL v2 selectors (7.0+): each additional permission group on
            // its own line, in the exact `( … )` syntax SETUSER accepts —
            // what you read here is what you can paste into the editor.
            .when(!user.selectors.is_empty(), |this| {
                let mut groups = v_flex().gap_0p5().flex_1().min_w_0();
                for (sel_ix, selector) in user.selectors.iter().enumerate() {
                    groups = groups.child(
                        Label::new(selector.to_rule_token())
                            .id(("acl-selector", sel_ix))
                            .text_xs()
                            .whitespace_normal(),
                    );
                }
                this.child(
                    h_flex()
                        .gap_2()
                        .items_start()
                        .child(Label::new(i18n_acl(cx, "selectors")).text_color(muted).text_xs())
                        .child(groups),
                )
            })
            .when(!user.password_digests.is_empty(), |this| {
                let pw_summary: SharedString = user
                    .password_digests
                    .iter()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>()
                    .join(" ")
                    .into();
                this.child(
                    h_flex()
                        .gap_2()
                        .items_start()
                        .child(Label::new(i18n_acl(cx, "passwords")).text_color(muted).text_xs())
                        .child(Label::new(pw_summary).text_xs().whitespace_normal()),
                )
            })
    }
}
