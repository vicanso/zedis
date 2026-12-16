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

//! Header, stats/filter bars, library cards, and function trial-run rows
//! for [`ZedisFunctionEditor`].

use super::*;

impl ZedisFunctionEditor {
    pub(super) fn render_header(&self, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let can_write = self.server_state.read(cx).can(Capability::FunctionWrite);
        let muted = cx.theme().muted_foreground;
        let count = self.libraries.len();
        let count_label = if count == 0 {
            SharedString::default()
        } else {
            SharedString::from(format!("({count})"))
        };
        panel_header()
            .justify_between()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("functions-back")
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
                    .child(Icon::new(IconName::Asterisk))
                    .child(
                        Label::new(i18n_functions(cx, "title"))
                            .font_semibold()
                            .text_color(cx.theme().foreground),
                    )
                    .child(Label::new(count_label).text_color(muted).text_sm()),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .when_some(
                        self.server_state.read(cx).blocked_by(Capability::FunctionWrite),
                        |this, (command, status)| this.child(unavailable_chip(cx, command, status)),
                    )
                    .when(can_write && !self.unsupported, |this| {
                        this.child(
                            Button::new("functions-dump")
                                .ghost()
                                .small()
                                .label(i18n_functions(cx, "dump"))
                                .tooltip(i18n_functions(cx, "dump_tooltip"))
                                .disabled(self.submitting || self.libraries.is_empty())
                                .on_click(cx.listener(|this, _, w, cx| this.dump_to_clipboard(w, cx))),
                        )
                        // Restore reads the clipboard at the press, which a
                        // page may not (`reads_clipboard_on_demand`).
                        .when(reads_clipboard_on_demand(), |this| {
                            this.child(
                                Button::new("functions-restore")
                                    .ghost()
                                    .small()
                                    .label(i18n_functions(cx, "restore"))
                                    .tooltip(i18n_functions(cx, "restore_tooltip"))
                                    .disabled(self.submitting)
                                    .on_click(cx.listener(|this, _, w, cx| this.restore_from_clipboard(w, cx))),
                            )
                        })
                        .child(
                            Button::new("functions-flush")
                                .ghost()
                                .small()
                                .label(i18n_functions(cx, "flush"))
                                .tooltip(i18n_functions(cx, "flush_tooltip"))
                                .disabled(self.submitting || self.libraries.is_empty())
                                .on_click(cx.listener(|this, _, w, cx| this.confirm_flush(w, cx))),
                        )
                    })
                    .when(can_write, |this| {
                        this.child(
                            Button::new("functions-new")
                                .outline()
                                .small()
                                .icon(IconName::Plus)
                                .label(i18n_functions(cx, "new_library"))
                                .disabled(self.submitting || self.unsupported)
                                .on_click(cx.listener(|this, _, w, cx| this.open_form(None, w, cx))),
                        )
                    })
                    // Not a write: stopping a runaway FCALL changes no data,
                    // and a read-only ACL user gets the server's answer.
                    .when(kills_runaway_scripts() && !self.unsupported, |this| {
                        this.child(
                            Button::new("functions-kill")
                                .ghost()
                                .small()
                                .label(i18n_common(cx, "kill_function_button"))
                                .tooltip(i18n_common(cx, "kill_function_tooltip"))
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.server_state
                                        .update(cx, |state, cx| state.kill_running_script(KillTarget::Function, cx));
                                })),
                        )
                    })
                    .child(
                        Button::new("functions-refresh")
                            .outline()
                            .small()
                            .icon(Icon::new(IconName::RotateCw))
                            .tooltip(i18n_functions(cx, "refresh_tooltip"))
                            .on_click(cx.listener(|this, _, _w, cx| this.fetch(cx))),
                    ),
            )
    }

    pub(super) fn render_stats_bar(&self, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let Some(stats) = self.stats.as_ref() else {
            return div().into_any_element();
        };
        if self.unsupported {
            return div().into_any_element();
        }
        let summary: SharedString = format!(
            "{}: {} · {}: {}",
            i18n_functions(cx, "stats_libraries"),
            stats.libraries_count,
            i18n_functions(cx, "stats_functions"),
            stats.functions_count,
        )
        .into();
        let running: Option<SharedString> = stats.running_name.as_ref().map(|name| {
            let ms = stats.running_duration_ms.unwrap_or(0);
            format!("{}: {name} ({ms} ms)", i18n_functions(cx, "stats_running")).into()
        });
        h_flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(Label::new(summary).text_xs().text_color(muted))
            .when_some(running, |this, text| {
                this.child(Label::new(text).text_xs().text_color(cx.theme().yellow))
            })
            .into_any_element()
    }

    pub(super) fn render_filter_bar(&self, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        if self.unsupported || self.libraries.is_empty() {
            return div().into_any_element();
        }
        h_flex()
            .items_center()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().w(px(280.)).child(Input::new(&self.filter).appearance(true)))
            .into_any_element()
    }

    pub(super) fn render_library_card(
        &mut self,
        lib: Arc<FunctionLibrary>,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl IntoElement {
        let can_write = self.server_state.read(cx).can(Capability::FunctionWrite);
        let can_run = self.server_state.read(cx).can(Capability::EvalScript);
        let muted = cx.theme().muted_foreground;
        let theme_blue = cx.theme().blue;
        let name = lib.name.clone();
        let name_for_id = name.clone();
        let id_hash: u32 = djb2_hash(name_for_id.as_ref());
        let expanded = self.expanded.contains(name.as_str());
        let deleting = self.deleting.as_deref() == Some(name.as_str());
        let engine_chip = self.chip(lib.engine.clone().into(), theme_blue, cx).into_any_element();
        let funcs_count = lib.functions.len();

        // Function name rows with optional FCALL action.
        let mut func_rows: Vec<gpui::AnyElement> = Vec::with_capacity(funcs_count);
        for f in &lib.functions {
            func_rows.push(self.render_function_row(f, can_run, window, cx).into_any_element());
        }

        if expanded
            && !self.code_editors.contains_key(name.as_str())
            && let Some(code) = lib.code.as_ref()
        {
            let value = code.clone();
            let editor = cx.new(|cx| {
                EditorState::new(window, cx)
                    .language("lua")
                    .line_number(true)
                    .indent_guides(true)
                    .soft_wrap(false)
                    .active_line_only_when_focused(true)
                    .default_value(value)
            });
            self.code_editors.insert(name.clone().into(), editor);
        }

        let code_block: Option<gpui::AnyElement> = if expanded {
            if let Some(editor) = self.code_editors.get(name.as_str()) {
                Some(
                    div()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .h(px(CODE_PREVIEW_MAX_HEIGHT))
                        .w_full()
                        .child(
                            Editor::new(editor)
                                .appearance(false)
                                .bordered(false)
                                .disabled(true)
                                .h_full()
                                .w_full()
                                .font_family(get_mono_font_family()),
                        )
                        .into_any_element(),
                )
            } else {
                Some(
                    div()
                        .px_3()
                        .py_2()
                        .child(
                            Label::new(i18n_functions(cx, "code_not_loaded"))
                                .text_color(muted)
                                .text_xs(),
                        )
                        .into_any_element(),
                )
            }
        } else {
            None
        };

        let name_for_expand = name.clone();
        let lib_for_edit = lib.clone();
        let name_for_delete = name.clone();
        let name_for_copy = name.clone();

        v_flex()
            .id(("fn-lib-card", id_hash))
            .border_1()
            .border_color(cx.theme().border)
            .rounded_md()
            .overflow_hidden()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .child(Label::new(name.clone()).text_color(cx.theme().foreground).text_sm())
                    .child(engine_chip)
                    .child(Label::new(format!("{funcs_count} fn")).text_color(muted).text_xs())
                    .child(div().flex_1())
                    .child(
                        Button::new(("fn-copy", id_hash))
                            .ghost()
                            .small()
                            .tooltip(i18n_functions(cx, "copy_name_tooltip"))
                            .icon(IconName::Copy)
                            .on_click(cx.listener(move |_, _, w, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(name_for_copy.clone()));
                                w.push_notification(Notification::info(i18n_common(cx, "copied_to_clipboard")), cx);
                            })),
                    )
                    .child(
                        Button::new(("fn-expand", id_hash))
                            .ghost()
                            .small()
                            .aria_expanded(expanded)
                            .label(if expanded {
                                i18n_functions(cx, "hide_code")
                            } else {
                                i18n_functions(cx, "show_code")
                            })
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                this.toggle_expanded(name_for_expand.clone().into(), cx)
                            })),
                    )
                    .when(can_write, |this| {
                        this.child(
                            Button::new(("fn-edit", id_hash))
                                .outline()
                                .small()
                                .icon(IconName::FilePenLine)
                                .label(i18n_functions(cx, "edit"))
                                .disabled(self.submitting)
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.open_form(Some(lib_for_edit.as_ref()), w, cx)
                                })),
                        )
                    })
                    .when(can_write, |this| {
                        this.child(
                            Button::new(("fn-delete", id_hash))
                                .ghost()
                                .small()
                                .icon(IconName::CircleX)
                                .tooltip(i18n_functions(cx, "delete_tooltip"))
                                .disabled(deleting)
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.confirm_delete(name_for_delete.clone().into(), w, cx)
                                })),
                        )
                    }),
            )
            .when(!func_rows.is_empty(), |this| {
                this.child(
                    v_flex()
                        .gap_1()
                        .px_3()
                        .pb_2()
                        .child(
                            Label::new(i18n_functions(cx, "functions_label"))
                                .text_xs()
                                .text_color(muted),
                        )
                        .children(func_rows),
                )
            })
            .when_some(code_block, |this, block| this.child(block))
    }

    fn render_function_row(
        &mut self,
        meta: &FunctionMeta,
        can_run: bool,
        _window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let fn_name = meta.name.clone();
        let id_hash = djb2_hash(&fn_name);
        let run_open = self.run_expanded.contains(fn_name.as_str());
        let is_running = self.running.as_deref() == Some(fn_name.as_str());
        let flags_text = if meta.flags.is_empty() {
            None
        } else {
            Some(format!(
                "({})",
                meta.flags.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
            ))
        };
        let desc = meta.description.clone();

        let run_block: Option<gpui::AnyElement> = if run_open {
            self.run_forms.get(fn_name.as_str()).map(|form| {
                let result_block: Option<gpui::AnyElement> = form.last.clone().map(|res| {
                    let badge_color = if res.error { cx.theme().red } else { cx.theme().green };
                    let badge_label = if res.error {
                        i18n_functions(cx, "result_error")
                    } else {
                        i18n_functions(cx, "result_ok")
                    };
                    v_flex()
                        .gap_1()
                        .pt_2()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Label::new(i18n_functions(cx, "result_label"))
                                        .text_xs()
                                        .text_color(muted),
                                )
                                .child(Label::new(badge_label).text_xs().text_color(badge_color)),
                        )
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .bg(cx.theme().muted.opacity(0.4))
                                .child(
                                    Label::new(SharedString::from(res.formatted))
                                        .font_family(get_mono_font_family())
                                        .text_xs()
                                        .whitespace_normal()
                                        .text_color(foreground),
                                ),
                        )
                        .into_any_element()
                });

                let fn_for_run = SharedString::from(fn_name.clone());
                let fn_for_ro = SharedString::from(fn_name.clone());
                let readonly = form.readonly;

                div()
                    .mt_1()
                    .ml_2()
                    .px_2()
                    .py_2()
                    .rounded_sm()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .gap_3()
                            .items_start()
                            .child(
                                v_flex()
                                    .gap_1()
                                    .flex_1()
                                    .child(Label::new(i18n_functions(cx, "keys_label")).text_xs().text_color(muted))
                                    .child(Input::new(&form.keys).appearance(true)),
                            )
                            .child(
                                v_flex()
                                    .gap_1()
                                    .flex_1()
                                    .child(Label::new(i18n_functions(cx, "args_label")).text_xs().text_color(muted))
                                    .child(Input::new(&form.args).appearance(true)),
                            )
                            .child(
                                v_flex()
                                    .gap_1()
                                    .child(
                                        Button::new(("fn-ro", id_hash))
                                            .outline()
                                            .selected(readonly)
                                            .label(if readonly { "FCALL_RO" } else { "FCALL" })
                                            .tooltip(i18n_functions(cx, "fcall_ro_tooltip"))
                                            .on_click(cx.listener(move |this, _, _w, cx| {
                                                this.toggle_run_readonly(fn_for_ro.clone(), cx)
                                            })),
                                    )
                                    .child(
                                        Button::new(("fn-run-btn", id_hash))
                                            .outline()
                                            .icon(IconName::Play)
                                            .label(i18n_functions(cx, "run"))
                                            .disabled(is_running)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.run_fcall(fn_for_run.clone(), window, cx)
                                            })),
                                    ),
                            ),
                    )
                    .when_some(result_block, |this, block| this.child(block))
                    .into_any_element()
            })
        } else {
            None
        };

        let fn_for_toggle = SharedString::from(fn_name.clone());
        let fn_for_copy = fn_name.clone();

        v_flex()
            .id(("fn-row", id_hash))
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Label::new(fn_name.clone())
                            .text_sm()
                            .font_family(get_mono_font_family())
                            .text_color(foreground),
                    )
                    .when_some(flags_text, |this, text| {
                        this.child(Label::new(text).text_xs().text_color(muted))
                    })
                    .when_some(desc, |this, d| this.child(Label::new(d).text_xs().text_color(muted)))
                    .child(div().flex_1())
                    .child(
                        Button::new(("fn-copy-name", id_hash))
                            .ghost()
                            .small()
                            .icon(IconName::Copy)
                            .tooltip(i18n_functions(cx, "copy_fn_tooltip"))
                            .on_click(cx.listener(move |_, _, w, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(fn_for_copy.clone()));
                                w.push_notification(Notification::info(i18n_common(cx, "copied_to_clipboard")), cx);
                            })),
                    )
                    .when(can_run, |this| {
                        this.child(
                            Button::new(("fn-toggle-run", id_hash))
                                .outline()
                                .small()
                                .aria_expanded(run_open)
                                .icon(IconName::Search)
                                .label(if run_open {
                                    i18n_functions(cx, "hide_run")
                                } else {
                                    i18n_functions(cx, "run")
                                })
                                .on_click(
                                    cx.listener(move |this, _, w, cx| this.toggle_run(fn_for_toggle.clone(), w, cx)),
                                ),
                        )
                    }),
            )
            .when_some(run_block, |this, block| this.child(block))
    }

    fn chip(&self, text: SharedString, color: gpui::Hsla, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let bg = color.opacity(0.18);
        let _ = cx;
        div()
            .px_2()
            .rounded_sm()
            .bg(bg)
            .child(Label::new(text).text_xs().text_color(color))
    }
}
