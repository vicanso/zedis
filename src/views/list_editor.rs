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

mod pop_move_dialog;

use crate::{
    components::KvTableColumn,
    components::ZedisKvFetcher,
    connection::Capability,
    helpers::fast_contains_ignore_case,
    states::{KeyType, KvElement, RedisValue, ZedisServerState, i18n_kv_table, i18n_list_editor},
    views::{ZedisKvTable, kv_table::define_kv_editor},
};
use gpui::{App, Entity, SharedString, Window, prelude::*};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Sizable,
    button::{Button, ButtonVariants},
};
use pop_move_dialog::open_list_pop_move_dialog;
use tracing::info;
use zedis_ui::ZedisFormFieldType;

/// Manages Redis List values and their display state.
///
/// Handles both filtered and unfiltered views of list data, maintaining
/// a mapping between visible items and their original indices when filtering.
struct ZedisListValues {
    /// The items a keyword filter kept; empty when there is no filter, where
    /// the rows are the loaded values themselves (copying them all on every
    /// value event only to count them was the old way).
    visible_items: Vec<KvElement>,
    /// Maps visible item indices to original list indices (Some when filtered, None otherwise)
    visible_item_indexes: Option<Vec<usize>>,
    /// The underlying Redis value data
    value: RedisValue,
    /// Reference to server state for performing operations
    server_state: Entity<ZedisServerState>,
}

impl ZedisListValues {
    /// Recalculates visible items based on the current keyword filter.
    ///
    /// When a keyword is present:
    /// - Filters items using case-insensitive substring matching
    /// - Maintains index mapping to original positions
    ///
    /// When no keyword:
    /// - Shows all items directly
    /// - Clears index mapping
    fn recalc_visible_items(&mut self) {
        let Some(value) = self.value.list_value() else {
            return;
        };

        let keyword = value.keyword.clone().unwrap_or_default().to_lowercase();

        // No filter: the rows are the loaded values.
        if keyword.is_empty() {
            self.visible_items = Vec::new();
            self.visible_item_indexes = None;
            return;
        }

        // Filter items by keyword
        // Pre-allocate 10% capacity as an estimate for filtered results
        let capacity = value.values.len().max(100) / 10;
        let mut visible_item_indexes = Vec::with_capacity(capacity);
        let mut visible_items = Vec::with_capacity(capacity);

        for (index, item) in value.values.iter().enumerate() {
            if fast_contains_ignore_case(item.text().as_str(), &keyword) {
                visible_item_indexes.push(index);
                visible_items.push(item.clone());
            }
        }

        self.visible_items = visible_items;
        self.visible_item_indexes = Some(visible_item_indexes);
    }
}

impl ZedisKvFetcher for ZedisListValues {
    fn key_type(&self) -> KeyType {
        KeyType::List
    }
    /// Retrieves the value at the specified row index.
    ///
    /// Returns from the filtered visible items when a keyword filter is active,
    /// otherwise returns directly from the original list values.
    fn get(&self, row_ix: usize, _col_ix: usize) -> Option<SharedString> {
        self.element(row_ix, 1).map(|element| element.text().clone())
    }

    fn get_edit(&self, row_ix: usize, _col_ix: usize) -> Option<SharedString> {
        self.element(row_ix, 1).map(|element| element.edit_text())
    }

    fn element(&self, row_ix: usize, _col_ix: usize) -> Option<KvElement> {
        let value = self.value.list_value()?;
        if self.visible_item_indexes.is_some() {
            self.visible_items.get(row_ix).cloned()
        } else {
            value.values.get(row_ix).cloned()
        }
    }

    /// Returns the total count of items in the Redis list (from LLEN).
    fn count(&self) -> usize {
        self.value.list_value().map_or(0, |v| v.size)
    }

    /// Returns the number of currently visible rows.
    ///
    /// When filtered, returns the count of matching items.
    /// Otherwise, returns the count of loaded items.
    fn rows_count(&self) -> usize {
        let Some(value) = self.value.list_value() else {
            return 0;
        };
        if self.visible_item_indexes.is_some() {
            self.visible_items.len()
        } else {
            value.values.len()
        }
    }

    fn loaded_count(&self) -> usize {
        self.value.list_value().map_or(0, |v| v.values.len())
    }

    /// Checks whether all list items have been loaded from Redis.
    fn is_done(&self) -> bool {
        self.value.list_value().is_some_and(|v| v.values.len() == v.size)
    }

    /// Triggers loading more list items from Redis (pagination).
    fn load_more(&self, _window: &mut Window, cx: &mut App) {
        self.server_state.update(cx, |state, cx| {
            state.load_more_list_value(cx);
        });
    }

    /// Removes the item at the specified visible index.
    ///
    /// When a filter is active, maps the visible index to the real index
    /// in the underlying list before performing the deletion (LREM command).
    fn filters_client_side(&self) -> bool {
        true
    }

    fn supports_batch_remove(&self) -> bool {
        true
    }

    fn remove_many(&self, rows: &[usize], cx: &mut App) {
        // Visible rows map back to real positions when a filter is active;
        // the state layer stamps them all with one marker, so the shifting
        // that makes repeated index deletion wrong never happens.
        let indexes: Vec<usize> = rows
            .iter()
            .map(|row| {
                self.visible_item_indexes
                    .as_ref()
                    .and_then(|indexes| indexes.get(*row).copied())
                    .unwrap_or(*row)
            })
            .collect();
        self.server_state.update(cx, |state, cx| {
            state.remove_list_values(indexes, cx);
        });
    }

    fn remove(&self, index: usize, cx: &mut App) {
        // Map visible index to real index when filtering is active
        let real_index = self
            .visible_item_indexes
            .as_ref()
            .and_then(|indexes| indexes.get(index).copied())
            .unwrap_or(index);

        self.server_state.update(cx, |state, cx| {
            state.remove_list_value(real_index, cx);
        });
    }

    /// Applies a keyword filter to the list values.
    fn filter(&self, keyword: SharedString, cx: &mut App) {
        self.server_state.update(cx, |state, cx| {
            state.filter_list_value(keyword, cx);
        });
    }
    /// Adds a new value to the Redis list.
    ///
    /// - RPUSH: Append to the end of the list
    /// - LPUSH: Prepend to the beginning of the list
    ///
    /// # Arguments
    /// * `values` - A vector of two SharedString values: [position_choice, value]
    /// * `cx` - GPUI context for spawning async tasks and UI updates
    fn handle_add_value(&self, values: Vec<SharedString>, _window: &mut Window, cx: &mut App) {
        // [position_choice, value, …]: one push for every row entered.
        if values.len() < 2 {
            return;
        }
        let mode = values[0].clone();
        let items: Vec<SharedString> = values.into_iter().skip(1).filter(|value| !value.is_empty()).collect();
        if items.is_empty() {
            return;
        }
        self.server_state.update(cx, |state, cx| {
            state.push_list_values(items, mode, cx);
        });
    }

    /// Updates the value at the specified visible index using LSET command.
    ///
    /// When a filter is active, maps the visible index to the real index
    /// in the underlying list. Requires the original value for optimistic updates.
    fn handle_update_value(&self, index: usize, values: Vec<SharedString>, _window: &mut Window, cx: &mut App) {
        let Some(new_value) = values.first() else {
            return;
        };

        // Map visible index to real index when filtering is active
        let real_index = self
            .visible_item_indexes
            .as_ref()
            .and_then(|indexes| indexes.get(index).copied())
            .unwrap_or(index);

        let Some(list_value) = self.value.list_value() else {
            return;
        };

        let Some(original) = list_value.values.get(real_index).cloned() else {
            return;
        };
        let Ok(new_value) = original.bytes_from_edit(new_value) else {
            self.server_state.update(cx, |state, cx| {
                state.emit_error_notification(i18n_kv_table(cx, "hex_invalid"), cx);
            });
            return;
        };

        self.server_state.update(cx, |state, cx| {
            state.update_list_value(real_index, original, new_value, cx);
        });
    }

    /// Creates a new instance and initializes the visible items list.
    fn new(server_state: Entity<ZedisServerState>, value: RedisValue) -> Self {
        let mut this = Self {
            server_state,
            value,
            visible_items: Vec::default(),
            visible_item_indexes: None,
        };

        this.recalc_visible_items();
        this
    }
}

define_kv_editor!(ZedisListEditor, ZedisListValues);

impl ZedisListEditor {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let action_server_state = server_state.clone();
        let table_state = cx.new(|cx| {
            let mut table = ZedisKvTable::<ZedisListValues>::new(
                vec![
                    KvTableColumn::new_flex(i18n_kv_table(cx, "value").as_ref())
                        .field_type(ZedisFormFieldType::Editor)
                        .verbatim(),
                ],
                server_state,
                window,
                cx,
            );
            table.set_action_button_factory(Box::new(move |_window, cx| {
                if !action_server_state.read(cx).can(Capability::MutateContainer) {
                    return Vec::new();
                }
                let state_for_click = action_server_state.clone();
                vec![
                    Button::new("list-pop-move-btn")
                        .ghost()
                        .small()
                        .icon(IconName::ArrowRight)
                        .tooltip(i18n_list_editor(cx, "move_or_mpop"))
                        .on_click(move |_, window, cx| {
                            open_list_pop_move_dialog(state_for_click.clone(), window, cx);
                        }),
                ]
            }));
            table
        });

        info!("Creating new list editor view");

        Self { table_state }
    }
}
