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
    ViewAsOption, new_view_as_select, render_view_as_picker, sync_view_as_select, vector_stats_text, view_as_error_text,
};
use crate::connection::Capability;
use crate::helpers::saves_files;
use crate::helpers::{bytes_to_hex_dump, bytes_to_readable_preview, clearing_an_applied_filter, get_mono_font_family};
use crate::{
    components::{
        KvRowAction, KvRowMenu, KvTableColumn, KvTableColumnType, KvTableMode, ZedisKvDelegate, ZedisKvFetcher,
        with_leading_columns,
    },
    helpers::{EditorAction, KeyOpAction, KvTableAction, build_csv, hot_key_label, humanize_keystroke},
    states::{
        DataFormat, ElementDetail, GlobalEvent, JsonView, KeyType, KvElement, RowDensity, ServerEvent,
        ZedisGlobalStore, ZedisServerState, detect_and_decode, i18n_common, i18n_editor, i18n_key_ops, i18n_key_tree,
        i18n_kv_table, i18n_list_editor, i18n_zset_editor, session_element_view_as, set_session_element_view_as,
        soft_wrap_fits, update_app_state_and_save_quiet_debounced,
    },
    views::{
        JsonTreeEvent, JsonTreeTarget, ZedisJsonTree, export_to_file, key_op_title_key, open_key_op_dialog,
        open_score_filter_dialog, open_ttl_dialog, placeholders::Placeholders,
    },
};
use gpui::{
    AnyElement, App, Bounds, Entity, FocusHandle, Focusable, Image, ObjectFit, Pixels, SharedString, Subscription,
    WeakEntity, Window, canvas, div, img, prelude::*, px,
};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, WindowExt,
    button::{Button, ButtonGroup, ButtonVariants},
    h_flex,
    input::{Editor, EditorState, Escape, Input, InputEvent, InputState, TabSize},
    label::Label,
    resizable::{ResizableState, h_resizable, resizable_panel},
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
use zedis_core::codec::DecodeFormat;
use zedis_core::json::numbers_survive_round_trip;
use zedis_ui::{
    ZedisDialog, ZedisForm, ZedisFormField, ZedisFormFieldType, ZedisFormOptions, decode_extra_pair_key,
    extra_pair_rows, extra_single_rows,
};

mod entry_panel;
mod layout;
mod operations;
mod toolbar;

use entry_panel::PreviewMode;
#[cfg(test)]
use entry_panel::{
    build_kv_add_batches, element_json_document, opening_preview, preview_modes, row_holds, tree_editable,
};
#[cfg(test)]
pub(crate) use layout::fit_columns;
#[cfg(test)]
use layout::{DATA_COLUMN_MIN_WIDTH, ENTRY_PANEL_MIN_WIDTH, PanelSplit};
use layout::{TABLE_MIN_WIDTH, entry_panel_split, width_probe};

pub const FOOTER_HEIGHT: f32 = 40.0;

type ZedisKvTableActionButtonFactory = Box<dyn Fn(&mut Window, &mut App) -> Vec<AnyElement>>;
pub type ZedisKvTableMoreMenuFactory = Rc<dyn Fn(&mut Window, &mut App) -> Vec<PopupMenuItem>>;

/// A generic table view for displaying Redis key-value data.
///
/// This component handles:
/// - Displaying paginated Redis data in a table format
/// - Keyword search/filtering
/// - Real-time updates via server events
/// - Loading states and pagination indicators
pub struct ZedisKvTable<T: ZedisKvFetcher> {
    /// Table state managing the delegate and data
    table_state: Entity<TableState<ZedisKvDelegate<T>>>,
    /// Input field state for keyword search/filter
    keyword_state: Entity<InputState>,
    /// Re-words the placeholders above after a language change (#198).
    placeholders: Placeholders,
    /// The keyword the rows on screen were fetched with: empty until a
    /// filter runs, and again once the key changes.
    applied_keyword: SharedString,
    /// Number of currently loaded items
    items_count: usize,
    /// Total number of items available
    total_count: usize,
    /// Whether all data has been loaded
    done: bool,
    /// Whether a filter operation is in progress
    loading: bool,
    /// Flag indicating the selected key has changed (triggers input reset)
    key_changed: Option<bool>,
    /// Key this table was last bound to, so switching keys resets `multi_select_mode`.
    current_key: Option<SharedString>,
    /// Whether the on-demand multi-select checkbox column is toggled open.
    multi_select_mode: bool,
    /// Flag indicating columns have changed and delegate needs rebuild
    columns_dirty: bool,
    /// Whether the table is readonly
    readonly: bool,
    /// Supported operations mode (add, update, remove, filter)
    mode: KvTableMode,
    /// The mode this table was configured with, before read-only is applied —
    /// kept so a live read-only toggle restores the intended affordances rather
    /// than always falling back to `ALL`.
    base_mode: KvTableMode,
    /// The row index that is being edited
    edit_row: Option<usize>,
    /// Where focus goes when the entry panel closes. The panel's field held
    /// it, and a focus on nothing has no path for a key binding to travel:
    /// ⌘J after Cancel did nothing until something was clicked.
    focus_handle: FocusHandle,
    /// Whether the entry panel was open at the last render.
    panel_was_open: bool,
    /// The original values of the row that is being edited
    original_values: IndexMap<SharedString, SharedString>,
    /// The element the open row's main value column holds, for the decoded
    /// preview above the form.
    edit_element: Option<KvElement>,
    /// The form field that column edits — where a tree operation's result
    /// is written.
    edit_element_column: Option<SharedString>,
    /// Whether `edit_element` parses as JSON (stored or decoded), so the
    /// preview can offer a tree. Decided once when the row opens.
    edit_element_json: bool,
    /// Detail-panel decoding outcome (includes desktop custom script viewer and manual `"View as"`).
    edit_element_detail: Option<ElementDetail>,
    /// Session key identifying the selected element for `"View as"` persistence.
    edit_element_id: Option<SharedString>,
    /// Active `"View as"` override for the selected element.
    edit_element_view_as: DecodeFormat,
    /// Searchable `"View as"` selector for the detail panel.
    element_view_as_select: Entity<SelectState<Vec<ViewAsOption>>>,
    /// Pending sync flag when selecting another row updates `edit_element_view_as`.
    element_view_as_dirty: bool,
    /// Which rendering the preview shows.
    preview: PreviewMode,
    /// The tree rendering of `edit_element`; `Local` target, so operations
    /// rewrite the form's text and Save writes them.
    json_tree: Entity<ZedisJsonTree>,
    /// The tree's document lags the form's text; rebuilt when the tree is
    /// next shown (see `sync_json_tree`).
    json_tree_stale: bool,
    /// Read-only code editor for Decoded/Hex preview so users can select and copy text.
    preview_editor: Option<Entity<EditorState>>,
    /// Cached text currently loaded into `preview_editor`.
    preview_editor_text: SharedString,
    /// Guards against re-entrant `InputEvent::Change` snap-back in `preview_editor`.
    preview_editor_reverting: bool,
    /// Current soft-wrap state configured on `preview_editor`.
    preview_editor_soft_wrap: bool,
    /// Whether `preview_editor` currently highlights JSON.
    preview_editor_json_highlight: bool,
    /// Whether the values have been modified
    values_modified: bool,
    /// Whether the values should be filled
    values_should_fill: bool,
    columns: Vec<KvTableColumn>,
    /// Input states for editable cells, keyed by column index.
    value_states: Vec<(usize, Entity<InputState>)>,
    /// The push mode for the list
    list_push_mode_state: Entity<usize>,
    /// The form for the editor
    editor_form: Option<Entity<ZedisForm>>,
    /// User-resized width of the entry panel (right pane); mirrors the
    /// persisted `kv_edit_panel_width` so renders don't re-read the store.
    panel_width: Option<Pixels>,
    /// The width this view was last laid out at — what the table and the
    /// entry panel have to share. Written after layout (`measure` in
    /// `render`), read by the next render; `None` until the first paint.
    pane_width: Rc<Cell<Option<Pixels>>>,
    /// The width the table itself was last laid out at: the pane's, less the
    /// entry panel while that is open. Written and read like `pane_width`.
    table_width: Rc<Cell<Option<Pixels>>>,
    /// The `table_width` the columns were last fitted to.
    fitted_width: Option<Pixels>,
    /// Most recent known table width (measured or estimated), used to refit
    /// columns immediately when a server event alters visible columns.
    last_fit_width: Pixels,
    /// The user dragged a column border: the widths stay as they left them
    /// until the table has other columns.
    columns_sized_by_hand: bool,
    /// Fetcher instance
    fetcher: Arc<T>,
    /// Server state, kept so the CSV export action can call `export_to_file`.
    server_state: Entity<ZedisServerState>,
    /// Factory that produces extra action buttons for the footer toolbar each render.
    /// Set by the owner of this table (e.g. ZedisStreamEditor) so button logic
    /// can reference the owner's entity context.
    action_button_factory: Option<ZedisKvTableActionButtonFactory>,
    /// Factory that produces secondary items for the footer's overflow menu (`...`).
    more_menu_factory: Option<ZedisKvTableMoreMenuFactory>,
    /// Event subscriptions for server state and input changes
    _subscriptions: Vec<Subscription>,
}

impl<T: ZedisKvFetcher> ZedisKvTable<T> {
    /// Project the configured mode through the capability matrix
    /// (`connection::Capability`): container mutations (add / update /
    /// remove) drop out on a read-only connection, while FILTER — a pure
    /// read (`Capability::SearchFilter`) — survives it.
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

    /// Creates a new fetcher instance with the current server value.
    fn new_values(server_state: Entity<ZedisServerState>, cx: &mut Context<Self>) -> T {
        let value = server_state.read(cx).value().cloned().unwrap_or_default();
        T::new(server_state, value)
    }

    /// Creates a new table view with the given columns and server state.
    ///
    /// Sets up:
    /// - Event subscriptions for server state changes
    /// - Keyword search input field
    /// - Table state with data delegate
    /// - Default mode is `KvTableMode::ALL` (all operations enabled)
    ///
    /// # Arguments
    /// * `columns` - Column definitions for the table
    /// * `server_state` - Reference to the server state
    /// * `window` - Current window
    /// * `cx` - GPUI context
    ///
    /// # Example
    ///
    /// Illustrative, not runnable — it names a caller's own bindings. Now
    /// that this crate has a library target its doc examples are compiled,
    /// so the fence says so.
    /// ```ignore
    /// // Create with default mode (ALL)
    /// let table = ZedisKvTable::new(columns, server_state, window, cx);
    ///
    /// // Create with custom mode
    /// let table = ZedisKvTable::new(columns, server_state, window, cx)
    ///     .mode(KvTableMode::ADD | KvTableMode::REMOVE);
    /// ```
    pub fn new(
        columns: Vec<KvTableColumn>,
        server_state: Entity<ZedisServerState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();

        // Subscribe to server events to update table data
        subscriptions.push(cx.subscribe(&server_state, |this, server_state, event, cx| {
            match event {
                // Update fetcher when data changes
                ServerEvent::ValuePaginationFinished
                | ServerEvent::ValueLoaded
                | ServerEvent::ValueAdded
                | ServerEvent::ValueUpdated => {
                    this.apply_new_fetcher(&server_state, cx);
                    // A selection is a set of row *indices*, so anything that
                    // can renumber rows invalidates it. Paging only appends,
                    // which is why it is the one event that keeps it.
                    let renumbered = !matches!(event, ServerEvent::ValuePaginationFinished);
                    if renumbered {
                        this.table_state
                            .update(cx, |state, _| state.delegate_mut().clear_selection());
                    }
                    if this.sync_columns_dirty(cx) || this.columns_dirty {
                        let fit_width = this.table_width.get().unwrap_or(this.last_fit_width);
                        this.rebuild_delegate_columns(fit_width, cx);
                    }
                    // The open editor is addressed by row index too: a reload,
                    // a pop or a filter can put another element behind it, and
                    // Update would then write to that one.
                    if renumbered {
                        this.close_editor_if_row_moved();
                    }
                    cx.notify();
                }
                // Read-only was toggled from the status bar — recompute the
                // effective mode from the configured base mode so the edit /
                // add / remove affordances update live, instead of only after
                // the editor is recreated on a type switch.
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
                        // Locking mid-edit: close any in-progress row editor.
                        this.edit_row = None;
                        this.editor_form = None;
                        cx.notify();
                    }
                }
                // Clear search when key selection changes
                ServerEvent::KeySelected(key) => {
                    if this.current_key.as_ref() != Some(key) {
                        this.current_key = Some(key.clone());
                        this.multi_select_mode = false;
                    }
                    this.edit_row = None;
                    this.key_changed = Some(true);
                    // Another key's rows are fetched unfiltered.
                    this.applied_keyword = SharedString::default();
                    let has_payload = server_state
                        .read(cx)
                        .value()
                        .is_some_and(|value| !value.is_pending_first_load());
                    if has_payload {
                        this.apply_new_fetcher(&server_state, cx);
                    }
                    this.table_state
                        .update(cx, |state, _| state.delegate_mut().clear_selection());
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
            }
        }));

        let global_state = cx.global::<ZedisGlobalStore>().state();
        subscriptions.push(cx.subscribe(&global_state, |this, _, event, cx| {
            if let GlobalEvent::RowDensityChanged(density) = event {
                let density = *density;
                this.table_state.update(cx, |state, cx| {
                    state.delegate_mut().set_row_density(density);
                    cx.notify();
                });
                cx.notify();
            }
        }));

        // Initialize keyword search input field
        let keyword_state = cx.new(|cx| InputState::new(window, cx).clean_on_escape());
        let mut placeholders = Placeholders::new(cx);
        placeholders.add(&keyword_state, |cx| i18n_common(cx, "keyword_placeholder"), window, cx);

        // Enter filters. Emptying the box after a filter ran — its ×,
        // Escape, or deleting to empty — shows every row again, which only
        // Enter in the empty box used to (#194).
        subscriptions.push(cx.subscribe(&keyword_state, |this, input, event, cx| match event {
            InputEvent::PressEnter { .. } => this.handle_filter(cx),
            InputEvent::Change
                if clearing_an_applied_filter(input.read(cx).value().as_ref(), this.applied_keyword.as_ref()) =>
            {
                this.handle_filter(cx)
            }
            _ => {}
        }));

        let readonly = server_state.read(cx).readonly();

        // Default to ALL, projected through the capability matrix.
        let mode = Self::effective_mode(KvTableMode::ALL, readonly);

        // Initialize table data and state
        let current_key = server_state.read(cx).key();
        let fetcher = Arc::new(Self::new_values(server_state.clone(), cx));
        let done = fetcher.is_done();
        let items_count = fetcher.rows_count();
        let total_count = fetcher.count();
        let last_fit_width = Self::estimated_width(window, cx);
        let delegate_columns = Self::new_columns(&columns, fetcher.as_ref(), false, last_fit_width);
        let delegate = ZedisKvDelegate::new_with_fetcher_cols(
            delegate_columns.columns,
            delegate_columns.fetcher_cols,
            fetcher.clone(),
            window,
            cx,
        );

        let table_state = cx.new(|cx| TableState::new(delegate, window, cx));
        // The row menu's Open and Delete come back here (#217).
        let table = cx.entity().downgrade();
        table_state.update(cx, |state, _| {
            state.delegate_mut().on_row_action(Rc::new(move |action, window, cx| {
                let _ = table.update(cx, |table, cx| table.run_row_action(action, window, cx));
            }));
        });

        // Subscribe to row selection events (mode check will be done in handler)
        subscriptions.push(cx.subscribe(&table_state, |this, _, event, cx| match event {
            TableEvent::SelectRow(row_ix) => {
                this.handle_select_row(*row_ix, cx);
            }
            TableEvent::ClearSelection => {
                this.edit_row = None;
            }
            // A border dragged by hand: these widths are the user's now.
            TableEvent::ColumnWidthsChanged(_) => {
                this.columns_sized_by_hand = true;
            }
            _ => {}
        }));

        // The tree behind the entry panel's JSON preview. No JSONPath bar
        // lives there, so its row menu offers no Query.
        let json_tree = cx.new(|cx| ZedisJsonTree::new(server_state.clone(), cx).without_query());
        subscriptions.push(cx.subscribe(&json_tree, |this, _, event, cx| match event {
            JsonTreeEvent::DocEdited(text) => this.apply_tree_edit(text.clone(), cx),
            JsonTreeEvent::QueryPath(_) => {}
        }));

        // Nothing renders these — `reset_edit_state` clears them and focuses
        // the first, and the visible cell editor is the `ZedisForm` built in
        // `render_edit_form`. They stay plain `InputState`s for that reason;
        // the code-editor options they used to carry never reached a frame.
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
            edit_element_id: None,
            edit_element_view_as: DecodeFormat::Auto,
            element_view_as_select,
            element_view_as_dirty: false,
            preview: PreviewMode::Decoded,
            json_tree,
            json_tree_stale: true,
            preview_editor: None,
            preview_editor_text: SharedString::default(),
            preview_editor_reverting: false,
            preview_editor_soft_wrap: true,
            preview_editor_json_highlight: true,
            values_modified: false,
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
            fetcher,
            server_state,
            columns,
            editor_form: None,
            action_button_factory: None,
            more_menu_factory: None,
            list_push_mode_state: cx.new(|_cx| 0),
            _subscriptions: subscriptions,
        }
    }

    /// Sets a factory closure that produces extra action buttons for the footer each render.
    /// Call this from the component that owns this table (e.g. ZedisStreamEditor)
    /// to inject custom buttons whose click handlers reference the owner's entity context.
    pub fn set_action_button_factory(&mut self, factory: ZedisKvTableActionButtonFactory) {
        self.action_button_factory = Some(factory);
    }

    /// Sets a factory closure that produces secondary overflow menu items (`...`) for the footer.
    pub fn set_more_menu_factory(&mut self, factory: ZedisKvTableMoreMenuFactory) {
        self.more_menu_factory = Some(factory);
    }

    /// Sets the keyword search input to `keyword` and runs the filter immediately.
    pub fn apply_filter(&mut self, keyword: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.keyword_state.update(cx, |input, cx| {
            input.set_value(keyword, window, cx);
        });
        self.handle_filter(cx);
    }

    /// Sets the operation mode for the table.
    ///
    /// This method allows you to customize which operations are available:
    /// - `KvTableMode::ALL` - All operations (add, update, remove, filter)
    /// - `KvTableMode::ADD | KvTableMode::REMOVE` - Only add and remove
    /// - `KvTableMode::FILTER` - Only filtering, no modifications
    /// - `KvTableMode::empty()` - Read-only mode
    ///
    /// # Note
    /// If the server state is readonly, the mode will be forced to `empty()` regardless
    /// of the provided mode.
    ///
    /// # Example
    ///
    /// Illustrative, not runnable — see [`Self::new`].
    /// ```ignore
    /// let table = ZedisKvTable::new(columns, server_state, window, cx)
    ///     .mode(KvTableMode::ADD | KvTableMode::REMOVE | KvTableMode::FILTER);
    /// ```
    pub fn mode(mut self, mode: KvTableMode) -> Self {
        // Remember the intended mode so a later read-only toggle can restore it.
        self.base_mode = mode;
        self.mode = Self::effective_mode(mode, self.readonly);
        if !self.can_batch_select() && self.multi_select_mode {
            self.multi_select_mode = false;
            self.columns_dirty = true;
        }
        self
    }

    /// Whether this table supports batch selection and removal: the type must
    /// support batch delete, and the connection/mode must allow deleting.
    pub(super) fn can_batch_select(&self) -> bool {
        self.fetcher.supports_batch_remove() && self.mode.contains(KvTableMode::REMOVE)
    }

    /// Whether the multi-select checkbox column should be visible in the table.
    fn shows_select_column(&self, cx: &App) -> bool {
        self.can_batch_select() && (self.multi_select_mode || self.table_state.read(cx).delegate().selected_count() > 0)
    }

    /// Desired 1-based fetcher column indices of the visible data columns.
    fn visible_fetcher_cols(&self) -> Vec<usize> {
        (1..=self.columns.len())
            .filter(|&col_ix| self.fetcher.is_table_column_visible(col_ix))
            .collect()
    }

    /// Marks `columns_dirty` if the delegate's visible columns or select
    /// column no longer match the current fetcher/mode/multi-select state.
    fn sync_columns_dirty(&mut self, cx: &App) -> bool {
        let want_select = self.shows_select_column(cx);
        let want_visible = self.visible_fetcher_cols();
        let delegate = self.table_state.read(cx).delegate();
        let mismatch = delegate.has_select_column() != want_select || delegate.visible_fetcher_cols() != want_visible;
        if mismatch {
            self.columns_dirty = true;
        }
        mismatch
    }

    /// Rebuilds and refits delegate columns immediately using `fit_width`.
    fn rebuild_delegate_columns(&mut self, fit_width: Pixels, cx: &mut Context<Self>) {
        let show_select = self.shows_select_column(cx);
        let delegate_columns = Self::new_columns(&self.columns, self.fetcher.as_ref(), show_select, fit_width);
        self.table_state.update(cx, |state, cx| {
            state
                .delegate_mut()
                .set_columns_with_fetcher_cols(delegate_columns.columns, delegate_columns.fetcher_cols);
            state.refresh(cx);
        });
    }

    /// Whether the multi-select checkbox column is currently open.
    #[cfg(test)]
    pub(crate) fn multi_select_mode_for_test(&self) -> bool {
        self.multi_select_mode
    }

    /// Number of logical columns retained for add/edit forms and CSV export.
    #[cfg(test)]
    pub(crate) fn columns_len_for_test(&self) -> usize {
        self.columns.len()
    }

    /// Read-only access to the table delegate for tests in sibling modules.
    #[cfg(test)]
    pub(crate) fn delegate_for_test<'a>(&'a self, cx: &'a App) -> &'a ZedisKvDelegate<T> {
        self.table_state.read(cx).delegate()
    }

    /// Whether the table viewport or its container holds keyboard focus.
    fn table_has_focus(&self, window: &Window, cx: &App) -> bool {
        self.table_state.focus_handle(cx).is_focused(window) || self.focus_handle.is_focused(window)
    }

    /// Closes the entry panel (when open) and restores focus to the table
    /// without altering the vertical scroll offset.
    fn close_entry_panel_and_restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            cx.propagate();
            return;
        }
        let table_focus = self.table_state.focus_handle(cx);
        if self.edit_row.is_some() {
            self.edit_row = None;
            table_focus.focus(window, cx);
            cx.notify();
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

    /// Handles `KvTable`-scoped navigation, row open, batch checkbox toggle, and escape.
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
                self.handle_select_row(row_ix, cx);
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

    /// Replaces the fetcher from `server_state`, refreshing column schema if dynamic.
    fn apply_new_fetcher(&mut self, server_state: &Entity<ZedisServerState>, cx: &mut Context<Self>) {
        let fetcher = Arc::new(Self::new_values(server_state.clone(), cx));
        self.fetcher = fetcher.clone();
        self.loading = false;
        self.done = fetcher.is_done();
        self.items_count = fetcher.rows_count();
        self.total_count = fetcher.count();

        // Check if columns changed (e.g., Stream with new fields)
        if let Some(new_columns) = fetcher.columns(cx) {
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
            state.delegate_mut().set_fetcher(fetcher);
            cx.notify();
        });
    }
}

impl<T: ZedisKvFetcher> Render for ZedisKvTable<T> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.placeholders.follow(window, cx);

        // The panel has just closed — by Cancel, Escape, a save, the row
        // going away — and it held the focus: hand it to the table. Only
        // then: a panel that closes because another key was opened must not
        // pull the caret out of the key filter the user is typing in.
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

        // The cells draw their hover button on the row's colour, and only
        // the table's state knows which row it paints as selected.
        let open_row = self
            .edit_row
            .filter(|row| *row != usize::MAX)
            .or_else(|| self.table_state.read(cx).selected_row());
        let inspector_open = self.edit_row.is_some();
        let row_menu = self.row_menu(cx);
        self.table_state.update(cx, |state, _| {
            let delegate = state.delegate_mut();
            delegate.set_open_row(open_row);
            delegate.set_inspector_open(inspector_open);
            delegate.set_row_menu(row_menu);
        });

        // The columns are fitted to the table's own width, as it was last
        // laid out: opening the entry panel, dragging its handle or resizing
        // the window gives the table another one, and the columns follow on
        // the next frame. Widths the user dragged are left alone.
        let table_width = self.table_width.get();
        let fit_width = table_width.unwrap_or_else(|| Self::estimated_width(window, cx));
        self.last_fit_width = fit_width;
        // Rebuild delegate columns when definitions, visibility, or multi-select changed
        let columns_changed = std::mem::take(&mut self.columns_dirty) || self.sync_columns_dirty(cx);
        if columns_changed {
            self.columns_dirty = false;
            self.columns_sized_by_hand = false;
            // Rebuild value_states for the new columns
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

        // Clear search input when key changes
        if let Some(true) = self.key_changed.take() {
            self.keyword_state.update(cx, |input, cx| {
                input.set_value(SharedString::default(), window, cx);
            });
        }

        let row_density = cx.global::<ZedisGlobalStore>().read(cx).row_density();

        // Left side: table + footer
        let left = v_flex()
            .h_full()
            .w_full()
            // Main table area
            .child(
                div()
                    .relative()
                    .flex_1()
                    .w_full()
                    .child(
                        DataTable::new(&self.table_state)
                            // Default Comfortable uses `.small()` (30px rows);
                            // Compact drops to `.xsmall()` (26px rows, 12px floor).
                            .when_else(
                                row_density == RowDensity::Compact,
                                |this| this.xsmall(),
                                |this| this.small(),
                            )
                            .bordered(false) // Table borders
                            .scrollbar_visible(true, true), // Show both scrollbars
                    )
                    // The table's width, for the columns to be fitted to.
                    .child(width_probe(self.table_width.clone(), cx.entity().downgrade(), true)),
            )
            // Footer toolbar with search and status
            .child(self.render_footer(window, cx));

        // With the entry panel open, split into user-resizable panes (width
        // persisted globally as `kv_edit_panel_width` — a display preference,
        // same policy as the key tree width). Without it, the table takes the
        // full width as before.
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
            // The pane as it was last laid out. Before the first paint —
            // the panel cannot be open that early — the app's own estimate.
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
                        // Drags fire a stream of resize events — update state per
                        // event, write the config once the drag settles. Quiet:
                        // the width repaints locally via `this.panel_width`.
                        update_app_state_and_save_quiet_debounced(cx, "save_kv_edit_panel_width", move |state, _| {
                            state.set_kv_edit_panel_width(width);
                        });
                    }))
                    .into_any_element(),
                // No room for both: the entry being edited has the pane.
                None => panel.into_any_element(),
            }
        } else {
            left.into_any_element()
        };

        // The view's width, measured where it is known: after layout. The
        // split's limits come from it, so while the panel is open a new
        // width lays the split out again on the next frame — a window made
        // narrower with the panel open is what #182 was reported from.
        let measure = width_probe(self.pane_width.clone(), cx.entity().downgrade(), panel_open);

        h_flex()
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
            .on_action(cx.listener(move |this, event: &EditorAction, window, cx| match event {
                EditorAction::Save => {
                    let Some(values) = this
                        .editor_form
                        .as_ref()
                        .and_then(|item| item.update(cx, |form, cx| form.try_get_values(cx)))
                    else {
                        return;
                    };
                    let _ = this.enhance_handle_add_or_update_value(values, window, cx);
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

/// Generates a KvTable-based editor struct and its `Render` implementation.
///
/// Each generated editor wraps a `ZedisKvTable<$values>` and renders it
/// as a full-size container. The `new()` constructor is left to be
/// implemented manually per editor.
macro_rules! define_kv_editor {
    ($editor:ident, $values:ident) => {
        pub struct $editor {
            table_state: gpui::Entity<$crate::views::ZedisKvTable<$values>>,
        }

        impl gpui::Render for $editor {
            fn render(&mut self, _window: &mut gpui::Window, _cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
                gpui::div()
                    .size_full()
                    .min_h_0()
                    .child(self.table_state.clone())
                    .into_any_element()
            }
        }
    };
}

pub(crate) use define_kv_editor;

#[cfg(test)]
mod tests {
    use super::{
        DATA_COLUMN_MIN_WIDTH, DecodeFormat, ENTRY_PANEL_MIN_WIDTH, JsonView, KeyType, PanelSplit, PreviewMode,
        TABLE_MIN_WIDTH, ZedisKvFetcher, ZedisKvTable, build_kv_add_batches, element_json_document, entry_panel_split,
        fit_columns, opening_preview, preview_modes, row_holds, tree_editable,
    };
    use crate::helpers::new_hot_keys;

    /// The table and the entry panel share the pane the table is in, not the
    /// window: the table keeps its naming column and its value wherever it
    /// is drawn at all, and the two never add up to more than the pane.
    #[test]
    fn the_entry_panel_leaves_the_table_its_columns() {
        let split = |pane, saved| entry_panel_split(pane, saved).expect("room for both");
        // A wide pane: the panel opens at half, the handle stops where the
        // table would lose its columns.
        assert_eq!(
            split(1200., None),
            PanelSplit {
                panel: 600.,
                panel_min: ENTRY_PANEL_MIN_WIDTH,
                panel_max: 880.,
            }
        );
        // The pane of the default window (649): half of the *window* was 600
        // here and left the table 49.
        assert_eq!(split(649., None).panel, 324.5);
        // A width dragged on a wide window does not take the table's share
        // on a narrow one — and is not forgotten either: it is only clamped.
        assert_eq!(split(649., Some(600.)).panel, 329.);
        assert_eq!(split(1200., Some(600.)).panel, 600.);
        assert_eq!(split(1200., Some(200.)).panel, ENTRY_PANEL_MIN_WIDTH);

        // The narrowest pane with room for both: each at its minimum.
        let least = ENTRY_PANEL_MIN_WIDTH + TABLE_MIN_WIDTH;
        assert_eq!(split(least, Some(600.)).panel, ENTRY_PANEL_MIN_WIDTH);
        // Narrower than that, the panel is shown alone — a table of 258
        // beside it (the pane of the smallest window) cut the value off.
        assert_eq!(entry_panel_split(least - 1., None), None);
        assert_eq!(entry_panel_split(578., None), None);

        for pane in [640., 649., 900., 1200., 2400.] {
            for saved in [None, Some(100.), Some(600.), Some(5000.)] {
                let split = split(pane, saved);
                assert!(
                    split.panel_min <= split.panel && split.panel <= split.panel_max,
                    "{pane} {saved:?}"
                );
                assert!(
                    split.panel_max + TABLE_MIN_WIDTH <= pane + 0.01,
                    "{pane} {saved:?}: {split:?}"
                );
            }
        }
    }

    /// The columns follow the table's own width, and in a narrow one the
    /// value stays in view: 320 beside the entry panel used to be the tick
    /// box, the row number, a 200px Field and 16px of the value (#182).
    #[test]
    fn a_narrow_table_keeps_its_value_in_view() {
        let widths = |columns: Vec<KvTableColumn>, table: f32| -> Vec<f32> {
            fit_columns(with_leading_columns(columns, true), table)
                .iter()
                .map(|column| column.width.expect("every column is given a width"))
                .collect()
        };
        let hash = || {
            vec![
                KvTableColumn::new("field", Some(200.)),
                KvTableColumn::new_flex("value"),
            ]
        };

        // Room for everything: Field keeps its width, the value has the rest.
        assert_eq!(widths(hash(), 700.), vec![32., 72., 200., 381.]);
        // Beside the entry panel, at the table's narrowest: both in view,
        // and nothing to scroll for.
        let beside_panel = widths(hash(), TABLE_MIN_WIDTH);
        assert_eq!(beside_panel, vec![32., 72., DATA_COLUMN_MIN_WIDTH, 105.]);
        assert!(beside_panel.iter().sum::<f32>() <= TABLE_MIN_WIDTH);
        // In between, the value is the wider of the two: 200px of Field in
        // a table of 414 would leave it 91.
        let between = widths(hash(), 414.);
        assert!(
            (between[2] - 120.).abs() < 0.01 && (between[3] - 175.).abs() < 0.01,
            "{between:?}"
        );

        // A column after the value — the field TTL — does not take its place:
        // it is the one that scrolls out of view.
        let with_ttl = || {
            let mut columns = hash();
            columns.push(KvTableColumn::new("ttl", Some(90.)));
            columns
        };
        assert_eq!(
            widths(with_ttl(), TABLE_MIN_WIDTH),
            vec![32., 72., DATA_COLUMN_MIN_WIDTH, DATA_COLUMN_MIN_WIDTH, 90.]
        );
        // And is in view where there is room for it: here Field at 200 used
        // to push it out.
        let fitted = widths(with_ttl(), 440.);
        assert!(fitted.iter().sum::<f32>() <= 440., "{fitted:?}");
        assert!(fitted[3] >= DATA_COLUMN_MIN_WIDTH, "{fitted:?}");

        // A sorted set has its value first, and the score after it gives way
        // the same.
        let zset = vec![
            KvTableColumn::new_flex("value"),
            KvTableColumn::new("score", Some(196.)),
        ];
        assert_eq!(
            widths(zset, TABLE_MIN_WIDTH),
            vec![32., 72., 105., DATA_COLUMN_MIN_WIDTH]
        );

        // A stream of many fields scrolls sideways rather than draw each a
        // few characters wide, and its id is not cut to make room for them.
        let mut stream = vec![KvTableColumn::new("id", Some(196.))];
        stream.extend((0..10).map(|ix| KvTableColumn::new(&format!("f{ix}"), None)));
        let fitted = widths(stream, 700.);
        assert_eq!(fitted[2], 196.);
        assert!(fitted[3..].iter().all(|width| *width == DATA_COLUMN_MIN_WIDTH));

        // Nothing to share: the widths are the ones that were asked for.
        let fixed = vec![KvTableColumn::new("a", Some(120.)), KvTableColumn::new("b", Some(80.))];
        assert_eq!(widths(fixed, 100.), vec![32., 72., 120., 80.]);
    }
    use crate::components::{KvTableColumn, with_leading_columns};
    use crate::states::{
        DataFormat, KvElement, RedisHashValue, RedisValue, RedisValueData, ServerEvent, ZedisServerState,
    };
    use crate::test_support::init_ui;
    use gpui::{App, Entity, SharedString, Window};
    use indexmap::IndexMap;

    fn opened(pairs: &[(&str, &str)]) -> IndexMap<SharedString, SharedString> {
        pairs
            .iter()
            .map(|(k, v)| (SharedString::from(k.to_string()), SharedString::from(v.to_string())))
            .collect()
    }

    #[test]
    fn an_editor_stays_only_on_the_row_it_opened_on() {
        let columns = vec![KvTableColumn::new("field", None), KvTableColumn::new_flex("value")];
        let original = opened(&[("field", "name"), ("value", "zedis")]);

        // The same field and value in the slot: nothing moved.
        let same = |ix: usize| Some(SharedString::from(["name", "zedis"][ix]));
        assert!(row_holds(&columns, &original, same));

        // A filter put another field behind the index: Update would rename
        // it away, so the editor must close.
        let other = |ix: usize| Some(SharedString::from(["age", "42"][ix]));
        assert!(!row_holds(&columns, &original, other));

        // The same field with a value changed elsewhere is not the element
        // the user started editing either.
        let changed = |ix: usize| Some(SharedString::from(["name", "other"][ix]));
        assert!(!row_holds(&columns, &original, changed));

        // A row that is gone never matches, even against empty originals.
        let empty = opened(&[("field", ""), ("value", "")]);
        assert!(!row_holds(&columns, &empty, |_| None));
    }

    #[test]
    fn json_shaped_elements_offer_a_tree_and_the_rest_do_not() {
        assert_eq!(
            preview_modes(true, true, false),
            vec![PreviewMode::Decoded, PreviewMode::Tree, PreviewMode::Hex]
        );
        assert_eq!(
            preview_modes(true, false, true),
            vec![PreviewMode::Decoded, PreviewMode::Hex]
        );
        assert_eq!(
            preview_modes(false, false, true),
            vec![PreviewMode::Hex, PreviewMode::Text]
        );
        assert_eq!(preview_modes(false, false, false), vec![PreviewMode::Hex]);
    }

    /// A row's element opens as the string editor's value does: a tree where
    /// it is JSON-shaped and Settings says tree, its text otherwise, and binary
    /// undecoded values open on Hex (with ASCII dump).
    #[test]
    fn a_json_element_opens_in_the_view_settings_names() {
        assert_eq!(opening_preview(true, true, JsonView::Tree), PreviewMode::Tree);
        assert_eq!(opening_preview(true, true, JsonView::Text), PreviewMode::Decoded);
        // No tree to open into.
        assert_eq!(opening_preview(true, false, JsonView::Tree), PreviewMode::Decoded);
        // Undecoded binary opens in Hex.
        assert_eq!(opening_preview(false, false, JsonView::Tree), PreviewMode::Hex);
    }

    #[test]
    fn only_a_json_element_gets_an_editable_tree() {
        // Stored JSON on a writable connection edits through the tree.
        assert!(tree_editable(DataFormat::Json, false, false, false));
        // ADR 8: a decoding is a read-only view, however JSON-shaped.
        assert!(!tree_editable(DataFormat::MessagePack, false, false, false));
        assert!(!tree_editable(DataFormat::Gzip, false, false, false));
        // A row being added, a read-only connection, and a fetcher that is
        // read-only on edit (streams) each keep the tree read-only.
        assert!(!tree_editable(DataFormat::Json, true, false, false));
        assert!(!tree_editable(DataFormat::Json, false, true, false));
        assert!(!tree_editable(DataFormat::Json, false, false, true));
    }

    #[test]
    fn the_tree_document_is_the_stored_json_or_the_decoding() {
        let stored = KvElement::from_text(r#"{"a":1}"#);
        assert_eq!(element_json_document(&stored, 1024), Some(serde_json::json!({"a": 1})));

        let packed = rmp_serde::to_vec(&serde_json::json!({"name": "zedis", "n": 7})).expect("msgpack");
        let decoded = KvElement::from_raw(packed);
        assert_eq!(decoded.format(), DataFormat::MessagePack);
        assert_eq!(
            element_json_document(&decoded, 1024),
            Some(serde_json::json!({"name": "zedis", "n": 7}))
        );

        // Plain text has no document, and neither does JSON whose decoding
        // was clipped: a tree must never be built from a truncated payload.
        assert_eq!(element_json_document(&KvElement::from_text("plain"), 1024), None);
    }

    #[test]
    fn build_kv_add_batches_dispatches_multiple_list_and_set_rows() {
        let mut list_data: IndexMap<SharedString, SharedString> = IndexMap::new();
        list_data.insert("position".into(), "1".into());
        list_data.insert("Value".into(), "first".into());
        list_data.insert("__extra_single_row_0".into(), "dup".into());
        list_data.insert("__extra_single_row_1".into(), "".into());
        list_data.insert("__extra_single_row_2".into(), "dup".into());

        let list_batches = build_kv_add_batches(KeyType::List, false, &["position".into(), "Value".into()], &list_data);
        assert_eq!(
            list_batches,
            vec![vec![
                SharedString::from("1"),
                SharedString::from("first"),
                SharedString::from("dup"),
                SharedString::from("dup"),
            ]]
        );

        let mut set_data: IndexMap<SharedString, SharedString> = IndexMap::new();
        set_data.insert("Value".into(), "m1".into());
        set_data.insert("__extra_single_row_0".into(), "m2".into());

        let set_batches = build_kv_add_batches(KeyType::Set, false, &["Value".into()], &set_data);
        assert_eq!(
            set_batches,
            vec![vec![SharedString::from("m1")], vec![SharedString::from("m2")]]
        );
    }

    #[test]
    fn build_kv_add_batches_dispatches_multiple_zset_and_hash_rows() {
        let mut zset_data: IndexMap<SharedString, SharedString> = IndexMap::new();
        zset_data.insert("Value".into(), "m1".into());
        zset_data.insert("Score".into(), "1".into());
        zset_data.insert("m2".into(), "2.5".into());
        zset_data.insert("m3".into(), "".into());

        let zset_batches = build_kv_add_batches(KeyType::Zset, false, &["Value".into(), "Score".into()], &zset_data);
        assert_eq!(
            zset_batches,
            vec![
                vec![SharedString::from("m1"), SharedString::from("1")],
                vec![SharedString::from("m2"), SharedString::from("2.5")],
                vec![SharedString::from("m3"), SharedString::from("0")],
            ]
        );

        let mut hash_data: IndexMap<SharedString, SharedString> = IndexMap::new();
        hash_data.insert("Field".into(), "f1".into());
        hash_data.insert("Value".into(), "v1".into());
        hash_data.insert("TTL".into(), "60".into());
        hash_data.insert("f2".into(), "v2".into());

        let hash_batches = build_kv_add_batches(
            KeyType::Hash,
            false,
            &["Field".into(), "Value".into(), "TTL".into()],
            &hash_data,
        );
        assert_eq!(
            hash_batches,
            vec![
                vec![
                    SharedString::from("f1"),
                    SharedString::from("v1"),
                    SharedString::from("60"),
                ],
                vec![
                    SharedString::from("f2"),
                    SharedString::from("v2"),
                    SharedString::from("60"),
                ],
            ]
        );
    }

    struct BinarySampleFetcher {
        rows: Vec<(KvElement, KvElement)>,
    }

    impl ZedisKvFetcher for BinarySampleFetcher {
        fn key_type(&self) -> KeyType {
            KeyType::Hash
        }
        fn get(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
            self.element(row_ix, col_ix).map(|el| el.text().clone())
        }
        fn get_edit(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
            self.element(row_ix, col_ix).map(|el| el.edit_text())
        }
        fn element(&self, row_ix: usize, col_ix: usize) -> Option<KvElement> {
            let (field, value) = self.rows.get(row_ix)?;
            match col_ix {
                1 => Some(field.clone()),
                2 => Some(value.clone()),
                _ => None,
            }
        }
        fn count(&self) -> usize {
            self.rows.len()
        }
        fn rows_count(&self) -> usize {
            self.rows.len()
        }
        fn is_done(&self) -> bool {
            true
        }
        fn load_more(&self, _window: &mut gpui::Window, _cx: &mut gpui::App) {}
        fn remove(&self, _index: usize, _cx: &mut gpui::App) {}
        fn filter(&self, _keyword: SharedString, _cx: &mut gpui::App) {}
        fn handle_add_value(&self, _values: Vec<SharedString>, _window: &mut gpui::Window, _cx: &mut gpui::App) {}
        fn new(
            _server_state: gpui::Entity<crate::states::ZedisServerState>,
            _value: crate::states::RedisValue,
        ) -> Self {
            let mut raw = vec![0x00, 0x0f, 0xfc, 0x07];
            raw.extend_from_slice(b"EV-H606");
            raw.extend_from_slice(&[0xf7, 0x28]);
            raw.extend_from_slice("温度".as_bytes());
            Self {
                rows: vec![(KvElement::from_text("device:1"), KvElement::from_raw(raw))],
            }
        }
    }

    #[gpui::test]
    fn binary_element_preview_shows_hex_ascii_dump_and_readable_text_tab(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext, px, size};
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt;

        crate::test_support::init_ui(cx);
        let server_state = cx.new(|_| crate::states::ZedisServerState::default());
        let mut table_view = None;
        let handle = cx.open_window(size(px(1200.), px(700.)), |window, cx| {
            let columns = vec![
                KvTableColumn::new("Field", Some(160.)),
                KvTableColumn::new_flex("Value"),
            ];
            let table =
                cx.new(|cx| ZedisKvTable::<BinarySampleFetcher>::new(columns, server_state.clone(), window, cx));
            table_view = Some(table.clone());
            Root::new(table, window, cx)
        });
        let table = table_view.expect("table view should open");

        table.update(cx, |table, cx| table.handle_select_row(0, cx));
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("window is open");

        table.read_with(cx, |table, _| {
            assert_eq!(table.preview, PreviewMode::Hex);
            assert!(!table.preview_editor_soft_wrap);
            assert!(
                table.preview_editor_text.contains("|....EV-H"),
                "hex preview should include ASCII column: {}",
                table.preview_editor_text
            );
        });

        table.update(cx, |table, cx| table.set_preview(PreviewMode::Text, cx));
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("window is open");

        table.read_with(cx, |table, _| {
            assert_eq!(table.preview, PreviewMode::Text);
            assert!(table.preview_editor_soft_wrap);
            assert_eq!(
                table.preview_editor_text.as_ref(),
                "\\x00\\x0f\\xfc\\x07EV-H606\\xf7(温度"
            );
        });
    }

    struct ClientFilteredSampleFetcher {
        loaded_rows: usize,
        visible_rows: usize,
    }

    impl ZedisKvFetcher for ClientFilteredSampleFetcher {
        fn key_type(&self) -> KeyType {
            KeyType::List
        }
        fn get(&self, _row_ix: usize, _col_ix: usize) -> Option<SharedString> {
            None
        }
        fn element(&self, _row_ix: usize, _col_ix: usize) -> Option<KvElement> {
            None
        }
        fn count(&self) -> usize {
            self.loaded_rows
        }
        fn rows_count(&self) -> usize {
            self.visible_rows
        }
        fn loaded_count(&self) -> usize {
            self.loaded_rows
        }
        fn filters_client_side(&self) -> bool {
            true
        }
        fn is_done(&self) -> bool {
            true
        }
        fn load_more(&self, _window: &mut gpui::Window, _cx: &mut gpui::App) {}
        fn remove(&self, _index: usize, _cx: &mut gpui::App) {}
        fn filter(&self, _keyword: SharedString, _cx: &mut gpui::App) {}
        fn handle_add_value(&self, _values: Vec<SharedString>, _window: &mut gpui::Window, _cx: &mut gpui::App) {}
        fn new(
            _server_state: gpui::Entity<crate::states::ZedisServerState>,
            _value: crate::states::RedisValue,
        ) -> Self {
            Self {
                loaded_rows: 2,
                visible_rows: 0,
            }
        }
    }

    #[gpui::test]
    fn client_side_filter_with_zero_matches_keeps_loaded_count_in_toolbar(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext, px, size};
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt;
        use rust_i18n::t;

        crate::test_support::init_ui(cx);
        let server_state = cx.new(|_| crate::states::ZedisServerState::default());
        let mut table_view = None;
        let handle = cx.open_window(size(px(900.), px(500.)), |window, cx| {
            let columns = vec![KvTableColumn::new_flex("Value")];
            let table =
                cx.new(|cx| ZedisKvTable::<ClientFilteredSampleFetcher>::new(columns, server_state, window, cx));
            table_view = Some(table.clone());
            Root::new(table, window, cx)
        });
        let table = table_view.expect("table view should open");
        let expected = t!("kv_table.filter_loaded_only", count = 2, locale = "en").to_string();
        let wrong = t!("kv_table.filter_loaded_only", count = 0, locale = "en").to_string();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find(super::toolbar::KV_TABLE_LOADED_ONLY_ID).visible());
        })
        .expect("window renders");

        table.read_with(cx, |table, cx| {
            assert_eq!(table.items_count, 0);
            assert_eq!(table.fetcher.loaded_count(), 2);
            let actual = table.filter_loaded_only_label(cx);
            assert_eq!(actual.as_ref(), expected.as_str());
            assert_ne!(actual.as_ref(), wrong.as_str());
        });
    }

    struct VectorElementFetcher {
        rows: Vec<(KvElement, KvElement)>,
    }

    impl ZedisKvFetcher for VectorElementFetcher {
        fn key_type(&self) -> KeyType {
            KeyType::Hash
        }
        fn get(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
            self.element(row_ix, col_ix).map(|el| el.text().clone())
        }
        fn get_edit(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
            self.element(row_ix, col_ix).map(|el| el.edit_text())
        }
        fn element(&self, row_ix: usize, col_ix: usize) -> Option<KvElement> {
            let (field, value) = self.rows.get(row_ix)?;
            match col_ix {
                1 => Some(field.clone()),
                2 => Some(value.clone()),
                _ => None,
            }
        }
        fn count(&self) -> usize {
            self.rows.len()
        }
        fn rows_count(&self) -> usize {
            self.rows.len()
        }
        fn is_done(&self) -> bool {
            true
        }
        fn load_more(&self, _window: &mut gpui::Window, _cx: &mut gpui::App) {}
        fn remove(&self, _index: usize, _cx: &mut gpui::App) {}
        fn filter(&self, _keyword: SharedString, _cx: &mut gpui::App) {}
        fn handle_add_value(&self, _values: Vec<SharedString>, _window: &mut gpui::Window, _cx: &mut gpui::App) {}
        fn new(
            _server_state: gpui::Entity<crate::states::ZedisServerState>,
            _value: crate::states::RedisValue,
        ) -> Self {
            let mut vec_bytes = Vec::new();
            vec_bytes.extend_from_slice(&3.0_f32.to_le_bytes());
            vec_bytes.extend_from_slice(&4.0_f32.to_le_bytes());
            Self {
                rows: vec![
                    (KvElement::from_text("emb"), KvElement::from_raw(vec_bytes)),
                    (KvElement::from_text("plain"), KvElement::from_text("hello")),
                ],
            }
        }
    }

    #[gpui::test]
    fn kv_element_detail_panel_supports_view_as_and_errors(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext, px, size};
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt;

        crate::test_support::init_ui(cx);
        let server_state = cx.new(|_| crate::states::ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("hash:vec".into(), cx));
        cx.run_until_parked();

        let mut table_view = None;
        let handle = cx.open_window(size(px(1200.), px(700.)), |window, cx| {
            let columns = vec![
                KvTableColumn::new("Field", Some(160.)),
                KvTableColumn::new_flex("Value"),
            ];
            let table =
                cx.new(|cx| ZedisKvTable::<VectorElementFetcher>::new(columns, server_state.clone(), window, cx));
            table_view = Some(table.clone());
            Root::new(table, window, cx)
        });
        let table = table_view.expect("table opens");

        // Open row 0 ("emb") and test decode failure -> keeps Hex dump + shows error.
        table.update(cx, |table, cx| table.handle_select_row(0, cx));
        table.update(cx, |table, cx| table.set_element_view_as(DecodeFormat::Json, cx));
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("render error");
        table.read_with(cx, |table, _| {
            assert_eq!(table.preview, PreviewMode::Hex);
            assert!(
                table
                    .edit_element_detail
                    .as_ref()
                    .and_then(|d| d.view_as_error.as_ref())
                    .is_some()
            );
        });

        // Switch to Float32Le -> clears error, shows vector stats + formatted numeric output.
        table.update(cx, |table, cx| table.set_element_view_as(DecodeFormat::Float32Le, cx));
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("render vector");
        table.read_with(cx, |table, _| {
            assert_eq!(table.preview, PreviewMode::Decoded);
            assert_eq!(table.preview_editor_text.as_ref(), "[3, 4]");
            let detail = table.edit_element_detail.as_ref().expect("detail");
            assert!(detail.view_as_error.is_none());
            assert_eq!(detail.vector_stats.expect("stats").dimensions, 2);
        });

        // Switch to row 1 ("plain") then back to row 0 ("emb") -> Float32Le persists in session!
        table.update(cx, |table, cx| table.handle_select_row(1, cx));
        table.read_with(cx, |table, _| {
            assert_eq!(table.edit_element_view_as, DecodeFormat::Auto);
        });
        table.update(cx, |table, cx| table.handle_select_row(0, cx));
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("render restored element");
        table.read_with(cx, |table, _| {
            assert_eq!(table.edit_element_view_as, DecodeFormat::Float32Le);
            assert_eq!(table.preview_editor_text.as_ref(), "[3, 4]");
        });
    }

    struct DynamicHashSampleFetcher {
        rows: Vec<(KvElement, KvElement)>,
    }

    impl ZedisKvFetcher for DynamicHashSampleFetcher {
        fn key_type(&self) -> KeyType {
            KeyType::Hash
        }
        fn get(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
            self.element(row_ix, col_ix).map(|el| el.text().clone())
        }
        fn element(&self, row_ix: usize, col_ix: usize) -> Option<KvElement> {
            let (field, value) = self.rows.get(row_ix)?;
            match col_ix {
                1 => Some(field.clone()),
                2 => Some(value.clone()),
                _ => None,
            }
        }
        fn count(&self) -> usize {
            self.rows.len()
        }
        fn rows_count(&self) -> usize {
            self.rows.len()
        }
        fn is_done(&self) -> bool {
            true
        }
        fn load_more(&self, _window: &mut Window, _cx: &mut App) {}
        fn remove(&self, _index: usize, _cx: &mut App) {}
        fn filter(&self, _keyword: SharedString, _cx: &mut App) {}
        fn handle_add_value(&self, _values: Vec<SharedString>, _window: &mut Window, _cx: &mut App) {}
        fn new(_server_state: Entity<ZedisServerState>, value: RedisValue) -> Self {
            let rows = value.hash_value().map(|hash| hash.values.clone()).unwrap_or_default();
            Self { rows }
        }
    }

    #[gpui::test]
    fn kv_table_updates_hoisted_format_on_load_and_pagination(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext, Role, px, size};
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt;
        use std::sync::Arc;

        init_ui(cx);
        let msgpack = |val: serde_json::Value| KvElement::from_raw(rmp_serde::to_vec(&val).expect("serialize msgpack"));
        let hash_value = |rows: Vec<(KvElement, KvElement)>| RedisValue {
            key_type: KeyType::Hash,
            data: Some(RedisValueData::Hash(Arc::new(RedisHashValue {
                size: rows.len(),
                done: true,
                values: rows,
                ..Default::default()
            }))),
            ..Default::default()
        };

        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, _| {
            state.show_value_for_test(hash_value(vec![
                (KvElement::from_text("f1"), msgpack(serde_json::json!({"a": 1}))),
                (KvElement::from_text("f2"), msgpack(serde_json::json!({"b": 2}))),
            ]));
        });

        let mut table_view = None;
        let handle = cx.open_window(size(px(900.), px(500.)), |window, cx| {
            let columns = vec![
                KvTableColumn::new("Field", Some(160.)),
                KvTableColumn::new_flex("Value"),
                KvTableColumn::new("TTL", Some(90.)),
            ];
            let table =
                cx.new(|cx| ZedisKvTable::<DynamicHashSampleFetcher>::new(columns, server_state.clone(), window, cx));
            table_view = Some(table.clone());
            Root::new(table, window, cx)
        });
        let table = table_view.expect("table view should open");

        // Page 1: homogeneous MessagePack hoists to Value header (col 2: #, Field, Value, TTL -> col 2).
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let value_header_labels: Vec<Option<String>> = window
                .within(("col-header", 2usize))
                .find_all_by_role(Role::Label)
                .into_iter()
                .map(|snap| snap.value().map(str::to_string))
                .collect();
            assert_eq!(
                value_header_labels,
                vec![Some("Value".to_string()), Some("messagepack".to_string())]
            );
            let ttl_header_labels: Vec<Option<String>> = window
                .within(("col-header", 3usize))
                .find_all_by_role(Role::Label)
                .into_iter()
                .map(|snap| snap.value().map(str::to_string))
                .collect();
            assert_eq!(ttl_header_labels, vec![Some("TTL".to_string())]);
            let row0_labels: Vec<Option<String>> = window
                .within(("row", 0usize))
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|snap| snap.value().map(str::to_string).map(Some))
                .collect();
            assert!(!row0_labels.contains(&Some("messagepack".to_string())));
        })
        .expect("window renders");

        table.read_with(cx, |table, cx| {
            let delegate = table.table_state.read(cx).delegate();
            assert_eq!(delegate.uniform_format(1), None);
            assert_eq!(delegate.uniform_format(2), Some(DataFormat::MessagePack));
            assert_eq!(delegate.uniform_format(3), None);
        });

        // Page 2 appends a plain Text row -> uniform format drops from header and moves back to cell.
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(hash_value(vec![
                (KvElement::from_text("f1"), msgpack(serde_json::json!({"a": 1}))),
                (KvElement::from_text("f2"), msgpack(serde_json::json!({"b": 2}))),
                (KvElement::from_text("f3"), KvElement::from_text("plain")),
            ]));
            cx.emit(ServerEvent::ValuePaginationFinished);
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let value_header_labels: Vec<Option<String>> = window
                .within(("col-header", 2usize))
                .find_all_by_role(Role::Label)
                .into_iter()
                .map(|snap| snap.value().map(str::to_string))
                .collect();
            assert_eq!(value_header_labels, vec![Some("Value".to_string())]);
            let row0_labels: Vec<String> = window
                .within(("row", 0usize))
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|snap| snap.value().map(str::to_string))
                .collect();
            assert!(row0_labels.contains(&"messagepack".to_string()));
            let row2_labels: Vec<String> = window
                .within(("row", 2usize))
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|snap| snap.value().map(str::to_string))
                .collect();
            assert!(!row2_labels.contains(&"messagepack".to_string()));
        })
        .expect("window renders after pagination");
    }

    struct BatchSampleFetcher {
        rows: Vec<(KvElement, KvElement)>,
    }

    impl ZedisKvFetcher for BatchSampleFetcher {
        fn key_type(&self) -> KeyType {
            KeyType::Hash
        }
        fn get(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
            self.element(row_ix, col_ix).map(|el| el.text().clone())
        }
        fn element(&self, row_ix: usize, col_ix: usize) -> Option<KvElement> {
            let (field, value) = self.rows.get(row_ix)?;
            match col_ix {
                1 => Some(field.clone()),
                2 => Some(value.clone()),
                _ => None,
            }
        }
        fn count(&self) -> usize {
            self.rows.len()
        }
        fn rows_count(&self) -> usize {
            self.rows.len()
        }
        fn is_done(&self) -> bool {
            true
        }
        fn supports_batch_remove(&self) -> bool {
            true
        }
        fn load_more(&self, _window: &mut Window, _cx: &mut App) {}
        fn remove(&self, _index: usize, _cx: &mut App) {}
        fn filter(&self, _keyword: SharedString, _cx: &mut App) {}
        fn handle_add_value(&self, _values: Vec<SharedString>, _window: &mut Window, _cx: &mut App) {}
        fn new(_server_state: Entity<ZedisServerState>, value: RedisValue) -> Self {
            let rows = value.hash_value().map(|hash| hash.values.clone()).unwrap_or_default();
            Self { rows }
        }
    }

    #[gpui::test]
    fn kv_table_multi_select_toggle_controls_checkbox_column_and_resets_on_key_switch(cx: &mut gpui::TestAppContext) {
        use super::KvTableMode;
        use gpui::{AppContext, px, size};
        use gpui_kit::component::Root;
        use gpui_kit::component::table::TableDelegate;
        use gpui_kit::test::TestWindowExt;
        use std::sync::Arc;

        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("hash:a".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, _| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::Hash,
                data: Some(RedisValueData::Hash(Arc::new(RedisHashValue {
                    size: 2,
                    done: true,
                    values: vec![
                        (KvElement::from_text("f1"), KvElement::from_text("v1")),
                        (KvElement::from_text("f2"), KvElement::from_text("v2")),
                    ],
                    ..Default::default()
                }))),
                ..Default::default()
            });
        });

        let mut table_view = None;
        let handle = cx.open_window(size(px(900.), px(500.)), |window, cx| {
            let columns = vec![
                KvTableColumn::new("Field", Some(160.)),
                KvTableColumn::new_flex("Value"),
            ];
            let table = cx.new(|cx| ZedisKvTable::<BatchSampleFetcher>::new(columns, server_state.clone(), window, cx));
            table_view = Some(table.clone());
            Root::new(table, window, cx)
        });
        let table = table_view.expect("table view should open");

        // Initially checkbox column is hidden; toggle button is visible and unselected.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("kv-select-all").is_none());
            assert!(window.try_find(("kv-select", 0usize)).is_none());
            let toggle = window.find("kv-table-multi-select-toggle");
            assert!(toggle.visible());
            assert_eq!(toggle.checked(), Some(false));
            window.click("kv-table-multi-select-toggle", cx);
        })
        .expect("initial render and toggle on");

        // Toggling multi-select ON reveals the checkbox column.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("kv-table-multi-select-toggle").checked(), Some(true));
            assert!(window.find("kv-select-all").visible());
            assert!(window.find(("kv-select", 0usize)).visible());
            window.click(("kv-select", 0usize), cx);
        })
        .expect("checkbox column visible and row ticked");

        table.read_with(cx, |table, cx| {
            assert!(table.multi_select_mode_for_test());
            let delegate = table.table_state.read(cx).delegate();
            assert!(delegate.has_select_column());
            assert_eq!(delegate.columns_count(cx), 4);
            assert_eq!(delegate.selected_count(), 1);
        });

        // Clear selection while multi_select_mode is ON keeps checkbox column open.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("kv-table-remove-selected").visible());
            assert!(window.find("kv-table-clear-selection").visible());
            window.click("kv-table-clear-selection", cx);
        })
        .expect("clear selection while multi-select active");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("kv-table-clear-selection").is_none());
            assert!(window.find("kv-select-all").visible());
            window.click(("kv-select", 0usize), cx);
        })
        .expect("re-tick row 0");

        // Toggling multi-select OFF clears ticks and collapses the checkbox column.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("kv-table-multi-select-toggle", cx);
        })
        .expect("toggle multi-select off");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("kv-select-all").is_none());
            assert!(window.try_find(("kv-select", 0usize)).is_none());
            assert_eq!(window.find("kv-table-multi-select-toggle").checked(), Some(false));
        })
        .expect("checkbox column collapsed after toggle off");

        table.read_with(cx, |table, cx| {
            assert!(!table.multi_select_mode_for_test());
            let delegate = table.table_state.read(cx).delegate();
            assert!(!delegate.has_select_column());
            assert_eq!(delegate.columns_count(cx), 3);
            assert_eq!(delegate.selected_count(), 0);
        });

        // Clearing ticks via kv-table-clear-selection when !multi_select_mode also collapses checkbox column.
        table.update(cx, |table, cx| {
            table.multi_select_mode = true;
            table.columns_dirty = true;
            cx.notify();
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(("kv-select", 0usize), cx);
        })
        .expect("tick row 0");
        table.update(cx, |table, cx| {
            table.multi_select_mode = false;
            cx.notify();
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("kv-select-all").visible());
            window.click("kv-table-clear-selection", cx);
        })
        .expect("clear selection when !multi_select_mode");
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("kv-select-all").is_none());
        })
        .expect("checkbox column collapsed after clear");

        // Re-selecting the same key keeps multi_select_mode; switching to a different key resets it.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("kv-table-multi-select-toggle", cx);
        })
        .expect("toggle multi-select back on");
        server_state.update(cx, |_, cx| cx.emit(ServerEvent::KeySelected("hash:a".into())));
        cx.run_until_parked();
        table.read_with(cx, |table, _| {
            assert!(table.multi_select_mode_for_test());
        });

        server_state.update(cx, |_, cx| cx.emit(ServerEvent::KeySelected("hash:b".into())));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("kv-select-all").is_none());
            assert_eq!(window.find("kv-table-multi-select-toggle").checked(), Some(false));
        })
        .expect("reset on key switch");
        table.read_with(cx, |table, cx| {
            assert!(!table.multi_select_mode_for_test());
            assert!(!table.table_state.read(cx).delegate().has_select_column());
        });

        // A table without REMOVE mode omits the multi-select toggle entirely.
        let readonly_handle = cx.open_window(size(px(900.), px(500.)), |window, cx| {
            let columns = vec![
                KvTableColumn::new("Field", Some(160.)),
                KvTableColumn::new_flex("Value"),
            ];
            let table = cx.new(|cx| {
                ZedisKvTable::<BatchSampleFetcher>::new(columns, server_state.clone(), window, cx)
                    .mode(KvTableMode::FILTER)
            });
            Root::new(table, window, cx)
        });
        cx.update_window(readonly_handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("kv-table-multi-select-toggle").is_none());
            assert!(window.try_find("kv-select-all").is_none());
        })
        .expect("no toggle when REMOVE mode absent");
    }

    #[gpui::test]
    fn row_density_change_updates_kv_table_row_height_and_layout(cx: &mut gpui::TestAppContext) {
        use super::{RowDensity, ZedisGlobalStore};
        use gpui::{AppContext, px, size};
        use gpui_kit::base::test_support::texts;
        use gpui_kit::component::Root;
        use gpui_kit::component::table::TableDelegate;
        use gpui_kit::test::TestWindowExt;
        use std::sync::Arc;

        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("hash:density".into(), cx));
        cx.run_until_parked();
        let values: Vec<(KvElement, KvElement)> = (0..30)
            .map(|i| {
                let field = format!("f{i}");
                let val = format!("v{i}");
                (KvElement::from_text(field.as_str()), KvElement::from_text(val.as_str()))
            })
            .collect();
        server_state.update(cx, |state, _| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::Hash,
                data: Some(RedisValueData::Hash(Arc::new(RedisHashValue {
                    size: values.len(),
                    done: true,
                    values,
                    ..Default::default()
                }))),
                ..Default::default()
            });
        });

        let mut table_view = None;
        let handle = cx.open_window(size(px(900.), px(400.)), |window, cx| {
            let columns = vec![
                KvTableColumn::new("Field", Some(160.)),
                KvTableColumn::new_flex("Value"),
            ];
            let table = cx.new(|cx| ZedisKvTable::<BatchSampleFetcher>::new(columns, server_state.clone(), window, cx));
            table_view = Some(table.clone());
            Root::new(table, window, cx)
        });
        let table = table_view.expect("table view should open");

        let row_pitch = |cx: &mut gpui::TestAppContext| -> f32 {
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                let labels = texts(window);
                let top_of = |needle: &str| {
                    labels
                        .iter()
                        .find(|entry| entry.text() == needle)
                        .map(|entry| entry.bounds().top().as_f32())
                        .expect("row label painted")
                };
                top_of("f1") - top_of("f0")
            })
            .expect("window is open")
        };

        let comfortable_pitch = row_pitch(cx);
        assert!((comfortable_pitch - 30.0).abs() < 0.5, "{comfortable_pitch}");

        cx.update(|cx| {
            let store = cx.global::<ZedisGlobalStore>().clone();
            store.update(cx, |state, cx| state.apply_row_density(RowDensity::Compact, cx));
        });
        cx.run_until_parked();
        let compact_pitch = row_pitch(cx);
        assert!(
            compact_pitch < comfortable_pitch,
            "compact pitch ({compact_pitch}) must be smaller than comfortable ({comfortable_pitch})"
        );
        assert!((compact_pitch - 26.0).abs() < 0.5, "{compact_pitch}");

        table.read_with(cx, |table, cx| {
            let col_paddings = table
                .table_state
                .read(cx)
                .delegate()
                .column(1, cx)
                .paddings
                .expect("column paddings present");
            assert_eq!(col_paddings.top, px(1.));
            assert_eq!(col_paddings.bottom, px(1.));
        });
    }

    #[gpui::test]
    fn kv_table_key_context_bindings_and_filter_input_isolation(cx: &mut gpui::TestAppContext) {
        use gpui::{
            AppContext, Focusable, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput,
            Role, px, size,
        };
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt;
        use std::sync::Arc;

        init_ui(cx);
        cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("hash:keys".into(), cx));
        cx.run_until_parked();
        let values: Vec<(KvElement, KvElement)> = (0..40)
            .map(|i| {
                let field = format!("f{i:02}");
                let val = format!("val-{i:02}");
                (KvElement::from_text(field.as_str()), KvElement::from_text(val.as_str()))
            })
            .collect();
        server_state.update(cx, |state, _| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::Hash,
                data: Some(RedisValueData::Hash(Arc::new(RedisHashValue {
                    size: values.len(),
                    done: true,
                    values,
                    ..Default::default()
                }))),
                ..Default::default()
            });
        });

        let mut table_view = None;
        let handle = cx.open_window(size(px(900.), px(280.)), |window, cx| {
            let columns = vec![
                KvTableColumn::new("Field", Some(160.)),
                KvTableColumn::new_flex("Value"),
            ];
            let table = cx.new(|cx| ZedisKvTable::<BatchSampleFetcher>::new(columns, server_state.clone(), window, cx));
            table_view = Some(table.clone());
            Root::new(table, window, cx)
        });
        let table = table_view.expect("table view should open");

        // Filter Input focused: typing Space and Backspace goes strictly to the filter Input.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let kw_focus = table.read(cx).keyword_state.focus_handle(cx);
            kw_focus.focus(window, cx);
            window.render_frame(cx);
            window.input("f", cx);
            window.press("space", cx);
            window.input("0", cx);
            window.press("backspace", cx);
        })
        .expect("filter input receives Space and Backspace");
        cx.run_until_parked();
        table.read_with(cx, |table, cx| {
            assert_eq!(table.keyword_state.read(cx).value(), "f ");
            assert_eq!(table.table_state.read(cx).delegate().selected_count(), 0);
        });

        cx.update_window(handle.into(), |_, window, cx| {
            table.update(cx, |table, cx| {
                table.clear_filter(window, cx);
            });
            window.render_frame(cx);
        })
        .expect("clear filter");
        cx.run_until_parked();

        fn key(spec: &'static str) -> Keystroke {
            Keystroke::parse(spec).expect("valid keystroke")
        }

        // Down selects row and opens entry panel; Escape while entry-panel input is focused closes
        // entry panel, preserves scroll offset, and restores focus to the table; then Space toggles
        // row 0 checkbox (while table is focused) and Enter re-opens the entry panel.
        let expected_offset = px(-120.);
        cx.update_window(handle.into(), |_, window, cx| {
            let table_focus = table.read(cx).focus_handle.clone();
            table_focus.focus(window, cx);
            window.render_frame(cx);
            window.dispatch_keystroke(key("down"), cx);
        })
        .expect("down selects first row");
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            table.update(cx, |table, cx| {
                table.table_state.update(cx, |state, _| {
                    state
                        .vertical_scroll_handle
                        .0
                        .borrow()
                        .base_handle
                        .set_offset(gpui::point(px(0.), expected_offset));
                });
            });
            let inputs = window
                .within("kv-table-on-edit-overlay")
                .find_all_by_role(Role::TextInput);
            assert!(!inputs.is_empty(), "entry panel should expose an editable input");
            let pt = inputs[0].bounds().center();
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    position: pt,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    position: pt,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }),
                cx,
            );
            window.render_frame(cx);
            window.dispatch_keystroke(key("escape"), cx);
            window.render_frame(cx);
        })
        .expect("focus panel and escape");
        cx.run_until_parked();
        table.read_with(cx, |table, cx| {
            assert_eq!(table.edit_row, None);
            let ts = table.table_state.read(cx);
            assert_eq!(ts.selected_row(), Some(0));
            assert_eq!(
                ts.vertical_scroll_handle.0.borrow().base_handle.offset().y,
                expected_offset
            );
        });
        let focused = cx
            .update_window(handle.into(), |_, window, cx| {
                table.read(cx).table_state.focus_handle(cx).is_focused(window)
            })
            .expect("window is open");
        assert!(focused, "table focus should be restored after Escape");

        cx.update_window(handle.into(), |_, window, cx| {
            window.dispatch_keystroke(key("space"), cx);
            window.render_frame(cx);
        })
        .expect("space toggles checkbox on selected row");
        cx.run_until_parked();
        table.read_with(cx, |table, cx| {
            let ts = table.table_state.read(cx);
            assert_eq!(ts.delegate().selected_rows(), vec![0]);
            assert!(ts.delegate().has_select_column());
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.dispatch_keystroke(key("enter"), cx);
            window.render_frame(cx);
        })
        .expect("enter opens selected row in entry panel");
        cx.run_until_parked();
        table.read_with(cx, |table, _| {
            assert_eq!(table.edit_row, Some(0));
        });
    }

    #[gpui::test]
    fn footer_toolbar_controls_share_medium_height_with_small_nested_search(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext, px, size};
        use gpui_kit::assets::IconName;
        use gpui_kit::component::Root;
        use gpui_kit::component::button::{Button, ButtonVariants};
        use gpui_kit::test::TestWindowExt;
        use std::sync::Arc;

        init_ui(cx);
        cx.update(|cx| {
            gpui_kit::component::Theme::update(cx, |theme| {
                theme.font_size = px(crate::helpers::DEFAULT_UI_FONT_SIZE);
            });
        });
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("hash:footer".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, _| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::Hash,
                data: Some(RedisValueData::Hash(Arc::new(RedisHashValue {
                    size: 1,
                    done: true,
                    values: vec![(KvElement::from_text("f1"), KvElement::from_text("v1"))],
                    ..Default::default()
                }))),
                ..Default::default()
            });
        });

        let mut table_slot = None;
        let handle = cx.open_window(size(px(900.), px(500.)), |window, cx| {
            let columns = vec![
                KvTableColumn::new("Field", Some(160.)),
                KvTableColumn::new_flex("Value"),
            ];
            let table = cx.new(|cx| {
                let mut table = ZedisKvTable::<BatchSampleFetcher>::new(columns, server_state.clone(), window, cx);
                table.set_action_button_factory(Box::new(|_, _| {
                    vec![gpui::IntoElement::into_any_element(
                        Button::new("kv-table-test-action").ghost().icon(IconName::Info),
                    )]
                }));
                table
            });
            table_slot = Some(table.clone());
            Root::new(table, window, cx)
        });
        let table = table_slot.expect("table opened");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let add_bounds = window.find("add-value-btn").bounds();
            let kw_id = ("input", table.read(cx).keyword_state.entity_id());
            let kw_bounds = window.find(kw_id).bounds();
            let kw_h = kw_bounds.size.height.as_f32();
            assert!((kw_h - 28.0).abs() < 1.0, "keyword input expected ~28px, got {kw_h}");
            assert!(
                (kw_bounds.center().y - add_bounds.center().y).abs() < px(1.0),
                "keyword input center y {:?} should align with add-value-btn {:?}",
                kw_bounds.center().y,
                add_bounds.center().y
            );
            assert!(
                window.try_find("kv-table-export-btn").is_none(),
                "export button should live inside the overflow menu"
            );
            for id in [
                "add-value-btn",
                "kv-table-test-action",
                "kv-table-multi-select-toggle",
                "kv-table-more-btn",
            ] {
                let b = window.find(id).bounds();
                let h = b.size.height.as_f32();
                assert!((h - 28.0).abs() < 1.0, "{id} expected ~28px, got {h} ({b:?})");
                assert!(
                    (b.center().y - add_bounds.center().y).abs() < px(1.0),
                    "{id} center y {:?} should align with add-value-btn {:?}",
                    b.center().y,
                    add_bounds.center().y
                );
            }
            let search = window.find("kv-table-search-btn").bounds();
            let search_h = search.size.height.as_f32();
            assert!(
                (search_h - 21.0).abs() < 1.0,
                "nested search button expected ~21px, got {search_h}"
            );
            assert!(
                (search.center().y - add_bounds.center().y).abs() < px(1.0),
                "nested search button should share center y with sibling footer buttons"
            );

            // Enable multi-select and tick row 0 to verify selection footer controls too.
            window.click("kv-table-multi-select-toggle", cx);
        })
        .expect("footer heights match");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(("kv-select", 0usize), cx);
        })
        .expect("select row 0");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            for id in ["kv-table-remove-selected", "kv-table-clear-selection"] {
                let h = window.find(id).bounds().size.height.as_f32();
                assert!((h - 28.0).abs() < 1.0, "{id} expected ~28px, got {h}");
            }
        })
        .expect("batch footer controls match");
    }

    #[gpui::test]
    fn writable_json_entry_panel_avoids_duplicate_preview_and_preserves_tree_and_edits(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext, Role, px, size};
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt;
        use std::sync::Arc;
        use zedis_ui::ZedisFormFieldType;

        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("hash:json".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, _| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::Hash,
                data: Some(RedisValueData::Hash(Arc::new(RedisHashValue {
                    size: 2,
                    done: true,
                    values: vec![
                        (
                            KvElement::from_text("item:1"),
                            KvElement::from_text(r#"{"sku":"ABC","qty":5}"#),
                        ),
                        (
                            KvElement::from_text("item:2"),
                            KvElement::from_text(r#"{"sku":"XYZ","qty":1}"#),
                        ),
                    ],
                    ..Default::default()
                }))),
                ..Default::default()
            });
        });

        let mut table_slot = None;
        let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let columns = vec![
                KvTableColumn::new("Field", Some(160.)),
                KvTableColumn::new_flex("Value").field_type(ZedisFormFieldType::Editor),
            ];
            let table = cx.new(|cx| ZedisKvTable::<BatchSampleFetcher>::new(columns, server_state.clone(), window, cx));
            table_slot = Some(table.clone());
            Root::new(table, window, cx)
        });
        let table = table_slot.expect("table opened");

        // Open row 0 in Text mode (default).
        table.update(cx, |table, cx| table.handle_select_row(0, cx));
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            // Split table hides narrow header format tag and occluding copy overlay.
            assert!(window.try_find("kv-header-format").is_none());
            assert!(window.try_find(("copy-cell", 2usize)).is_none());
            // Inspector keeps mode switcher and copy button, with only one TextInput for Field + one Editor for Value (no duplicate preview editor).
            assert!(window.find("kv-preview-decoded").visible());
            assert!(window.find("kv-preview-tree").visible());
            assert!(window.find("kv-preview-hex").visible());
            assert!(window.find("kv-inspector-copy").visible());
            let field_inputs = window
                .within("kv-table-on-edit-overlay")
                .find_all_by_role(Role::TextInput);
            let value_editors = window
                .within("kv-table-on-edit-overlay")
                .find_all_by_role(Role::MultilineTextInput);
            assert_eq!(field_inputs.len(), 1, "expected 1 Field input, got {field_inputs:?}");
            assert_eq!(
                value_editors.len(),
                1,
                "expected 1 unified Value editor (no duplicate preview), got {value_editors:?}"
            );
            window.click("kv-inspector-copy", cx);
        })
        .expect("unified text inspector");
        cx.run_until_parked();
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("{\n  \"sku\": \"ABC\",\n  \"qty\": 5\n}".to_string())
        );
        table.read_with(cx, |table, _| {
            assert!(
                table.preview_editor.is_none(),
                "stored JSON in Text mode must not spawn a duplicate read-only preview editor"
            );
        });

        // Switch to Tree mode and back to Text; verify Tree renders on demand and Text returns to unified form.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("kv-preview-tree", cx);
        })
        .expect("switch to tree");
        cx.run_until_parked();
        table.read_with(cx, |table, _| {
            assert_eq!(table.preview, PreviewMode::Tree);
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("kv-preview-decoded", cx);
        })
        .expect("switch back to text");
        cx.run_until_parked();
        table.read_with(cx, |table, _| {
            assert_eq!(table.preview, PreviewMode::Decoded);
        });
    }
}
