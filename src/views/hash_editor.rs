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

//! Redis HASH editor UI component.
//!
//! This module provides a table-based editor for viewing and managing Redis HASH values.
//! It supports operations like:
//! - Viewing HASH field-value pairs in a two-column table
//! - Adding new fields with values via a dialog form
//! - Updating values of existing fields (inline editing)
//! - Removing field-value pairs
//! - Filtering fields with pattern matching
//! - Incremental loading of large HASHes with pagination

use crate::{
    components::KvTableColumn,
    components::ZedisKvFetcher,
    helpers::{format_duration, ttl_secs},
    states::{KeyType, KvElement, RedisValue, ZedisServerState, i18n_hash_editor, i18n_kv_table},
    views::{ZedisKvTable, kv_table::define_kv_editor, open_hash_sample_dialog},
};
use gpui::{App, Entity, SharedString, Window, prelude::*};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Selectable, button::Button, menu::PopupMenuItem};
use std::rc::Rc;
use std::time::Duration;
use zedis_ui::ZedisFormFieldType;

/// Column index for the TTL column (1-based, after field and value columns).
const TTL_COL_IX: usize = 3;
/// Fixed widths of the Field and TTL columns, so the value — what the table
/// is opened to read — takes everything else. Field used to be 40% of the
/// width and TTL 120px, which left the value a third of a default window.
const FIELD_WIDTH: f32 = 200.;
const TTL_WIDTH: f32 = 90.;

/// Data adapter for Redis HASH values to work with the KV table component.
///
/// This struct implements the `ZedisKvFetcher` trait to provide data access
/// and operations for the two-column table view (field and value columns).
/// On Redis 7.4+ an extra TTL column is shown and editable.
struct ZedisHashValues {
    /// Current Redis HASH value data
    value: RedisValue,
    /// Reference to server state for executing Redis operations
    server_state: Entity<ZedisServerState>,
    /// Visible row indices in `hash.values` when `expiring_only` is active.
    visible_item_indexes: Option<Vec<usize>>,
}

impl ZedisHashValues {
    fn real_index(&self, row_ix: usize) -> usize {
        self.visible_item_indexes
            .as_ref()
            .and_then(|indexes| indexes.get(row_ix).copied())
            .unwrap_or(row_ix)
    }
}

/// What a field's TTL cell asks for: `Ok(None)` when empty, `Ok(Some(secs))`
/// for a TTL of at least a second (`ttl_secs`: `90`, `1h30m`), `Err` for
/// anything else — `1,5h`, `30mm`, or a `500ms` that would truncate to 0.
fn field_ttl_input(text: &str) -> Result<Option<i64>, ()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    ttl_secs(text)
        .and_then(|secs| i64::try_from(secs).ok())
        .map(Some)
        .ok_or(())
}

impl ZedisKvFetcher for ZedisHashValues {
    fn key_type(&self) -> KeyType {
        KeyType::Hash
    }

    /// Creates a new data adapter instance.
    fn new(server_state: Entity<ZedisServerState>, value: RedisValue) -> Self {
        let visible_item_indexes = value.hash_value().and_then(|hash| {
            if !hash.expiring_only {
                return None;
            }
            Some(
                hash.values
                    .iter()
                    .enumerate()
                    .filter(|(_, (field, _))| hash.field_ttls.contains_key(field.text()))
                    .map(|(ix, _)| ix)
                    .collect(),
            )
        });
        Self {
            server_state,
            value,
            visible_item_indexes,
        }
    }

    /// Retrieves a cell value for the table at the given row and column.
    ///
    /// Column layout:
    /// - Column 1: Field name
    /// - Column 2: Field value
    /// - Column 3: the field's time left as a duration (Redis 7.4+, empty
    ///   string = no expiry)
    fn get(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
        let hash = self.value.hash_value()?;
        let (field, value) = hash.values.get(self.real_index(row_ix))?;

        if col_ix == TTL_COL_IX {
            return Some(match hash.field_ttls.get(field.text()).copied() {
                Some(t) => format_duration(Duration::from_secs(t as u64)).into(),
                None => SharedString::default(),
            });
        }

        if col_ix == 2 {
            Some(value.text().clone())
        } else {
            Some(field.text().clone())
        }
    }

    /// The edit form starts from the bytes as stored (hex for a binary
    /// element), and from raw seconds for the TTL column where `get`
    /// shows a human-readable duration.
    fn get_edit(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
        if col_ix == TTL_COL_IX {
            let hash = self.value.hash_value()?;
            let (field, _) = hash.values.get(self.real_index(row_ix))?;
            return Some(match hash.field_ttls.get(field.text()).copied() {
                Some(t) => format!("{}", t).into(),
                None => SharedString::default(),
            });
        }
        self.element(row_ix, col_ix).map(|element| element.edit_text())
    }

    fn element(&self, row_ix: usize, col_ix: usize) -> Option<KvElement> {
        let (field, value) = self.value.hash_value()?.values.get(self.real_index(row_ix))?;
        match col_ix {
            1 => Some(field.clone()),
            2 => Some(value.clone()),
            _ => None,
        }
    }

    /// Returns the total number of fields in the HASH (from Redis HLEN).
    fn count(&self) -> usize {
        self.value.hash_value().map_or(0, |v| v.size)
    }

    /// Returns the number of currently loaded rows (not total HASH size).
    ///
    /// This may be less than `count()` if pagination is in progress.
    fn rows_count(&self) -> usize {
        if let Some(indexes) = &self.visible_item_indexes {
            return indexes.len();
        }
        self.value.hash_value().map_or(0, |v| v.values.len())
    }

    /// Checks if all HASH fields have been loaded via HSCAN.
    ///
    /// Returns `true` when the cursor has completed iteration (cursor == 0).
    fn is_done(&self) -> bool {
        self.value.hash_value().is_some_and(|v| v.done)
    }

    /// Triggers loading of the next batch of HASH field-value pairs.
    ///
    /// Uses cursor-based pagination via HSCAN to load more values.
    fn load_more(&self, _window: &mut Window, cx: &mut App) {
        self.server_state.update(cx, |this, cx| {
            this.load_more_hash_value(cx);
        });
    }

    /// A field's TTL, where the server has them — the same test that adds
    /// the TTL column.
    fn supports_row_ttl(&self, cx: &App) -> bool {
        self.server_state.read(cx).supports_hash_field_ttl()
    }

    /// Hide the `TTL` column when no loaded field has an expiry and the
    /// expiring-only filter is inactive so `Value` gets the full 90px width.
    fn is_table_column_visible(&self, fetcher_col_ix: usize) -> bool {
        if fetcher_col_ix == TTL_COL_IX {
            return self
                .value
                .hash_value()
                .is_some_and(|hash| !hash.field_ttls.is_empty() || hash.expiring_only);
        }
        true
    }

    fn row_expires(&self, row_ix: usize) -> bool {
        let real_ix = self.real_index(row_ix);
        self.value
            .hash_value()
            .and_then(|hash| {
                let (field, _) = hash.values.get(real_ix)?;
                Some(hash.field_ttls.contains_key(field.text()))
            })
            .unwrap_or(false)
    }

    fn set_row_ttl(&self, row_ix: usize, ttl: Option<u64>, cx: &mut App) {
        let real_ix = self.real_index(row_ix);
        let Some((field, _)) = self
            .value
            .hash_value()
            .and_then(|hash| hash.values.get(real_ix).cloned())
        else {
            return;
        };
        self.server_state
            .update(cx, |this, cx| this.set_hash_field_ttl(field, ttl, cx));
    }

    /// Removes a field-value pair from the HASH at the given index.
    ///
    /// Executes Redis HDEL command to delete the field.
    fn supports_batch_remove(&self) -> bool {
        true
    }

    fn remove_many(&self, rows: &[usize], cx: &mut App) {
        let Some(hash) = self.value.hash_value() else {
            return;
        };
        let fields: Vec<KvElement> = rows
            .iter()
            .filter_map(|row| hash.values.get(self.real_index(*row)).map(|(field, _)| field.clone()))
            .collect();
        self.server_state.update(cx, |this, cx| {
            this.remove_hash_values(fields, cx);
        });
    }

    fn remove(&self, index: usize, cx: &mut App) {
        // Get the HASH field at the specified index
        let Some(hash) = self.value.hash_value() else {
            return;
        };
        let Some((field, _value)) = hash.values.get(self.real_index(index)).cloned() else {
            return;
        };

        // Execute removal operation
        self.server_state.update(cx, |this, cx| {
            this.remove_hash_value(field, cx);
        });
    }

    /// Applies a filter to HASH fields by pattern matching.
    ///
    /// Resets the scan and loads fields matching the keyword pattern.
    fn filter(&self, keyword: SharedString, cx: &mut App) {
        self.server_state.update(cx, |this, cx| {
            this.filter_hash_value(keyword, cx);
        });
    }

    /// Handles inline editing of a HASH field's value (and optionally TTL).
    ///
    /// Called when the user saves edits in the table row form.
    /// values[0] = new field name, values[1] = new value, values[2] = new TTL (optional).
    fn handle_update_value(&self, row_ix: usize, values: Vec<SharedString>, _window: &mut Window, cx: &mut App) {
        let Some(field) = values.first() else {
            return;
        };
        let Some(value) = values.get(1) else {
            return;
        };
        let real_ix = self.real_index(row_ix);
        let Some((old_field, old_value)) = self.value.hash_value().and_then(|v| v.values.get(real_ix).cloned()) else {
            return;
        };

        // The TTL cell: None leaves the field's TTL as it is, Some(-1)
        // removes it, Some(secs) sets it. Text that is not a TTL is refused
        // with the reason — it used to become "no expiry" without a word.
        let old_secs = self
            .value
            .hash_value()
            .and_then(|h| h.field_ttls.get(old_field.text()).copied());
        let ttl: Option<i64> = match values.get(2).map(|text| field_ttl_input(text)) {
            None => None,
            Some(Err(())) => {
                self.server_state.update(cx, |this, cx| {
                    this.emit_error_notification(i18n_kv_table(cx, "field_ttl_invalid"), cx);
                });
                return;
            }
            // Emptied: remove a TTL that was there, otherwise nothing to do.
            Some(Ok(None)) => old_secs.map(|_| -1),
            // Only sent when it changed.
            Some(Ok(Some(secs))) => (Some(secs) != old_secs).then_some(secs),
        };

        // The form edits a binary element as hex; the bytes are what go
        // back to the server.
        let (Ok(field), Ok(value)) = (old_field.bytes_from_edit(field), old_value.bytes_from_edit(value)) else {
            self.server_state.update(cx, |this, cx| {
                this.emit_error_notification(i18n_kv_table(cx, "hex_invalid"), cx);
            });
            return;
        };
        self.server_state.update(cx, |this, cx| {
            this.update_hash_value(old_field, field, value, ttl, cx);
        });
    }

    /// Adds a new field-value pair to the HASH.
    ///
    /// `values[0]` = field, `values[1]` = value, `values[2]` = optional TTL
    /// seconds (present only on Redis 7.4+, empty = no expiry).
    fn handle_add_value(&self, values: Vec<SharedString>, _window: &mut Window, cx: &mut App) {
        let Some(field) = values.first().cloned() else {
            return;
        };
        let Some(value) = values.get(1).cloned() else {
            return;
        };
        // Optional per-field TTL; empty / absent means "no expiry", and text
        // that is not a TTL is refused rather than dropped.
        let ttl: Option<i64> = match values.get(2).map(|text| field_ttl_input(text)) {
            None | Some(Ok(None)) => None,
            Some(Ok(Some(secs))) => Some(secs),
            Some(Err(())) => {
                self.server_state.update(cx, |this, cx| {
                    this.emit_error_notification(i18n_kv_table(cx, "field_ttl_invalid"), cx);
                });
                return;
            }
        };

        let server_state = self.server_state.clone();
        server_state.update(cx, |this, cx| {
            this.add_hash_value(field, value, ttl, cx);
        });
    }

    fn handle_add_values(&self, batches: Vec<Vec<SharedString>>, _window: &mut Window, cx: &mut App) -> bool {
        let mut ttl: Option<i64> = None;
        let mut items = Vec::with_capacity(batches.len());
        for batch in batches {
            let Some(field) = batch.first().cloned() else {
                continue;
            };
            let Some(value) = batch.get(1).cloned() else {
                continue;
            };
            if field.is_empty() {
                continue;
            }
            match batch.get(2).map(|text| field_ttl_input(text)) {
                None | Some(Ok(None)) => {}
                Some(Ok(Some(secs))) => ttl = Some(secs),
                Some(Err(())) => {
                    self.server_state.update(cx, |this, cx| {
                        this.emit_error_notification(i18n_kv_table(cx, "field_ttl_invalid"), cx);
                    });
                    return false;
                }
            }
            items.push((field, value));
        }
        if items.is_empty() {
            return true;
        }
        let server_state = self.server_state.clone();
        server_state.update(cx, |this, cx| {
            this.add_hash_values(items, ttl, cx);
        });
        true
    }
}
define_kv_editor!(ZedisHashEditor, ZedisHashValues);

fn hash_columns(supports_field_ttl: bool, cx: &App) -> Vec<KvTableColumn> {
    let mut columns = vec![
        KvTableColumn::new(i18n_kv_table(cx, "field").as_ref(), Some(FIELD_WIDTH)).verbatim(),
        KvTableColumn::new_flex(i18n_kv_table(cx, "value").as_ref())
            .field_type(ZedisFormFieldType::Editor)
            .verbatim(),
    ];
    if supports_field_ttl {
        // TTL column: the time left as a duration (empty = no expiry).
        // Optional so the add/edit form never forces a TTL; the field
        // takes `90` as well as `1h30m`, which the placeholder shows
        // because a header that said "TTL(s)" read as seconds only (#214).
        columns.push(
            KvTableColumn::new(i18n_kv_table(cx, "field_ttl").as_ref(), Some(TTL_WIDTH))
                .optional()
                .placeholder(i18n_kv_table(cx, "field_ttl_placeholder")),
        );
    }
    columns
}

impl ZedisHashEditor {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let supports_field_ttl = server_state.read(cx).supports_hash_field_ttl();
        Self::new_inner(server_state, supports_field_ttl, window, cx)
    }

    fn new_inner(
        server_state: Entity<ZedisServerState>,
        supports_field_ttl: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let columns = hash_columns(supports_field_ttl, cx);

        let filter_server_state = server_state.clone();
        let more_server_state = server_state.clone();
        let table_state = cx.new(|cx| {
            let mut table = ZedisKvTable::<ZedisHashValues>::new(columns, server_state, window, cx);
            table.set_action_button_factory(Box::new(move |_window, cx| {
                if supports_field_ttl && filter_server_state.read(cx).hash_expiring_only() {
                    let state_for_click = filter_server_state.clone();
                    vec![
                        Button::new("hash-expiring-filter-chip")
                            .outline()
                            .selected(true)
                            .icon(IconName::X)
                            .label(i18n_hash_editor(cx, "expiring_filter_active"))
                            .tooltip(i18n_hash_editor(cx, "expiring_filter_tooltip"))
                            .on_click(move |_, _window, cx| {
                                state_for_click.update(cx, |state, cx| {
                                    state.toggle_hash_expiring_only(cx);
                                });
                            })
                            .into_any_element(),
                    ]
                } else {
                    Vec::new()
                }
            }));
            table.set_more_menu_factory(Rc::new(move |_window, cx| {
                let sample_state = more_server_state.clone();
                let mut items = vec![
                    PopupMenuItem::new(i18n_hash_editor(cx, "sample_fields_tooltip"))
                        .icon(IconName::SwatchBook)
                        .on_click(move |_, window, cx| {
                            open_hash_sample_dialog(sample_state.clone(), window, cx);
                        }),
                ];
                if supports_field_ttl {
                    let active = more_server_state.read(cx).hash_expiring_only();
                    let state_for_click = more_server_state.clone();
                    items.push(
                        PopupMenuItem::new(i18n_hash_editor(cx, "expiring_filter_tooltip"))
                            .icon(IconName::Clock3)
                            .checked(active)
                            .on_click(move |_, _window, cx| {
                                state_for_click.update(cx, |state, cx| {
                                    state.toggle_hash_expiring_only(cx);
                                });
                            }),
                    );
                }
                items
            }));
            table
        });

        Self { table_state }
    }
}

#[cfg(test)]
mod tests {
    use super::{TTL_COL_IX, ZedisHashEditor, ZedisHashValues, field_ttl_input};
    use crate::components::ZedisKvFetcher;
    use crate::states::{
        KeyType, KvElement, RedisHashValue, RedisValue, RedisValueData, ServerEvent, ZedisServerState,
    };
    use crate::test_support::init_ui;
    use gpui::{AppContext, ElementId, SharedString, TestAppContext, px, size};
    use gpui_kit::component::Root;
    use gpui_kit::component::table::TableDelegate;
    use gpui_kit::test::TestWindowExt;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn hash_value_with_ttls(ttls: &[(&str, i64)], expiring_only: bool) -> RedisValue {
        let field_ttls: HashMap<gpui::SharedString, i64> = ttls.iter().map(|(k, v)| ((*k).into(), *v)).collect();
        RedisValue {
            key_type: KeyType::Hash,
            data: Some(RedisValueData::Hash(Arc::new(RedisHashValue {
                size: 2,
                done: true,
                values: vec![
                    (KvElement::from_text("f1"), KvElement::from_text("v1")),
                    (KvElement::from_text("f2"), KvElement::from_text("v2")),
                ],
                field_ttls,
                expiring_only,
                ..Default::default()
            }))),
            ..Default::default()
        }
    }

    #[test]
    fn a_field_ttl_is_empty_a_real_ttl_or_refused() {
        assert_eq!(field_ttl_input("  "), Ok(None));
        assert_eq!(field_ttl_input("90"), Ok(Some(90)));
        assert_eq!(field_ttl_input("1h30m"), Ok(Some(5400)));
        for text in ["1,5h", "30mm", "500ms", "0"] {
            assert_eq!(field_ttl_input(text), Err(()), "{text}");
        }
    }

    #[gpui::test]
    fn hash_values_hide_ttl_column_only_when_no_ttls_and_filter_off(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());

        let plain = cx.update(|_| ZedisHashValues::new(server_state.clone(), hash_value_with_ttls(&[], false)));
        assert!(plain.is_table_column_visible(1));
        assert!(plain.is_table_column_visible(2));
        assert!(!plain.is_table_column_visible(TTL_COL_IX));

        let with_ttl =
            cx.update(|_| ZedisHashValues::new(server_state.clone(), hash_value_with_ttls(&[("f1", 60)], false)));
        assert!(with_ttl.is_table_column_visible(TTL_COL_IX));

        let filter_only = cx.update(|_| ZedisHashValues::new(server_state, hash_value_with_ttls(&[], true)));
        assert!(filter_only.is_table_column_visible(TTL_COL_IX));
    }

    #[gpui::test]
    fn hash_editor_auto_hides_empty_ttl_column_while_keeping_entry_panel_ttl(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| {
            gpui_kit::component::Theme::update(cx, |theme| {
                theme.font_size = px(crate::helpers::DEFAULT_UI_FONT_SIZE);
            });
        });
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, _| {
            state.show_value_for_test(hash_value_with_ttls(&[], false));
        });

        let mut editor_slot = None;
        let handle = cx.open_window(size(px(1000.), px(600.)), |window, cx| {
            let editor = cx.new(|cx| ZedisHashEditor::new_inner(server_state.clone(), true, window, cx));
            editor_slot = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = editor_slot.expect("hash editor should open");

        // Initially no field TTLs -> TTL column hidden in DataTable (3 cols: #, Field, Value),
        // while entry panel form still keeps the optional TTL field.
        let value_width_without_ttl = cx
            .update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                for id in ["hash-sample-btn", "hash-expiring-filter-btn", "kv-table-export-btn"] {
                    assert!(
                        window.try_find(id).is_none(),
                        "{id} should live inside kv-table-more-btn"
                    );
                }
                for id in ["add-value-btn", "kv-table-multi-select-toggle", "kv-table-more-btn"] {
                    let h = window.find(id).bounds().size.height.as_f32();
                    assert!((h - 28.0).abs() < 1.0, "{id} should render at Medium (~28px), got {h}");
                }
                assert!(window.try_find(("col-header", 3usize)).is_none());
                let table = editor.read(cx).table_state.clone();
                let table_ref = table.read(cx);
                assert_eq!(table_ref.columns_len_for_test(), 3);
                let delegate = table_ref.delegate_for_test(cx);
                assert_eq!(delegate.columns_count(cx), 3);
                assert_eq!(delegate.visible_fetcher_cols(), vec![1, 2]);
                let width = delegate.column(2, cx).width;

                // Open Add entry panel and verify optional TTL field is still present.
                window.click("add-value-btn", cx);
                width
            })
            .expect("initial render and add click");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let ttl_label = super::i18n_kv_table(cx, "field_ttl");
            let ttl_placeholder = super::i18n_kv_table(cx, "field_ttl_placeholder");
            let ttl_input_id = (
                ElementId::from("kv-table-edit-form"),
                SharedString::from(format!("field-{ttl_label}")),
            );
            let ttl_input = window.within("kv-table-on-edit-overlay").find(ttl_input_id);
            assert!(ttl_input.visible());
            assert_eq!(ttl_input.placeholder(), Some(ttl_placeholder.as_ref()));
            window.press("escape", cx);
        })
        .expect("entry panel renders");

        // Selecting an existing row while TTL table column is hidden also keeps the TTL input in Edit form.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("kv-table-on-edit-overlay").is_none());
            window.click(("row", 0usize), cx);
        })
        .expect("row click opens edit panel");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let ttl_label = super::i18n_kv_table(cx, "field_ttl");
            let ttl_input_id = (
                ElementId::from("kv-table-edit-form"),
                SharedString::from(format!("field-{ttl_label}")),
            );
            assert!(window.within("kv-table-on-edit-overlay").find(ttl_input_id).visible());
            window.press("escape", cx);
        })
        .expect("edit panel shows TTL input");

        // HEXPIRE sets a field TTL -> TTL column appears immediately, narrowing Value by 90px.
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(hash_value_with_ttls(&[("f1", 120)], false));
            cx.emit(ServerEvent::ValueUpdated);
        });
        cx.run_until_parked();

        let value_width_with_ttl = cx
            .update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                assert!(window.find(("col-header", 3usize)).visible());
                let table = editor.read(cx).table_state.clone();
                let delegate = table.read(cx).delegate_for_test(cx);
                assert_eq!(delegate.columns_count(cx), 4);
                assert_eq!(delegate.visible_fetcher_cols(), vec![1, 2, 3]);
                delegate.column(2, cx).width
            })
            .expect("render with TTL");
        assert!(
            value_width_without_ttl > value_width_with_ttl,
            "hidden TTL column should return width to Value ({value_width_without_ttl} > {value_width_with_ttl})"
        );

        // Removing all TTLs hides the TTL column again.
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(hash_value_with_ttls(&[], false));
            cx.emit(ServerEvent::ValueUpdated);
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(("col-header", 3usize)).is_none());
            let table = editor.read(cx).table_state.clone();
            let delegate = table.read(cx).delegate_for_test(cx);
            assert_eq!(delegate.columns_count(cx), 3);
            assert_eq!(delegate.visible_fetcher_cols(), vec![1, 2]);
        })
        .expect("render after TTL removed");

        // Expiring-only filter active keeps TTL column visible even with empty field_ttls.
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(hash_value_with_ttls(&[], true));
            cx.emit(ServerEvent::ValueUpdated);
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find(("col-header", 3usize)).visible());
            let table = editor.read(cx).table_state.clone();
            let delegate = table.read(cx).delegate_for_test(cx);
            assert_eq!(delegate.columns_count(cx), 4);
            assert_eq!(delegate.visible_fetcher_cols(), vec![1, 2, 3]);
        })
        .expect("render with expiring_only active");
    }
}
