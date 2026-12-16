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

//! Create/edit Lua library form, templates, validation, and `FUNCTION LOAD`
//! submission for [`ZedisFunctionEditor`].

use super::*;

/// Built-in Lua library templates for the load form.
struct CodeTemplate {
    id: &'static str,
    /// i18n key under `[functions]` for the chip label.
    label_key: &'static str,
    source: &'static str,
}

const TEMPLATES: &[CodeTemplate] = &[
    CodeTemplate {
        id: "hello",
        label_key: "template_hello",
        source: "#!lua name=mylib\n\nredis.register_function(\n  'hello',\n  function(keys, args)\n    return 'hello from mylib'\n  end\n)\n",
    },
    CodeTemplate {
        id: "echo",
        label_key: "template_echo",
        source: "#!lua name=echo_lib\n\nredis.register_function(\n  'echo',\n  function(keys, args)\n    return { keys = keys, args = args }\n  end\n)\n",
    },
    CodeTemplate {
        id: "get",
        label_key: "template_get",
        source: "#!lua name=kv_lib\n\nredis.register_function({\n  function_name = 'get',\n  callback = function(keys, args)\n    return redis.call('GET', keys[1])\n  end,\n  flags = { 'no-writes' }\n})\n",
    },
    CodeTemplate {
        id: "incr",
        label_key: "template_incr",
        source: "#!lua name=counter_lib\n\nredis.register_function(\n  'incrby',\n  function(keys, args)\n    local n = tonumber(args[1]) or 1\n    return redis.call('INCRBY', keys[1], n)\n  end\n)\n",
    },
];

/// In-flight create / edit form. `target_name` is `Some(...)` when
/// editing an existing library so we know what to refresh after the
/// LOAD succeeds, plus REPLACE defaults to true.
pub(super) struct EditForm {
    target_name: Option<SharedString>,
    code: Entity<EditorState>,
    replace: bool,
}

impl ZedisFunctionEditor {
    /// Open the unified create/edit form. `existing` is the library to
    /// pre-fill from, or `None` for a new library.
    pub(super) fn open_form(
        &mut self,
        existing: Option<&FunctionLibrary>,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let default_value: SharedString = existing
            .and_then(|l| l.code.clone().map(SharedString::from))
            .unwrap_or_else(|| SharedString::from(TEMPLATES[0].source));
        let code = cx.new(|cx| {
            // Pass "lua" literally — Lua is registered manually via
            // `register_extra_languages()` at app startup.
            EditorState::new(window, cx)
                .language("lua")
                .line_number(true)
                .indent_guides(true)
                .tab_size(TabSize {
                    tab_size: 2,
                    hard_tabs: false,
                })
                .searchable(true)
                .soft_wrap(false)
                .active_line_only_when_focused(true)
                .default_value(default_value)
        });
        let target_name = existing.map(|l| SharedString::from(l.name.clone()));
        let replace = target_name.is_some();
        self.edit_form = Some(EditForm {
            target_name,
            code,
            replace,
        });
        self.error = None;
        cx.notify();
    }

    fn close_form(&mut self, cx: &mut gpui::Context<Self>) {
        self.edit_form = None;
        cx.notify();
    }

    fn toggle_replace(&mut self, cx: &mut gpui::Context<Self>) {
        if let Some(form) = self.edit_form.as_mut() {
            form.replace = !form.replace;
            cx.notify();
        }
    }

    fn apply_template(&mut self, template_id: &str, window: &mut Window, cx: &mut gpui::Context<Self>) {
        let Some(tpl) = TEMPLATES.iter().find(|t| t.id == template_id) else {
            return;
        };
        let Some(form) = self.edit_form.as_ref() else {
            return;
        };
        let source = tpl.source.to_string();
        form.code.update(cx, |state, cx| {
            state.set_value(source, window, cx);
        });
        cx.notify();
    }

    fn submit(&mut self, cx: &mut gpui::Context<Self>) {
        if !self.server_state.read(cx).can(Capability::FunctionWrite) {
            return;
        }
        let Some(form) = self.edit_form.as_ref() else { return };
        let code = form.code.read(cx).value().to_string();
        if let Err(err) = validate_library_source(&code) {
            let msg = if let crate::connection::LibraryValidateError::InvalidName(ref name) = err {
                SharedString::from(format!("{}: {name}", i18n_functions(cx, err.i18n_key())))
            } else {
                i18n_functions(cx, err.i18n_key())
            };
            self.error = Some(msg);
            cx.notify();
            return;
        }
        let replace = form.replace;
        let target_name = form.target_name.clone();
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        if server_id.is_empty() {
            return;
        }
        self.submitting = true;
        self.error = None;
        self._mutate_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                function_load(&at, &code, replace).await
            });
            let result: Result<String> = task.await.map_err(Into::into);
            let _ = handle.update(cx, |this, cx| {
                this.submitting = false;
                match result {
                    Ok(loaded_name) => {
                        info!(library = loaded_name.as_str(), "FUNCTION LOAD succeeded");
                        let _ = target_name;
                        this.edit_form = None;
                        this.fetch(cx);
                    }
                    Err(e) => {
                        this.error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Form layout: title / hint / templates / validation scroll with the
    /// code editor filling remaining height; REPLACE + Cancel/Load sit in
    /// a sticky footer that never scrolls off-screen.
    pub(super) fn render_form_panel(&self, _window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let Some(form) = self.edit_form.as_ref() else {
            return div().into_any_element();
        };
        let code_input = form.code.clone();
        let target = form.target_name.clone();
        let replace = form.replace;
        let submitting = self.submitting;
        let code_text = form.code.read(cx).value().to_string();

        let validation_banner: Option<gpui::AnyElement> = match validate_library_source(&code_text) {
            Ok(v) => {
                let name_ok: SharedString =
                    format!("{}: {}", i18n_functions(cx, "validate_ok_name"), v.library_name).into();
                let warn = v.warnings.first().map(|k| i18n_functions(cx, k));
                Some(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .rounded_sm()
                        .bg(cx.theme().green.opacity(0.12))
                        .child(Label::new(name_ok).text_xs().text_color(cx.theme().green))
                        .when_some(warn, |this, w| {
                            this.child(Label::new(w).text_xs().text_color(cx.theme().yellow))
                        })
                        .into_any_element(),
                )
            }
            Err(err) => {
                let msg = if let crate::connection::LibraryValidateError::InvalidName(ref name) = err {
                    SharedString::from(format!("{}: {name}", i18n_functions(cx, err.i18n_key())))
                } else {
                    i18n_functions(cx, err.i18n_key())
                };
                Some(
                    div()
                        .px_3()
                        .py_1()
                        .rounded_sm()
                        .bg(cx.theme().red.opacity(0.12))
                        .child(Label::new(msg).text_xs().text_color(cx.theme().red))
                        .into_any_element(),
                )
            }
        };

        let error_banner: Option<gpui::AnyElement> = self.error.as_ref().map(|e| {
            div()
                .px_3()
                .py_2()
                .bg(cx.theme().red.opacity(0.15))
                .child(Label::new(e.clone()).text_color(cx.theme().red).text_xs())
                .into_any_element()
        });

        let title_text = match &target {
            Some(name) => format!("{}: {}", i18n_functions(cx, "edit_title"), name),
            None => i18n_functions(cx, "new_title").to_string(),
        };

        let mut template_btns: Vec<gpui::AnyElement> = Vec::with_capacity(TEMPLATES.len());
        for tpl in TEMPLATES {
            let id = tpl.id;
            template_btns.push(
                Button::new(("fn-tpl", djb2_hash(id)))
                    .outline()
                    .small()
                    .label(i18n_functions(cx, tpl.label_key))
                    .disabled(submitting)
                    .on_click(cx.listener(move |this, _, w, cx| this.apply_template(id, w, cx)))
                    .into_any_element(),
            );
        }

        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .when_some(error_banner, |this, banner| this.child(banner))
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .gap_2()
                    .p_4()
                    .child(Label::new(title_text).text_sm().text_color(cx.theme().foreground))
                    .child(Label::new(i18n_functions(cx, "code_hint")).text_xs().text_color(muted))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Label::new(i18n_functions(cx, "templates_label"))
                                    .text_xs()
                                    .text_color(muted),
                            )
                            .children(template_btns),
                    )
                    .when_some(validation_banner, |this, b| this.child(b))
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(200.0))
                            .w_full()
                            .border_1()
                            .border_color(cx.theme().border)
                            .rounded_sm()
                            .child(
                                Editor::new(&code_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .h_full()
                                    .font_family(get_mono_font_family()),
                            ),
                    ),
            )
            // Sticky footer — always visible while editing.
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().background)
                    .child(
                        Button::new("functions-replace")
                            .small()
                            .outline()
                            .selected(replace)
                            .label("REPLACE")
                            .on_click(cx.listener(|this, _, _w, cx| this.toggle_replace(cx))),
                    )
                    .child(
                        Label::new(i18n_functions(cx, "replace_hint"))
                            .text_xs()
                            .text_color(muted),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("functions-cancel")
                            .small()
                            .outline()
                            .disabled(submitting)
                            .label(i18n_common(cx, "cancel"))
                            .on_click(cx.listener(|this, _, _w, cx| this.close_form(cx))),
                    )
                    .child(
                        Button::new("functions-submit")
                            .small()
                            .primary()
                            .disabled(submitting)
                            .label(i18n_functions(cx, "submit"))
                            .on_click(cx.listener(|this, _, _w, cx| this.submit(cx))),
                    ),
            )
            .into_any_element()
    }
}
