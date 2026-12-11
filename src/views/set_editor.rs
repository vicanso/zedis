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

use crate::{
    components::KvTableColumn,
    components::ZedisKvFetcher,
    states::{KeyType, KvElement, RedisValue, ZedisServerState, i18n_kv_table, i18n_set_editor},
    views::{ZedisKvTable, kv_table::define_kv_editor, open_set_ismember_dialog},
};
use gpui::{App, Entity, SharedString, Window, prelude::*};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Sizable,
    button::{Button, ButtonVariants},
};
use tracing::info;
use zedis_ui::ZedisFormFieldType;

/// Data adapter for Redis SET values to work with the KV table component.
///
/// This struct implements the `ZedisKvFetcher` trait to provide data access
/// and operations for the table view.
struct ZedisSetValues {
    /// Current Redis SET value data
    value: RedisValue,
    /// Reference to server state for executing Redis operations
    server_state: Entity<ZedisServerState>,
}

impl ZedisKvFetcher for ZedisSetValues {
    fn key_type(&self) -> KeyType {
        KeyType::Set
    }

    /// Adds a new member to the SET.
    ///
    /// # Arguments
    /// * `values` - A vector of one SharedString value: [value]
    /// * `cx` - GPUI context for spawning async tasks and UI updates
    fn handle_add_value(&self, values: Vec<SharedString>, _window: &mut Window, cx: &mut App) {
        let server_state = self.server_state.clone();
        // Validate that a value was provided
        if values.is_empty() {
            return;
        }

        // Execute the add operation on server state
        server_state.update(cx, |this, cx| {
            this.add_set_value(values[0].clone(), cx);
        });
    }

    fn handle_add_values(&self, batches: Vec<Vec<SharedString>>, _window: &mut Window, cx: &mut App) -> bool {
        let members: Vec<SharedString> = batches
            .into_iter()
            .filter_map(|mut b| (!b.is_empty()).then(|| b.swap_remove(0)))
            .filter(|m| !m.is_empty())
            .collect();
        if members.is_empty() {
            return true;
        }
        let server_state = self.server_state.clone();
        server_state.update(cx, |this, cx| {
            this.add_set_values(members, cx);
        });
        true
    }

    /// Returns the total cardinality of the SET (from Redis SCARD).
    fn count(&self) -> usize {
        self.value.set_value().map_or(0, |v| v.size)
    }

    /// Creates a new data adapter instance.
    fn new(server_state: Entity<ZedisServerState>, value: RedisValue) -> Self {
        Self { server_state, value }
    }

    /// Retrieves a cell value for the table at the given row and column.
    ///
    /// For SETs, there's only one column (the member value itself).
    fn get(&self, row_ix: usize, _col_ix: usize) -> Option<SharedString> {
        Some(self.value.set_value()?.values.get(row_ix)?.text().clone())
    }

    fn get_edit(&self, row_ix: usize, _col_ix: usize) -> Option<SharedString> {
        Some(self.value.set_value()?.values.get(row_ix)?.edit_text())
    }

    fn element(&self, row_ix: usize, _col_ix: usize) -> Option<KvElement> {
        self.value.set_value()?.values.get(row_ix).cloned()
    }

    /// Returns the number of currently loaded rows (not total SET size).
    ///
    /// This may be less than `count()` if pagination is in progress.
    fn rows_count(&self) -> usize {
        self.value.set_value().map_or(0, |v| v.values.len())
    }

    /// Checks if all SET members have been loaded via SSCAN.
    ///
    /// Returns `true` when the cursor has completed iteration (cursor == 0).
    fn is_done(&self) -> bool {
        self.value.set_value().is_some_and(|v| v.done)
    }

    /// Triggers loading of the next batch of SET members.
    ///
    /// Uses cursor-based pagination via SSCAN to load more values.
    fn load_more(&self, _window: &mut Window, cx: &mut App) {
        self.server_state.update(cx, |this, cx| {
            this.load_more_set_value(cx);
        });
    }

    /// Applies a filter to SET members by pattern matching.
    ///
    /// Resets the scan and loads members matching the keyword pattern.
    fn filter(&self, keyword: SharedString, cx: &mut App) {
        self.server_state.update(cx, |this, cx| {
            this.filter_set_value(keyword, cx);
        });
    }

    fn handle_update_value(&self, index: usize, values: Vec<SharedString>, _window: &mut Window, cx: &mut App) {
        let Some(new_value) = values.first() else {
            return;
        };
        let Some(old_value) = self.value.set_value().and_then(|v| v.values.get(index).cloned()) else {
            return;
        };
        let Ok(new_value) = old_value.bytes_from_edit(new_value) else {
            self.server_state.update(cx, |this, cx| {
                this.emit_error_notification(i18n_kv_table(cx, "hex_invalid"), cx);
            });
            return;
        };

        self.server_state.update(cx, |this, cx| {
            this.update_set_value(old_value, new_value, cx);
        });
    }

    /// Removes a member from the SET at the given index.
    ///
    /// Executes Redis SREM command to delete the member.
    fn supports_batch_remove(&self) -> bool {
        true
    }

    fn remove_many(&self, rows: &[usize], cx: &mut App) {
        let Some(set) = self.value.set_value() else {
            return;
        };
        let values: Vec<KvElement> = rows.iter().filter_map(|row| set.values.get(*row).cloned()).collect();
        self.server_state.update(cx, |this, cx| {
            this.remove_set_values(values, cx);
        });
    }

    fn remove(&self, index: usize, cx: &mut App) {
        // Get the SET value at the specified index
        let Some(set) = self.value.set_value() else {
            return;
        };
        let Some(value) = set.values.get(index) else {
            return;
        };

        // Execute removal operation
        self.server_state.update(cx, |this, cx| {
            this.remove_set_value(value.clone(), cx);
        });
    }
}

define_kv_editor!(ZedisSetEditor, ZedisSetValues);

impl ZedisSetEditor {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let action_server_state = server_state.clone();
        let table_state = cx.new(|cx| {
            let mut table = ZedisKvTable::<ZedisSetValues>::new(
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
                let state_for_click = action_server_state.clone();
                vec![
                    Button::new("set-ismember-btn")
                        .ghost()
                        .small()
                        .icon(IconName::ListCheck)
                        .tooltip(i18n_set_editor(cx, "check_members_tooltip"))
                        .on_click(move |_, window, cx| {
                            open_set_ismember_dialog(state_for_click.clone(), window, cx);
                        }),
                ]
            }));
            table
        });

        info!("Creating new SET editor view");
        Self { table_state }
    }
}
