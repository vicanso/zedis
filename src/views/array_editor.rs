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

//! Redis 8.8 native `Array` (`AR*`) editor.
//!
//! Self-contained view entity (matching `ZedisVectorSetEditor` and
//! `ZedisProbabilisticEditor`) that manages `ARINFO` / `ARSCAN` / `ARGET` /
//! `ARGREP` / `ARINSERT` / `ARSET` / `ARRING` / `ARSEEK` / `ARDEL` /
//! `ARDELRANGE` directly without polluting global key state.

mod dialogs;
mod render;
mod table;

use self::dialogs::parse_non_negative_index;
use self::table::{ArrayRow, ArrayRowAction, ArrayTableDelegate, row_copy_text};
use crate::{
    connection::{
        ArrayEntry, ArrayGrepMode, ArrayGrepOptions, ArrayInfo, ArrayPage, Capability, ServerDb, array_del,
        array_del_range, array_get, array_grep, array_info, array_insert, array_page, array_ring, array_seek,
        array_set_at, error::Error as ConnError, is_array_missing_error,
    },
    states::{ServerEvent, ZedisServerState, i18n_array_editor},
};
use gpui::{App, AppContext, ClipboardItem, Context, Entity, SharedString, Subscription, Task, Window};
use gpui_kit::component::{
    IndexPath,
    input::{InputEvent, InputState},
    notification::Notification,
    select::{SelectEvent, SelectItem, SelectState},
    table::{TableEvent, TableState},
};
use std::rc::Rc;
use tracing::info;

const PAGE_SIZE: usize = 100;
const GREP_LIMIT: usize = 200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ArrayFilterMode {
    #[default]
    Match,
    Exact,
    Glob,
    Regex,
    Index,
}

impl ArrayFilterMode {
    fn grep_mode(self) -> Option<ArrayGrepMode> {
        match self {
            Self::Match => Some(ArrayGrepMode::Match),
            Self::Exact => Some(ArrayGrepMode::Exact),
            Self::Glob => Some(ArrayGrepMode::Glob),
            Self::Regex => Some(ArrayGrepMode::Regex),
            Self::Index => None,
        }
    }
}

#[derive(Clone, Debug)]
struct FilterModeOption {
    label: SharedString,
    mode: ArrayFilterMode,
}

impl SelectItem for FilterModeOption {
    type Value = ArrayFilterMode;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.mode
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ActiveArrayQuery {
    Grep { mode: ArrayGrepMode, pattern: String },
    Index(i64),
}

pub struct ZedisArrayEditor {
    server_state: Entity<ZedisServerState>,
    key: SharedString,
    info: Option<ArrayInfo>,
    rows: Vec<ArrayRow>,
    next_cursor: Option<i64>,
    ring_capacity: Option<usize>,
    loading: bool,
    loading_more: bool,
    mutating: bool,
    missing_after_delete: bool,
    truncated_by_filter: bool,
    error: Option<SharedString>,
    filter_mode: ArrayFilterMode,
    filter_mode_select: Entity<SelectState<Vec<FilterModeOption>>>,
    filter_input: Entity<InputState>,
    active_query: Option<ActiveArrayQuery>,
    table_state: Entity<TableState<ArrayTableDelegate>>,
    table_width: f32,
    columns_sized_by_hand: bool,
    pending_row_action: Option<ArrayRowAction>,
    load_task: Option<Task<()>>,
    action_task: Option<Task<()>>,
    pending_notification: Option<Notification>,
    _subscriptions: Vec<Subscription>,
}

fn filter_mode_options(cx: &App) -> Vec<FilterModeOption> {
    vec![
        FilterModeOption {
            label: i18n_array_editor(cx, "filter_mode_match"),
            mode: ArrayFilterMode::Match,
        },
        FilterModeOption {
            label: i18n_array_editor(cx, "filter_mode_exact"),
            mode: ArrayFilterMode::Exact,
        },
        FilterModeOption {
            label: i18n_array_editor(cx, "filter_mode_glob"),
            mode: ArrayFilterMode::Glob,
        },
        FilterModeOption {
            label: i18n_array_editor(cx, "filter_mode_regex"),
            mode: ArrayFilterMode::Regex,
        },
        FilterModeOption {
            label: i18n_array_editor(cx, "filter_mode_index"),
            mode: ArrayFilterMode::Index,
        },
    ]
}

impl ZedisArrayEditor {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        info!("Creating new array editor view");
        let (key, readonly) = {
            let state = server_state.read(cx);
            (state.key().unwrap_or_default(), !state.can(Capability::MutateContainer))
        };
        let options = filter_mode_options(cx);
        let filter_mode_select = cx.new(|cx| SelectState::new(options, Some(IndexPath::new(0)), window, cx));
        let placeholder = i18n_array_editor(cx, "filter_placeholder");
        let filter_input = cx.new(|cx| InputState::new(window, cx).clean_on_escape().placeholder(placeholder));

        let table_state = Self::build_table_state(readonly, window, cx);
        let subscriptions = Self::build_subscriptions(
            &server_state,
            &filter_mode_select,
            &filter_input,
            &table_state,
            window,
            cx,
        );

        let mut this = Self {
            server_state,
            key,
            info: None,
            rows: Vec::new(),
            next_cursor: None,
            ring_capacity: None,
            loading: false,
            loading_more: false,
            mutating: false,
            missing_after_delete: false,
            truncated_by_filter: false,
            error: None,
            filter_mode: ArrayFilterMode::Match,
            filter_mode_select,
            filter_input,
            active_query: None,
            table_state,
            table_width: 0.0,
            columns_sized_by_hand: false,
            pending_row_action: None,
            load_task: None,
            action_task: None,
            pending_notification: None,
            _subscriptions: subscriptions,
        };
        this.load_scan(true, cx);
        this
    }

    fn build_table_state(
        readonly: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TableState<ArrayTableDelegate>> {
        let weak_action = cx.entity().downgrade();
        let on_row_action = Rc::new(move |action: ArrayRowAction, _window: &mut Window, cx: &mut App| {
            let _ = weak_action.update(cx, |this, cx| {
                this.queue_row_action(action, cx);
            });
        });
        let weak_more = cx.entity().downgrade();
        let on_load_more = Rc::new(move |_window: &mut Window, cx: &mut App| {
            let _ = weak_more.update(cx, |this, cx| {
                this.load_more(cx);
            });
        });
        let delegate = ArrayTableDelegate::new(readonly, on_row_action, on_load_more, cx);
        cx.new(|cx| TableState::new(delegate, window, cx))
    }

    fn build_subscriptions(
        server_state: &Entity<ZedisServerState>,
        filter_mode_select: &Entity<SelectState<Vec<FilterModeOption>>>,
        filter_input: &Entity<InputState>,
        table_state: &Entity<TableState<ArrayTableDelegate>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        vec![
            cx.subscribe_in(
                filter_mode_select,
                window,
                |this, _select, event: &SelectEvent<Vec<FilterModeOption>>, window, cx| {
                    if let SelectEvent::Confirm(Some(mode)) = *event {
                        this.on_filter_mode_changed(mode, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                filter_input,
                window,
                |this, state, event: &InputEvent, _window, cx| match event {
                    InputEvent::PressEnter { .. } => this.apply_filter(cx),
                    InputEvent::Change if state.read(cx).value().trim().is_empty() && this.active_query.is_some() => {
                        this.clear_filter(cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                table_state,
                window,
                |this, _table, event: &TableEvent, _window, cx| match event {
                    TableEvent::DoubleClickedRow(row_ix) => {
                        if let Some(row) = this.rows.get(*row_ix) {
                            let action = if this.readonly(cx) {
                                ArrayRowAction::Inspect(row.index)
                            } else {
                                ArrayRowAction::Edit(row.index)
                            };
                            this.queue_row_action(action, cx);
                        }
                    }
                    TableEvent::ColumnWidthsChanged(_) => {
                        this.columns_sized_by_hand = true;
                    }
                    _ => {}
                },
            ),
            cx.subscribe(server_state, |this, state, event, cx| {
                if matches!(event, ServerEvent::FeaturesProbed) {
                    let readonly = !state.read(cx).can(Capability::MutateContainer);
                    this.table_state.update(cx, |table, cx| {
                        table.delegate_mut().set_readonly(readonly);
                        table.refresh(cx);
                    });
                    cx.notify();
                }
            }),
        ]
    }

    fn readonly(&self, cx: &App) -> bool {
        !self.server_state.read(cx).can(Capability::MutateContainer)
    }

    fn server_db(&self, cx: &App) -> Option<(ServerDb, String)> {
        let state = self.server_state.read(cx);
        let server_id = state.server_id();
        if server_id.is_empty() || self.key.is_empty() {
            return None;
        }
        Some((ServerDb::new(server_id.to_string(), state.db()), self.key.to_string()))
    }

    fn queue_row_action(&mut self, action: ArrayRowAction, cx: &mut Context<Self>) {
        if let ArrayRowAction::Copy(index) = action {
            self.copy_row(index, cx);
            return;
        }
        self.pending_row_action = Some(action);
        cx.notify();
    }

    fn copy_row(&mut self, index: i64, cx: &mut Context<Self>) {
        let Some(row) = self.rows.iter().find(|r| r.index == index) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(row_copy_text(row)));
        self.pending_notification = Some(Notification::info(i18n_array_editor(cx, "copied_value")));
        cx.notify();
    }

    fn flush_pending_row_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.pending_row_action.take() else {
            return;
        };
        let row_idx = match action {
            ArrayRowAction::Copy(_) => return,
            ArrayRowAction::Inspect(idx) | ArrayRowAction::Edit(idx) | ArrayRowAction::Delete(idx) => idx,
        };
        let Some(row) = self.rows.iter().find(|r| r.index == row_idx).cloned() else {
            return;
        };
        match action {
            ArrayRowAction::Copy(_) => {}
            ArrayRowAction::Inspect(_) => self.open_inspect_dialog(&row, window, cx),
            ArrayRowAction::Edit(_) => self.open_edit_dialog(&row, window, cx),
            ArrayRowAction::Delete(idx) => self.confirm_delete_index(idx, window, cx),
        }
    }

    fn on_filter_mode_changed(&mut self, mode: ArrayFilterMode, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_mode = mode;
        let placeholder = if mode == ArrayFilterMode::Index {
            i18n_array_editor(cx, "filter_index_placeholder")
        } else {
            i18n_array_editor(cx, "filter_placeholder")
        };
        self.filter_input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx);
        });
        if !self.filter_input.read(cx).value().trim().is_empty() {
            self.apply_filter(cx);
        } else {
            cx.notify();
        }
    }

    fn sync_table(&mut self, cx: &mut Context<Self>) {
        let rows = self.rows.clone();
        let has_more = self.active_query.is_none() && self.next_cursor.is_some();
        let loading_more = self.loading_more;
        let readonly = self.readonly(cx);
        self.table_state.update(cx, |table, cx| {
            let delegate = table.delegate_mut();
            delegate.set_readonly(readonly);
            delegate.set_rows(rows, has_more, loading_more);
            table.refresh(cx);
        });
    }

    fn apply_scan_page(&mut self, page: ArrayPage, reset: bool, cx: &mut Context<Self>) {
        self.info = Some(page.info.clone());
        self.ring_capacity = self.ring_capacity.or(page.info.ring_capacity);
        self.missing_after_delete = false;
        self.truncated_by_filter = false;
        self.error = None;
        if reset {
            self.rows = page.entries.into_iter().map(ArrayRow::from_entry).collect();
        } else {
            for entry in page.entries {
                if !self.rows.iter().any(|existing| existing.index == entry.index) {
                    self.rows.push(ArrayRow::from_entry(entry));
                }
            }
        }
        self.next_cursor = (!page.done).then_some(page.next_index).flatten();
        self.sync_table(cx);
        cx.notify();
    }

    fn apply_query_result(
        &mut self,
        info: ArrayInfo,
        entries: Vec<ArrayEntry>,
        truncated: bool,
        cx: &mut Context<Self>,
    ) {
        self.info = Some(info.clone());
        self.ring_capacity = self.ring_capacity.or(info.ring_capacity);
        self.missing_after_delete = false;
        self.error = None;
        self.truncated_by_filter = truncated;
        self.next_cursor = None;
        self.rows = entries.into_iter().map(ArrayRow::from_entry).collect();
        self.sync_table(cx);
        cx.notify();
    }

    fn handle_load_error(&mut self, err: ConnError, cx: &mut Context<Self>) {
        if is_array_missing_error(&err) {
            self.missing_after_delete = true;
            self.info = None;
            self.rows.clear();
            self.next_cursor = None;
            self.error = None;
            self.sync_table(cx);
        } else {
            self.error = Some(err.to_string().into());
        }
        cx.notify();
    }

    fn load_scan(&mut self, reset: bool, cx: &mut Context<Self>) {
        let Some((db, key)) = self.server_db(cx) else {
            return;
        };
        let start = if reset {
            0
        } else {
            let Some(cursor) = self.next_cursor else {
                return;
            };
            cursor
        };
        if reset {
            self.loading = true;
            self.loading_more = false;
            self.error = None;
            self.next_cursor = None;
        } else {
            self.loading_more = true;
            self.table_state.update(cx, |table, _cx| {
                table.delegate_mut().set_loading_more(true);
            });
        }
        cx.notify();

        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = array_page(&db, &key, start, PAGE_SIZE).await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                this.loading_more = false;
                match result {
                    Ok(page) => this.apply_scan_page(page, reset, cx),
                    Err(err) => {
                        this.table_state.update(cx, |table, _cx| {
                            table.delegate_mut().set_loading_more(false);
                        });
                        this.handle_load_error(err, cx);
                    }
                }
            });
        }));
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.active_query.is_some() || self.loading || self.loading_more || self.next_cursor.is_none() {
            return;
        }
        self.load_scan(false, cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        match self.active_query.clone() {
            Some(query) => self.run_active_query(query, cx),
            None => self.load_scan(true, cx),
        }
    }

    fn apply_filter(&mut self, cx: &mut Context<Self>) {
        let raw = self.filter_input.read(cx).value().trim().to_string();
        if raw.is_empty() {
            self.clear_filter(cx);
            return;
        }
        let query = match self.filter_mode.grep_mode() {
            Some(mode) => ActiveArrayQuery::Grep { mode, pattern: raw },
            None => match parse_non_negative_index(&raw) {
                Ok(index) => ActiveArrayQuery::Index(index),
                Err(()) => {
                    self.error = Some(i18n_array_editor(cx, "invalid_index_error"));
                    cx.notify();
                    return;
                }
            },
        };
        self.active_query = Some(query.clone());
        self.run_active_query(query, cx);
    }

    fn clear_filter(&mut self, cx: &mut Context<Self>) {
        self.active_query = None;
        self.truncated_by_filter = false;
        self.error = None;
        self.load_scan(true, cx);
    }

    fn run_active_query(&mut self, query: ActiveArrayQuery, cx: &mut Context<Self>) {
        let Some((db, key)) = self.server_db(cx) else {
            return;
        };
        self.loading = true;
        self.loading_more = false;
        self.error = None;
        cx.notify();

        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result: std::result::Result<(ArrayInfo, Vec<ArrayEntry>, bool), ConnError> = async {
                let info = array_info(&db, &key).await?;
                match &query {
                    ActiveArrayQuery::Index(idx) => {
                        let entries = match array_get(&db, &key, *idx).await? {
                            Some(value) => vec![ArrayEntry { index: *idx, value }],
                            None => Vec::new(),
                        };
                        Ok((info, entries, false))
                    }
                    ActiveArrayQuery::Grep { mode, pattern } => {
                        let opts = ArrayGrepOptions {
                            start: None,
                            end: None,
                            mode: *mode,
                            pattern: pattern.clone(),
                            nocase: false,
                            limit: Some(GREP_LIMIT),
                        };
                        let entries = array_grep(&db, &key, &opts).await?;
                        let truncated = entries.len() >= GREP_LIMIT;
                        Ok((info, entries, truncated))
                    }
                }
            }
            .await;

            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok((info, entries, truncated)) => this.apply_query_result(info, entries, truncated, cx),
                    Err(err) => this.handle_load_error(err, cx),
                }
            });
        }));
    }

    fn finish_mutation(&mut self, result: Result<String, String>, cx: &mut Context<Self>) {
        self.mutating = false;
        match result {
            Ok(msg) => {
                self.pending_notification = Some(Notification::info(msg));
                self.refresh(cx);
            }
            Err(err) => {
                self.pending_notification = Some(Notification::error(err));
                cx.notify();
            }
        }
    }

    pub(super) fn execute_append(&mut self, values: Vec<Vec<u8>>, cx: &mut Context<Self>) {
        let Some((db, key)) = self.server_db(cx) else {
            return;
        };
        let notice_tmpl = i18n_array_editor(cx, "appended_notice").to_string();
        self.mutating = true;
        cx.notify();
        self.action_task = Some(cx.spawn(async move |this, cx| {
            let res = array_insert(&db, &key, &values)
                .await
                .map(|index| notice_tmpl.replace("%{index}", &index.to_string()))
                .map_err(|e| e.to_string());
            let _ = this.update(cx, |this, cx| this.finish_mutation(res, cx));
        }));
    }

    pub(super) fn execute_set_at(&mut self, index: i64, value: Vec<u8>, cx: &mut Context<Self>) {
        let Some((db, key)) = self.server_db(cx) else {
            return;
        };
        let notice_tmpl = i18n_array_editor(cx, "saved_notice").to_string();
        self.mutating = true;
        cx.notify();
        self.action_task = Some(cx.spawn(async move |this, cx| {
            let res = array_set_at(&db, &key, index, &value)
                .await
                .map(|_| notice_tmpl.replace("%{index}", &index.to_string()))
                .map_err(|e| e.to_string());
            let _ = this.update(cx, |this, cx| this.finish_mutation(res, cx));
        }));
    }

    pub(super) fn execute_seek(&mut self, index: i64, cx: &mut Context<Self>) {
        let Some((db, key)) = self.server_db(cx) else {
            return;
        };
        let notice_tmpl = i18n_array_editor(cx, "seek_notice").to_string();
        self.mutating = true;
        cx.notify();
        self.action_task = Some(cx.spawn(async move |this, cx| {
            let res = array_seek(&db, &key, index)
                .await
                .map(|()| notice_tmpl.replace("%{index}", &index.to_string()))
                .map_err(|e| e.to_string());
            let _ = this.update(cx, |this, cx| this.finish_mutation(res, cx));
        }));
    }

    pub(super) fn execute_ring(&mut self, size: usize, values: Vec<Vec<u8>>, cx: &mut Context<Self>) {
        let Some((db, key)) = self.server_db(cx) else {
            return;
        };
        let notice_tmpl = i18n_array_editor(cx, "ring_notice").to_string();
        self.mutating = true;
        cx.notify();
        self.action_task = Some(cx.spawn(async move |this, cx| {
            let res = array_ring(&db, &key, size, &values)
                .await
                .map(|index| notice_tmpl.replace("%{index}", &index.to_string()))
                .map_err(|e| e.to_string());
            let _ = this.update(cx, |this, cx| {
                if res.is_ok() {
                    this.ring_capacity = Some(size);
                }
                this.finish_mutation(res, cx);
            });
        }));
    }

    pub(super) fn execute_delete_index(&mut self, index: i64, cx: &mut Context<Self>) {
        let Some((db, key)) = self.server_db(cx) else {
            return;
        };
        let notice_tmpl = i18n_array_editor(cx, "deleted_notice").to_string();
        self.mutating = true;
        cx.notify();
        self.action_task = Some(cx.spawn(async move |this, cx| {
            let res = array_del(&db, &key, &[index])
                .await
                .map(|count| notice_tmpl.replace("%{count}", &count.to_string()))
                .map_err(|e| e.to_string());
            let _ = this.update(cx, |this, cx| this.finish_mutation(res, cx));
        }));
    }

    pub(super) fn execute_del_range(&mut self, start: i64, end: i64, cx: &mut Context<Self>) {
        let Some((db, key)) = self.server_db(cx) else {
            return;
        };
        let notice_tmpl = i18n_array_editor(cx, "deleted_notice").to_string();
        self.mutating = true;
        cx.notify();
        self.action_task = Some(cx.spawn(async move |this, cx| {
            let res = array_del_range(&db, &key, start, end)
                .await
                .map(|count| notice_tmpl.replace("%{count}", &count.to_string()))
                .map_err(|e| e.to_string());
            let _ = this.update(cx, |this, cx| this.finish_mutation(res, cx));
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::ArrayEntry;
    use crate::test_support::init_ui;
    use gpui::{AppContext, ElementId, TestAppContext, px, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::{TestQueryExt, TestWindowExt};

    fn has_observed(window: &Window, id: &str) -> bool {
        let needle = ElementId::from(id.to_string());
        window
            .elements()
            .into_iter()
            .any(|el| el.visible() && el.path().contains(&needle))
    }

    fn sample_page(sparse: bool) -> ArrayPage {
        let info = ArrayInfo {
            count: 3,
            len: if sparse { 10 } else { 3 },
            next_insert_index: if sparse { 10 } else { 3 },
            slices: 1,
            directory_size: 1,
            super_dir_entries: 1,
            slice_size: 128,
            ring_capacity: if sparse { Some(32) } else { None },
            extra: Vec::new(),
        };
        ArrayPage {
            info,
            entries: vec![
                ArrayEntry {
                    index: 0,
                    value: b"alpha".to_vec(),
                },
                ArrayEntry {
                    index: 4,
                    value: b"beta".to_vec(),
                },
                ArrayEntry {
                    index: 9,
                    value: vec![0xff, 0x00, b'z'],
                },
            ],
            next_index: if sparse { Some(10) } else { None },
            done: !sparse,
        }
    }

    #[gpui::test]
    fn array_editor_renders_chips_sparse_rows_and_dialogs(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut editor_slot = None;
        let handle = cx.open_window(size(px(1080.), px(640.)), |window, cx| {
            let editor = cx.new(|cx| ZedisArrayEditor::new(server_state.clone(), window, cx));
            editor_slot = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = editor_slot.expect("array editor should open");

        editor.update(cx, |this, cx| {
            this.key = "arr:test".into();
            this.apply_scan_page(sample_page(true), true, cx);
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            for id in [
                "array-chip-len",
                "array-chip-count",
                "array-chip-sparsity",
                "array-chip-next",
                "array-chip-ring",
            ] {
                assert!(has_observed(window, id), "{id} should be observed");
            }
            for id in [
                "array-append-btn",
                "array-set-btn",
                "array-seek-btn",
                "array-ring-btn",
                "array-del-range-btn",
                "array-load-more-btn",
            ] {
                assert!(window.find(id).visible(), "{id} should be visible");
            }
            assert!(window.find(("array-row-copy", 0u64)).visible());
            assert!(window.find(("array-row-edit", 4u64)).visible());
            assert!(window.find(("array-row-delete", 9u64)).visible());
            assert!(!has_observed(window, "array-readonly-badge"));

            window.click("array-del-range-btn", cx);
        })
        .expect("populated frame renders and opens del-range dialog");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(has_observed(window, "array-del-range-form"));
            window.press("escape", cx);
        })
        .expect("del-range dialog opens and dismisses on Escape");
    }

    #[gpui::test]
    fn array_editor_handles_readonly_missing_and_error_states(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.toggle_readonly(cx));

        let mut editor_slot = None;
        let handle = cx.open_window(size(px(1000.), px(600.)), |window, cx| {
            let editor = cx.new(|cx| ZedisArrayEditor::new(server_state.clone(), window, cx));
            editor_slot = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = editor_slot.expect("array editor should open");

        editor.update(cx, |this, cx| {
            this.key = "arr:ro".into();
            this.apply_scan_page(sample_page(false), true, cx);
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(has_observed(window, "array-readonly-badge"));
            assert!(!has_observed(window, "array-chip-sparsity"));
            for id in [
                "array-append-btn",
                "array-set-btn",
                "array-seek-btn",
                "array-ring-btn",
                "array-del-range-btn",
            ] {
                assert!(window.try_find(id).is_none(), "{id} should be hidden when readonly");
            }
            assert!(window.find(("array-row-inspect", 0u64)).visible());
            assert!(window.try_find(("array-row-delete", 0u64)).is_none());
        })
        .expect("readonly state hides write controls");

        editor.update(cx, |this, cx| {
            this.handle_load_error(
                ConnError::Invalid {
                    message: "ERR no such key".to_string(),
                },
                cx,
            );
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(has_observed(window, "array-empty-state"));
            assert!(!has_observed(window, "array-load-error"));
        })
        .expect("missing after delete renders empty state");

        editor.update(cx, |this, cx| {
            this.missing_after_delete = false;
            this.error = Some("ERR syntax error".into());
            cx.notify();
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(has_observed(window, "array-load-error"));
            assert!(window.find("array-retry-btn").visible());
        })
        .expect("error state renders retry action");
    }
}
