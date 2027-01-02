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

//! Entry-panel edit/add form builders and submission / batch construction for
//! [`ZedisKvTable`].

use super::super::dispatch::{STREAM_IDMP_IID_FIELD, STREAM_IDMP_MODE_FIELD, STREAM_IDMP_PRODUCER_FIELD};
use super::super::*;
use super::PreviewMode;
use crate::connection::floors;
#[cfg(not(target_family = "wasm"))]
use crate::db::ScriptManager;
use crate::states::i18n_stream_editor;

pub(in crate::views::kv_table) const KV_EDIT_NOTICE_ID: &str = "kv-decoded-edit-notice";
pub(in crate::views::kv_table) const KV_EDIT_RAW_TOGGLE_ID: &str = "kv-edit-raw-toggle";

struct ColumnFieldContext<'a> {
    is_adding: bool,
    readonly_on_edit: bool,
    fields_required: bool,
    first: &'a mut bool,
    pair_companion: Option<SharedString>,
    font_scale: f32,
    seed_values: &'a IndexMap<SharedString, SharedString>,
}

impl ZedisKvTable {
    /// A tree operation rewrote the document: the form's value field takes
    /// the new text, so Save writes it like any typed edit.
    pub(in crate::views::kv_table) fn apply_tree_edit(&mut self, text: SharedString, cx: &mut Context<Self>) {
        let (Some(form), Some(column)) = (&self.editor_form, &self.edit_element_column) else {
            return;
        };
        let column = column.clone();
        form.update(cx, |form, cx| {
            form.schedule_field_update(column, text);
            cx.notify();
        });
        cx.notify();
    }

    pub(in crate::views::kv_table) fn enhance_handle_add_or_update_value(
        &mut self,
        data: IndexMap<SharedString, SharedString>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(row_ix) = self.edit_row else {
            return false;
        };

        // Check if the operation is allowed based on mode
        if row_ix == usize::MAX {
            if !self.mode.contains(KvTableMode::ADD) {
                return false;
            }
        } else if !self.mode.contains(KvTableMode::UPDATE) {
            return false;
        }

        if row_ix == usize::MAX {
            let mut static_field_names = Vec::with_capacity(self.columns.len() + 1);
            if self.projection.key_type() == KeyType::List {
                static_field_names.push("position".into());
            }
            for column in &self.columns {
                if column.column_type == KvTableColumnType::Value {
                    static_field_names.push(column.name.clone());
                }
            }
            let batches = build_kv_add_batches(
                self.projection.key_type(),
                self.projection.spec().include_field_names,
                &static_field_names,
                &data,
            );
            if !self.dispatch_add_values(batches, cx) {
                return false;
            }
        } else {
            let mut values = Vec::with_capacity(data.len());
            let include_field_names = self.projection.spec().include_field_names;
            for (name, value) in data {
                if include_field_names {
                    values.push(name);
                }
                values.push(value);
            }
            return self.submit_row_update(row_ix, values, cx);
        }
        self.close_row_editor();
        self.sync_form_dirty(cx);
        true
    }

    fn submit_row_update(&mut self, row_ix: usize, values: Vec<SharedString>, cx: &mut Context<Self>) -> bool {
        if !self.edit_raw_mode
            && let Some(detail) = self.edit_element_detail.as_ref().filter(|d| d.is_decoded_editable())
        {
            if !self.validate_update_companions(row_ix, &values, cx) {
                return false;
            }
            let Some(edited) = self.element_value_from_submitted(&values).cloned() else {
                return true;
            };
            if detail.wrapper_editable {
                return self.submit_wrapper_row_update(row_ix, &values, edited.as_ref(), cx);
            }
            if detail.script_editable {
                return self.spawn_script_element_save(row_ix, values, edited.to_string(), cx);
            }
        }
        if !self.dispatch_update_value(row_ix, values, cx) {
            return false;
        }
        self.close_row_editor();
        self.sync_form_dirty(cx);
        true
    }

    fn submit_wrapper_row_update(
        &mut self,
        row_ix: usize,
        values: &[SharedString],
        edited: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let (Some(element), Some(detail)) = (&self.edit_element, &self.edit_element_detail) else {
            return false;
        };
        let (server_id, key) = {
            let state = self.server_state.read(cx);
            (state.server_id().to_string(), state.key().unwrap_or_default())
        };
        let max_truncate_length = cx.global::<ZedisGlobalStore>().read(cx).max_truncate_length();
        let ctx = WrapperEncodeContext {
            server_id: &server_id,
            key: key.as_ref(),
            stored_bytes: element.raw().as_ref(),
            layers: &detail.layers,
            inner_format: detail.inner_format,
            max_truncate_length,
        };
        match encode_and_verify_wrapper(ctx, edited) {
            Ok(saved) => {
                if !self.dispatch_update_encoded_value(row_ix, values, saved.wire_bytes, cx) {
                    return false;
                }
                self.close_row_editor();
                self.sync_form_dirty(cx);
                true
            }
            Err(_) => {
                self.server_state.update(cx, |state, cx| {
                    state.emit_error_notification(i18n_editor(cx, "wrapper_verify_failed"), cx);
                });
                false
            }
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn spawn_script_element_save(
        &mut self,
        row_ix: usize,
        values: Vec<SharedString>,
        edited_value: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let (server_id, key) = {
            let state = self.server_state.read(cx);
            (
                state.server_id().to_string(),
                state.key().map(|k| k.to_string()).unwrap_or_default(),
            )
        };
        self.edit_encode_seq = self.edit_encode_seq.wrapping_add(1);
        let seq = self.edit_encode_seq;
        self.edit_encode_task = Some(cx.spawn(async move |this, cx| {
            let encoded = cx
                .background_spawn(async move { ScriptManager::encode_for_key(&server_id, &key, &edited_value) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.edit_encode_seq != seq || this.edit_row != Some(row_ix) {
                    return;
                }
                this.edit_encode_task = None;
                match encoded {
                    Ok(bytes) => {
                        if this.dispatch_update_encoded_value(row_ix, &values, Bytes::from(bytes), cx) {
                            this.close_row_editor();
                            this.sync_form_dirty(cx);
                        } else if let Some(form) = &this.editor_form {
                            form.update(cx, |form, cx| form.set_processing(false, cx));
                        }
                        cx.notify();
                    }
                    Err(err) => {
                        this.server_state.update(cx, |state, cx| {
                            state.emit_error_notification(err.to_string().into(), cx);
                        });
                        if let Some(form) = &this.editor_form {
                            form.update(cx, |form, cx| form.set_processing(false, cx));
                        }
                    }
                }
            });
        }));
        true
    }

    #[cfg(target_family = "wasm")]
    fn spawn_script_element_save(
        &mut self,
        _row_ix: usize,
        _values: Vec<SharedString>,
        _edited_value: String,
        cx: &mut Context<Self>,
    ) -> bool {
        self.server_state.update(cx, |state, cx| {
            state.emit_error_notification("Script viewers are not supported in the browser".into(), cx);
        });
        false
    }

    pub(super) fn can_edit_decoded(&self) -> bool {
        !self.is_adding_row()
            && self.mode.contains(KvTableMode::UPDATE)
            && !self.projection.spec().readonly_on_edit
            && Capability::MutateContainer.allowed(self.readonly)
            && self
                .edit_element_detail
                .as_ref()
                .is_some_and(DecodedView::is_decoded_editable)
    }

    pub(super) fn decoded_seed_values(&self) -> IndexMap<SharedString, SharedString> {
        let mut seed = self.original_values.clone();
        if !self.edit_raw_mode
            && self.can_edit_decoded()
            && let Some(col) = &self.edit_element_column
            && let Some(decoded) = self
                .edit_element_detail
                .as_ref()
                .and_then(DecodedView::decoded_edit_text)
        {
            seed.insert(col.clone(), decoded.clone());
        }
        seed
    }

    fn toggle_edit_raw_mode(&mut self, next_raw: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit_raw_mode == next_raw || self.edit_encode_task.is_some() {
            return;
        }
        let (Some(element), Some(detail), Some(col), Some(form)) = (
            self.edit_element.as_ref(),
            self.edit_element_detail.as_ref(),
            self.edit_element_column.as_ref(),
            self.editor_form.as_ref(),
        ) else {
            return;
        };
        let baseline = element.edit_text_for_detail(Some(detail), self.edit_raw_mode);
        let current = form.read(cx).get_field_value(col, cx);
        if current == baseline {
            self.apply_raw_mode_switch(next_raw, window, cx);
            return;
        }
        let kv_table = cx.entity().clone();
        ZedisDialog::new_alert(
            i18n_kv_table(cx, "switch_raw_unsaved_title"),
            i18n_kv_table(cx, "switch_raw_unsaved_body"),
        )
        .ok_text(i18n_kv_table(cx, "switch_raw_confirm"))
        .cancel_text(i18n_kv_table(cx, "cancel"))
        .on_ok(move |_, window, cx| {
            kv_table.update(cx, |this, cx| {
                this.apply_raw_mode_switch(next_raw, window, cx);
            });
            true
        })
        .open(window, cx);
    }

    fn apply_raw_mode_switch(&mut self, next_raw: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit_encode_task.is_some() {
            return;
        }
        let (Some(element), Some(detail), Some(col), Some(form)) = (
            self.edit_element.as_ref(),
            self.edit_element_detail.as_ref(),
            self.edit_element_column.as_ref(),
            self.editor_form.as_ref(),
        ) else {
            return;
        };
        self.edit_raw_mode = next_raw;
        let next_value = element.edit_text_for_detail(Some(detail), next_raw);
        form.update(cx, |form, cx| {
            form.set_field_value(col.as_ref(), next_value, window, cx)
        });
        cx.notify();
    }

    fn render_decoded_edit_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let detail = self.edit_element_detail.as_ref();
        let notice: SharedString = if self.edit_raw_mode {
            i18n_kv_table(cx, "raw_edit_notice")
        } else if let Some(d) = detail.filter(|d| d.wrapper_editable) {
            let chain = format_wrapper_save_chain(&d.layers, d.inner_format);
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
            t!("editor.wrapper_save_notice", chain = chain, locale = locale)
                .to_string()
                .into()
        } else {
            i18n_kv_table(cx, "script_save_notice")
        };
        h_flex()
            .id(KV_EDIT_NOTICE_ID)
            .test_support()
            .w_full()
            .mb_2()
            .pb_1()
            .border_b_1()
            .border_color(theme.border)
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                Label::new(notice)
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(muted)
                    .whitespace_normal(),
            )
            .child(
                Switch::new(KV_EDIT_RAW_TOGGLE_ID)
                    .small()
                    .checked(self.edit_raw_mode)
                    .disabled(self.edit_encode_task.is_some())
                    .label(i18n_kv_table(cx, "edit_raw"))
                    .label_side(Side::Left)
                    .tooltip(i18n_kv_table(cx, "edit_raw_tooltip"))
                    .on_click(cx.listener(|this, checked: &bool, window, cx| {
                        this.toggle_edit_raw_mode(*checked, window, cx);
                    })),
            )
    }

    /// The entry panel: the decoded preview, when the element has one, above
    /// the edit form, which fills what is left.
    pub(in crate::views::kv_table) fn enhance_render_edit_form(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let form = self.edit_form(window, cx);
        // The form exists now, so a stale tree can read its text.
        if self.preview == PreviewMode::Tree && self.json_tree_stale && self.previewed_element().is_some() {
            self.sync_json_tree(cx);
        }
        let preview = if let Some(element) = self.previewed_element().cloned() {
            Some(self.render_element_preview(&element, window, cx).into_any_element())
        } else {
            self.inspected_element()
                .map(|element| self.render_element_view_as_strip(element, cx).into_any_element())
        };
        let edit_bar = self
            .can_edit_decoded()
            .then(|| self.render_decoded_edit_bar(cx).into_any_element());
        v_flex()
            .size_full()
            .children(preview)
            .children(edit_bar)
            .child(v_flex().flex_1().min_h_0().w_full().child(form))
    }

    fn edit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<ZedisForm> {
        if let Some(form) = &self.editor_form {
            if std::mem::take(&mut self.values_should_fill) {
                let seed_values = self.decoded_seed_values();
                form.update(cx, move |form, cx| {
                    form.reset_form(&seed_values, window, cx);
                });
            }
            return form.clone();
        }

        let is_adding = self.is_adding_row();
        let readonly_on_edit = !is_adding
            && (!Capability::MutateContainer.allowed(self.readonly) || self.projection.spec().readonly_on_edit);
        let fields = self.build_edit_form_fields(is_adding, readonly_on_edit, window, cx);
        let form_opts = self.build_edit_form_options(fields, is_adding, readonly_on_edit, cx);
        let form = cx.new(|cx| ZedisForm::new("kv-table-edit-form", form_opts, window, cx));
        self.editor_form_subscription = Some(cx.observe(&form, |this, _, cx| {
            this.sync_form_dirty(cx);
        }));
        self.editor_form = Some(form.clone());
        self.values_should_fill = false;
        self.sync_form_dirty(cx);
        form
    }

    fn build_edit_form_fields(
        &self,
        is_adding: bool,
        readonly_on_edit: bool,
        window: &Window,
        cx: &App,
    ) -> Vec<ZedisFormField> {
        let mut fields = Vec::with_capacity(4);
        // A fixed-height editor (a column that is not the flexible one)
        // scales with the font; the flexible column takes whatever height
        // the form has left, so nothing is computed for it.
        let font_scale = window.rem_size().as_f32() / 14.0;
        let spec = self.projection.spec();
        if is_adding && self.projection.key_type() == KeyType::List {
            fields.push(
                ZedisFormField::new("position", i18n_list_editor(cx, "position"))
                    .field_type(ZedisFormFieldType::RadioGroup)
                    .options(vec!["RPUSH".into(), "LPUSH".into()]),
            );
        }

        let mut first = true;
        let pair_companion = is_adding
            .then(|| {
                if !matches!(self.projection.key_type(), KeyType::Hash | KeyType::Zset) {
                    return None;
                }
                self.columns
                    .iter()
                    .filter(|c| c.column_type == KvTableColumnType::Value)
                    .nth(1)
                    .map(|c| c.name.clone())
            })
            .flatten();
        let seed_values = self.decoded_seed_values();
        for column in &self.columns {
            if let Some(field) = self.build_column_form_field(
                column,
                ColumnFieldContext {
                    is_adding,
                    readonly_on_edit,
                    fields_required: spec.fields_required,
                    first: &mut first,
                    pair_companion: pair_companion.clone(),
                    font_scale,
                    seed_values: &seed_values,
                },
            ) {
                fields.push(field);
            }
        }
        // When adding to a Hash with per-field TTL enabled, place the optional
        // TTL input at the top so the static Field/Value pair sits directly
        // above any dynamic (`+`) Field/Value rows.
        if is_adding
            && self.projection.key_type() == KeyType::Hash
            && self.columns.last().is_some_and(|col| col.optional)
            && let Some(ttl_field) = fields.pop()
        {
            fields.insert(0, ttl_field);
        }
        // When adding to a Stream on Redis 8.6+, offer optional IDMP / IDMPAUTO
        // fields right after Entry ID.
        if is_adding
            && self.projection.key_type() == KeyType::Stream
            && self.server_state.read(cx).supports(floors::STREAM_IDMP)
        {
            append_stream_idmp_fields(&mut fields, cx);
        }
        fields
    }

    fn build_column_form_field(&self, column: &KvTableColumn, ctx: ColumnFieldContext<'_>) -> Option<ZedisFormField> {
        if column.column_type != KvTableColumnType::Value {
            return None;
        }
        let value = ctx.seed_values.get(&column.name);
        if ctx.readonly_on_edit && value.map(|item| item.is_empty()).unwrap_or(true) {
            return None;
        }
        let mut field =
            ZedisFormField::new(column.name.clone(), column.name.clone()).font_family(get_mono_font_family());
        if ctx.fields_required && !column.optional {
            field = field.required();
        }
        if *ctx.first {
            let single_paste = ctx.is_adding && matches!(self.projection.key_type(), KeyType::List | KeyType::Set);
            field = field
                .focus()
                .when_some(ctx.pair_companion, |this, companion| this.paste_pair_with(companion))
                .when(single_paste, |this| this.paste_single_lines());
            *ctx.first = false;
        }
        if !ctx.is_adding && column.flex {
            field = field.fill();
        }
        if column.verbatim {
            field = field.verbatim();
        }
        if let Some(placeholder) = column.placeholder.clone() {
            field = field.placeholder(placeholder);
        }
        if let Some(field_type) = column.field_type.clone() {
            let resolved_type = if ctx.is_adding && field_type == ZedisFormFieldType::Editor {
                ZedisFormFieldType::AutoGrow(2, 6)
            } else {
                if field_type == ZedisFormFieldType::Editor && !column.flex {
                    field = field.h(px(150. * ctx.font_scale));
                }
                field_type
            };
            field = field.field_type(resolved_type);
        }
        if !ctx.is_adding
            && let Some(value) = value
        {
            field = field.default_value(value.clone());
        }
        Some(field)
    }

    fn build_edit_form_options(
        &self,
        fields: Vec<ZedisFormField>,
        is_adding: bool,
        readonly_on_edit: bool,
        cx: &Context<Self>,
    ) -> ZedisFormOptions {
        let submit_entity = cx.entity().clone();
        let cancel_entity = submit_entity.clone();
        let remove_entity = submit_entity.clone();
        let on_cancel = move |_window: &mut Window, cx: &mut Context<ZedisForm>| {
            cancel_entity.update(cx, |this, cx| {
                this.close_row_editor();
                this.sync_form_dirty(cx);
                cx.notify();
            });
            true
        };
        let on_submit =
            move |values: IndexMap<SharedString, SharedString>, _window: &mut Window, cx: &mut Context<ZedisForm>| {
                submit_entity.update(cx, |this, cx| this.enhance_handle_add_or_update_value(values, cx))
            };
        let can_remove = self.mode.contains(KvTableMode::REMOVE);
        let can_update = self.mode.contains(KvTableMode::UPDATE);
        let key_type = self.projection.key_type();
        // When editing an existing row with a flexible column, the form fills
        // the panel and that column takes the rest; when adding row(s) or
        // viewing a stream entry, keep the scrolling grid so multiple added
        // rows stay compact and scrollable.
        let fills_panel = !is_adding
            && self
                .columns
                .iter()
                .any(|column| column.column_type == KvTableColumnType::Value && column.flex);
        let form_opts = ZedisFormOptions::new(fields)
            .when(fills_panel, |this| this.fill_height())
            .when(readonly_on_edit, |this| this.read_only())
            .on_cancel(on_cancel)
            .cancel_label(i18n_common(cx, "cancel"))
            .when(is_adding || can_update, |this| {
                this.on_submit(on_submit)
                    .when_some(hot_key_label("save"), |this, shortcut| this.confirm_tooltip(shortcut))
            })
            .when_else(
                is_adding,
                |this| this.confirm_label(i18n_common(cx, "save")),
                |this| this.confirm_label(i18n_common(cx, "update")),
            )
            .when(!is_adding && can_remove, |this| {
                let remove_label = i18n_common(cx, "remove");
                this.foot_actions(move |_window, _cx| {
                    vec![
                        Button::new("remove-edit-btn")
                            .danger()
                            .small()
                            .icon(IconName::FileXCorner)
                            .label(remove_label.clone())
                            .on_click({
                                let remove_entity = remove_entity.clone();
                                move |_, window, cx| {
                                    remove_entity.update(cx, |this, cx| {
                                        this.handle_remove_row(window, cx);
                                    });
                                }
                            }),
                    ]
                })
            });
        apply_add_row_extensions(
            form_opts,
            is_adding,
            readonly_on_edit,
            key_type,
            self.projection.spec().support_add_fields,
            cx,
        )
    }
}

fn apply_add_row_extensions(
    form_opts: ZedisFormOptions,
    is_adding: bool,
    readonly_on_edit: bool,
    key_type: KeyType,
    support_add_fields: bool,
    cx: &App,
) -> ZedisFormOptions {
    form_opts
        .when(!readonly_on_edit && support_add_fields, |this| {
            this.support_add_fields()
                .add_button_label(i18n_common(cx, "add_element"))
                .add_button_tooltip(i18n_common(cx, "add_element"))
                .remove_button_tooltip(i18n_common(cx, "remove_tooltip"))
        })
        .when(is_adding && !readonly_on_edit && key_type == KeyType::List, |this| {
            this.support_add_single_fields(i18n_common(cx, "value_placeholder"), 0)
                .add_button_label(i18n_common(cx, "add_element"))
                .add_button_tooltip(i18n_common(cx, "add_element"))
                .remove_button_tooltip(i18n_common(cx, "remove_tooltip"))
        })
        .when(is_adding && !readonly_on_edit && key_type == KeyType::Set, |this| {
            this.support_add_single_fields(i18n_common(cx, "member_placeholder"), 0)
                .add_button_label(i18n_common(cx, "add_element"))
                .add_button_tooltip(i18n_common(cx, "add_element"))
                .remove_button_tooltip(i18n_common(cx, "remove_tooltip"))
        })
        .when(is_adding && !readonly_on_edit && key_type == KeyType::Zset, |this| {
            this.support_add_pair_fields(
                i18n_common(cx, "member_placeholder"),
                i18n_common(cx, "score_placeholder"),
                0,
            )
            .add_button_label(i18n_common(cx, "add_element"))
            .add_button_tooltip(i18n_common(cx, "add_element"))
            .remove_button_tooltip(i18n_common(cx, "remove_tooltip"))
        })
        .when(is_adding && !readonly_on_edit && key_type == KeyType::Hash, |this| {
            this.support_add_pair_fields(
                i18n_common(cx, "field_placeholder"),
                i18n_common(cx, "value_placeholder"),
                0,
            )
            .add_button_label(i18n_common(cx, "add_element"))
            .add_button_tooltip(i18n_common(cx, "add_element"))
            .remove_button_tooltip(i18n_common(cx, "remove_tooltip"))
        })
}

fn append_stream_idmp_fields(fields: &mut Vec<ZedisFormField>, cx: &App) {
    let idmp_fields = [
        ZedisFormField::new(STREAM_IDMP_MODE_FIELD, i18n_stream_editor(cx, "idmp_mode"))
            .field_type(ZedisFormFieldType::RadioGroup)
            .options(vec![
                i18n_stream_editor(cx, "idmp_mode_none"),
                "IDMPAUTO".into(),
                "IDMP".into(),
            ]),
        ZedisFormField::new(STREAM_IDMP_PRODUCER_FIELD, i18n_stream_editor(cx, "idmp_producer_id"))
            .placeholder(i18n_stream_editor(cx, "idmp_producer_placeholder"))
            .font_family(get_mono_font_family())
            .visible_on(STREAM_IDMP_MODE_FIELD, &[1, 2])
            .required(),
        ZedisFormField::new(STREAM_IDMP_IID_FIELD, i18n_stream_editor(cx, "idmp_iid"))
            .placeholder(i18n_stream_editor(cx, "idmp_iid_placeholder"))
            .font_family(get_mono_font_family())
            .visible_on(STREAM_IDMP_MODE_FIELD, &[2])
            .required(),
    ];
    let insert_at = usize::from(!fields.is_empty());
    fields.splice(insert_at..insert_at, idmp_fields);
}

pub(in crate::views::kv_table) fn build_kv_add_batches(
    key_type: KeyType,
    include_field_names: bool,
    static_field_names: &[SharedString],
    data: &IndexMap<SharedString, SharedString>,
) -> Vec<Vec<SharedString>> {
    if include_field_names {
        let mut values = Vec::with_capacity(data.len() * 2);
        for (name, value) in data {
            values.push(decode_extra_pair_key(name.as_ref()));
            values.push(value.clone());
        }
        return vec![values];
    }

    let primary: Vec<SharedString> = static_field_names
        .iter()
        .filter_map(|name| data.get(name).cloned())
        .collect();
    let mut batches = vec![primary];
    let static_refs: Vec<&str> = static_field_names.iter().map(|s| s.as_ref()).collect();

    match key_type {
        KeyType::List => {
            // One push for the whole block, so the rows stay in the order
            // they were entered. A push per row is a separate task, and
            // `LPUSH` of each row also reverses the block. The first batch
            // is already `[position, value]`.
            let mut row = batches.remove(0);
            for extra in extra_single_rows(data) {
                if !extra.is_empty() {
                    row.push(extra);
                }
            }
            return vec![row];
        }
        KeyType::Set => {
            for extra in extra_single_rows(data) {
                if !extra.is_empty() {
                    batches.push(vec![extra]);
                }
            }
        }
        KeyType::Zset => {
            for (member, score) in extra_pair_rows(data, &static_refs) {
                if !member.is_empty() {
                    let score_val = if score.trim().is_empty() {
                        "0".into()
                    } else {
                        score.trim().to_string().into()
                    };
                    batches.push(vec![member, score_val]);
                }
            }
        }
        KeyType::Hash => {
            let ttl = static_field_names
                .get(2)
                .and_then(|ttl_name| data.get(ttl_name))
                .cloned()
                .unwrap_or_default();
            for (field, value) in extra_pair_rows(data, &static_refs) {
                if !field.is_empty() {
                    batches.push(vec![field, value, ttl.clone()]);
                }
            }
        }
        _ => {}
    }

    batches
}
