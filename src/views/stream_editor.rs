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

mod dialogs;
mod info_pending;
mod tail;

use crate::helpers::channel;
use crate::{
    components::ZedisKvFetcher,
    components::{KvTableColumn, KvTableMode},
    connection::{Capability, ServerDb, StreamIdmp, StreamIdmpOption, StreamTail, floors, stream_idmp_config},
    helpers::fast_contains_ignore_case,
    states::{
        ConnectionErrorKind, GlobalEvent, KeyType, NotificationAction, RedisStreamEntry, RedisValue, ServerEvent,
        ZedisGlobalStore, ZedisServerState, i18n_kv_table, i18n_status_bar, i18n_stream_editor, project_stream_entries,
    },
    views::{ZedisKvTable, kv_table::FOOTER_HEIGHT},
};
use gpui::{App, Entity, SharedString, Subscription, Task, Window, div, prelude::*, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Selectable, Sizable,
    button::Button,
    h_flex,
    input::{InputEvent, InputState},
    menu::PopupMenuItem,
    table::TableState,
    v_flex,
};
use info_pending::SimpleTableDelegate;
#[cfg(test)]
use info_pending::matches_pending_filter;
use std::rc::Rc;
use zedis_ui::ZedisFormFieldType;

/// Internal form field names injected into the Stream Add Entry panel on Redis 8.6+.
pub(in crate::views) const STREAM_IDMP_MODE_FIELD: &str = "__zedis_idmp_mode";
pub(in crate::views) const STREAM_IDMP_PRODUCER_FIELD: &str = "__zedis_idmp_producer_id";
pub(in crate::views) const STREAM_IDMP_IID_FIELD: &str = "__zedis_idmp_iid";

/// Width of the Entry Id column: capped so a millisecond stamp and sequence
/// (`1722990000000-12`) stay readable while leaving generous space for
/// trailing JSON / payload columns.
const ENTRY_ID_WIDTH: f32 = 176.;
/// Relative share weight for the trailing payload column in multi-field streams.
const STREAM_TRAILING_PAYLOAD_WEIGHT: f32 = 2.5;

/// The table's columns for a stream's fields: the entry id, then one column
/// per field name. The id is fixed and compact so trailing payload fields
/// (typically JSON blobs) keep generous reading width instead of being crushed.
fn stream_columns(fields: &[SharedString], cx: &App) -> Vec<KvTableColumn> {
    let entry_id = i18n_kv_table(cx, "entry_id");
    let last_ix = fields.len().saturating_sub(1);
    fields
        .iter()
        .enumerate()
        .map(|(index, field)| {
            if index == 0 {
                KvTableColumn::new_auto_created(entry_id.as_ref()).width(ENTRY_ID_WIDTH)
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

/// Manages Redis Stream values and their display state.
///
/// Handles both filtered and unfiltered views of stream data, maintaining
/// a mapping between visible items and their original indices when filtering.
struct ZedisStreamValues {
    /// Currently visible entry indices (filtered subset or all entries)
    visible_entry_indexes: Vec<usize>,
    /// Maps visible entry indices to original stream entry indices (Some when filtered, None otherwise)
    visible_item_indexes: Option<Vec<usize>>,
    /// The underlying Redis value data
    value: RedisValue,
    /// Field names for the stream
    fields: Vec<SharedString>,
    /// Reference to server state for performing operations
    server_state: Entity<ZedisServerState>,
}

impl ZedisStreamValues {
    /// Recalculates visible entries based on the current keyword filter.
    ///
    /// When a keyword is present:
    /// - Filters entries by checking if any field value contains the keyword (case-insensitive)
    /// - Maintains index mapping to original positions
    ///
    /// When no keyword:
    /// - Shows all entries directly
    /// - Clears index mapping
    fn recalc_visible_items(&mut self) {
        let Some(stream_value) = self.value.stream_value() else {
            return;
        };

        let keyword = stream_value.keyword.clone().unwrap_or_default().to_lowercase();

        // No filter: show all entries
        if keyword.is_empty() {
            self.visible_entry_indexes = (0..stream_value.values.len()).collect();
            self.visible_item_indexes = None;
            return;
        }

        // Filter entries by keyword (search in entry_id and all field values)
        let capacity = stream_value.values.len().max(100) / 10;
        let mut visible_item_indexes = Vec::with_capacity(capacity);
        let mut visible_entry_indexes = Vec::with_capacity(capacity);

        for (index, (entry_id, values)) in stream_value.values.iter().enumerate() {
            // Check entry_id
            if fast_contains_ignore_case(entry_id.as_str(), &keyword) {
                visible_item_indexes.push(index);
                visible_entry_indexes.push(index);
                continue;
            }

            // Check all field values
            let mut found = false;
            for (_, value) in values.iter() {
                if fast_contains_ignore_case(value.as_str(), &keyword) {
                    found = true;
                    break;
                }
            }

            if found {
                visible_item_indexes.push(index);
                visible_entry_indexes.push(index);
            }
        }

        self.visible_entry_indexes = visible_entry_indexes;
        self.visible_item_indexes = Some(visible_item_indexes);
    }
}

impl ZedisKvFetcher for ZedisStreamValues {
    fn key_type(&self) -> KeyType {
        KeyType::Stream
    }
    fn fields_required(&self) -> bool {
        false
    }
    fn include_field_names(&self) -> bool {
        true
    }
    fn support_add_fields(&self) -> bool {
        true
    }
    fn primary_index(&self) -> usize {
        1
    }
    fn readonly_on_edit(&self) -> bool {
        true
    }
    fn columns(&self, cx: &App) -> Option<Vec<KvTableColumn>> {
        Some(stream_columns(&self.fields, cx))
    }
    fn new(server_state: Entity<ZedisServerState>, value: RedisValue) -> Self {
        let fields = value.stream_fields();
        let mut this = Self {
            server_state,
            value,
            fields,
            visible_entry_indexes: Vec::default(),
            visible_item_indexes: None,
        };

        this.recalc_visible_items();
        this
    }

    /// Retrieves the value at the specified row and column index.
    ///
    /// Returns from the filtered visible entries when a keyword filter is active,
    /// otherwise returns directly from the original stream values.
    fn get(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
        let stream_value = self.value.stream_value()?;
        if col_ix == 0 {
            return None;
        }

        // Map visible row index to real entry index
        let real_row_ix = *self.visible_entry_indexes.get(row_ix)?;

        if col_ix == 1 {
            return stream_value.get_entry_id(real_row_ix);
        }
        let field = self.fields.get(col_ix - 1)?;
        stream_value.get_field_value(real_row_ix, field)
    }

    /// Returns the total count of entries in the Redis stream (from XLEN).
    fn count(&self) -> usize {
        self.value.stream_value().map_or(0, |v| v.size)
    }

    /// Returns the number of currently visible rows.
    ///
    /// When filtered, returns the count of matching entries.
    /// Otherwise, returns the count of loaded entries.
    fn rows_count(&self) -> usize {
        self.visible_entry_indexes.len()
    }

    fn loaded_count(&self) -> usize {
        self.value.stream_value().map_or(0, |v| v.values.len())
    }

    fn is_done(&self) -> bool {
        self.value.stream_value().is_some_and(|v| v.done)
    }

    fn load_more(&self, _window: &mut Window, cx: &mut App) {
        self.server_state.update(cx, |this, cx| {
            this.load_more_stream_value(cx);
        });
    }

    /// Removes the entry at the specified visible index.
    ///
    /// When a filter is active, maps the visible index to the real index
    /// in the underlying stream before performing the deletion (XDEL command).
    fn filters_client_side(&self) -> bool {
        true
    }

    fn supports_batch_remove(&self) -> bool {
        true
    }

    fn remove_many(&self, rows: &[usize], cx: &mut App) {
        let Some(stream) = self.value.stream_value() else {
            return;
        };
        let ids: Vec<SharedString> = rows
            .iter()
            .map(|row| *self.visible_entry_indexes.get(*row).unwrap_or(row))
            .filter_map(|real| stream.get_entry_id(real))
            .collect();
        self.server_state.update(cx, |this, cx| {
            this.remove_stream_values(ids, cx);
        });
    }

    fn remove(&self, index: usize, cx: &mut App) {
        let Some(stream) = self.value.stream_value() else {
            return;
        };

        // Map visible index to real index
        let real_index = *self.visible_entry_indexes.get(index).unwrap_or(&index);

        let Some(entry_id) = stream.get_entry_id(real_index) else {
            return;
        };
        self.server_state.update(cx, |this, cx| {
            this.remove_stream_value(entry_id, cx);
        });
    }

    /// Applies a keyword filter to the stream entries.
    ///
    /// Searches only within already loaded entries for matching entry IDs or field values.
    fn filter(&self, keyword: SharedString, cx: &mut App) {
        self.server_state.update(cx, |state, cx| {
            state.filter_stream_value(keyword, cx);
        });
    }

    fn support_reverse(&self) -> bool {
        true
    }

    fn current_reverse(&self) -> bool {
        self.value.stream_value().is_some_and(|v| v.reverse)
    }

    fn toggle_reverse(&self, reverse: bool, cx: &mut App) {
        self.server_state.update(cx, |state, cx| {
            state.reload_stream_value(reverse, cx);
        });
    }

    fn handle_update_value(&self, _row_ix: usize, _values: Vec<SharedString>, _window: &mut Window, _cx: &mut App) {}

    fn handle_add_value(&self, values: Vec<SharedString>, window: &mut Window, cx: &mut App) {
        let _ = self.handle_add_values(vec![values], window, cx);
    }

    fn handle_add_values(&self, batches: Vec<Vec<SharedString>>, _window: &mut Window, cx: &mut App) -> bool {
        let Some(values) = batches.into_iter().next() else {
            return true;
        };
        let (entry_id, idmp, field_values) = parse_stream_add_submission(&values);
        if !matches!(idmp, StreamIdmpOption::None) && entry_id.as_ref().is_some_and(|id| id.trim() != "*") {
            self.server_state.update(cx, |this, cx| {
                this.emit_error_notification(i18n_stream_editor(cx, "idmp_requires_auto_id"), cx);
            });
            return false;
        }
        if field_values.is_empty() {
            self.server_state.update(cx, |this, cx| {
                this.emit_error_notification(i18n_stream_editor(cx, "entry_fields_required"), cx);
            });
            return false;
        }

        self.server_state.update(cx, |this, cx| {
            this.add_stream_value_with_idmp(entry_id, field_values, idmp, cx);
        });
        true
    }
}

fn parse_stream_add_submission(
    values: &[SharedString],
) -> (
    Option<SharedString>,
    StreamIdmpOption,
    Vec<(SharedString, SharedString)>,
) {
    let mut iter = values.as_chunks::<2>().0.iter();
    let entry_id = iter
        .next()
        .map(|[_, value]| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(SharedString::from);

    let mut idmp_mode = String::new();
    let mut producer_id = String::new();
    let mut idempotent_id = String::new();
    let mut field_values = Vec::new();

    for [key, value] in iter {
        match key.as_ref() {
            STREAM_IDMP_MODE_FIELD => idmp_mode = value.to_string(),
            STREAM_IDMP_PRODUCER_FIELD => producer_id = value.trim().to_string(),
            STREAM_IDMP_IID_FIELD => idempotent_id = value.trim().to_string(),
            _ if !key.is_empty() && !value.is_empty() => {
                field_values.push((key.clone(), value.clone()));
            }
            _ => {}
        }
    }

    let idmp = match idmp_mode.as_str() {
        "1" => StreamIdmpOption::Auto { producer_id },
        "2" => StreamIdmpOption::Explicit {
            producer_id,
            idempotent_id,
        },
        _ => StreamIdmpOption::None,
    };

    (entry_id, idmp, field_values)
}

// ─── Stream editor ───────────────────────────────────────────────────────────

pub struct ZedisStreamEditor {
    table_state: Entity<ZedisKvTable<ZedisStreamValues>>,
    server_state: Entity<ZedisServerState>,
    /// Whether the auxiliary info view (XINFO) is currently shown.
    is_info_view: bool,
    /// Merged groups+consumers table (Group | Last-ID | Lag | Consumer | Pending | Idle )
    groups_consumers_table: Option<Entity<TableState<SimpleTableDelegate>>>,
    /// Keyword filter for the Pending Entries (XPENDING) table.
    pending_filter_input: Entity<InputState>,
    /// Optional group filter for the Pending Entries (XPENDING) table.
    pending_group_filter: Option<SharedString>,
    /// Whether live tail (XREAD / XREADGROUP BLOCK loop) is running.
    tailing: bool,
    /// Optional consumer-group tail configuration (`XREADGROUP`).
    tail_mode: tail::StreamTailMode,
    /// Cached IDMP configuration and counters (`XINFO STREAM`, Redis 8.6+).
    idmp_config: Option<StreamIdmp>,
    /// Set after `XCFGSET` succeeds so the next `ValueUpdated` refreshes `idmp_config`.
    idmp_config_dirty: bool,
    _idmp_config_task: Option<Task<()>>,
    /// The cancellable tail loop. Dropping it (stop, key/server
    /// switch, or view teardown) cancels the loop and its dedicated
    /// connection.
    tail_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ZedisStreamEditor {
    /// Fetch `idmp-duration` / `idmp-maxsize` from `XINFO STREAM` on Redis 8.6+
    /// so the `Configure IDMP…` dialog prefills with the server's active values.
    pub(super) fn refresh_idmp_config(&mut self, cx: &mut Context<Self>) {
        if !self.server_state.read(cx).supports(floors::STREAM_IDMP) {
            return;
        }
        let Some(key) = self.server_state.read(cx).key() else {
            return;
        };
        let at = self.server_state.read(cx).at();
        let guard_key = key.clone();
        self._idmp_config_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move { stream_idmp_config(&at, guard_key.as_ref()).await });
            let result = task.await;
            let _ = handle.update(cx, |this, cx| {
                if this.server_state.read(cx).key().as_ref() != Some(&key) {
                    return;
                }
                if let Ok(cfg) = result {
                    this.idmp_config = cfg;
                    cx.notify();
                }
            });
        }));
    }
    /// Select exactly `entry_id` and scroll it into view. A keyword filter
    /// would also match `…-20` when the id is `…-2`, and would miss an
    /// entry that has not been paged in yet.
    fn jump_to_entry(&mut self, entry_id: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.is_info_view = false;
        self.table_state.update(cx, |table, cx| table.clear_filter(window, cx));
        // Clearing the filter emits `ValueUpdated`, and that subscriber
        // drops the row selection. The select has to run after it.
        if self.loaded_entry_index(entry_id.as_str(), cx).is_some() {
            self.select_entry_when_settled(entry_id, cx);
            return;
        }
        let at = self.server_state.read(cx).at();
        let Some(key) = self.server_state.read(cx).key().map(|key| key.to_string()) else {
            return;
        };
        let id = entry_id.to_string();
        cx.spawn(async move |this, cx| {
            let fetched = crate::connection::stream_entry(&at, &key, &id).await;
            let _ = this.update(cx, |this, cx| {
                let Ok(Some(entry)) = fetched else {
                    return;
                };
                this.server_state
                    .update(cx, |state, cx| state.insert_stream_entry(entry, cx));
                this.select_entry_when_settled(id.into(), cx);
            });
        })
        .detach();
    }

    /// Select `entry_id` once the table has rebuilt from the pending
    /// `ValueUpdated`. That event clears the selection, so selecting in
    /// the same turn never sticks.
    fn select_entry_when_settled(&mut self, entry_id: SharedString, cx: &mut Context<Self>) {
        let table = self.table_state.clone();
        let server = self.server_state.clone();
        cx.defer(move |cx| {
            let index = server.read(cx).value().and_then(|value| {
                value.stream_value().and_then(|stream| {
                    stream
                        .values
                        .iter()
                        .position(|(id, _)| id.as_str() == entry_id.as_str())
                })
            });
            if let Some(index) = index {
                table.update(cx, |table, cx| table.select_row(index, cx));
            }
        });
    }

    fn loaded_entry_index(&self, entry_id: &str, cx: &App) -> Option<usize> {
        self.server_state.read(cx).value().and_then(|value| {
            value
                .stream_value()
                .and_then(|stream| stream.values.iter().position(|(id, _)| id.as_str() == entry_id))
        })
    }

    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fields = if let Some(values) = server_state.read(cx).value() {
            values.stream_fields()
        } else {
            vec![]
        };

        let table_state = cx.new(|cx| {
            ZedisKvTable::<ZedisStreamValues>::new(stream_columns(&fields, cx), server_state.clone(), window, cx)
                .mode(KvTableMode::ADD | KvTableMode::REMOVE | KvTableMode::FILTER)
        });

        // Register the info-view and live-tail buttons in the kv table footer,
        // and place tail mode configuration in the overflow menu.
        let weak_actions = cx.weak_entity();
        let weak_more = cx.weak_entity();
        table_state.update(cx, |table, _cx| {
            let weak_actions = weak_actions.clone();
            table.set_action_button_factory(Box::new(move |_window, cx| {
                let Some(editor) = weak_actions.upgrade() else {
                    return vec![];
                };
                let is_info = editor.read(cx).is_info_view;
                let icon = if is_info {
                    IconName::LayoutDashboard
                } else {
                    IconName::Info
                };
                let tooltip: SharedString = i18n_kv_table(cx, if is_info { "data_tooltip" } else { "info_tooltip" });
                let info_label = i18n_stream_editor(cx, if is_info { "data_btn" } else { "info_btn" });
                let is_tailing = editor.read(cx).tailing;
                let tail_icon = if is_tailing { IconName::Close } else { IconName::Play };
                let tail_tooltip: SharedString = i18n_stream_editor(
                    cx,
                    if is_tailing {
                        "tail_stop_tooltip"
                    } else {
                        "tail_start_tooltip"
                    },
                );
                let tail_label = i18n_stream_editor(cx, if is_tailing { "tail_stop_btn" } else { "tail_btn" });
                let weak_click = weak_actions.clone();
                let weak_tail = weak_actions.clone();
                vec![
                    Button::new("info-view-btn")
                        .outline()
                        .selected(is_info)
                        .icon(icon)
                        .label(info_label)
                        .tooltip(tooltip)
                        .on_click(move |_, _, cx| {
                            if let Some(editor) = weak_click.upgrade() {
                                editor.update(cx, |this, cx| {
                                    this.is_info_view = !this.is_info_view;
                                    if this.is_info_view {
                                        this.server_state.update(cx, |s, cx| s.fetch_stream_info(cx));
                                        this.refresh_idmp_config(cx);
                                    }
                                    cx.notify();
                                });
                            }
                        })
                        .into_any_element(),
                    Button::new("stream-tail-btn")
                        .outline()
                        .selected(is_tailing)
                        .icon(tail_icon)
                        .label(tail_label)
                        .tooltip(tail_tooltip)
                        .on_click(move |_, _, cx| {
                            if let Some(editor) = weak_tail.upgrade() {
                                editor.update(cx, |this, cx| this.toggle_tail(cx));
                            }
                        })
                        .into_any_element(),
                ]
            }));
            table.set_more_menu_factory(Rc::new(move |_window, cx| {
                let Some(editor) = weak_more.upgrade() else {
                    return Vec::new();
                };
                let is_tailing = editor.read(cx).tailing;
                let writable = editor.read(cx).server_state.read(cx).can(Capability::MutateContainer);
                if !(writable && !is_tailing) {
                    return Vec::new();
                }
                let has_group_mode = editor.read(cx).tail_mode.group.is_some();
                let weak_mode = weak_more.clone();
                vec![
                    PopupMenuItem::new(i18n_stream_editor(cx, "tail_mode_group"))
                        .icon(IconName::Settings2)
                        .checked(has_group_mode)
                        .on_click(move |_, window, cx| {
                            if let Some(editor) = weak_mode.upgrade() {
                                editor.update(cx, |this, cx| this.open_tail_mode_dialog(window, cx));
                            }
                        }),
                ]
            }));
        });

        let pending_filter_input = cx.new(|cx| {
            InputState::new(window, cx)
                .clean_on_escape()
                .placeholder(i18n_stream_editor(cx, "pending_filter_placeholder"))
        });
        let filter_sub = cx.subscribe(&pending_filter_input, |_this, _input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });

        // Rebuild info tables when fresh XINFO data arrives; reset them on key change
        let sub = cx.subscribe_in(
            &server_state,
            window,
            |this, server_state, event: &ServerEvent, window, cx| match event {
                ServerEvent::ValueUpdated => {
                    let stream_info = server_state
                        .read(cx)
                        .value()
                        .and_then(|v| v.stream_value())
                        .and_then(|sv| sv.info.clone());
                    if let Some(info) = stream_info {
                        if let Some(selected_group) = this.pending_group_filter.as_ref()
                            && !info.groups.iter().any(|g| &g.name == selected_group)
                        {
                            this.pending_group_filter = None;
                        }
                        this.rebuild_info_tables(&info, window, cx);
                    }
                    if this.is_info_view && std::mem::take(&mut this.idmp_config_dirty) {
                        this.refresh_idmp_config(cx);
                    }
                    cx.notify();
                }
                ServerEvent::KeySelected(_) => {
                    this.is_info_view = false;
                    this.groups_consumers_table = None;
                    this.pending_group_filter = None;
                    this.idmp_config = None;
                    this.idmp_config_dirty = false;
                    this._idmp_config_task = None;
                    this.pending_filter_input.update(cx, |input, cx| {
                        input.set_value(SharedString::default(), window, cx);
                    });
                    // Stop tailing — the loop targets the previous key;
                    // dropping the task cancels it and its connection.
                    this.tail_task = None;
                    this.tailing = false;
                    this.tail_mode = tail::StreamTailMode::default();
                    cx.notify();
                }
                ServerEvent::ServerInfoUpdated | ServerEvent::FeaturesProbed => {
                    cx.notify();
                }
                _ => {}
            },
        );

        Self {
            table_state,
            server_state,
            is_info_view: false,
            groups_consumers_table: None,
            pending_filter_input,
            pending_group_filter: None,
            tailing: false,
            tail_mode: tail::StreamTailMode::default(),
            idmp_config: None,
            idmp_config_dirty: false,
            _idmp_config_task: None,
            tail_task: None,
            _subscriptions: vec![sub, filter_sub],
        }
    }
}

impl Render for ZedisStreamEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_info = self.is_info_view;

        v_flex()
            .size_full()
            .when(is_info, |this| {
                this.child(div().flex_1().min_h_0().child(self.render_info_view(cx)))
                    .child(
                        h_flex()
                            .flex_none()
                            .min_h(px(FOOTER_HEIGHT))
                            .px_3()
                            .py_1p5()
                            .gap_2()
                            .child(
                                Button::new("info-view-btn")
                                    .outline()
                                    .icon(IconName::LayoutDashboard)
                                    .label(i18n_stream_editor(cx, "data_btn"))
                                    .tooltip(i18n_kv_table(cx, "data_tooltip"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.is_info_view = false;
                                        cx.notify();
                                    })),
                            ),
                    )
            })
            .when(!is_info, |this| {
                this.child(div().flex_1().min_h_0().child(self.table_state.clone()))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_pending_filter_checks_group_and_keyword() {
        assert!(matches_pending_filter("orders", "1700-0", "worker-1", None, ""));
        assert!(matches_pending_filter(
            "orders",
            "1700-0",
            "worker-1",
            Some("orders"),
            ""
        ));
        assert!(!matches_pending_filter(
            "orders",
            "1700-0",
            "worker-1",
            Some("billing"),
            ""
        ));
        assert!(matches_pending_filter("orders", "1700-0", "worker-1", None, "WORKER"));
        assert!(matches_pending_filter("orders", "1700-0", "worker-1", None, "1700"));
        assert!(!matches_pending_filter(
            "orders", "1700-0", "worker-1", None, "worker-2"
        ));
    }

    #[gpui::test]
    fn stream_columns_cap_entry_id_and_prioritize_trailing_payload(cx: &mut gpui::TestAppContext) {
        use crate::components::with_leading_columns;
        use crate::test_support::init_ui;
        use crate::views::kv_table::fit_columns;

        init_ui(cx);
        let cols = cx.read(|cx| {
            stream_columns(
                &[
                    SharedString::from("id"),
                    SharedString::from("type"),
                    SharedString::from("raw"),
                ],
                cx,
            )
        });
        assert_eq!(cols[0].width, Some(ENTRY_ID_WIDTH));
        const {
            assert!(ENTRY_ID_WIDTH <= 185.0);
        }
        assert_eq!(cols[1].weight, None);
        assert_eq!(cols[2].weight, Some(STREAM_TRAILING_PAYLOAD_WEIGHT));

        let fitted = fit_columns(with_leading_columns(cols, true), 760.0);
        let entry_id_w = fitted[2].width.expect("entry id width");
        let type_w = fitted[3].width.expect("type width");
        let raw_w = fitted[4].width.expect("raw width");
        assert_eq!(entry_id_w, ENTRY_ID_WIDTH);
        assert!(
            raw_w > entry_id_w && raw_w > type_w * 2.0,
            "trailing payload width ({raw_w}) must exceed Entry ID ({entry_id_w}) and >2x type ({type_w})"
        );
    }

    #[test]
    fn parse_stream_add_submission_extracts_idmp_options_without_leaking_fields() {
        let plain: Vec<SharedString> = vec![
            "Entry ID".into(),
            "1000-0".into(),
            "msg".into(),
            "hi".into(),
            "empty".into(),
            "".into(),
        ];
        let (id, idmp, fields) = parse_stream_add_submission(&plain);
        assert_eq!(id.as_deref(), Some("1000-0"));
        assert_eq!(idmp, StreamIdmpOption::None);
        assert_eq!(fields, vec![("msg".into(), "hi".into())]);

        let auto: Vec<SharedString> = vec![
            "Entry ID".into(),
            "".into(),
            STREAM_IDMP_MODE_FIELD.into(),
            "1".into(),
            STREAM_IDMP_PRODUCER_FIELD.into(),
            "worker-1".into(),
            "msg".into(),
            "hello".into(),
        ];
        let (id, idmp, fields) = parse_stream_add_submission(&auto);
        assert_eq!(id, None);
        assert_eq!(
            idmp,
            StreamIdmpOption::Auto {
                producer_id: "worker-1".to_string()
            }
        );
        assert_eq!(fields, vec![("msg".into(), "hello".into())]);

        let explicit: Vec<SharedString> = vec![
            "Entry ID".into(),
            "*".into(),
            STREAM_IDMP_MODE_FIELD.into(),
            "2".into(),
            STREAM_IDMP_PRODUCER_FIELD.into(),
            "worker-1".into(),
            STREAM_IDMP_IID_FIELD.into(),
            "iid-9".into(),
            "msg".into(),
            "world".into(),
        ];
        let (id, idmp, fields) = parse_stream_add_submission(&explicit);
        assert_eq!(id.as_deref(), Some("*"));
        assert_eq!(
            idmp,
            StreamIdmpOption::Explicit {
                producer_id: "worker-1".to_string(),
                idempotent_id: "iid-9".to_string(),
            }
        );
        assert_eq!(fields, vec![("msg".into(), "world".into())]);
    }

    #[gpui::test]
    fn configure_idmp_dialog_prefills_and_focuses_duration_input(cx: &mut gpui::TestAppContext) {
        use super::dialogs::{IDMP_DURATION_INPUT_ID, IDMP_ERROR_ID, IDMP_MAXSIZE_INPUT_ID};
        use crate::test_support::init_ui;
        use gpui::{AppContext, px, size};
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt;

        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut editor = None;
        let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ZedisStreamEditor::new(server_state.clone(), window, cx));
            editor = Some(view.clone());
            Root::new(view, window, cx)
        });
        let editor = editor.expect("window built stream editor");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(IDMP_DURATION_INPUT_ID).is_none());
            editor.update(cx, |this, cx| {
                this.idmp_config = Some(StreamIdmp {
                    duration_sec: Some(360),
                    maxsize: Some(512),
                    ..Default::default()
                });
                this.configure_idmp_dialog(window, cx);
            });
        })
        .expect("window is open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let duration = window.find(IDMP_DURATION_INPUT_ID);
            let maxsize = window.find(IDMP_MAXSIZE_INPUT_ID);
            assert_eq!(duration.value(), Some("360"));
            assert_eq!(duration.focused(), Some(true));
            assert_eq!(maxsize.value(), Some("512"));
            assert!(window.try_find(IDMP_ERROR_ID).is_none());

            // Invalid out-of-range duration keeps the dialog open with an inline error.
            window.input("999999", cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("window is open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(IDMP_ERROR_ID).is_some());
            assert!(window.try_find(IDMP_DURATION_INPUT_ID).is_some());
        })
        .expect("window is open");
    }
}
