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

//! Pure UI-side table projection over [`RedisValue`] collection payloads
//! (`Hash`, `List`, `Set`, `Zset`, `Stream`), replacing the per-type
//! `ZedisKvFetcher` trait adapters with one uniform, 1-based column seam.

use super::{KvTableColumn, KvTableSpec};
use crate::helpers::format_duration;
use crate::states::{KeyType, KvElement, RedisValue, i18n_kv_table};
use gpui::{App, SharedString};
use std::time::Duration;
use zedis_ui::ZedisFormFieldType;

/// 1-based column index of the primary identifier column across all collection types.
pub const PRIMARY_COL_IX: usize = 1;
/// 1-based column index for the Hash per-field TTL column.
pub const HASH_TTL_COL_IX: usize = 3;

const HASH_FIELD_WIDTH: f32 = 200.;
const HASH_TTL_WIDTH: f32 = 90.;
const ZSET_SCORE_WIDTH: f32 = 196.;
pub(crate) const STREAM_ENTRY_ID_WIDTH: f32 = 176.;
pub(crate) const STREAM_TRAILING_PAYLOAD_WEIGHT: f32 = 2.5;

/// Column definitions for a Redis HASH table (Field, Value, and optional TTL).
pub fn hash_columns(supports_field_ttl: bool, cx: &App) -> Vec<KvTableColumn> {
    let mut columns = vec![
        KvTableColumn::new(i18n_kv_table(cx, "field").as_ref(), Some(HASH_FIELD_WIDTH)).verbatim(),
        KvTableColumn::new_flex(i18n_kv_table(cx, "value").as_ref())
            .field_type(ZedisFormFieldType::Editor)
            .verbatim(),
    ];
    if supports_field_ttl {
        columns.push(
            KvTableColumn::new(i18n_kv_table(cx, "field_ttl").as_ref(), Some(HASH_TTL_WIDTH))
                .optional()
                .placeholder(i18n_kv_table(cx, "field_ttl_placeholder")),
        );
    }
    columns
}

/// Column definitions for a Redis LIST or SET table (single Value column).
pub fn single_value_columns(cx: &App) -> Vec<KvTableColumn> {
    vec![
        KvTableColumn::new_flex(i18n_kv_table(cx, "value").as_ref())
            .field_type(ZedisFormFieldType::Editor)
            .verbatim(),
    ]
}

/// Column definitions for a Redis ZSET table (Value and Score).
pub fn zset_columns(cx: &App) -> Vec<KvTableColumn> {
    vec![
        KvTableColumn::new_flex(i18n_kv_table(cx, "value").as_ref())
            .field_type(ZedisFormFieldType::Editor)
            .verbatim(),
        KvTableColumn::new(i18n_kv_table(cx, "score").as_ref(), Some(ZSET_SCORE_WIDTH)),
    ]
}

/// Column definitions for a Redis STREAM table (Entry Id followed by dynamic field names).
pub fn stream_columns(fields: &[SharedString], cx: &App) -> Vec<KvTableColumn> {
    let entry_id = i18n_kv_table(cx, "entry_id");
    let last_ix = fields.len().saturating_sub(1);
    fields
        .iter()
        .enumerate()
        .map(|(index, field)| {
            if index == 0 {
                KvTableColumn::new_auto_created(entry_id.as_ref()).width(STREAM_ENTRY_ID_WIDTH)
            } else {
                let col = KvTableColumn::new(field.as_str(), None)
                    .field_type(ZedisFormFieldType::Editor)
                    .verbatim();
                if index == last_ix && fields.len() > 2 {
                    col.weight(STREAM_TRAILING_PAYLOAD_WEIGHT)
                } else {
                    col
                }
            }
        })
        .collect()
}

/// Read-only view projection over one loaded collection [`RedisValue`].
///
/// Maps 0-based *visible* row indices and 1-based data column indices onto the
/// underlying [`PagedCollection`] for Hash, List, Set, ZSet, and Stream.
#[derive(Clone, Debug, Default)]
pub struct CollectionProjection {
    value: RedisValue,
    supports_hash_field_ttl: bool,
    stream_fields: Vec<SharedString>,
    #[cfg(test)]
    hidden_cols: Vec<usize>,
}

impl CollectionProjection {
    pub fn new(value: RedisValue, supports_hash_field_ttl: bool) -> Self {
        let stream_fields = if value.key_type() == KeyType::Stream {
            value.stream_fields()
        } else {
            Vec::new()
        };
        Self {
            value,
            supports_hash_field_ttl,
            stream_fields,
            #[cfg(test)]
            hidden_cols: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_hidden_cols_for_test(mut self, hidden_cols: Vec<usize>) -> Self {
        self.hidden_cols = hidden_cols;
        self
    }

    pub fn key_type(&self) -> KeyType {
        self.value.key_type()
    }

    pub fn spec(&self) -> KvTableSpec {
        KvTableSpec::for_key_type(self.value.key_type())
    }

    pub fn value(&self) -> &RedisValue {
        &self.value
    }

    pub fn supports_row_ttl(&self) -> bool {
        self.key_type() == KeyType::Hash && self.supports_hash_field_ttl
    }

    pub fn dynamic_columns(&self, cx: &App) -> Option<Vec<KvTableColumn>> {
        (self.key_type() == KeyType::Stream).then(|| stream_columns(&self.stream_fields, cx))
    }

    pub fn is_table_column_visible(&self, col_ix: usize) -> bool {
        #[cfg(test)]
        if self.hidden_cols.contains(&col_ix) {
            return false;
        }
        if self.key_type() == KeyType::Hash && col_ix == HASH_TTL_COL_IX {
            return self
                .value
                .hash_value()
                .is_some_and(|hash| !hash.field_ttls.is_empty() || hash.expiring_only);
        }
        true
    }

    /// Currently active keyword filter text inside the loaded collection, if any.
    pub fn filter_keyword(&self) -> Option<&SharedString> {
        match self.key_type() {
            KeyType::Hash => self.value.hash_value().and_then(|h| h.keyword()),
            KeyType::List => self.value.list_value().and_then(|l| l.keyword()),
            KeyType::Set => self.value.set_value().and_then(|s| s.keyword()),
            KeyType::Zset => self.value.zset_value().and_then(|z| z.keyword()),
            KeyType::Stream => self.value.stream_value().and_then(|s| s.keyword()),
            _ => None,
        }
    }

    pub fn has_active_keyword(&self) -> bool {
        self.filter_keyword().is_some()
    }

    /// True when the visible rows are filtered locally on already-loaded items
    /// (List and Stream keyword searches without server-side SCAN/XSCAN).
    pub fn is_client_filtered(&self) -> bool {
        self.spec().filters_client_side && self.has_active_keyword()
    }

    pub fn count(&self) -> usize {
        match self.key_type() {
            KeyType::Hash => self.value.hash_value().map_or(0, |h| h.size()),
            KeyType::List => self.value.list_value().map_or(0, |l| l.size()),
            KeyType::Set => self.value.set_value().map_or(0, |s| s.size()),
            KeyType::Zset => self.value.zset_value().map_or(0, |z| z.effective_size()),
            KeyType::Stream => self.value.stream_value().map_or(0, |s| s.size()),
            _ => 0,
        }
    }

    pub fn rows_count(&self) -> usize {
        match self.key_type() {
            KeyType::Hash => self.value.hash_value().map_or(0, |h| h.page.visible_len()),
            KeyType::List => self.value.list_value().map_or(0, |l| l.page.visible_len()),
            KeyType::Set => self.value.set_value().map_or(0, |s| s.page.visible_len()),
            KeyType::Zset => self.value.zset_value().map_or(0, |z| z.page.visible_len()),
            KeyType::Stream => self.value.stream_value().map_or(0, |s| s.page.visible_len()),
            _ => 0,
        }
    }

    pub fn loaded_count(&self) -> usize {
        match self.key_type() {
            KeyType::Hash => self.value.hash_value().map_or(0, |h| h.page.loaded_len()),
            KeyType::List => self.value.list_value().map_or(0, |l| l.page.loaded_len()),
            KeyType::Set => self.value.set_value().map_or(0, |s| s.page.loaded_len()),
            KeyType::Zset => self.value.zset_value().map_or(0, |z| z.page.loaded_len()),
            KeyType::Stream => self.value.stream_value().map_or(0, |s| s.page.loaded_len()),
            _ => 0,
        }
    }

    pub fn is_done(&self) -> bool {
        match self.key_type() {
            KeyType::Hash => self.value.hash_value().is_some_and(|h| h.is_done()),
            KeyType::List => self.value.list_value().is_some_and(|l| l.is_done()),
            KeyType::Set => self.value.set_value().is_some_and(|s| s.is_done()),
            KeyType::Zset => self.value.zset_value().is_some_and(|z| z.is_done()),
            KeyType::Stream => self.value.stream_value().is_some_and(|s| s.is_done()),
            _ => true,
        }
    }

    pub fn real_index(&self, visible_ix: usize) -> Option<usize> {
        match self.key_type() {
            KeyType::Hash => self.value.hash_value()?.page.real_index(visible_ix),
            KeyType::List => self.value.list_value()?.page.real_index(visible_ix),
            KeyType::Set => self.value.set_value()?.page.real_index(visible_ix),
            KeyType::Zset => self.value.zset_value()?.page.real_index(visible_ix),
            KeyType::Stream => self.value.stream_value()?.page.real_index(visible_ix),
            _ => None,
        }
    }

    pub fn current_reverse(&self) -> bool {
        self.key_type() == KeyType::Stream && self.value.stream_value().is_some_and(|s| s.reverse)
    }

    pub fn row_expires(&self, row_ix: usize) -> bool {
        if self.key_type() != KeyType::Hash {
            return false;
        }
        self.value
            .hash_value()
            .and_then(|hash| {
                let (field, _) = hash.page.visible_row(row_ix)?;
                Some(hash.field_ttls.contains_key(field.text()))
            })
            .unwrap_or(false)
    }

    /// Retrieves a cell's display text for visible `row_ix` and 1-based data `col_ix`.
    pub fn get(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
        if col_ix == 0 {
            return None;
        }
        match self.key_type() {
            KeyType::Hash => {
                let hash = self.value.hash_value()?;
                let (field, value) = hash.page.visible_row(row_ix)?;
                match col_ix {
                    1 => Some(field.text().clone()),
                    2 => Some(value.text().clone()),
                    HASH_TTL_COL_IX => Some(match hash.field_ttls.get(field.text()).copied() {
                        Some(t) => format_duration(Duration::from_secs(t as u64)).into(),
                        None => SharedString::default(),
                    }),
                    _ => None,
                }
            }
            KeyType::List => {
                if col_ix != 1 {
                    return None;
                }
                Some(self.value.list_value()?.page.visible_row(row_ix)?.text().clone())
            }
            KeyType::Set => {
                if col_ix != 1 {
                    return None;
                }
                Some(self.value.set_value()?.page.visible_row(row_ix)?.text().clone())
            }
            KeyType::Zset => {
                let (member, score) = self.value.zset_value()?.page.visible_row(row_ix)?;
                match col_ix {
                    1 => Some(member.text().clone()),
                    2 => Some(score.to_string().into()),
                    _ => None,
                }
            }
            KeyType::Stream => {
                let stream = self.value.stream_value()?;
                let real_ix = stream.page.real_index(row_ix)?;
                if col_ix == 1 {
                    return stream.get_entry_id(real_ix);
                }
                let field = self.stream_fields.get(col_ix - 1)?;
                stream.get_field_value(real_ix, field)
            }
            _ => None,
        }
    }

    /// Retrieves a cell's editable form text (raw hex for binary elements, raw seconds for TTL).
    pub fn get_edit(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
        if col_ix == 0 {
            return None;
        }
        if self.key_type() == KeyType::Hash && col_ix == HASH_TTL_COL_IX {
            let hash = self.value.hash_value()?;
            let (field, _) = hash.page.visible_row(row_ix)?;
            return Some(match hash.field_ttls.get(field.text()).copied() {
                Some(t) => format!("{t}").into(),
                None => SharedString::default(),
            });
        }
        if self.key_type() == KeyType::Zset && col_ix == 2 {
            return self.get(row_ix, col_ix);
        }
        if let Some(el) = self.element(row_ix, col_ix) {
            return Some(el.edit_text());
        }
        self.get(row_ix, col_ix)
    }

    /// Retrieves the underlying [`KvElement`] for decoded-preview/edit columns.
    pub fn element(&self, row_ix: usize, col_ix: usize) -> Option<KvElement> {
        if col_ix == 0 {
            return None;
        }
        match self.key_type() {
            KeyType::Hash => {
                let (field, value) = self.value.hash_value()?.page.visible_row(row_ix)?;
                match col_ix {
                    1 => Some(field.clone()),
                    2 => Some(value.clone()),
                    _ => None,
                }
            }
            KeyType::List => (col_ix == 1)
                .then(|| self.value.list_value()?.page.visible_row(row_ix).cloned())
                .flatten(),
            KeyType::Set => (col_ix == 1)
                .then(|| self.value.set_value()?.page.visible_row(row_ix).cloned())
                .flatten(),
            KeyType::Zset => (col_ix == 1)
                .then(|| {
                    self.value
                        .zset_value()?
                        .page
                        .visible_row(row_ix)
                        .map(|(m, _)| m.clone())
                })
                .flatten(),
            _ => None,
        }
    }
}
