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

use crate::states::KeyType;
use gpui::{SharedString, TextAlign};
use zedis_ui::ZedisFormFieldType;

bitflags::bitflags! {
    /// Defines the operations supported by the table.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct KvTableMode: u8 {
        /// Support adding new values
        const ADD    = 0b0001;
        /// Support updating existing values
        const UPDATE = 0b0010;
        /// Support removing values
        const REMOVE = 0b0100;
        /// Support filtering/searching values
        const FILTER = 0b1000;
        /// All operations enabled
        const ALL    = Self::ADD.bits() | Self::UPDATE.bits() | Self::REMOVE.bits() | Self::FILTER.bits();
    }
}

/// Declarative per-collection capabilities controlling form layout, filtering,
/// sorting, and batch deletion in [`ZedisKvTable`] and [`ZedisKvDelegate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KvTableSpec {
    /// Whether non-optional value fields are required in the entry panel form.
    pub fields_required: bool,
    /// Whether submitted add/edit values include field names alongside values (Streams).
    pub include_field_names: bool,
    /// Whether the add/edit form supports dynamic extra field-value pairs (`+`).
    pub support_add_fields: bool,
    /// Whether keyword filtering operates strictly client-side on loaded rows (`List`, `Stream`).
    pub filters_client_side: bool,
    /// Whether existing rows open read-only in the entry panel (`Stream`).
    pub readonly_on_edit: bool,
    /// Whether the primary column header toggles ascending/descending order (`Stream`).
    pub support_reverse: bool,
    /// Whether the type supports multi-row batch deletion.
    pub supports_batch_remove: bool,
}

impl KvTableSpec {
    /// Returns the declarative table specification for a Redis collection `KeyType`.
    pub const fn for_key_type(key_type: KeyType) -> Self {
        match key_type {
            KeyType::Stream => Self {
                fields_required: false,
                include_field_names: true,
                support_add_fields: true,
                filters_client_side: true,
                readonly_on_edit: true,
                support_reverse: true,
                supports_batch_remove: true,
            },
            KeyType::List => Self {
                fields_required: true,
                include_field_names: false,
                support_add_fields: false,
                filters_client_side: true,
                readonly_on_edit: false,
                support_reverse: false,
                supports_batch_remove: true,
            },
            KeyType::Hash | KeyType::Set | KeyType::Zset => Self {
                fields_required: true,
                include_field_names: false,
                support_add_fields: false,
                filters_client_side: false,
                readonly_on_edit: false,
                support_reverse: false,
                supports_batch_remove: true,
            },
            _ => Self {
                fields_required: true,
                include_field_names: false,
                support_add_fields: false,
                filters_client_side: false,
                readonly_on_edit: false,
                support_reverse: false,
                supports_batch_remove: false,
            },
        }
    }
}

/// Defines the type of table column for different purposes.
#[derive(Copy, Clone, Default, PartialEq, Eq, Debug)]
pub enum KvTableColumnType {
    /// Standard value column displaying data
    #[default]
    Value,
    /// Row index/number column
    Index,
    /// Multi-select checkbox column. Only present when `KvTableSpec::supports_batch_remove` is true.
    Select,
}

/// Configuration for a table column including name, width, and alignment.
#[derive(Clone, Default, Debug)]
pub struct KvTableColumn {
    /// Type of the field
    pub field_type: Option<ZedisFormFieldType>,
    /// Whether the column is flexible
    pub flex: bool,
    /// Type of the column
    pub column_type: KvTableColumnType,
    /// Display name of the column
    pub name: SharedString,
    /// Optional fixed width in pixels
    pub width: Option<f32>,
    /// Optional relative share weight when distributing remaining table width
    /// across unsized columns (defaults to `1.0`).
    pub weight: Option<f32>,
    /// Text alignment (left, center, right)
    pub align: Option<TextAlign>,
    /// Whether the column is auto-created
    pub auto_created: bool,
    /// Whether this column is optional in the add/edit form — i.e. NOT marked
    /// required even when `KvTableSpec::fields_required` is true (e.g. per-field TTL).
    pub optional: bool,
    /// The column holds data (a value, a member, a field name), so its form
    /// field submits the text as typed instead of trimmed.
    pub verbatim: bool,
    /// What the column's form field shows while empty.
    pub placeholder: Option<SharedString>,
}

impl KvTableColumn {
    /// Creates a new value column with the given name and optional width.
    pub fn new(name: &str, width: Option<f32>) -> Self {
        Self {
            name: name.to_string().into(),
            width,
            ..Default::default()
        }
    }
    pub fn new_flex(name: &str) -> Self {
        Self {
            name: name.to_string().into(),
            flex: true,
            ..Default::default()
        }
    }
    pub fn new_auto_created(name: &str) -> Self {
        Self {
            name: name.to_string().into(),
            auto_created: true,
            ..Default::default()
        }
    }
    /// Fix the column's width in pixels (a value under 1.0 is a share of the table).
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
    /// Set a relative share weight when distributing remaining table width
    /// across unsized columns.
    pub fn weight(mut self, weight: f32) -> Self {
        self.weight = Some(weight.max(0.1));
        self
    }
    pub fn field_type(mut self, field_type: ZedisFormFieldType) -> Self {
        self.field_type = Some(field_type);
        self
    }
    /// Mark this column optional so its form field isn't forced required even
    /// when fields are normally required (e.g. the per-field TTL column).
    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }
    /// Mark this column as data: its form field keeps leading and trailing whitespace.
    pub fn verbatim(mut self) -> Self {
        self.verbatim = true;
        self
    }
    /// Show `text` in the column's form field while it is empty.
    pub fn placeholder(mut self, text: impl Into<SharedString>) -> Self {
        self.placeholder = Some(text.into());
        self
    }
}

/// Row number column header.
pub const INDEX_COLUMN_HEADER: &str = "#";
/// Header of the multi-select column.
pub const SELECT_COLUMN_HEADER: &str = "";
/// Width of the row-number column: six right-aligned digits plus paddings.
const INDEX_COLUMN_WIDTH: f32 = 72.;
/// Width of the multi-select column.
const SELECT_COLUMN_WIDTH: f32 = 32.;

/// The columns the table delegate sees: the caller's value columns with the
/// row number in front, and the multi-select box in front of *that*.
///
/// Value columns are addressed by [`CollectionProjection`] using 1-based column
/// indices (`1..=N`) matching the layout with only the leading row-number column.
pub fn with_leading_columns(mut columns: Vec<KvTableColumn>, selectable: bool) -> Vec<KvTableColumn> {
    columns.insert(
        0,
        KvTableColumn {
            column_type: KvTableColumnType::Index,
            name: INDEX_COLUMN_HEADER.to_string().into(),
            width: Some(INDEX_COLUMN_WIDTH),
            align: Some(TextAlign::Right),
            ..Default::default()
        },
    );
    if selectable {
        columns.insert(
            0,
            KvTableColumn {
                column_type: KvTableColumnType::Select,
                name: SELECT_COLUMN_HEADER.to_string().into(),
                width: Some(SELECT_COLUMN_WIDTH),
                align: Some(TextAlign::Center),
                ..Default::default()
            },
        );
    }
    columns
}

/// How many columns the multi-select box adds in front of the row-number column.
pub fn select_offset(columns: &[KvTableColumn]) -> usize {
    usize::from(
        columns
            .iter()
            .any(|column| column.column_type == KvTableColumnType::Select),
    )
}

#[cfg(test)]
mod tests {
    use super::{KvTableColumn, KvTableColumnType, select_offset, with_leading_columns};

    fn value_columns() -> Vec<KvTableColumn> {
        vec![KvTableColumn::new("Field", None), KvTableColumn::new("Value", None)]
    }

    #[test]
    fn without_selection_the_index_column_leads() {
        let columns = with_leading_columns(value_columns(), false);
        let types: Vec<KvTableColumnType> = columns.iter().map(|c| c.column_type).collect();
        assert_eq!(
            types,
            vec![
                KvTableColumnType::Index,
                KvTableColumnType::Value,
                KvTableColumnType::Value
            ]
        );
        assert_eq!(select_offset(&columns), 0);
    }

    #[test]
    fn the_checkbox_sits_outside_the_row_number() {
        let columns = with_leading_columns(value_columns(), true);
        let types: Vec<KvTableColumnType> = columns.iter().map(|c| c.column_type).collect();
        assert_eq!(
            types,
            vec![
                KvTableColumnType::Select,
                KvTableColumnType::Index,
                KvTableColumnType::Value,
                KvTableColumnType::Value
            ]
        );
        assert_eq!(select_offset(&columns), 1);
    }

    #[test]
    fn subtracting_the_offset_restores_one_based_projection_numbering() {
        let plain = with_leading_columns(value_columns(), false);
        let selectable = with_leading_columns(value_columns(), true);
        for value_ix in 0..2 {
            let in_plain = 1 + value_ix;
            let in_selectable = 2 + value_ix;
            assert_eq!(plain[in_plain].column_type, KvTableColumnType::Value);
            assert_eq!(selectable[in_selectable].column_type, KvTableColumnType::Value);
            assert_eq!(in_selectable - select_offset(&selectable), in_plain);
        }
    }
}
