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

use super::bytes_editor::view_as::{
    ViewAsOption, new_view_as_select, sync_view_as_select, vector_stats_text, view_as_error_text,
};
use super::bytes_editor::view_as_rules::{build_view_as_rule_context, render_view_as_controls};
use crate::connection::Capability;
use crate::db::ViewAsRuleManager;
use crate::helpers::saves_files;
use crate::helpers::{bytes_to_hex_dump, bytes_to_readable_preview, clearing_an_applied_filter, get_mono_font_family};
use crate::{
    components::{
        CollectionProjection, KvEmptyState, KvRowAction, KvRowMenu, KvTableColumn, KvTableColumnType, KvTableMode,
        PRIMARY_COL_IX, ZedisKvDelegate, with_leading_columns,
    },
    helpers::{EditorAction, KeyOpAction, KvTableAction, build_csv, hot_key_label, humanize_keystroke},
    states::{
        DataFormat, DecodedView, GlobalEvent, JsonView, KeyType, KvElement, RowDensity, ServerEvent, ViewerKind,
        WrapperEncodeContext, ZedisGlobalStore, ZedisServerState, encode_and_verify_wrapper, has_script_viewer,
        i18n_common, i18n_editor, i18n_key_ops, i18n_key_tree, i18n_kv_table, i18n_list_editor, i18n_zset_editor,
        session_element_view_as, set_session_element_view_as, soft_wrap_fits, update_session_and_save_quiet_debounced,
    },
    views::{
        JsonTreeEvent, JsonTreeTarget, ZedisJsonTree, confirm_discard_unsaved_edits,
        confirm_discard_unsaved_edits_with_cancel, confirm_unlock_writes, export_to_file, key_op_title_key,
        open_key_op_dialog, open_score_filter_dialog, open_ttl_dialog,
        placeholders::Placeholders,
        value_preview::{ReadonlyPreviewEditor, render_decoded_image_box},
    },
};
use bytes::Bytes;
use gpui::{
    AnyElement, App, Bounds, Entity, EventEmitter, FocusHandle, Focusable, Pixels, Role, SharedString, Subscription,
    Task, WeakEntity, Window, canvas, div, prelude::*, px,
};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Side, Sizable, WindowExt,
    button::{Button, ButtonGroup, ButtonVariants},
    h_flex,
    input::{Editor, Escape, Input, InputEvent, InputState},
    label::Label,
    resizable::{ResizableState, h_resizable, resizable_panel},
    switch::Switch,
    table::{DataTable, TableDelegate, TableEvent, TableState},
    v_flex,
};
use indexmap::IndexMap;
use rust_i18n::t;
use serde_json::Value;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use tracing::info;
use zedis_core::codec::{DecodeFormat, format_wrapper_save_chain};
use zedis_core::json::numbers_survive_round_trip;
use zedis_ui::{
    ZedisDialog, ZedisForm, ZedisFormField, ZedisFormFieldType, ZedisFormOptions, decode_extra_pair_key,
    extra_pair_rows, extra_single_rows,
};

pub(in crate::views) mod dispatch;
mod entry_panel;
pub(crate) mod layout;
mod operations;
#[cfg(test)]
mod tests;
mod toolbar;

use entry_panel::PreviewMode;
use layout::{TABLE_MIN_WIDTH, entry_panel_split, width_probe};

pub const FOOTER_HEIGHT: f32 = 40.0;

pub type ZedisKvTableActionButtonFactory = Box<dyn Fn(&mut Window, &mut App) -> Vec<AnyElement>>;
pub type ZedisKvTableMoreMenuFactory = Rc<dyn Fn(&mut Window, &mut App) -> Vec<PopupMenuItem>>;

/// Non-generic table view displaying paged Redis collections (Hash, List, Set,
/// ZSet, Stream) atop [`CollectionProjection`] and [`ZedisKvDelegate`].
/// Events emitted by [`ZedisKvTable`] to its parent [`ZedisEditor`].
pub enum KvTableEvent {
    FormDirtyChanged,
}

impl EventEmitter<KvTableEvent> for ZedisKvTable {}

pub struct ZedisKvTable {
    table_state: Entity<TableState<ZedisKvDelegate>>,
    keyword_state: Entity<InputState>,
    placeholders: Placeholders,
    applied_keyword: SharedString,
    items_count: usize,
    total_count: usize,
    done: bool,
    loading: bool,
    key_changed: Option<bool>,
    current_key: Option<SharedString>,
    multi_select_mode: bool,
    columns_dirty: bool,
    readonly: bool,
    mode: KvTableMode,
    base_mode: KvTableMode,
    edit_row: Option<usize>,
    focus_handle: FocusHandle,
    panel_was_open: bool,
    original_values: IndexMap<SharedString, SharedString>,
    edit_element: Option<KvElement>,
    edit_element_column: Option<SharedString>,
    edit_element_json: bool,
    edit_element_detail: Option<DecodedView>,
    edit_decode_seq: u64,
    edit_decode_task: Option<Task<()>>,
    edit_encode_seq: u64,
    edit_encode_task: Option<Task<()>>,
    edit_raw_mode: bool,
    edit_element_id: Option<SharedString>,
    edit_element_view_as_override: Option<DecodeFormat>,
    edit_element_view_as: DecodeFormat,
    element_view_as_select: Entity<SelectState<Vec<ViewAsOption>>>,
    element_view_as_dirty: bool,
    preview: PreviewMode,
    json_tree: Entity<ZedisJsonTree>,
    json_tree_stale: bool,
    preview_editor: Option<ReadonlyPreviewEditor>,
    last_form_dirty: bool,
    values_should_fill: bool,
    columns: Vec<KvTableColumn>,
    value_states: Vec<(usize, Entity<InputState>)>,
    list_push_mode_state: Entity<usize>,
    editor_form: Option<Entity<ZedisForm>>,
    editor_form_subscription: Option<Subscription>,
    suppress_table_select_row: Option<usize>,
    panel_width: Option<Pixels>,
    pane_width: Rc<Cell<Option<Pixels>>>,
    table_width: Rc<Cell<Option<Pixels>>>,
    fitted_width: Option<Pixels>,
    last_fit_width: Pixels,
    columns_sized_by_hand: bool,
    projection: Arc<CollectionProjection>,
    server_state: Entity<ZedisServerState>,
    #[cfg(test)]
    supports_hash_field_ttl_override: Option<bool>,
    action_button_factory: Option<ZedisKvTableActionButtonFactory>,
    more_menu_factory: Option<ZedisKvTableMoreMenuFactory>,
    _subscriptions: Vec<Subscription>,
}

impl ZedisKvTable {
    fn effective_mode(base: KvTableMode, readonly: bool) -> KvTableMode {
        let mut mode = base;
        if !Capability::MutateContainer.allowed(readonly) {
            mode.remove(KvTableMode::ADD | KvTableMode::UPDATE | KvTableMode::REMOVE);
        }
        if !Capability::SearchFilter.allowed(readonly) {
            mode.remove(KvTableMode::FILTER);
        }
        mode
    }

    fn build_projection(
        server_state: &Entity<ZedisServerState>,
        ttl_override: Option<bool>,
        cx: &App,
    ) -> CollectionProjection {
        let state = server_state.read(cx);
        let value = state.value().cloned().unwrap_or_default();
        let supports_field_ttl = ttl_override.unwrap_or_else(|| state.supports_hash_field_ttl());
        CollectionProjection::new(value, supports_field_ttl)
    }

    fn current_ttl_override(&self) -> Option<bool> {
        #[cfg(test)]
        {
            self.supports_hash_field_ttl_override
        }
        #[cfg(not(test))]
        {
            None
        }
    }

    #[cfg(test)]
    pub(crate) fn with_hash_field_ttl_for_test(mut self, supports: bool, cx: &mut Context<Self>) -> Self {
        self.supports_hash_field_ttl_override = Some(supports);
        let projection = Arc::new(Self::build_projection(&self.server_state, Some(supports), cx));
        self.projection = projection.clone();
        self.table_state.update(cx, |state, cx| {
            state.delegate_mut().set_projection(projection);
            cx.notify();
        });
        self
    }

    pub fn new(
        columns: Vec<KvTableColumn>,
        server_state: Entity<ZedisServerState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();

        subscriptions.push(
            cx.subscribe(&server_state, |this, server_state, event, cx| match event {
                ServerEvent::ValuePaginationFinished
                | ServerEvent::ValueLoaded
                | ServerEvent::ValueAdded
                | ServerEvent::ValueUpdated => {
                    this.apply_new_projection(&server_state, cx);
                    let renumbered = !matches!(event, ServerEvent::ValuePaginationFinished);
                    if renumbered {
                        this.table_state
                            .update(cx, |state, _| state.delegate_mut().clear_selection());
                    }
                    if this.sync_columns_dirty(cx) || this.columns_dirty {
                        let fit_width = this.table_width.get().unwrap_or(this.last_fit_width);
                        this.rebuild_delegate_columns(fit_width, cx);
                    }
                    if renumbered {
                        this.close_editor_if_row_moved();
                    }
                    this.sync_form_dirty(cx);
                    cx.notify();
                }
                ServerEvent::ServerInfoUpdated => {
                    let readonly = server_state.read(cx).readonly();
                    if readonly != this.readonly {
                        this.readonly = readonly;
                        this.mode = Self::effective_mode(this.base_mode, readonly);
                        if !this.can_batch_select() {
                            this.multi_select_mode = false;
                            this.table_state
                                .update(cx, |state, _| state.delegate_mut().clear_selection());
                        }
                        if this.sync_columns_dirty(cx) {
                            let fit_width = this.table_width.get().unwrap_or(this.last_fit_width);
                            this.rebuild_delegate_columns(fit_width, cx);
                        }
                        this.close_row_editor();
                        this.sync_form_dirty(cx);
                        cx.notify();
                    }
                }
                ServerEvent::KeySelected(key) => {
                    if this.current_key.as_ref() != Some(key) {
                        this.current_key = Some(key.clone());
                        this.multi_select_mode = false;
                    }
                    this.close_row_editor();
                    this.sync_form_dirty(cx);
                    this.key_changed = Some(true);
                    this.applied_keyword = SharedString::default();
                    let has_payload = server_state
                        .read(cx)
                        .value()
                        .is_some_and(|value| !value.is_pending_first_load());
                    if has_payload {
                        this.apply_new_projection(&server_state, cx);
                    }
                    this.table_state.update(cx, |state, _| {
                        let delegate = state.delegate_mut();
                        delegate.clear_selection();
                        delegate.reset_client_filter_auto_loads();
                    });
                    if this.sync_columns_dirty(cx) || this.columns_dirty {
                        let fit_width = this.table_width.get().unwrap_or(this.last_fit_width);
                        this.rebuild_delegate_columns(fit_width, cx);
                    }
                    cx.notify();
                }
                ServerEvent::ErrorOccurred(_) => {
                    this.loading = false;
                    this.table_state
                        .update(cx, |state, _| state.delegate_mut().clear_processing());
                }
                _ => {}
            }),
        );

        let global_state = cx.global::<ZedisGlobalStore>().state();
        subscriptions.push(cx.subscribe(&global_state, |this, _, event, cx| match event {
            GlobalEvent::RowDensityChanged(density) => {
                let density = *density;
                this.table_state.update(cx, |state, cx| {
                    state.delegate_mut().set_row_density(density);
                    cx.notify();
                });
                cx.notify();
            }
            GlobalEvent::ViewAsRulesChanged
            | GlobalEvent::PageDataRefreshed {
                view_as_rules: true, ..
            } => {
                let (server_id, db, key_opt) = {
                    let state = this.server_state.read(cx);
                    (state.server_id().to_string(), state.db(), state.key())
                };
                if let Some(key) = key_opt {
                    let saved = this.edit_element_id.as_ref().and_then(|el_id| {
                        session_element_view_as(
                            cx,
                            this.server_state.entity_id(),
                            &server_id,
                            db,
                            key.as_str(),
                            el_id.as_ref(),
                        )
                    });
                    let rule_fmt = ViewAsRuleManager::match_format(&server_id, key.as_str());
                    let effective = saved.or(rule_fmt).unwrap_or(DecodeFormat::Auto);
                    this.edit_element_view_as_override = saved;
                    this.edit_element_view_as = effective;
                    this.element_view_as_dirty =
                        this.element_view_as_select.read(cx).selected_value().copied() != Some(effective);
                    if this.edit_element.is_some() {
                        this.refresh_element_detail(&server_id, key.as_str(), true, cx);
                    }
                    cx.notify();
                }
            }
            _ => {}
        }));

        let keyword_state = cx.new(|cx| InputState::new(window, cx).clean_on_escape());
        let mut placeholders = Placeholders::new(cx);
        placeholders.add(&keyword_state, |cx| i18n_common(cx, "keyword_placeholder"), window, cx);

        subscriptions.push(
            cx.subscribe_in(&keyword_state, window, |this, input, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.request_filter(window, cx),
                InputEvent::Change
                    if clearing_an_applied_filter(input.read(cx).value().as_ref(), this.applied_keyword.as_ref()) =>
                {
                    this.request_filter(window, cx)
                }
                _ => {}
            }),
        );

        let readonly = server_state.read(cx).readonly();
        let mode = Self::effective_mode(KvTableMode::ALL, readonly);
        let current_key = server_state.read(cx).key();
        let projection = Arc::new(Self::build_projection(&server_state, None, cx));
        let done = projection.is_done();
        let items_count = projection.rows_count();
        let total_count = projection.count();
        let last_fit_width = Self::estimated_width(window, cx);
        let delegate_columns = Self::new_columns(&columns, projection.as_ref(), false, last_fit_width);
        let delegate = ZedisKvDelegate::new_with_projection_cols(
            delegate_columns.columns,
            delegate_columns.projection_cols,
            projection.clone(),
            window,
            cx,
        );

        let table_state = cx.new(|cx| TableState::new(delegate, window, cx));
        let table = cx.entity().downgrade();
        table_state.update(cx, |state, _| {
            let delegate = state.delegate_mut();
            {
                let table = table.clone();
                delegate.on_row_action(Rc::new(move |action, window, cx| {
                    let _ = table.update(cx, |table, cx| table.run_row_action(action, window, cx));
                }));
            }
            {
                let table = table.clone();
                delegate.on_load_more(Rc::new(move |_window, cx| {
                    table
                        .update(cx, |table, cx| table.request_load_more(cx))
                        .unwrap_or(false)
                }));
            }
            {
                let table = table.clone();
                delegate.on_clear_filter(Rc::new(move |window, cx| {
                    let _ = table.update(cx, |table, cx| table.clear_filter_and_score(window, cx));
                }));
            }
            {
                let table = table.clone();
                delegate.on_add_row(Rc::new(move |window, cx| {
                    let _ = table.update(cx, |table, cx| table.handle_add_row(window, cx));
                }));
            }
            delegate.on_toggle_reverse(Rc::new(move |reverse, cx| {
                let _ = table.update(cx, |table, cx| table.dispatch_toggle_reverse(reverse, cx));
            }));
        });

        subscriptions.push(
            cx.subscribe_in(&table_state, window, |this, _, event, window, cx| match event {
                TableEvent::SelectRow(row_ix) => {
                    if this.suppress_table_select_row.take() == Some(*row_ix) {
                        return;
                    }
                    this.request_select_row(*row_ix, window, cx);
                }
                TableEvent::ClearSelection => {
                    this.handle_table_clear_selection(window, cx);
                }
                TableEvent::ColumnWidthsChanged(_) => {
                    this.columns_sized_by_hand = true;
                }
                _ => {}
            }),
        );

        let json_tree = cx.new(|cx| ZedisJsonTree::new(server_state.clone(), cx).without_query());
        subscriptions.push(cx.subscribe(&json_tree, |this, _, event, cx| match event {
            JsonTreeEvent::DocEdited(text) => this.apply_tree_edit(text.clone(), cx),
            JsonTreeEvent::QueryPath(_) => {}
        }));

        let value_states = columns
            .iter()
            .enumerate()
            .filter(|(_, column)| column.column_type == KvTableColumnType::Value)
            .map(|(index, _)| (index, cx.new(|cx| InputState::new(window, cx))))
            .collect::<Vec<_>>();
        info!("Creating new key value table view with mode: {:?}", mode);

        let element_view_as_select = new_view_as_select(DecodeFormat::Auto, window, cx);
        subscriptions.push(cx.subscribe_in(
            &element_view_as_select,
            window,
            |this, _state, event: &SelectEvent<Vec<ViewAsOption>>, _window, cx| {
                if let SelectEvent::Confirm(Some(format)) = event
                    && *format != this.edit_element_view_as
                {
                    this.set_element_view_as(*format, cx);
                }
            },
        ));

        Self {
            table_state,
            keyword_state,
            placeholders,
            applied_keyword: SharedString::default(),
            items_count,
            total_count,
            done,
            loading: false,
            key_changed: None,
            current_key,
            multi_select_mode: false,
            columns_dirty: false,
            edit_row: None,
            focus_handle: cx.focus_handle(),
            panel_was_open: false,
            values_should_fill: false,
            original_values: IndexMap::new(),
            edit_element: None,
            edit_element_column: None,
            edit_element_json: false,
            edit_element_detail: None,
            edit_decode_seq: 0,
            edit_decode_task: None,
            edit_encode_seq: 0,
            edit_encode_task: None,
            edit_raw_mode: false,
            edit_element_id: None,
            edit_element_view_as_override: None,
            edit_element_view_as: DecodeFormat::Auto,
            element_view_as_select,
            element_view_as_dirty: false,
            preview: PreviewMode::Decoded,
            json_tree,
            json_tree_stale: true,
            preview_editor: None,
            last_form_dirty: false,
            value_states,
            readonly,
            mode,
            base_mode: KvTableMode::ALL,
            panel_width: cx.global::<ZedisGlobalStore>().read(cx).kv_edit_panel_width(),
            pane_width: Rc::new(Cell::new(None)),
            table_width: Rc::new(Cell::new(None)),
            fitted_width: None,
            last_fit_width,
            columns_sized_by_hand: false,
            projection,
            server_state,
            #[cfg(test)]
            supports_hash_field_ttl_override: None,
            columns,
            editor_form: None,
            editor_form_subscription: None,
            suppress_table_select_row: None,
            action_button_factory: None,
            more_menu_factory: None,
            list_push_mode_state: cx.new(|_cx| 0),
            _subscriptions: subscriptions,
        }
    }

    pub fn set_action_button_factory(&mut self, factory: ZedisKvTableActionButtonFactory) {
        self.action_button_factory = Some(factory);
    }

    pub fn set_more_menu_factory(&mut self, factory: ZedisKvTableMoreMenuFactory) {
        self.more_menu_factory = Some(factory);
    }

    pub fn apply_filter(&mut self, keyword: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.keyword_state.update(cx, |input, cx| {
            input.set_value(keyword, window, cx);
        });
        self.handle_filter(cx);
    }

    pub fn mode(mut self, mode: KvTableMode) -> Self {
        self.base_mode = mode;
        self.mode = Self::effective_mode(mode, self.readonly);
        if !self.can_batch_select() && self.multi_select_mode {
            self.multi_select_mode = false;
            self.columns_dirty = true;
        }
        self
    }

    pub(super) fn can_batch_select(&self) -> bool {
        self.projection.spec().supports_batch_remove && self.mode.contains(KvTableMode::REMOVE)
    }

    fn shows_select_column(&self, cx: &App) -> bool {
        self.can_batch_select() && (self.multi_select_mode || self.table_state.read(cx).delegate().selected_count() > 0)
    }

    fn visible_projection_cols(&self) -> Vec<usize> {
        (1..=self.columns.len())
            .filter(|&col_ix| self.projection.is_table_column_visible(col_ix))
            .collect()
    }

    fn sync_columns_dirty(&mut self, cx: &App) -> bool {
        let want_select = self.shows_select_column(cx);
        let want_visible = self.visible_projection_cols();
        let delegate = self.table_state.read(cx).delegate();
        let mismatch =
            delegate.has_select_column() != want_select || delegate.visible_projection_cols() != want_visible;
        if mismatch {
            self.columns_dirty = true;
        }
        mismatch
    }

    fn rebuild_delegate_columns(&mut self, fit_width: Pixels, cx: &mut Context<Self>) {
        let show_select = self.shows_select_column(cx);
        let delegate_columns = Self::new_columns(&self.columns, self.projection.as_ref(), show_select, fit_width);
        self.table_state.update(cx, |state, cx| {
            state
                .delegate_mut()
                .set_columns_with_projection_cols(delegate_columns.columns, delegate_columns.projection_cols);
            state.refresh(cx);
        });
    }

    #[cfg(test)]
    pub(crate) fn multi_select_mode_for_test(&self) -> bool {
        self.multi_select_mode
    }

    #[cfg(test)]
    pub(crate) fn columns_len_for_test(&self) -> usize {
        self.columns.len()
    }

    #[cfg(test)]
    pub(crate) fn delegate_for_test<'a>(&'a self, cx: &'a App) -> &'a ZedisKvDelegate {
        self.table_state.read(cx).delegate()
    }

    fn table_has_focus(&self, window: &Window, cx: &App) -> bool {
        self.table_state.focus_handle(cx).is_focused(window) || self.focus_handle.is_focused(window)
    }

    fn close_entry_panel_and_restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            cx.propagate();
            return;
        }
        let table_focus = self.table_state.focus_handle(cx);
        if self.edit_row.is_some() {
            if self.is_form_dirty(cx) {
                let table = cx.entity().downgrade();
                confirm_discard_unsaved_edits(window, cx, move |window, cx| {
                    let Some(table) = table.upgrade() else {
                        return;
                    };
                    table.update(cx, |this, cx| {
                        this.close_row_editor();
                        this.sync_form_dirty(cx);
                        table_focus.focus(window, cx);
                        cx.notify();
                    });
                });
            } else {
                self.close_row_editor();
                self.sync_form_dirty(cx);
                table_focus.focus(window, cx);
                cx.notify();
            }
            cx.stop_propagation();
        } else if !table_focus.is_focused(window)
            && (self.focus_handle.is_focused(window) || self.keyword_state.focus_handle(cx).is_focused(window))
        {
            table_focus.focus(window, cx);
            cx.stop_propagation();
        } else {
            cx.propagate();
        }
    }

    fn on_kv_table_action(&mut self, action: &KvTableAction, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            cx.propagate();
            return;
        }
        match action {
            KvTableAction::Escape => {
                self.close_entry_panel_and_restore_focus(window, cx);
            }
            KvTableAction::Up | KvTableAction::Down => {
                if !self.table_has_focus(window, cx) {
                    cx.propagate();
                    return;
                }
                let rows_count = self.table_state.read(cx).delegate().rows_count(cx);
                if rows_count == 0 {
                    cx.stop_propagation();
                    return;
                }
                let current = self.table_state.read(cx).selected_row();
                let next_row = match (action, current) {
                    (KvTableAction::Down, None) => 0,
                    (KvTableAction::Up, None) => rows_count - 1,
                    (KvTableAction::Down, Some(row)) => (row + 1) % rows_count,
                    (KvTableAction::Up, Some(row)) => {
                        if row == 0 {
                            rows_count - 1
                        } else {
                            row - 1
                        }
                    }
                    _ => return,
                };
                self.table_state.update(cx, |state, cx| {
                    state.set_selected_row(next_row, cx);
                    cx.notify();
                });
                self.table_state.focus_handle(cx).focus(window, cx);
                cx.stop_propagation();
            }
            KvTableAction::OpenRow => {
                if !self.table_has_focus(window, cx) {
                    cx.propagate();
                    return;
                }
                let rows_count = self.table_state.read(cx).delegate().rows_count(cx);
                if rows_count == 0 {
                    cx.stop_propagation();
                    return;
                }
                let row_ix = self
                    .table_state
                    .read(cx)
                    .selected_row()
                    .unwrap_or(0)
                    .min(rows_count - 1);
                self.table_state.update(cx, |state, cx| {
                    state.set_selected_row(row_ix, cx);
                });
                cx.notify();
                cx.stop_propagation();
            }
            KvTableAction::ToggleSelectRow => {
                if !self.table_has_focus(window, cx) || !self.can_batch_select() {
                    cx.propagate();
                    return;
                }
                let Some(row_ix) = self.table_state.read(cx).selected_row() else {
                    cx.stop_propagation();
                    return;
                };
                let changed = self.table_state.update(cx, |state, cx| {
                    let toggled = state.delegate_mut().toggle_row_selection(row_ix);
                    if toggled {
                        cx.notify();
                    }
                    toggled
                });
                if changed {
                    self.columns_dirty = true;
                    cx.notify();
                }
                cx.stop_propagation();
            }
        }
    }

    fn apply_new_projection(&mut self, server_state: &Entity<ZedisServerState>, cx: &mut Context<Self>) {
        let projection = Arc::new(Self::build_projection(server_state, self.current_ttl_override(), cx));
        self.projection = projection.clone();
        self.loading = false;
        self.done = projection.is_done();
        self.items_count = projection.rows_count();
        self.total_count = projection.count();

        if let Some(new_columns) = projection.dynamic_columns(cx) {
            let columns_changed = new_columns.len() != self.columns.len()
                || new_columns
                    .iter()
                    .zip(self.columns.iter())
                    .any(|(a, b)| a.name != b.name);
            if columns_changed {
                self.columns = new_columns;
                self.columns_dirty = true;
                self.edit_row = None;
                self.editor_form = None;
            }
        }

        self.table_state.update(cx, |state, cx| {
            state.delegate_mut().set_projection(projection);
            cx.notify();
        });
    }
}

impl Render for ZedisKvTable {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.placeholders.follow(window, cx);

        let panel_open = self.edit_row.is_some();
        if self.panel_was_open
            && !panel_open
            && self.focus_handle.contains_focused(window, cx)
            && !self.keyword_state.focus_handle(cx).is_focused(window)
        {
            self.table_state.focus_handle(cx).focus(window, cx);
        }
        self.panel_was_open = panel_open;
        if self.element_view_as_dirty {
            sync_view_as_select(&self.element_view_as_select, self.edit_element_view_as, window, cx);
            self.element_view_as_dirty = false;
        }

        let open_row = self
            .edit_row
            .filter(|row| *row != usize::MAX)
            .or_else(|| self.table_state.read(cx).selected_row());
        let inspector_open = self.edit_row.is_some();
        let row_menu = self.row_menu(cx);
        let empty_state = self.empty_state_snapshot(cx);
        self.table_state.update(cx, |state, _| {
            let delegate = state.delegate_mut();
            delegate.set_open_row(open_row);
            delegate.set_inspector_open(inspector_open);
            delegate.set_row_menu(row_menu);
            delegate.set_empty_state(empty_state);
        });

        let table_width = self.table_width.get();
        let fit_width = table_width.unwrap_or_else(|| Self::estimated_width(window, cx));
        self.last_fit_width = fit_width;
        let columns_changed = std::mem::take(&mut self.columns_dirty) || self.sync_columns_dirty(cx);
        if columns_changed {
            self.columns_dirty = false;
            self.columns_sized_by_hand = false;
            self.value_states = self
                .columns
                .iter()
                .enumerate()
                .filter(|(_, column)| column.column_type == KvTableColumnType::Value)
                .map(|(index, _)| (index, cx.new(|cx| InputState::new(window, cx))))
                .collect();
        }
        let width_changed = table_width.is_some() && table_width != self.fitted_width;
        if columns_changed || (width_changed && !self.columns_sized_by_hand) {
            self.rebuild_delegate_columns(fit_width, cx);
            self.fitted_width = table_width;
        }

        if let Some(true) = self.key_changed.take() {
            self.keyword_state.update(cx, |input, cx| {
                input.set_value(SharedString::default(), window, cx);
            });
        }

        let row_density = cx.global::<ZedisGlobalStore>().read(cx).row_density();

        let left = v_flex()
            .h_full()
            .w_full()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .w_full()
                    .child(
                        DataTable::new(&self.table_state)
                            .when_else(
                                row_density == RowDensity::Compact,
                                |this| this.xsmall(),
                                |this| this.small(),
                            )
                            .bordered(false)
                            .scrollbar_visible(true, true),
                    )
                    .child(width_probe(self.table_width.clone(), cx.entity().downgrade(), true)),
            )
            .child(self.render_footer(window, cx));

        let body = if self.edit_row.is_some() {
            let panel = div()
                .id("kv-table-on-edit-overlay")
                .test_support()
                .size_full()
                .border_l_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().background)
                .p_2()
                .flex()
                .flex_col()
                .child(self.enhance_render_edit_form(window, cx))
                .on_click(cx.listener(|_this, _, _, cx| {
                    cx.stop_propagation();
                }));
            let pane_width = self.pane_width.get().unwrap_or_else(|| {
                let estimate = cx.global::<ZedisGlobalStore>().read(cx).content_width();
                estimate.unwrap_or(window.viewport_size().width * 0.5)
            });
            match entry_panel_split(pane_width.as_f32(), self.panel_width.map(|width| width.as_f32())) {
                Some(split) => h_resizable("kv-table-split")
                    .child(
                        resizable_panel()
                            .size_range(px(TABLE_MIN_WIDTH)..Pixels::MAX)
                            .child(left),
                    )
                    .child(
                        resizable_panel()
                            .size(px(split.panel))
                            .size_range(px(split.panel_min)..px(split.panel_max))
                            .child(panel),
                    )
                    .on_resize(cx.listener(|this, event: &Entity<ResizableState>, _window, cx| {
                        let Some(width) = event.read(cx).sizes().get(1).copied() else {
                            return;
                        };
                        this.panel_width = Some(width);
                        update_session_and_save_quiet_debounced(cx, "save_kv_edit_panel_width", move |state, _| {
                            state.set_kv_edit_panel_width(width);
                        });
                    }))
                    .into_any_element(),
                None => panel.into_any_element(),
            }
        } else {
            left.into_any_element()
        };

        let measure = width_probe(self.pane_width.clone(), cx.entity().downgrade(), panel_open);

        h_flex()
            .id("kv-table-view")
            .role(Role::Region)
            .key_context("KvTable")
            .track_focus(&self.focus_handle)
            .relative()
            .h_full()
            .w_full()
            .child(body)
            .child(measure)
            .on_action(cx.listener(Self::on_kv_table_action))
            .on_action(cx.listener(move |this, event: &KeyOpAction, window, cx| {
                this.open_key_op_dialog(*event, window, cx);
            }))
            .on_action(cx.listener(move |this, event: &EditorAction, _window, cx| match event {
                EditorAction::Save => {
                    let Some(values) = this
                        .editor_form
                        .as_ref()
                        .and_then(|item| item.update(cx, |form, cx| form.try_get_values(cx)))
                    else {
                        return;
                    };
                    let _ = this.enhance_handle_add_or_update_value(values, cx);
                }
                _ => {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(move |this, event: &Escape, window, cx| match event {
                Escape => {
                    this.close_entry_panel_and_restore_focus(window, cx);
                }
            }))
            .into_any_element()
    }
}
