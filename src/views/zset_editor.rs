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

//! Redis ZSET (Sorted Set) editor UI component.
//!
//! This module provides a table-based editor for viewing and managing Redis ZSET values.
//! It supports operations like:
//! - Viewing ZSET members with their scores in a two-column table
//! - Adding new members with scores via a dialog form
//! - Updating scores of existing members (inline editing)
//! - Removing members
//! - Filtering members with pattern matching
//! - Incremental loading of large ZSETs with pagination

mod zmpop_dialog;

use crate::{
    components::KvTableColumn,
    components::ZedisKvFetcher,
    states::{KeyType, KvElement, RedisValue, ZedisServerState, i18n_kv_table},
    views::{
        ZedisKvTable,
        kv_table::{ZedisKvTableMoreMenuFactory, define_kv_editor},
    },
};
use gpui::{App, Entity, SharedString, Window, prelude::*};
use gpui_kit::component::button::Button;
use zedis_ui::ZedisFormFieldType;
pub(crate) use zmpop_dialog::open_zmpop_dialog;

/// Factory producing extra footer buttons each render (e.g. the Table/Map
/// toggle). Mirrors the kv table's own factory type.
type ActionButtonFactory = Box<dyn Fn(&mut Window, &mut App) -> Vec<Button>>;

/// Data adapter for Redis ZSET values to work with the KV table component.
///
/// This struct implements the `ZedisKvFetcher` trait to provide data access
/// and operations for the two-column table view (member and score columns).
struct ZedisZsetValues {
    /// Current Redis ZSET value data
    value: RedisValue,
    /// Reference to server state for executing Redis operations
    server_state: Entity<ZedisServerState>,
}

/// A score as `ZADD` takes it: a number, or `inf` / `-inf`. Anything else
/// is refused rather than read as 0 — `1,5` or `10分` used to overwrite a
/// member's score with 0 without a word, on a leaderboard as anywhere.
fn parse_score(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|score| !score.is_nan())
}

impl ZedisKvFetcher for ZedisZsetValues {
    fn key_type(&self) -> KeyType {
        KeyType::Zset
    }

    /// Retrieves a cell value for the table at the given row and column.
    ///
    /// Column layout:
    /// - Column 1: Member name
    /// - Column 2: Score (as formatted string)
    fn get(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
        let zset = self.value.zset_value()?;
        let (member, score) = zset.values.get(row_ix)?;

        // Column 2 is the score, others show the member name
        if col_ix == 2 {
            Some(score.to_string().into())
        } else {
            Some(member.text().clone())
        }
    }

    fn get_edit(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
        if col_ix == 2 {
            return self.get(row_ix, col_ix);
        }
        Some(self.value.zset_value()?.values.get(row_ix)?.0.edit_text())
    }

    fn element(&self, row_ix: usize, col_ix: usize) -> Option<KvElement> {
        if col_ix == 2 {
            return None;
        }
        Some(self.value.zset_value()?.values.get(row_ix)?.0.clone())
    }

    /// Returns the total cardinality of the ZSET (from Redis ZCARD).
    fn count(&self) -> usize {
        self.value.zset_value().map_or(0, |v| v.size)
    }

    /// Returns the number of currently loaded rows (not total ZSET size).
    ///
    /// This may be less than `count()` if pagination is in progress.
    fn rows_count(&self) -> usize {
        self.value.zset_value().map_or(0, |v| v.values.len())
    }

    /// Checks if all ZSET members have been loaded.
    ///
    /// Returns `true` when either:
    /// - All members are loaded (loaded count equals total size)
    /// - For filtered results: the cursor has completed iteration
    fn is_done(&self) -> bool {
        self.value
            .zset_value()
            .is_some_and(|v| v.values.len() == v.size || v.done)
    }

    /// Triggers loading of the next batch of ZSET members.
    ///
    /// Uses range-based or scan-based pagination depending on filter state.
    fn load_more(&self, _window: &mut Window, cx: &mut App) {
        self.server_state.update(cx, |this, cx| {
            this.load_more_zset_value(cx);
        });
    }

    /// Removes a member from the ZSET at the given index.
    ///
    /// Executes Redis ZREM command to delete the member.
    fn supports_batch_remove(&self) -> bool {
        true
    }

    fn remove_many(&self, rows: &[usize], cx: &mut App) {
        let Some(zset) = self.value.zset_value() else {
            return;
        };
        let members: Vec<KvElement> = rows
            .iter()
            .filter_map(|row| zset.values.get(*row).map(|(member, _)| member.clone()))
            .collect();
        self.server_state.update(cx, |this, cx| {
            this.remove_zset_values(members, cx);
        });
    }

    fn remove(&self, index: usize, cx: &mut App) {
        // Get the ZSET member at the specified index
        let Some(zset) = self.value.zset_value() else {
            return;
        };
        let Some((member, _score)) = zset.values.get(index) else {
            return;
        };

        // Execute removal operation
        self.server_state.update(cx, |this, cx| {
            this.remove_zset_value(member.clone(), cx);
        });
    }

    /// Applies a filter to ZSET members by pattern matching.
    ///
    /// Resets the scan and loads members matching the keyword pattern.
    fn filter(&self, keyword: SharedString, cx: &mut App) {
        self.server_state.update(cx, |this, cx| {
            this.filter_zset_value(keyword, cx);
        });
    }

    /// Adds a new member to the ZSET.
    ///
    /// Creates a form with member and score input fields and handles submission
    /// by calling the server state's `add_zset_value` method.
    fn handle_add_value(&self, values: Vec<SharedString>, _window: &mut Window, cx: &mut App) {
        if values.len() != 2 {
            return;
        }

        let server_state = self.server_state.clone();
        let Some(score) = parse_score(&values[1]) else {
            server_state.update(cx, |state, cx| {
                state.emit_error_notification(i18n_kv_table(cx, "score_invalid"), cx);
            });
            return;
        };

        // Execute the add operation on server state
        server_state.update(cx, |this, cx| {
            this.add_zset_value(values[0].clone(), score, cx);
        });
    }

    fn handle_add_values(&self, batches: Vec<Vec<SharedString>>, _window: &mut Window, cx: &mut App) -> bool {
        let mut parsed = Vec::with_capacity(batches.len());
        for batch in batches {
            if batch.len() != 2 || batch[0].is_empty() {
                continue;
            }
            let Some(score) = parse_score(&batch[1]) else {
                let server_state = self.server_state.clone();
                server_state.update(cx, |state, cx| {
                    state.emit_error_notification(i18n_kv_table(cx, "score_invalid"), cx);
                });
                return false;
            };
            parsed.push((batch[0].clone(), score));
        }
        if parsed.is_empty() {
            return true;
        }
        let server_state = self.server_state.clone();
        server_state.update(cx, |this, cx| {
            this.add_zset_values(parsed, cx);
        });
        true
    }

    /// Handles inline editing of a ZSET member's score.
    ///
    /// Called when the user edits the score column directly in the table.
    /// Updates the score for the existing member using Redis ZADD.
    fn handle_update_value(&self, row_ix: usize, values: Vec<SharedString>, _window: &mut Window, cx: &mut App) {
        // Extract member name and new score from values
        let Some(member) = values.first() else {
            return;
        };
        let Some(score_str) = values.get(1) else {
            return;
        };
        let Some(original_member) = self
            .value
            .zset_value()
            .and_then(|v| v.values.get(row_ix).map(|(m, _)| m.clone()))
        else {
            return;
        };

        let Some(score) = parse_score(score_str) else {
            self.server_state.update(cx, |state, cx| {
                state.emit_error_notification(i18n_kv_table(cx, "score_invalid"), cx);
            });
            return;
        };
        let Ok(member) = original_member.bytes_from_edit(member) else {
            self.server_state.update(cx, |state, cx| {
                state.emit_error_notification(i18n_kv_table(cx, "hex_invalid"), cx);
            });
            return;
        };
        self.server_state.update(cx, |state, cx| {
            state.update_zset_value(original_member, member, score, cx);
        });
    }

    /// Creates a new data adapter instance.
    fn new(server_state: Entity<ZedisServerState>, value: RedisValue) -> Self {
        Self { server_state, value }
    }
}

define_kv_editor!(ZedisZsetEditor, ZedisZsetValues);

/// Width of the Score column: a geo score is 16 digits, which need 196px
/// at the table's 14px text beside the cell's paddings and copy button.
const SCORE_WIDTH: f32 = 196.;

impl ZedisZsetEditor {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let table_state = cx.new(|cx| {
            ZedisKvTable::<ZedisZsetValues>::new(
                vec![
                    KvTableColumn::new_flex(i18n_kv_table(cx, "value").as_ref())
                        .field_type(ZedisFormFieldType::Editor)
                        .verbatim(),
                    KvTableColumn::new(i18n_kv_table(cx, "score").as_ref(), Some(SCORE_WIDTH)),
                ],
                server_state,
                window,
                cx,
            )
        });

        Self { table_state }
    }

    /// Inject extra buttons (e.g. the Table/Map toggle) into the table's
    /// footer toolbar, beside the keyword filter. The factory is invoked
    /// each render by the underlying kv table.
    pub fn set_action_button_factory(&self, factory: ActionButtonFactory, cx: &mut Context<Self>) {
        self.table_state
            .update(cx, |table, _| table.set_action_button_factory(factory));
    }

    /// Inject secondary overflow menu items into the table's footer menu (`...`).
    pub fn set_more_menu_factory(&self, factory: ZedisKvTableMoreMenuFactory, cx: &mut Context<Self>) {
        self.table_state
            .update(cx, |table, _| table.set_more_menu_factory(factory));
    }
}

#[cfg(test)]
mod tests {
    use super::parse_score;

    #[test]
    fn only_a_number_is_a_score() {
        assert_eq!(parse_score(" 1.5 "), Some(1.5));
        assert_eq!(parse_score("-3"), Some(-3.0));
        assert_eq!(parse_score("inf"), Some(f64::INFINITY));
        assert_eq!(parse_score("-inf"), Some(f64::NEG_INFINITY));
        for text in ["1,5", "1.2.3", "10分", "", "NaN"] {
            assert_eq!(parse_score(text), None, "{text}");
        }
    }
}
