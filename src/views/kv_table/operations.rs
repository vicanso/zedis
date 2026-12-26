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

//! Row and table operations for [`ZedisKvTable`]: CSV export,
//! add / remove / filter, type-native key ops, and the row right-click menu.

use super::*;

impl ZedisKvTable {
    /// Export the currently-loaded rows to a CSV file via `export_to_file`.
    pub(super) fn export_csv(&mut self, cx: &mut Context<Self>) {
        if self.items_count == 0 || !Capability::ExportCsv.allowed(self.readonly) {
            return;
        }
        let headers: Vec<&str> = self.columns.iter().map(|c| c.name.as_ref()).collect();
        let rows: Vec<Vec<String>> = (0..self.items_count)
            .map(|r| {
                (0..self.columns.len())
                    .map(|c| self.projection.get(r, c + 1).map(|s| s.to_string()).unwrap_or_default())
                    .collect()
            })
            .collect();
        let csv = build_csv(&headers, &rows);

        let key = self.server_state.read(cx).key().unwrap_or_default();
        let safe: String = key
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let suggested = format!("{}.csv", if safe.is_empty() { "export" } else { safe.as_str() });

        let success: SharedString = if self.done {
            i18n_common(cx, "csv_exported")
        } else {
            format!(
                "{} ({} / {})",
                i18n_common(cx, "csv_exported"),
                self.items_count,
                self.total_count
            )
            .into()
        };
        let error = i18n_common(cx, "csv_export_failed");
        export_to_file(
            cx,
            self.server_state.clone(),
            csv.into_bytes(),
            &suggested,
            success,
            error,
        );
    }

    pub(super) fn handle_add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.mode.contains(KvTableMode::ADD) {
            return;
        }

        self.edit_row = Some(usize::MAX);
        self.list_push_mode_state.update(cx, |state, _| {
            *state = 0;
        });
        let mut focused = false;
        self.value_states.iter().for_each(|(index, state)| {
            let auto_created = self
                .columns
                .get(*index)
                .map(|column| column.auto_created)
                .unwrap_or(false);

            state.update(cx, |input, cx| {
                if !auto_created && !focused {
                    input.focus(window, cx);
                    focused = true;
                }
                input.set_value(SharedString::default(), window, cx);
            });
        });
        self.editor_form = None;
        self.original_values.clear();
        self.values_modified = false;
    }

    /// Clears the keyword box and shows every loaded row again.
    pub fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keyword_state
            .update(cx, |input, cx| input.set_value(SharedString::default(), window, cx));
        if !self.applied_keyword.is_empty() || self.projection.has_active_keyword() {
            self.handle_filter(cx);
        }
    }

    /// Selects `row_ix` and scrolls it into view.
    pub fn select_row(&mut self, row_ix: usize, cx: &mut Context<Self>) {
        self.table_state
            .update(cx, |state, cx| state.set_selected_row(row_ix, cx));
    }

    /// Triggers a filter operation using the current keyword from the input field.
    pub(super) fn handle_filter(&mut self, cx: &mut Context<Self>) {
        if !self.mode.contains(KvTableMode::FILTER) {
            return;
        }

        let keyword = self.keyword_state.read(cx).value();
        if !self.dispatch_filter(keyword.clone(), cx) {
            self.loading = false;
            self.table_state
                .update(cx, |state, _| state.delegate_mut().clear_processing());
            return;
        }
        self.applied_keyword = keyword;
        self.loading = true;
        if !self.is_adding_row() {
            self.close_row_editor();
        }
        self.table_state.update(cx, |state, _| {
            state.delegate_mut().clear_selection();
        });
    }

    /// The type-native operations this key type offers, or an empty list when none.
    pub(super) fn key_ops(&self) -> &'static [KeyOpAction] {
        if !Capability::MutateContainer.allowed(self.readonly) {
            return &[];
        }
        match self.projection.key_type() {
            KeyType::List => &[
                KeyOpAction::ListTrim,
                KeyOpAction::ListPopHead,
                KeyOpAction::ListPopTail,
            ],
            KeyType::Zset => &[
                KeyOpAction::ZsetIncrBy,
                KeyOpAction::ZsetPopMin,
                KeyOpAction::ZsetPopMax,
            ],
            KeyType::Hash => &[KeyOpAction::HashIncrBy],
            _ => &[],
        }
    }

    pub(super) fn open_key_op_dialog(&mut self, action: KeyOpAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.server_state.read(cx).key() else {
            return;
        };
        open_key_op_dialog(self.server_state.clone(), key, action, window, cx);
    }

    pub(super) fn handle_remove_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.mode.contains(KvTableMode::REMOVE) {
            return;
        }
        let rows = self.table_state.read(cx).delegate().selected_rows();
        if rows.is_empty() {
            return;
        }
        let entity = cx.entity().clone();
        let table_state = self.table_state.clone();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let message = t!("common.remove_selected_prompt", count = rows.len(), locale = locale);
        let title = i18n_common(cx, "remove_title");

        ZedisDialog::new_alert(title, message.to_string())
            .danger()
            .ok_text(i18n_common(cx, "delete"))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .on_ok(move |_, window, cx| {
                entity.update(cx, |this, cx| {
                    this.dispatch_remove_many(&rows, cx);
                    this.edit_row = None;
                });
                table_state.update(cx, |state, _| state.delegate_mut().clear_selection());
                window.close_dialog(cx);
                true
            })
            .open(window, cx);
    }

    pub(super) fn handle_remove_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row_ix) = self.edit_row else {
            return;
        };
        self.confirm_remove_row(row_ix, window, cx);
    }

    pub(super) fn row_menu(&self) -> KvRowMenu {
        let mutates = self
            .mode
            .intersects(KvTableMode::UPDATE | KvTableMode::REMOVE | KvTableMode::ADD);
        let editable = self.mode.contains(KvTableMode::UPDATE)
            && Capability::MutateContainer.allowed(self.readonly)
            && !self.projection.spec().readonly_on_edit;
        KvRowMenu {
            openable: Capability::ViewEntry.allowed(self.readonly) || mutates,
            editable,
            removable: self.mode.contains(KvTableMode::REMOVE),
            ttl: editable && self.projection.supports_row_ttl(),
        }
    }

    pub(super) fn run_row_action(&mut self, action: KvRowAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            KvRowAction::Open(row_ix) => self
                .table_state
                .update(cx, |state, cx| state.set_selected_row(row_ix, cx)),
            KvRowAction::Remove(row_ix) => self.confirm_remove_row(row_ix, window, cx),
            KvRowAction::SetTtl(row_ix) => {
                let name = self.projection.get(row_ix, PRIMARY_COL_IX).unwrap_or_default();
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                let prompt = t!("kv_table.field_ttl_prompt", field = name, locale = locale).to_string();
                let entity = cx.entity().clone();
                open_ttl_dialog(
                    prompt.into(),
                    false,
                    move |secs, _, cx| {
                        entity.update(cx, |this, cx| this.dispatch_set_row_ttl(row_ix, Some(secs), cx));
                    },
                    window,
                    cx,
                );
            }
            KvRowAction::RemoveTtl(row_ix) => self.dispatch_set_row_ttl(row_ix, None, cx),
        }
    }

    fn confirm_remove_row(&mut self, row_ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.mode.contains(KvTableMode::REMOVE) {
            return;
        }
        let value = self.projection.get(row_ix, PRIMARY_COL_IX).unwrap_or_default();
        let entity = cx.entity().clone();

        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let message = t!(
            "common.remove_item_prompt",
            row = row_ix + 1,
            value = value,
            locale = locale
        );
        let title = i18n_common(cx, "remove_title");

        ZedisDialog::new_alert(title, message.to_string())
            .danger()
            .ok_text(i18n_common(cx, "delete"))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .on_ok(move |_, window, cx| {
                entity.update(cx, |this, cx| {
                    this.dispatch_remove(row_ix, cx);
                    this.edit_row = None;
                });
                window.close_dialog(cx);
                true
            })
            .open(window, cx);
    }
}
