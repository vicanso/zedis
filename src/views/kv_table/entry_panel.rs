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

//! Entry panel coordinator for row selection, lifecycle, and form/detail wiring
//! in [`ZedisKvTable`].

mod detail;
mod form;

use super::*;
pub(super) use detail::PreviewMode;
#[cfg(test)]
pub(super) use detail::{KV_BINARY_HEX_HINT_ID, element_json_document, opening_preview, preview_modes, tree_editable};
#[cfg(test)]
pub(super) use form::{KV_EDIT_NOTICE_ID, KV_EDIT_RAW_TOGGLE_ID, build_kv_add_batches};

/// Whether a row still holds `original` — the value-column texts an editor
/// captured when it opened — given how to read the row's cell for a column
/// index. Every value column must match; a missing cell never does.
pub(super) fn row_holds(
    columns: &[KvTableColumn],
    original: &IndexMap<SharedString, SharedString>,
    cell: impl Fn(usize) -> Option<SharedString>,
) -> bool {
    columns
        .iter()
        .enumerate()
        .filter(|(_, column)| column.column_type == KvTableColumnType::Value)
        .all(|(index, column)| match (cell(index), original.get(&column.name)) {
            (Some(current), Some(opened)) => &current == opened,
            _ => false,
        })
}

impl ZedisKvTable {
    pub(super) fn is_adding_row(&self) -> bool {
        self.edit_row == Some(usize::MAX)
    }

    pub(super) fn close_row_editor(&mut self) {
        self.edit_decode_seq = self.edit_decode_seq.wrapping_add(1);
        self.edit_decode_task = None;
        self.edit_encode_seq = self.edit_encode_seq.wrapping_add(1);
        self.edit_encode_task = None;
        self.edit_raw_mode = false;
        self.edit_row = None;
        self.editor_form = None;
        self.edit_element = None;
        self.edit_element_detail = None;
        self.edit_element_id = None;
        self.edit_element_view_as_override = None;
        self.edit_element_view_as = DecodeFormat::Auto;
        self.element_view_as_dirty = true;
    }

    /// Close the row editor when the row it is addressed by no longer holds
    /// the element it opened on. Update and Remove act on `edit_row`, so an
    /// editor left open over a renumbered table writes to whatever element
    /// moved into that slot — a hash would even take it for a rename and
    /// delete that field. A row that still holds the same values keeps its
    /// editor, so a reload that changed nothing does not throw away typing.
    pub(super) fn close_editor_if_row_moved(&mut self) {
        let Some(row_ix) = self.edit_row.filter(|row| *row != usize::MAX) else {
            return;
        };
        let projection = &self.projection;
        let unchanged = row_ix < projection.rows_count()
            && row_holds(&self.columns, &self.original_values, |column_ix| {
                projection.get_edit(row_ix, column_ix + 1)
            });
        if !unchanged {
            self.close_row_editor();
        }
    }

    pub(super) fn handle_select_row(&mut self, row_ix: usize, cx: &mut Context<Self>) {
        // Open the detail panel on select. An action mode (UPDATE/REMOVE/ADD)
        // opens the editor; otherwise `Capability::ViewEntry` still allows a
        // view-only preview (entry contents — e.g. a stream entry's id +
        // message — stay inspectable on read-only connections; the form is
        // disabled and the update/remove actions are hidden below).
        if !Capability::ViewEntry.allowed(self.readonly)
            && !self
                .mode
                .intersects(KvTableMode::UPDATE | KvTableMode::REMOVE | KvTableMode::ADD)
        {
            return;
        }

        // if is add mode, clear the form
        if self.is_adding_row() {
            self.editor_form = None;
        } else {
            self.values_should_fill = true;
        }
        self.edit_row = Some(row_ix);
        self.edit_encode_seq = self.edit_encode_seq.wrapping_add(1);
        self.edit_encode_task = None;
        self.edit_raw_mode = false;
        self.original_values.clear();
        for (index, column) in self.columns.iter().enumerate() {
            if column.column_type != KvTableColumnType::Value {
                continue;
            }
            let value = self.projection.get_edit(row_ix, index + 1).unwrap_or_default();
            self.original_values.insert(column.name.clone(), value);
        }
        // The preview follows the main value column: the flexible one (a
        // hash's value, a member), or the first value column without one.
        let main_column = self
            .columns
            .iter()
            .position(|column| column.column_type == KvTableColumnType::Value && column.flex)
            .or_else(|| {
                self.columns
                    .iter()
                    .position(|column| column.column_type == KvTableColumnType::Value)
            });
        self.edit_element_column = main_column.map(|index| self.columns[index].name.clone());
        self.edit_element = main_column.and_then(|index| self.projection.element(row_ix, index + 1));
        self.edit_element_id = self
            .edit_element
            .as_ref()
            .map(|element| element_session_id(self.projection.key_type(), row_ix, self.projection.as_ref(), element));
        let (server_id, db, key_opt) = {
            let state = self.server_state.read(cx);
            (state.server_id().to_string(), state.db(), state.key())
        };
        let saved = match (key_opt.as_ref(), self.edit_element_id.as_ref()) {
            (Some(key), Some(el_id)) => session_element_view_as(
                cx,
                self.server_state.entity_id(),
                &server_id,
                db,
                key.as_str(),
                el_id.as_ref(),
            ),
            _ => None,
        };
        let rule_fmt = key_opt
            .as_deref()
            .and_then(|key| ViewAsRuleManager::match_format(&server_id, key));
        let view_as = saved.or(rule_fmt).unwrap_or(DecodeFormat::Auto);
        self.edit_element_view_as_override = saved;
        self.edit_element_view_as = view_as;
        self.element_view_as_dirty = self.element_view_as_select.read(cx).selected_value().copied() != Some(view_as);

        self.refresh_element_detail(&server_id, key_opt.as_deref().unwrap_or(""), false, cx);
        self.editor_form = None;
        self.values_modified = false;
    }
}

fn element_session_id(
    key_type: KeyType,
    row_ix: usize,
    projection: &CollectionProjection,
    element: &KvElement,
) -> SharedString {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in element.raw().as_ref() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    match key_type {
        KeyType::Hash | KeyType::Stream => {
            let field = projection.get_edit(row_ix, PRIMARY_COL_IX).unwrap_or_default();
            format!("{}:{field}:{hash:016x}", key_type.as_str()).into()
        }
        _ => format!("{}:{row_ix}:{hash:016x}", key_type.as_str()).into(),
    }
}
