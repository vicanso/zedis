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

//! Index creation, alteration, and drop handlers for [`ZedisSearchManager`].

use super::*;
use gpui::rems;

impl ZedisSearchManager {
    pub(super) fn open_create_dialog(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        // A write: asked of the connection as it is now, so a read-only
        // session or a locked production entry cannot reach it by a key
        // press or a stale button either.
        if !self.can_write_index(cx) {
            return;
        }
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(i18n_search(cx, "create_name_placeholder")));
        let prefixes =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_search(cx, "create_prefixes_placeholder")));
        let first_field_name =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_common(cx, "field_placeholder")));
        self.create_form = Some(CreateIndexForm {
            name,
            on_json: false,
            prefixes,
            fields: vec![CreateFieldRow {
                id: 0,
                name: first_field_name,
                field_type: SharedString::from("TEXT"),
                sortable: false,
                no_stem: false,
                no_index: false,
            }],
            next_field_id: 1,
        });
        cx.notify();
    }

    pub(super) fn close_create_dialog(&mut self, cx: &mut gpui::Context<Self>) {
        self.create_form = None;
        cx.notify();
    }

    /// Open a confirm dialog for `FT.DROPINDEX`. Keeps documents
    /// (data) intact — the destructive `DD` variant is documented in
    /// the dialog body so users who really want it know to go to the
    /// terminal. This is a deliberate guardrail; one click in the
    /// schema header shouldn't be able to nuke an entire dataset.
    pub(super) fn confirm_drop_index(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        // A write: asked of the connection as it is now, so a read-only
        // session or a locked production entry cannot reach it by a key
        // press or a stale button either.
        if !self.can_write_index(cx) {
            return;
        }
        let Some(index) = self.selected_index.clone() else {
            return;
        };
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        if server_id.is_empty() {
            return;
        }
        let entity = cx.entity().downgrade();
        let title = i18n_search(cx, "drop_title");
        // Capture as owned values for the closure — the dialog's
        // on_ok runs in &mut App without our Context.
        let index_for_task = index.clone();
        let server_id_for_task = server_id.clone();
        let body_message: SharedString = format!(
            "{}\n\n{}: {}\n\n{}",
            i18n_search(cx, "drop_message"),
            i18n_search(cx, "drop_index_label"),
            index,
            i18n_search(cx, "drop_dd_hint"),
        )
        .into();
        // A production entry says so in the body, as dropping a function or
        // an ACL user does.
        let body_message = escalate_dangerous_body(cx, &server_id, body_message);
        ZedisDialog::new_alert(title, body_message)
            .danger()
            .ok_text(i18n_search(cx, "drop_confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .on_ok(move |_, _window, cx| {
                let Some(this) = entity.upgrade() else { return true };
                // `on_ok` is `Fn` (callable multiple times), so we
                // clone captured strings each time rather than moving.
                let index_inner = index_for_task.clone();
                let server_id_inner = server_id_for_task.clone();
                this.update(cx, |this, cx| {
                    this.dropping_index = true;
                    this.error = None;
                    let log_name = index_inner.clone();
                    let cmd_index = index_inner.clone();
                    this._drop_task = Some(cx.spawn(async move |handle, cx| {
                        let task = cx.background_spawn(async move {
                            let at = ServerDb::new(&*server_id_inner, db);
                            ft_dropindex(&at, cmd_index.as_ref(), false).await
                        });
                        let result: Result<()> = task.await.map_err(Into::into);
                        let _ = handle.update(cx, |this, cx| {
                            this.dropping_index = false;
                            match result {
                                Ok(()) => {
                                    info!(index = %log_name, "FT.DROPINDEX succeeded");
                                    this.selected_index = None;
                                    this.index_info = None;
                                    this.last_result = None;
                                    this.refresh_indexes(cx);
                                }
                                Err(e) => {
                                    this.error = Some(e.to_string().into());
                                }
                            }
                            cx.notify();
                        });
                    }));
                });
                true
            })
            .open(window, cx);
    }

    pub(super) fn open_add_field_form(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        // A write: asked of the connection as it is now, so a read-only
        // session or a locked production entry cannot reach it by a key
        // press or a stale button either.
        if !self.can_write_index(cx) {
            return;
        }
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(i18n_common(cx, "field_placeholder")));
        self.add_field_form = Some(AddFieldForm {
            name,
            field_type: SharedString::from("TEXT"),
            sortable: false,
            no_stem: false,
            no_index: false,
        });
        cx.notify();
    }

    pub(super) fn close_add_field_form(&mut self, cx: &mut gpui::Context<Self>) {
        self.add_field_form = None;
        cx.notify();
    }

    pub(super) fn set_add_field_type(&mut self, ty: &str, cx: &mut gpui::Context<Self>) {
        let Some(form) = self.add_field_form.as_mut() else {
            return;
        };
        form.field_type = SharedString::from(ty.to_string());
        if ty != "TEXT" {
            form.no_stem = false;
        }
        cx.notify();
    }

    pub(super) fn toggle_add_field_flag(&mut self, flag: CreateFieldFlag, cx: &mut gpui::Context<Self>) {
        let Some(form) = self.add_field_form.as_mut() else {
            return;
        };
        match flag {
            CreateFieldFlag::Sortable => form.sortable = !form.sortable,
            CreateFieldFlag::NoStem => form.no_stem = !form.no_stem,
            CreateFieldFlag::NoIndex => form.no_index = !form.no_index,
        }
        cx.notify();
    }

    pub(super) fn submit_add_field(&mut self, cx: &mut gpui::Context<Self>) {
        // A write: asked of the connection as it is now, so a read-only
        // session or a locked production entry cannot reach it by a key
        // press or a stale button either.
        if !self.can_write_index(cx) {
            return;
        }
        let Some(form) = self.add_field_form.as_ref() else {
            return;
        };
        let Some(index) = self.selected_index.clone() else {
            return;
        };
        let name = form.name.read(cx).value().to_string().trim().to_string();
        if name.is_empty() {
            self.error = Some(i18n_search(cx, "create_name_required"));
            cx.notify();
            return;
        }
        let spec = CreateFieldSpec {
            name: SharedString::from(name).to_string(),
            field_type: form.field_type.clone().to_string(),
            sortable: form.sortable,
            no_stem: form.no_stem,
            no_index: form.no_index,
        };
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        if server_id.is_empty() {
            return;
        }
        self.altering_index = true;
        self.error = None;
        let index_for_task = index.clone();
        self._alter_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                ft_alter_add(&at, index_for_task.as_ref(), &spec).await
            });
            let result: Result<()> = task.await.map_err(Into::into);
            let _ = handle.update(cx, |this, cx| {
                this.altering_index = false;
                match result {
                    Ok(()) => {
                        info!(index = %index, "FT.ALTER ADD succeeded");
                        this.add_field_form = None;
                        // Re-pull FT.INFO so the schema panel
                        // reflects the new attribute immediately.
                        this.select_index(index.clone(), cx);
                    }
                    Err(e) => {
                        this.error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Append a fresh row to the form. Stable id comes from the form's
    /// `next_field_id` counter.
    pub(super) fn add_create_field(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        let Some(form) = self.create_form.as_mut() else { return };
        let id = form.next_field_id;
        form.next_field_id += 1;
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(i18n_common(cx, "field_placeholder")));
        form.fields.push(CreateFieldRow {
            id,
            name,
            field_type: SharedString::from("TEXT"),
            sortable: false,
            no_stem: false,
            no_index: false,
        });
        cx.notify();
    }

    pub(super) fn remove_create_field(&mut self, id: u64, cx: &mut gpui::Context<Self>) {
        let Some(form) = self.create_form.as_mut() else { return };
        // Don't let the form go to zero rows — `FT.CREATE` requires at
        // least one SCHEMA entry, and the empty-state would be
        // confusing to recover from.
        if form.fields.len() <= 1 {
            return;
        }
        form.fields.retain(|f| f.id != id);
        cx.notify();
    }

    pub(super) fn set_create_field_type(&mut self, id: u64, ty: &str, cx: &mut gpui::Context<Self>) {
        let Some(form) = self.create_form.as_mut() else { return };
        for f in form.fields.iter_mut() {
            if f.id == id {
                f.field_type = SharedString::from(ty.to_string());
                // NOSTEM only applies to TEXT; clear it on type switch
                // so submitting doesn't send a wire option Redis will
                // reject.
                if ty != "TEXT" {
                    f.no_stem = false;
                }
                break;
            }
        }
        cx.notify();
    }

    pub(super) fn toggle_create_field_flag(&mut self, id: u64, flag: CreateFieldFlag, cx: &mut gpui::Context<Self>) {
        let Some(form) = self.create_form.as_mut() else { return };
        for f in form.fields.iter_mut() {
            if f.id == id {
                match flag {
                    CreateFieldFlag::Sortable => f.sortable = !f.sortable,
                    CreateFieldFlag::NoStem => f.no_stem = !f.no_stem,
                    CreateFieldFlag::NoIndex => f.no_index = !f.no_index,
                }
                break;
            }
        }
        cx.notify();
    }

    pub(super) fn set_create_key_type(&mut self, on_json: bool, cx: &mut gpui::Context<Self>) {
        if let Some(form) = self.create_form.as_mut() {
            form.on_json = on_json;
            cx.notify();
        }
    }

    /// Validate the form, build the `CreateIndexOptions`, and dispatch
    /// the FT.CREATE task. On validation failure the error is surfaced
    /// inline and the form stays open; on success the form closes once
    /// the request completes and the new index is auto-selected.
    pub(super) fn submit_create_index(&mut self, cx: &mut gpui::Context<Self>) {
        // A write: asked of the connection as it is now, so a read-only
        // session or a locked production entry cannot reach it by a key
        // press or a stale button either.
        if !self.can_write_index(cx) {
            return;
        }
        let Some(form) = self.create_form.as_ref() else { return };
        let name = form.name.read(cx).value().to_string().trim().to_string();
        if name.is_empty() {
            self.error = Some(i18n_search(cx, "create_name_required"));
            cx.notify();
            return;
        }
        let mut fields = Vec::with_capacity(form.fields.len());
        for f in &form.fields {
            let fname = f.name.read(cx).value().to_string().trim().to_string();
            if fname.is_empty() {
                continue;
            }
            fields.push(CreateFieldSpec {
                name: SharedString::from(fname).to_string(),
                field_type: f.field_type.clone().to_string(),
                sortable: f.sortable,
                no_stem: f.no_stem,
                no_index: f.no_index,
            });
        }
        if fields.is_empty() {
            self.error = Some(i18n_search(cx, "create_fields_required"));
            cx.notify();
            return;
        }

        let opts = CreateIndexOptions {
            index: SharedString::from(name.clone()).to_string(),
            on_json: form.on_json,
            prefixes: split_csv(&form.prefixes.read(cx).value()),
            fields,
        };
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        if server_id.is_empty() {
            return;
        }
        self.creating_index = true;
        self.error = None;
        let created_name = SharedString::from(name);
        self._create_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                ft_create(&at, &opts).await
            });
            let result: Result<()> = task.await.map_err(Into::into);
            let _ = handle.update(cx, |this, cx| {
                this.creating_index = false;
                match result {
                    Ok(()) => {
                        info!(index = created_name.as_ref(), "FT.CREATE succeeded");
                        // Close the form, then refresh the index list
                        // and auto-select the freshly created index so
                        // the user can verify the schema landed.
                        this.create_form = None;
                        this.refresh_indexes(cx);
                        this.select_index(created_name, cx);
                    }
                    Err(e) => {
                        this.error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Full-panel create-index form. Replaces the schema/query/results
    /// stack while open. Mutations route through view methods so all
    /// changes hit the standard `cx.notify` redraw path — no shared
    /// `Rc<RefCell<…>>` plumbing needed.
    pub(super) fn render_create_panel(&self, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let Some(form) = self.create_form.as_ref() else {
            return div().into_any_element();
        };
        let name_input = form.name.clone();
        let prefixes_input = form.prefixes.clone();
        let on_json = form.on_json;
        let creating = self.creating_index;

        let mut field_rows: Vec<gpui::AnyElement> = Vec::with_capacity(form.fields.len());
        let row_count = form.fields.len();
        for f in &form.fields {
            field_rows.push(self.render_create_field_row(f, row_count, cx).into_any_element());
        }

        let error_banner: Option<gpui::AnyElement> = self.error.as_ref().map(|e| {
            div()
                .px_3()
                .py_2()
                .bg(cx.theme().red.opacity(0.15))
                .child(Label::new(e.clone()).text_color(cx.theme().red).text_xs())
                .into_any_element()
        });

        v_flex()
            .gap_3()
            .p_4()
            .w_full()
            .when_some(error_banner, |this, banner| this.child(banner))
            // Index name
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        Label::new(i18n_search(cx, "create_name_label"))
                            .text_xs()
                            .text_color(muted),
                    )
                    .child(Input::new(&name_input).appearance(true)),
            )
            // ON HASH | ON JSON toggle
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        Label::new(i18n_search(cx, "create_on_label"))
                            .text_xs()
                            .text_color(muted),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("create-on-hash")
                                    .small()
                                    .outline()
                                    .selected(!on_json)
                                    .label("ON HASH")
                                    .on_click(cx.listener(|this, _, _w, cx| this.set_create_key_type(false, cx))),
                            )
                            .child(
                                Button::new("create-on-json")
                                    .small()
                                    .outline()
                                    .selected(on_json)
                                    .label("ON JSON")
                                    .on_click(cx.listener(|this, _, _w, cx| this.set_create_key_type(true, cx))),
                            ),
                    ),
            )
            // Prefixes
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        Label::new(i18n_search(cx, "create_prefixes_label"))
                            .text_xs()
                            .text_color(muted),
                    )
                    .child(Input::new(&prefixes_input).appearance(true)),
            )
            // Schema fields
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .justify_between()
                            .child(
                                Label::new(i18n_search(cx, "create_fields_label"))
                                    .text_xs()
                                    .text_color(muted),
                            )
                            .child(
                                Button::new("create-add-field")
                                    .small()
                                    .outline()
                                    .icon(IconName::Plus)
                                    .label(i18n_search(cx, "create_add_field"))
                                    .on_click(cx.listener(|this, _, w, cx| this.add_create_field(w, cx))),
                            ),
                    )
                    .child(v_flex().gap_2().children(field_rows)),
            )
            // Footer buttons
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("create-cancel")
                            .small()
                            .outline()
                            .disabled(creating)
                            .label(i18n_common(cx, "cancel"))
                            .on_click(cx.listener(|this, _, _w, cx| this.close_create_dialog(cx))),
                    )
                    .child(
                        Button::new("create-submit")
                            .small()
                            .primary()
                            .disabled(creating)
                            .label(i18n_search(cx, "create"))
                            .on_click(cx.listener(|this, _, _w, cx| this.submit_create_index(cx))),
                    ),
            )
            .into_any_element()
    }

    /// Minimal one-field form used by `FT.ALTER … SCHEMA ADD`. Mirrors
    /// the layout of a single row from `render_create_field_row` but
    /// in panel form with its own submit/cancel buttons.
    pub(super) fn render_add_field_panel(&self, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let Some(form) = self.add_field_form.as_ref() else {
            return div().into_any_element();
        };
        let index = self.selected_index.clone().unwrap_or_default();
        let altering = self.altering_index;
        let name_input = form.name.clone();
        let current_type = form.field_type.clone();
        let is_text = current_type.as_ref() == "TEXT";
        let sortable = form.sortable;
        let no_stem = form.no_stem;
        let no_index = form.no_index;

        let type_chips = h_flex().gap_1().children(CREATE_FIELD_TYPES.iter().map(|t| {
            let t = *t;
            let selected = current_type.as_ref() == t;
            let prefix: &'static str = match t {
                "TEXT" => "alter-type-text",
                "NUMERIC" => "alter-type-numeric",
                "TAG" => "alter-type-tag",
                "GEO" => "alter-type-geo",
                _ => "alter-type-other",
            };
            Button::new(prefix)
                .small()
                .outline()
                .selected(selected)
                .label(t)
                .on_click(cx.listener(move |this, _, _w, cx| this.set_add_field_type(t, cx)))
                .into_any_element()
        }));

        let error_banner: Option<gpui::AnyElement> = self.error.as_ref().map(|e| {
            div()
                .px_3()
                .py_2()
                .bg(cx.theme().red.opacity(0.15))
                .child(Label::new(e.clone()).text_color(cx.theme().red).text_xs())
                .into_any_element()
        });

        v_flex()
            .gap_3()
            .p_4()
            .w_full()
            .when_some(error_banner, |this, banner| this.child(banner))
            .child(
                Label::new(format!("{}: {}", i18n_search(cx, "alter_target_label"), index))
                    .text_sm()
                    .text_color(muted),
            )
            .child(Label::new(i18n_search(cx, "alter_hint")).text_xs().text_color(muted))
            .child(Input::new(&name_input).appearance(true))
            .child(type_chips)
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("alter-sortable")
                            .small()
                            .outline()
                            .selected(sortable)
                            .label("SORTABLE")
                            .on_click(
                                cx.listener(|this, _, _w, cx| {
                                    this.toggle_add_field_flag(CreateFieldFlag::Sortable, cx)
                                }),
                            ),
                    )
                    .when(is_text, |this| {
                        this.child(
                            Button::new("alter-nostem")
                                .small()
                                .outline()
                                .selected(no_stem)
                                .label("NOSTEM")
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.toggle_add_field_flag(CreateFieldFlag::NoStem, cx)
                                })),
                        )
                    })
                    .child(
                        Button::new("alter-noindex")
                            .small()
                            .outline()
                            .selected(no_index)
                            .label("NOINDEX")
                            .on_click(
                                cx.listener(|this, _, _w, cx| this.toggle_add_field_flag(CreateFieldFlag::NoIndex, cx)),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("alter-cancel")
                            .small()
                            .outline()
                            .disabled(altering)
                            .label(i18n_common(cx, "cancel"))
                            .on_click(cx.listener(|this, _, _w, cx| this.close_add_field_form(cx))),
                    )
                    .child(
                        Button::new("alter-submit")
                            .small()
                            .primary()
                            .disabled(altering)
                            .label(i18n_search(cx, "alter_add"))
                            .on_click(cx.listener(|this, _, _w, cx| this.submit_add_field(cx))),
                    ),
            )
            .into_any_element()
    }

    /// One row of the schema field list inside the create dialog.
    fn render_create_field_row(
        &self,
        row: &CreateFieldRow,
        total_rows: usize,
        cx: &mut gpui::Context<Self>,
    ) -> impl IntoElement {
        let id = row.id;
        let current_type = row.field_type.clone();
        let is_text = current_type.as_ref() == "TEXT";
        let name_input = row.name.clone();
        let sortable = row.sortable;
        let no_stem = row.no_stem;
        let no_index = row.no_index;
        let muted = cx.theme().muted_foreground;
        let can_remove = total_rows > 1;

        // Type-chip row. Inline buttons feel lighter than a popup menu
        // for a 4-option choice.
        let type_chips = h_flex().gap_1().children(CREATE_FIELD_TYPES.iter().map(|t| {
            let t = *t;
            let selected = current_type.as_ref() == t;
            // ElementId requires the tuple's second element to be a
            // primitive (u32/u64/usize), so we can't compose
            // `(static_prefix, "row_id-TYPE_NAME")`. Use one static
            // prefix per type and key by row id only.
            let prefix: &'static str = match t {
                "TEXT" => "create-type-text",
                "NUMERIC" => "create-type-numeric",
                "TAG" => "create-type-tag",
                "GEO" => "create-type-geo",
                _ => "create-type-other",
            };
            Button::new((prefix, id as u32))
                .outline()
                .selected(selected)
                .label(t)
                .on_click(cx.listener(move |this, _, _w, cx| this.set_create_field_type(id, t, cx)))
                .into_any_element()
        }));

        h_flex()
            .id(("create-field-row", id as u32))
            .gap_2()
            .items_center()
            .flex_wrap()
            .p_2()
            .border_1()
            .border_color(cx.theme().border)
            .rounded_sm()
            .child(Input::new(&name_input).appearance(true).flex_1().min_w(rems(8.0)))
            .child(type_chips)
            .child(
                // Toggle chips for the boolean flags. NOSTEM is gated to
                // TEXT (it's a no-op on other types and Redis rejects it).
                h_flex()
                    .gap_1()
                    .child(
                        Button::new(("create-sortable", id as u32))
                            .outline()
                            .selected(sortable)
                            .label("SORTABLE")
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                this.toggle_create_field_flag(id, CreateFieldFlag::Sortable, cx)
                            })),
                    )
                    .when(is_text, |this| {
                        this.child(
                            Button::new(("create-nostem", id as u32))
                                .outline()
                                .selected(no_stem)
                                .label("NOSTEM")
                                .on_click(cx.listener(move |this, _, _w, cx| {
                                    this.toggle_create_field_flag(id, CreateFieldFlag::NoStem, cx)
                                })),
                        )
                    })
                    .child(
                        Button::new(("create-noindex", id as u32))
                            .outline()
                            .selected(no_index)
                            .label("NOINDEX")
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                this.toggle_create_field_flag(id, CreateFieldFlag::NoIndex, cx)
                            })),
                    ),
            )
            .child(
                Button::new(("create-remove", id as u32))
                    .ghost()
                    .icon(IconName::CircleX)
                    .disabled(!can_remove)
                    .tooltip(i18n_search(cx, "create_remove_field"))
                    .on_click(cx.listener(move |this, _, _w, cx| this.remove_create_field(id, cx))),
            )
            .child(div().w(px(0.0)).child(Label::new("").text_color(muted))) // spacer
    }
}
