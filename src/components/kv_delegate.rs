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

use super::{KvTableColumn, KvTableColumnType, select_offset};
use crate::helpers::get_mono_font_family;
use crate::states::{
    DataFormat, KeyType, KvElement, RedisValue, RowDensity, ZedisGlobalStore, ZedisServerState, i18n_common,
    i18n_kv_table,
};
use gpui::{App, ClipboardItem, Edges, Entity, Hsla, Pixels, SharedString, TextAlign, Window, prelude::*, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    h_flex,
    label::Label,
    menu::{PopupMenu, PopupMenuItem},
    notification::Notification,
    table::{Column, ColumnSort, TableDelegate, TableState},
    tag::Tag,
};
use rust_i18n::t;
use std::{cell::Cell, collections::HashSet, rc::Rc, sync::Arc};

/// Test/element ID for a uniform format badge hoisted into a column header.
const HEADER_FORMAT_CHIP_ID: &str = "kv-header-format";
/// Test/element ID for a per-cell format badge shown when formats are mixed.
const CELL_FORMAT_CHIP_ID: &str = "kv-cell-format";
/// Minimum column width (in pixels) needed to display inline header format
/// tags and hover copy buttons without truncating the header or occluding
/// cell prefixes.
const NARROW_COLUMN_THRESHOLD: f32 = 140.0;

/// What a row's right-click menu offers besides copying, mirrored from the
/// table before each render like the open row: the delegate draws the
/// menu, the table owns the modes and the capability it depends on.
#[derive(Clone, Copy, Default)]
pub struct KvRowMenu {
    /// A click on the row opens it in the entry panel.
    pub openable: bool,
    /// The panel edits the row, rather than only showing it.
    pub editable: bool,
    /// The row can be deleted.
    pub removable: bool,
    /// The row's own TTL can be set and taken away — a hash field's, on a
    /// server that has them (#225).
    pub ttl: bool,
}

/// A row-menu choice the table carries out: the delegate knows the row, the
/// table has the entry panel and the confirm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KvRowAction {
    /// Open the row in the entry panel, as a click on it does.
    Open(usize),
    /// Delete the row, once its confirm is answered.
    Remove(usize),
    /// Ask for a TTL for the row's entry and set it.
    SetTtl(usize),
    /// Take the row's TTL away.
    RemoveTtl(usize),
}

/// Where the delegate hands a [`KvRowAction`].
pub type KvRowActionHandler = Rc<dyn Fn(KvRowAction, &mut Window, &mut App)>;

/// Trait defining the data fetching and manipulation interface for Key-Value data.
/// Implementers allow the `ZedisKvDelegate` to display and edit various Redis data types (Hash, Set, List, ZSet).
pub trait ZedisKvFetcher: 'static {
    fn key_type(&self) -> KeyType {
        KeyType::Unknown
    }
    /// Retrieves a value for a specific cell in the table (display form).
    fn get(&self, row_ix: usize, col_ix: usize) -> Option<SharedString>;

    /// Retrieves a value for a specific cell in the edit form.
    ///
    /// Defaults to `get`. Override when the display format differs from the
    /// editable format (e.g. a humanized duration vs. raw seconds).
    fn get_edit(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
        self.get(row_ix, col_ix)
    }

    /// The element behind a cell — its bytes and how they decode — for the
    /// types that keep one (hash, list, set, sorted set). `None` for a
    /// derived column (a score, a TTL) and for types that do not.
    fn element(&self, _row_ix: usize, _col_ix: usize) -> Option<KvElement> {
        None
    }

    /// Returns the total count of items available.
    fn count(&self) -> usize;

    /// Returns the number of rows currently loaded.
    fn rows_count(&self) -> usize;

    /// Returns true if all data has been loaded (end of the scan).
    /// Equivalent to [`Self::is_done`]; `has_more` is its negation, so
    /// this must NOT be inverted — doing so disables scroll pagination
    /// (the table only calls `load_more` while `has_more` is true).
    fn is_eof(&self) -> bool {
        self.is_done()
    }

    /// Returns the column index used as the primary identifier (e.g., for deletion).
    fn primary_index(&self) -> usize {
        0
    }

    /// Returns true if the fetcher is finished loading data.
    fn is_done(&self) -> bool;

    /// Triggers loading more data (pagination).
    fn load_more(&self, _window: &mut Window, _cx: &mut App);

    /// Removes an item at the specified index.
    fn remove(&self, index: usize, _cx: &mut App);

    /// Whether this type can delete a whole selection in one command
    /// (`HDEL` / `SREM` / `ZREM` / `XDEL`, or the List's marker pipeline).
    /// The table only offers its checkbox column when this is true, so a
    /// type that has no batch form simply keeps the one-row-at-a-time
    /// affordance instead of pretending.
    fn supports_batch_remove(&self) -> bool {
        false
    }

    /// Removes every row in `rows` (indices into the *visible* rows) in one
    /// operation. Only called when [`Self::supports_batch_remove`] is true.
    fn remove_many(&self, _rows: &[usize], _cx: &mut App) {}

    /// Whether a row's entry can carry a TTL of its own here — a hash
    /// field's, where the server has them (`floors::HASH_FIELD_TTL`). The
    /// row menu offers Set / Remove field TTL on it (#225).
    fn supports_row_ttl(&self, _cx: &App) -> bool {
        false
    }

    /// Whether the row's entry has a TTL (asked only where
    /// [`Self::supports_row_ttl`]).
    fn row_expires(&self, _row_ix: usize) -> bool {
        false
    }

    /// Set the row's TTL in seconds, or take it away (`None`).
    fn set_row_ttl(&self, _row_ix: usize, _ttl: Option<u64>, _cx: &mut App) {}

    /// Whether form fields are required when adding/editing.
    fn fields_required(&self) -> bool {
        true
    }

    /// Whether submitted form values should include field names alongside values.
    fn include_field_names(&self) -> bool {
        false
    }

    /// Whether the edit form should support dynamic add-fields.
    fn support_add_fields(&self) -> bool {
        false
    }

    /// Returns the number of rows currently loaded in memory before any
    /// client-side filter hides non-matching entries.
    fn loaded_count(&self) -> usize {
        self.rows_count()
    }

    /// Whether [`Self::filter`] can only look at what is already loaded.
    ///
    /// True for List and Stream, and not by choice: Redis has no `LSCAN`,
    /// so those types are read by range and there is nothing server-side to
    /// match against. The table says so next to the box rather than letting
    /// the result look like a whole-key search.
    fn filters_client_side(&self) -> bool {
        false
    }

    /// Filters data based on a keyword.
    ///
    /// Filtering strategy varies by data type:
    /// - **Client-side** (List, Stream): searches already-loaded data in memory,
    ///   maintains visible item index mapping for correct row operations.
    /// - **Server-side** (Set, Hash, Zset): sends keyword to server,
    ///   resets scan cursor and loads matching results via SCAN commands.
    fn filter(&self, keyword: SharedString, _cx: &mut App);

    /// Adds values for a new row.
    fn handle_add_value(&self, _values: Vec<SharedString>, _window: &mut Window, _cx: &mut App);

    /// Adds one or more rows submitted from the entry panel in a single batch.
    /// Returns `false` when client-side validation refuses the batch so the
    /// entry panel stays open with the user's typed rows intact.
    fn handle_add_values(&self, batches: Vec<Vec<SharedString>>, window: &mut Window, cx: &mut App) -> bool {
        for batch in batches {
            self.handle_add_value(batch, window, cx);
        }
        true
    }

    /// Updates values for a specific row.
    fn handle_update_value(&self, _row_ix: usize, _values: Vec<SharedString>, _window: &mut Window, _cx: &mut App) {}

    /// Returns updated column definitions if they may change dynamically (e.g., Stream fields).
    /// Default returns `None` (columns are static).
    fn columns(&self, _cx: &App) -> Option<Vec<KvTableColumn>> {
        None
    }

    /// Whether the data column at 1-based `fetcher_col_ix` (matching
    /// [`Self::get`] / [`Self::element`]) should be displayed in the table.
    ///
    /// Hidden columns remain in `ZedisKvTable::columns` for add/edit forms
    /// and CSV export while being omitted from the `DataTable` delegate.
    fn is_table_column_visible(&self, _fetcher_col_ix: usize) -> bool {
        true
    }

    /// Whether the edit form should be readonly when viewing an existing row.
    /// When `true`, selecting a row shows values as read-only; only adding allows editing.
    fn readonly_on_edit(&self) -> bool {
        false
    }

    /// Whether this data type supports reverse sort order toggling.
    /// Only Stream returns `true` (XRANGE vs XREVRANGE).
    fn support_reverse(&self) -> bool {
        false
    }

    /// Returns the current reverse flag for this data source.
    fn current_reverse(&self) -> bool {
        false
    }

    /// Triggers a full reload with the given sort order.
    /// Called when the user clicks the sort-order toggle button.
    fn toggle_reverse(&self, _reverse: bool, _cx: &mut App) {}

    /// Factory method to create a new instance.
    fn new(server_state: Entity<ZedisServerState>, value: RedisValue) -> Self;
}

/// A Table Delegate that manages the display and editing of Key-Value pairs.
/// It bridges the UI (Table) and the Data Source (ZedisKvFetcher).
pub struct ZedisKvDelegate<T: ZedisKvFetcher> {
    /// Configuration for table columns.
    table_columns: Vec<KvTableColumn>,
    /// True 1-based fetcher column index for each entry in `table_columns`
    /// (`0` for leading `Select` / `Index` columns).
    fetcher_cols: Vec<usize>,
    /// State tracking if an async operation (like delete/load) is in progress.
    processing: Rc<Cell<bool>>,
    /// The data source provider.
    fetcher: Arc<T>,
    /// Column definitions for the UI component.
    columns: Vec<Column>,
    /// Uniform non-text element format per delegate column, recomputed when
    /// columns or the fetcher change so `render_th` and `render_td` stay O(1).
    uniform_formats: Vec<Option<DataFormat>>,
    /// Rows ticked in the multi-select column, as indices into the visible
    /// rows.
    ///
    /// Indices, not values, because that is what every fetcher's `remove`
    /// already speaks — and why the table clears this set after any change
    /// that can renumber rows (a delete, a filter, a new key). `load_more`
    /// only appends, so a selection survives paging.
    selected_rows: HashSet<usize>,
    /// Current user row-density preference mirrored from `ZedisGlobalStore`.
    row_density: RowDensity,
    /// The row the table draws as selected — the one open in the entry
    /// panel. Mirrored from the table's state before each render
    /// (`set_open_row`), which a cell cannot read while it is being drawn.
    open_row: Option<usize>,
    /// Whether the right-hand entry inspector is open (Edit or Add), mirrored
    /// from the table before each render so narrow split cells skip inline
    /// header badges and occluding hover-copy overlays.
    inspector_open: bool,
    /// What the row menu offers, mirrored the same way (`set_row_menu`).
    row_menu: KvRowMenu,
    /// Where the row menu's Open and Delete go; without one the menu only
    /// copies.
    on_row_action: Option<KvRowActionHandler>,
}

/// A column's own paddings, inside the table's. The two leading columns hold
/// a checkbox and a row number, not text to read, and are as narrow as those
/// allow — every pixel they give up is the value column's.
fn column_paddings(column_type: KvTableColumnType, row_density: RowDensity) -> Edges<Pixels> {
    let (left, right) = match column_type {
        KvTableColumnType::Select => (2., 2.),
        KvTableColumnType::Index => (2., 8.),
        KvTableColumnType::Value => (10., 10.),
    };
    let vertical = match row_density {
        RowDensity::Comfortable => 2.,
        RowDensity::Compact => 1.,
    };
    Edges {
        top: px(vertical),
        bottom: px(vertical),
        left: px(left),
        right: px(right),
    }
}

/// Builds the default 1-based fetcher column mapping for `columns` when no
/// columns were filtered out (`0` for `Select` / `Index`, `1..` for `Value`).
fn default_fetcher_cols(columns: &[KvTableColumn]) -> Vec<usize> {
    let offset = select_offset(columns);
    columns
        .iter()
        .enumerate()
        .map(|(col_ix, column)| {
            if column.column_type == KvTableColumnType::Value {
                col_ix.saturating_sub(offset)
            } else {
                0
            }
        })
        .collect()
}

/// Builds UI `Column` definitions from `KvTableColumn` metadata and fetcher sort capabilities.
fn build_ui_columns<T: ZedisKvFetcher>(
    columns: &[KvTableColumn],
    fetcher_cols: &[usize],
    fetcher: &T,
    row_density: RowDensity,
) -> Vec<Column> {
    let primary_fetcher_ix = fetcher.primary_index();
    let default_primary_ix = primary_fetcher_ix + select_offset(columns);
    let support_reverse = fetcher.support_reverse();
    let is_reverse = fetcher.current_reverse();
    columns
        .iter()
        .enumerate()
        .map(|(ix, item)| {
            let is_primary = if primary_fetcher_ix == 0 {
                ix == default_primary_ix
            } else {
                item.column_type == KvTableColumnType::Value
                    && fetcher_cols.get(ix).copied() == Some(primary_fetcher_ix)
            };
            Column::new(item.name.clone(), item.name.clone())
                .when_some(item.width, |col, width| col.width(width))
                .when(is_primary && support_reverse, |col| {
                    col.sort(if is_reverse {
                        ColumnSort::Descending
                    } else {
                        ColumnSort::Ascending
                    })
                })
                .map(|mut col| {
                    if let Some(align) = item.align {
                        col.align = align;
                    }
                    col.paddings = Some(column_paddings(item.column_type, row_density));
                    col
                })
        })
        .collect()
}

/// Computes the uniform non-text [`DataFormat`] for each delegate column.
///
/// A `Value` column gets a uniform format when `rows_count() > 0` and every
/// loaded row's `element()` resolves to the same non-text `DataFormat`.
fn compute_uniform_formats<T: ZedisKvFetcher>(
    table_columns: &[KvTableColumn],
    fetcher_cols: &[usize],
    fetcher: &T,
) -> Vec<Option<DataFormat>> {
    let rows_count = fetcher.rows_count();
    table_columns
        .iter()
        .enumerate()
        .map(|(col_ix, column)| {
            if column.column_type != KvTableColumnType::Value || rows_count == 0 {
                return None;
            }
            let fetcher_col = fetcher_cols.get(col_ix).copied().unwrap_or(0);
            let first = fetcher.element(0, fetcher_col).map(|element| element.format())?;
            if first == DataFormat::Text {
                return None;
            }
            for row_ix in 1..rows_count {
                match fetcher.element(row_ix, fetcher_col).map(|element| element.format()) {
                    Some(format) if format == first => {}
                    _ => return None,
                }
            }
            Some(first)
        })
        .collect()
}

/// Renders a compact neutral format tag for column headers or individual cells.
fn format_chip(format: DataFormat, label_id: &'static str, text_color: Hsla) -> Tag {
    Tag::secondary().small().flex_none().px_1().py_0().child(
        Label::new(format.as_str())
            .id(label_id)
            .text_xs()
            .text_color(text_color),
    )
}

impl<T: ZedisKvFetcher> ZedisKvDelegate<T> {
    /// Creates a new delegate instance with columns configuration and data fetcher.
    ///
    /// # Arguments
    /// * `columns` - Column definitions (name, width, alignment, type)
    /// * `fetcher` - Data source implementing ZedisKvFetcher trait
    /// * `window` - GPUI window context
    /// * `cx` - GPUI application context
    pub fn new(columns: Vec<KvTableColumn>, fetcher: Arc<T>, window: &mut Window, cx: &mut App) -> Self {
        let fetcher_cols = default_fetcher_cols(&columns);
        Self::new_with_fetcher_cols(columns, fetcher_cols, fetcher, window, cx)
    }

    /// Creates a delegate with an explicit 1-based fetcher column index per
    /// column (`0` for leading `Select`/`Index` columns), preserving exact
    /// column addressing when invisible columns are omitted.
    pub fn new_with_fetcher_cols(
        columns: Vec<KvTableColumn>,
        fetcher_cols: Vec<usize>,
        fetcher: Arc<T>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let row_density = cx
            .try_global::<ZedisGlobalStore>()
            .map(|store| store.read(cx).row_density())
            .unwrap_or_default();
        let ui_columns = build_ui_columns(&columns, &fetcher_cols, fetcher.as_ref(), row_density);
        let uniform_formats = compute_uniform_formats(&columns, &fetcher_cols, fetcher.as_ref());

        Self {
            table_columns: columns,
            fetcher_cols,
            columns: ui_columns,
            uniform_formats,
            fetcher,
            processing: Rc::new(Cell::new(false)),
            selected_rows: HashSet::new(),
            row_density,
            open_row: None,
            inspector_open: false,
            row_menu: KvRowMenu::default(),
            on_row_action: None,
        }
    }

    /// Updates row density and refreshes column cell paddings immediately.
    pub fn set_row_density(&mut self, density: RowDensity) {
        if self.row_density == density {
            return;
        }
        self.row_density = density;
        for (col, table_col) in self.columns.iter_mut().zip(self.table_columns.iter()) {
            col.paddings = Some(column_paddings(table_col.column_type, density));
        }
    }

    /// Toggles batch selection for `row_ix` when valid, returning whether it existed.
    pub fn toggle_row_selection(&mut self, row_ix: usize) -> bool {
        if row_ix >= self.fetcher.rows_count() {
            return false;
        }
        if !self.selected_rows.remove(&row_ix) {
            self.selected_rows.insert(row_ix);
        }
        true
    }

    /// Tell the cells which row the table draws as selected.
    pub fn set_open_row(&mut self, row: Option<usize>) {
        self.open_row = row;
    }

    /// Tell the delegate whether the right-hand entry inspector is open.
    pub fn set_inspector_open(&mut self, open: bool) {
        self.inspector_open = open;
    }

    fn suppress_inline_chrome(&self, column: &Column) -> bool {
        self.inspector_open || self.open_row.is_some() || column.width < px(NARROW_COLUMN_THRESHOLD)
    }

    /// Tell the row menu what the table lets it offer.
    pub fn set_row_menu(&mut self, menu: KvRowMenu) {
        self.row_menu = menu;
    }

    /// Hand the row menu's Open and Delete to `handler`.
    pub fn on_row_action(&mut self, handler: KvRowActionHandler) {
        self.on_row_action = Some(handler);
    }

    /// The ticked rows, ascending — the order `remove_many` is handed them.
    pub fn selected_rows(&self) -> Vec<usize> {
        let mut rows: Vec<usize> = self.selected_rows.iter().copied().collect();
        rows.sort_unstable();
        rows
    }

    pub fn selected_count(&self) -> usize {
        self.selected_rows.len()
    }

    pub fn clear_selection(&mut self) {
        self.selected_rows.clear();
    }

    /// Returns a cloned Arc reference to the current fetcher.
    pub fn fetcher(&self) -> Arc<T> {
        self.fetcher.clone()
    }

    /// Returns the uniform non-text format for delegate column `col_ix`, if any.
    pub fn uniform_format(&self, col_ix: usize) -> Option<DataFormat> {
        self.uniform_formats.get(col_ix).copied().flatten()
    }

    fn refresh_uniform_formats(&mut self) {
        self.uniform_formats = compute_uniform_formats(&self.table_columns, &self.fetcher_cols, self.fetcher.as_ref());
    }

    /// Replaces the current fetcher with a new one (e.g., when switching keys).
    /// Resets processing state to ensure clean transition.
    pub fn set_fetcher(&mut self, fetcher: Arc<T>) {
        self.fetcher = fetcher;
        self.processing = Rc::new(Cell::new(false));
        self.refresh_uniform_formats();
    }

    /// Clears the in-flight pagination guard (e.g., when loading more fails).
    pub fn clear_processing(&mut self) {
        self.processing.set(false);
    }

    /// Whether the multi-select checkbox column is currently present.
    pub fn has_select_column(&self) -> bool {
        self.select_column().is_some()
    }

    /// True 1-based fetcher column indices for the currently visible data columns.
    pub fn visible_fetcher_cols(&self) -> Vec<usize> {
        self.table_columns
            .iter()
            .zip(self.fetcher_cols.iter())
            .filter(|(column, _)| column.column_type == KvTableColumnType::Value)
            .map(|(_, &fetcher_col)| fetcher_col)
            .collect()
    }

    /// Index of the multi-select column, when the table has one.
    fn select_column(&self) -> Option<usize> {
        self.table_columns
            .iter()
            .position(|column| column.column_type == KvTableColumnType::Select)
    }

    /// Delegate column index → the index a fetcher speaks.
    ///
    /// Uses the preserved 1-based fetcher column index for each visible data
    /// column so hiding any column (trailing or intermediate) keeps `get`,
    /// `element`, `uniform_format`, and `context_menu` aligned with the fetcher.
    fn fetcher_col(&self, col_ix: usize) -> usize {
        self.fetcher_cols
            .get(col_ix)
            .copied()
            .unwrap_or_else(|| col_ix.saturating_sub(select_offset(&self.table_columns)))
    }

    /// Replaces the column definitions (e.g., when Stream fields change).
    pub fn set_columns(&mut self, columns: Vec<KvTableColumn>) {
        let fetcher_cols = default_fetcher_cols(&columns);
        self.set_columns_with_fetcher_cols(columns, fetcher_cols);
    }

    /// Replaces the column definitions alongside an explicit 1-based fetcher
    /// column mapping (`0` for leading `Select`/`Index` columns).
    pub fn set_columns_with_fetcher_cols(&mut self, columns: Vec<KvTableColumn>, fetcher_cols: Vec<usize>) {
        self.columns = build_ui_columns(&columns, &fetcher_cols, self.fetcher.as_ref(), self.row_density);
        self.table_columns = columns;
        self.fetcher_cols = fetcher_cols;
        self.refresh_uniform_formats();
    }
}

impl<T: ZedisKvFetcher + 'static> TableDelegate for ZedisKvDelegate<T> {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.fetcher.rows_count()
    }

    fn column(&self, index: usize, _: &App) -> Column {
        self.columns[index].clone()
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let column = self.column(col_ix, cx);

        // The multi-select header is a "tick every loaded row" box. It shows
        // as checked only when everything loaded is ticked, so paging in more
        // rows visibly un-checks it rather than silently claiming a selection
        // that no longer covers the table.
        let compact = self.row_density == RowDensity::Compact;
        if self.select_column() == Some(col_ix) {
            let rows = self.fetcher.rows_count();
            let all = rows > 0 && self.selected_rows.len() >= rows;
            return h_flex()
                .size_full()
                .justify_center()
                .items_center()
                .child(
                    Checkbox::new("kv-select-all")
                        .when(compact, |this| this.small())
                        .checked(all)
                        .on_click(cx.listener(move |table, checked: &bool, _window, cx| {
                            let delegate = table.delegate_mut();
                            delegate.selected_rows.clear();
                            if *checked {
                                delegate.selected_rows.extend(0..rows);
                            }
                            cx.notify();
                        })),
                )
                .into_any_element();
        }

        // h_flex (items_center) matches render_td below, so the header text
        // is vertically centered like the cells; flex_1 keeps the label
        // full-width so per-column text_align (e.g. the right-aligned index
        // column) still applies when no hoisted format tag sits beside it.
        // Same foreground as body cells (no primary accent) — hierarchy is
        // bold weight only. JetBrains Mono is required so BOLD actually
        // paints (system UI fonts often don't synthesize heavy weights).
        let uniform_format = (!self.suppress_inline_chrome(&column))
            .then(|| self.uniform_format(col_ix))
            .flatten();
        let chip_text = cx.theme().foreground.opacity(0.7);
        h_flex()
            .size_full()
            .min_w_0()
            .when_some(column.paddings, |this, paddings| this.paddings(paddings))
            .when(uniform_format.is_some(), |this| {
                this.gap_1p5().map(|this| match column.align {
                    TextAlign::Right => this.justify_end(),
                    TextAlign::Center => this.justify_center(),
                    TextAlign::Left => this,
                })
            })
            .child(
                Label::new(column.name.clone())
                    .text_align(column.align)
                    .when_else(compact, |this| this.text_xs(), |this| this.text_sm())
                    .font_semibold()
                    .when_else(
                        uniform_format.is_some(),
                        |this| this.whitespace_nowrap().text_ellipsis().min_w_0(),
                        |this| this.flex_1(),
                    ),
            )
            .when_some(uniform_format, |this, format| {
                this.child(format_chip(format, HEADER_FORMAT_CHIP_ID, chip_text))
            })
            .into_any_element()
    }

    /// Handles sort toggling for the primary column (e.g., Stream Entry ID).
    /// Descending/Default → reverse=true (XREVRANGE), Ascending → reverse=false (XRANGE).
    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        if self.fetcher_col(col_ix) == self.fetcher.primary_index() && self.fetcher.support_reverse() {
            let reverse = matches!(sort, ColumnSort::Descending | ColumnSort::Default);
            self.fetcher.toggle_reverse(reverse, cx);
        }
    }

    /// Renders a table data cell, handling different column types:
    /// - Index: Shows row number
    /// - Action: Shows edit/save/cancel/delete buttons
    /// - Value: Shows editable input or static label
    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let column = self.column(col_ix, cx);
        let base = h_flex()
            .size_full()
            .when_some(column.paddings, |this, paddings| this.paddings(paddings));

        // Handle special column types
        let compact = self.row_density == RowDensity::Compact;
        let column_type = self.table_columns.get(col_ix).map(|item| item.column_type);
        if column_type == Some(KvTableColumnType::Select) {
            let checked = self.selected_rows.contains(&row_ix);
            return base
                .justify_center()
                .items_center()
                // The row underneath opens the entry panel; a tick is not
                // that, so the click stops here. `id` is what makes the div
                // stateful enough to carry the handler.
                .id(("kv-select-cell", row_ix))
                .on_click(|_, _, cx: &mut App| cx.stop_propagation())
                .child(
                    Checkbox::new(("kv-select", row_ix))
                        .when(compact, |this| this.small())
                        .checked(checked)
                        .on_click(cx.listener(move |table, checked: &bool, _window, cx| {
                            let delegate = table.delegate_mut();
                            if *checked {
                                delegate.selected_rows.insert(row_ix);
                            } else {
                                delegate.selected_rows.remove(&row_ix);
                            }
                            cx.notify();
                        })),
                )
                .into_any_element();
        }
        if column_type == Some(KvTableColumnType::Index) {
            // Index column: Display row number (1-based)
            return base
                .child(
                    Label::new((row_ix + 1).to_string())
                        .font_family(get_mono_font_family())
                        .when_else(compact, |this| this.text_xs(), |this| this.text_sm())
                        .text_align(column.align)
                        .w_full(),
                )
                .into_any_element();
        }

        // Default: Render value as label with copy button on hover
        let value = self
            .fetcher
            .get(row_ix, self.fetcher_col(col_ix))
            .unwrap_or_else(|| "--".into());
        // Anything but plain text gets its format named beside it: the
        // decoded ones (msgpack, gzip, …) so the shown JSON is not mistaken
        // for what is stored, binary so the hex is. When every loaded row in
        // this column shares the same format, that tag is hoisted to the
        // column header and suppressed on each row.
        let row_format = if self.uniform_format(col_ix).is_some() {
            None
        } else {
            self.fetcher
                .element(row_ix, self.fetcher_col(col_ix))
                .map(|element| element.format())
                .filter(|format| *format != DataFormat::Text)
        };
        // The format name is 12px text on a tinted ground: the muted colour
        // itself was 3.7:1 there in light. The foreground at 70% is past 6:1
        // in both themes and still quieter than the value beside it.
        let chip_text = cx.theme().foreground.opacity(0.7);
        let group_name: SharedString = format!("td-{}-{}", row_ix, col_ix).into();
        let copied_message = i18n_common(cx, "copied_to_clipboard");
        // The fill under the hover button: the row's own colour, made opaque
        // so the text it sits on does not show through. A selected row keeps
        // its selection colour under the pointer; any other takes the hover.
        let row_fill = if self.open_row != Some(row_ix) {
            cx.theme().table_hover
        } else if cx.theme().list.active_highlight {
            cx.theme().table_active
        } else {
            cx.theme().accent
        };
        let copy_bg = cx.theme().background.blend(row_fill);
        let copy_inset = column.paddings.map(|paddings| paddings.right).unwrap_or_default();
        let show_hover_copy = !self.suppress_inline_chrome(&column);
        base.relative()
            .when(show_hover_copy, |this| this.group(group_name.clone()))
            .overflow_hidden()
            .when_some(row_format, |this, format| {
                this.child(format_chip(format, CELL_FORMAT_CHIP_ID, chip_text).mr_1())
            })
            .child(
                Label::new(value.clone())
                    .font_family(get_mono_font_family())
                    .when_else(compact, |this| this.text_xs(), |this| this.text_sm())
                    .text_align(column.align)
                    .text_ellipsis()
                    .flex_1()
                    .min_w_0(),
            )
            .when(show_hover_copy, |this| {
                let wrapper_id: SharedString = format!("copy-wrapper-{row_ix}-{col_ix}").into();
                let cell_copy_id: SharedString = format!("copy-cell-{row_ix}-{col_ix}").into();
                this.child(
                    // Drawn over the end of the cell, not beside the label (as
                    // `ZedisTextTable` does): its width, reserved for the moment
                    // the pointer arrives, was 32px of every cell's text — a
                    // third of a column beside the entry panel (#182).
                    h_flex()
                        .id(wrapper_id)
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(copy_inset)
                        .bg(copy_bg)
                        .invisible()
                        .group_hover(group_name, |style| style.visible())
                        .on_click(|_, _, cx: &mut App| cx.stop_propagation())
                        .child(
                            Button::new(cell_copy_id)
                                .ghost()
                                .xsmall()
                                .icon(IconName::Copy)
                                .tooltip(i18n_common(cx, "copy"))
                                .on_click(move |_, window, cx: &mut App| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()));
                                    window.push_notification(Notification::info(copied_message.clone()), cx);
                                }),
                        ),
                )
            })
            .into_any_element()
    }
    /// A row's right-click menu (#217): copy any of its cells, open it in
    /// the entry panel, delete it — what the hover button, a click and the
    /// panel's Delete do, from one place. A field's TTL is set in the panel
    /// it opens.
    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        if row_ix >= self.fetcher.rows_count() {
            return menu;
        }
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let copied = i18n_common(cx, "copied_to_clipboard");
        let mut menu = menu;
        for (col_ix, column) in self.table_columns.iter().enumerate() {
            if column.column_type != KvTableColumnType::Value {
                continue;
            }
            // An empty cell (a field without a TTL) has nothing to copy.
            let Some(value) = self
                .fetcher
                .get(row_ix, self.fetcher_col(col_ix))
                .filter(|value| !value.is_empty())
            else {
                continue;
            };
            let label = t!("kv_table.copy_column", column = column.name.as_ref(), locale = &locale).to_string();
            let copied = copied.clone();
            menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()));
                window.push_notification(Notification::info(copied.clone()), cx);
            }));
        }
        let Some(handler) = self.on_row_action.clone() else {
            return menu;
        };
        let KvRowMenu {
            openable,
            editable,
            removable,
            ttl,
        } = self.row_menu;
        if openable || removable || ttl {
            menu = menu.separator();
        }
        if openable {
            let label = i18n_kv_table(cx, if editable { "row_edit" } else { "row_view" });
            let handler = handler.clone();
            menu = menu.item(
                PopupMenuItem::new(label).on_click(move |_, window, cx| handler(KvRowAction::Open(row_ix), window, cx)),
            );
        }
        if ttl {
            let set = handler.clone();
            menu = menu.item(
                PopupMenuItem::new(i18n_kv_table(cx, "row_set_ttl"))
                    .on_click(move |_, window, cx| set(KvRowAction::SetTtl(row_ix), window, cx)),
            );
            if self.fetcher.row_expires(row_ix) {
                let remove = handler.clone();
                menu = menu.item(
                    PopupMenuItem::new(i18n_kv_table(cx, "row_remove_ttl"))
                        .on_click(move |_, window, cx| remove(KvRowAction::RemoveTtl(row_ix), window, cx)),
                );
            }
        }
        if removable {
            menu = menu.item(
                PopupMenuItem::new(i18n_kv_table(cx, "row_delete"))
                    .danger()
                    .on_click(move |_, window, cx| handler(KvRowAction::Remove(row_ix), window, cx)),
            );
        }
        menu
    }

    /// Returns whether all data has been loaded (end of file).
    fn has_more(&self, _: &App) -> bool {
        !self.fetcher.is_eof()
    }

    /// Defines how many rows from the bottom should trigger load_more.
    /// When user scrolls within 50 rows of the bottom, more data is loaded.
    fn load_more_threshold(&self) -> usize {
        50
    }

    /// Loads more data when user scrolls near the bottom of the table.
    /// Prevents concurrent load operations using the processing flag.
    fn load_more(&mut self, window: &mut Window, cx: &mut Context<TableState<ZedisKvDelegate<T>>>) {
        // Don't load if already done or currently processing
        if self.fetcher.is_done() || self.processing.replace(true) {
            return;
        }

        self.fetcher.load_more(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CELL_FORMAT_CHIP_ID, DataFormat, HEADER_FORMAT_CHIP_ID, KeyType, KvElement, KvTableColumn, RedisValue,
        ZedisKvDelegate, ZedisKvFetcher, ZedisServerState, compute_uniform_formats, default_fetcher_cols,
    };
    use crate::components::with_leading_columns;
    use crate::test_support::init_ui;
    use gpui::{
        AnyWindowHandle, App, AppContext, Context, Entity, Render, SharedString, TestAppContext, Window, div,
        prelude::*, px, size,
    };
    use gpui_kit::component::{
        Root, Sizable,
        table::{DataTable, TableState},
    };
    use gpui_kit::test::TestWindowExt;
    use std::sync::Arc;

    struct StubFetcher {
        rows: Vec<(KvElement, KvElement)>,
    }

    impl StubFetcher {
        fn new_rows(rows: Vec<(KvElement, KvElement)>) -> Self {
            Self { rows }
        }
    }

    impl ZedisKvFetcher for StubFetcher {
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

        fn new(_server_state: Entity<ZedisServerState>, _value: RedisValue) -> Self {
            Self { rows: Vec::new() }
        }
    }

    struct TableHost {
        table_state: Entity<TableState<ZedisKvDelegate<StubFetcher>>>,
    }

    impl Render for TableHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(DataTable::new(&self.table_state).small())
        }
    }

    fn msgpack_element(value: serde_json::Value) -> KvElement {
        KvElement::from_raw(rmp_serde::to_vec(&value).expect("serialize msgpack"))
    }

    fn hash_columns(selectable: bool) -> Vec<KvTableColumn> {
        with_leading_columns(
            vec![
                KvTableColumn::new("Field", Some(160.)),
                KvTableColumn::new("Value", Some(320.)),
                KvTableColumn::new("TTL", Some(90.)),
            ],
            selectable,
        )
    }

    fn open_table_window(
        cx: &mut TestAppContext,
        selectable: bool,
        rows: Vec<(KvElement, KvElement)>,
    ) -> (AnyWindowHandle, Entity<TableState<ZedisKvDelegate<StubFetcher>>>) {
        init_ui(cx);
        let mut table_state_slot = None;
        let handle = cx.open_window(size(px(900.), px(500.)), |window, cx| {
            let delegate = ZedisKvDelegate::new(
                hash_columns(selectable),
                Arc::new(StubFetcher::new_rows(rows)),
                window,
                cx,
            );
            let table_state = cx.new(|cx| TableState::new(delegate, window, cx));
            table_state_slot = Some(table_state.clone());
            let host = cx.new(|_| TableHost { table_state });
            Root::new(host, window, cx)
        });
        (handle.into(), table_state_slot.expect("table state should initialize"))
    }

    #[test]
    fn compute_uniform_formats_covers_homogeneous_mixed_text_empty_and_derived_columns() {
        let cols_with_select = hash_columns(true);
        let cols_without_select = hash_columns(false);

        let homogeneous = StubFetcher::new_rows(vec![
            (KvElement::from_text("f1"), msgpack_element(serde_json::json!({"a": 1}))),
            (KvElement::from_text("f2"), msgpack_element(serde_json::json!({"b": 2}))),
        ]);
        assert_eq!(
            compute_uniform_formats(
                &cols_with_select,
                &default_fetcher_cols(&cols_with_select),
                &homogeneous
            ),
            vec![None, None, None, Some(DataFormat::MessagePack), None]
        );
        assert_eq!(
            compute_uniform_formats(
                &cols_without_select,
                &default_fetcher_cols(&cols_without_select),
                &homogeneous
            ),
            vec![None, None, Some(DataFormat::MessagePack), None]
        );

        let mixed_text = StubFetcher::new_rows(vec![
            (KvElement::from_text("f1"), msgpack_element(serde_json::json!({"a": 1}))),
            (KvElement::from_text("f2"), KvElement::from_text("plain")),
        ]);
        assert_eq!(
            compute_uniform_formats(
                &cols_without_select,
                &default_fetcher_cols(&cols_without_select),
                &mixed_text
            ),
            vec![None, None, None, None]
        );

        let mixed_formats = StubFetcher::new_rows(vec![
            (KvElement::from_text("f1"), msgpack_element(serde_json::json!({"a": 1}))),
            (KvElement::from_text("f2"), KvElement::from_text(r#"{"b":2}"#)),
        ]);
        assert_eq!(
            compute_uniform_formats(
                &cols_without_select,
                &default_fetcher_cols(&cols_without_select),
                &mixed_formats
            ),
            vec![None, None, None, None]
        );

        let plain_text = StubFetcher::new_rows(vec![
            (KvElement::from_text("f1"), KvElement::from_text("hello")),
            (KvElement::from_text("f2"), KvElement::from_text("world")),
        ]);
        assert_eq!(
            compute_uniform_formats(
                &cols_without_select,
                &default_fetcher_cols(&cols_without_select),
                &plain_text
            ),
            vec![None, None, None, None]
        );

        let empty = StubFetcher::new_rows(Vec::new());
        assert_eq!(
            compute_uniform_formats(
                &cols_without_select,
                &default_fetcher_cols(&cols_without_select),
                &empty
            ),
            vec![None, None, None, None]
        );
    }

    #[gpui::test]
    fn homogeneous_msgpack_rows_hoist_to_header_and_hide_cell_chips(cx: &mut TestAppContext) {
        let (handle, table_state) = open_table_window(
            cx,
            true,
            vec![
                (KvElement::from_text("f1"), msgpack_element(serde_json::json!({"a": 1}))),
                (KvElement::from_text("f2"), msgpack_element(serde_json::json!({"b": 2}))),
                (KvElement::from_text("f3"), msgpack_element(serde_json::json!({"c": 3}))),
            ],
        );

        // Select=0, Index=1, Field=2, Value=3, TTL=4.
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            let header_chip = window.within(("col-header", 3usize)).find(HEADER_FORMAT_CHIP_ID);
            assert!(header_chip.visible());
            assert_eq!(header_chip.value(), Some("messagepack"));

            let header_bounds = window.find(("col-header", 3usize)).bounds();
            let chip_bounds = header_chip.bounds();
            assert!(chip_bounds.left() >= header_bounds.left());
            assert!(chip_bounds.right() <= header_bounds.right());
            assert!(chip_bounds.top() >= header_bounds.top());
            assert!(chip_bounds.bottom() <= header_bounds.bottom());

            assert!(
                window
                    .within(("col-header", 2usize))
                    .try_find(HEADER_FORMAT_CHIP_ID)
                    .is_none()
            );
            assert!(
                window
                    .within(("col-header", 4usize))
                    .try_find(HEADER_FORMAT_CHIP_ID)
                    .is_none()
            );
            assert!(window.find_all(CELL_FORMAT_CHIP_ID).is_empty());
        })
        .expect("window renders");

        table_state.read_with(cx, |state, _| {
            assert_eq!(state.delegate().uniform_format(3), Some(DataFormat::MessagePack));
        });
    }

    #[gpui::test]
    fn mixed_format_rows_keep_per_cell_chips_and_clean_header(cx: &mut TestAppContext) {
        let (handle, _) = open_table_window(
            cx,
            false,
            vec![
                (KvElement::from_text("f1"), msgpack_element(serde_json::json!({"a": 1}))),
                (KvElement::from_text("f2"), KvElement::from_text("plain")),
                (KvElement::from_text("f3"), KvElement::from_text(r#"{"c":3}"#)),
            ],
        );

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            assert!(window.try_find(HEADER_FORMAT_CHIP_ID).is_none());

            let row0_chip = window.within(("row", 0usize)).find(CELL_FORMAT_CHIP_ID);
            assert_eq!(row0_chip.value(), Some("messagepack"));
            assert!(window.within(("row", 1usize)).try_find(CELL_FORMAT_CHIP_ID).is_none());
            let row2_chip = window.within(("row", 2usize)).find(CELL_FORMAT_CHIP_ID);
            assert_eq!(row2_chip.value(), Some("json"));
            assert_eq!(window.find_all(CELL_FORMAT_CHIP_ID).len(), 2);
        })
        .expect("window renders");
    }

    #[gpui::test]
    fn plain_text_rows_show_no_chips_anywhere(cx: &mut TestAppContext) {
        let (handle, _) = open_table_window(
            cx,
            false,
            vec![
                (KvElement::from_text("f1"), KvElement::from_text("alpha")),
                (KvElement::from_text("f2"), KvElement::from_text("beta")),
            ],
        );

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(HEADER_FORMAT_CHIP_ID).is_none());
            assert!(window.find_all(CELL_FORMAT_CHIP_ID).is_empty());
        })
        .expect("window renders");
    }

    #[gpui::test]
    fn context_menu_copy_label_keeps_base_column_name_when_hoisted(cx: &mut TestAppContext) {
        let (handle, _) = open_table_window(
            cx,
            false,
            vec![
                (KvElement::from_text("f1"), msgpack_element(serde_json::json!({"a": 1}))),
                (KvElement::from_text("f2"), msgpack_element(serde_json::json!({"b": 2}))),
            ],
        );

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window
                    .within(("col-header", 2usize))
                    .find(HEADER_FORMAT_CHIP_ID)
                    .value(),
                Some("messagepack")
            );
            window.right_click(("row", 0usize), cx);
        })
        .expect("window opens menu");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let menu = window.within("popup-menu");
            assert!(menu.find_by_label("Copy Field").visible());
            assert!(menu.find_by_label("Copy Value").visible());
            assert!(menu.try_find_by_label("Copy Value · messagepack").is_none());
        })
        .expect("popup menu renders");
    }

    #[gpui::test]
    fn set_fetcher_and_set_columns_update_cached_uniform_format(cx: &mut TestAppContext) {
        let (handle, table_state) = open_table_window(
            cx,
            true,
            vec![
                (KvElement::from_text("f1"), msgpack_element(serde_json::json!({"a": 1}))),
                (KvElement::from_text("f2"), msgpack_element(serde_json::json!({"b": 2}))),
            ],
        );

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window
                    .within(("col-header", 3usize))
                    .find(HEADER_FORMAT_CHIP_ID)
                    .value(),
                Some("messagepack")
            );
        })
        .expect("initial render");

        // Switch fetcher to homogeneous JSON and toggle off the select column via set_columns.
        table_state.update(cx, |state, cx| {
            let delegate = state.delegate_mut();
            delegate.set_fetcher(Arc::new(StubFetcher::new_rows(vec![
                (KvElement::from_text("f1"), KvElement::from_text(r#"{"a":1}"#)),
                (KvElement::from_text("f2"), KvElement::from_text(r#"{"b":2}"#)),
            ])));
            delegate.set_columns(hash_columns(false));
            state.refresh(cx);
            cx.notify();
        });
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window
                    .within(("col-header", 2usize))
                    .find(HEADER_FORMAT_CHIP_ID)
                    .value(),
                Some("json")
            );
            assert!(window.find_all(CELL_FORMAT_CHIP_ID).is_empty());
        })
        .expect("updated render");
    }

    struct ThreeColHiddenFetcher {
        rows: Vec<(KvElement, KvElement, KvElement)>,
    }

    impl ZedisKvFetcher for ThreeColHiddenFetcher {
        fn key_type(&self) -> KeyType {
            KeyType::Hash
        }
        fn get(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
            self.element(row_ix, col_ix).map(|el| el.text().clone())
        }
        fn element(&self, row_ix: usize, col_ix: usize) -> Option<KvElement> {
            let (c1, c2, c3) = self.rows.get(row_ix)?;
            match col_ix {
                1 => Some(c1.clone()),
                2 => Some(c2.clone()),
                3 => Some(c3.clone()),
                _ => None,
            }
        }
        fn is_table_column_visible(&self, fetcher_col_ix: usize) -> bool {
            fetcher_col_ix != 2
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
        fn new(_server_state: Entity<ZedisServerState>, _value: RedisValue) -> Self {
            Self { rows: Vec::new() }
        }
    }

    struct ThreeColTableHost {
        table_state: Entity<TableState<ZedisKvDelegate<ThreeColHiddenFetcher>>>,
    }

    impl Render for ThreeColTableHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(DataTable::new(&self.table_state).small())
        }
    }

    #[gpui::test]
    fn non_trailing_hidden_column_preserves_fetcher_col_mapping(cx: &mut TestAppContext) {
        use gpui::Role;

        init_ui(cx);
        let rows = vec![
            (
                KvElement::from_text("f1"),
                KvElement::from_text("hidden-1"),
                msgpack_element(serde_json::json!({"x": 1})),
            ),
            (
                KvElement::from_text("f2"),
                KvElement::from_text("hidden-2"),
                msgpack_element(serde_json::json!({"y": 2})),
            ),
        ];
        let mut table_state_slot = None;
        let handle: AnyWindowHandle = cx
            .open_window(size(px(900.), px(500.)), |window, cx| {
                let columns = with_leading_columns(
                    vec![
                        KvTableColumn::new("Field", Some(160.)),
                        KvTableColumn::new("Payload", Some(320.)),
                    ],
                    false,
                );
                let delegate = ZedisKvDelegate::new_with_fetcher_cols(
                    columns,
                    vec![0, 1, 3],
                    Arc::new(ThreeColHiddenFetcher { rows }),
                    window,
                    cx,
                );
                let table_state = cx.new(|cx| TableState::new(delegate, window, cx));
                table_state_slot = Some(table_state.clone());
                let host = cx.new(|_| ThreeColTableHost { table_state });
                Root::new(host, window, cx)
            })
            .into();
        let table_state = table_state_slot.expect("table state should initialize");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window
                    .within(("col-header", 2usize))
                    .find(HEADER_FORMAT_CHIP_ID)
                    .value(),
                Some("messagepack")
            );
            let row0_texts: Vec<String> = window
                .within(("row", 0usize))
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|snap| snap.value().map(str::to_string))
                .collect();
            assert!(row0_texts.iter().any(|t| t.contains("{ \"x\": 1 }")), "{row0_texts:?}");
            assert!(!row0_texts.iter().any(|t| t.contains("hidden-1")), "{row0_texts:?}");
            window.right_click(("row", 0usize), cx);
        })
        .expect("window renders and opens menu");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let menu = window.within("popup-menu");
            assert!(menu.find_by_label("Copy Field").visible());
            assert!(menu.find_by_label("Copy Payload").visible());
        })
        .expect("popup menu renders");

        table_state.read_with(cx, |state, _| {
            let delegate = state.delegate();
            assert_eq!(delegate.visible_fetcher_cols(), vec![1, 3]);
            assert_eq!(delegate.uniform_format(2), Some(DataFormat::MessagePack));
        });
    }

    #[gpui::test]
    fn narrow_or_split_columns_suppress_header_format_tag_and_hover_copy_overlay(cx: &mut TestAppContext) {
        use gpui::Role;

        let (handle, table_state) = open_table_window(
            cx,
            false,
            vec![
                (KvElement::from_text("f1"), KvElement::from_text(r#"{"sku":"ABC"}"#)),
                (KvElement::from_text("f2"), KvElement::from_text(r#"{"sku":"XYZ"}"#)),
            ],
        );

        // Wide table with inspector closed: header shows `json` and cells carry copy button.
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window
                    .within(("col-header", 2usize))
                    .find(HEADER_FORMAT_CHIP_ID)
                    .value(),
                Some("json")
            );
            assert!(window.try_find("copy-cell-0-2").is_some());
        })
        .expect("wide render");

        // Opening the inspector suppresses both the header format chip and cell hover copy.
        table_state.update(cx, |state, cx| {
            state.delegate_mut().set_inspector_open(true);
            state.refresh(cx);
            cx.notify();
        });
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let header_labels: Vec<Option<String>> = window
                .within(("col-header", 2usize))
                .find_all_by_role(Role::Label)
                .into_iter()
                .map(|snap| snap.value().map(str::to_string))
                .collect();
            assert_eq!(header_labels, vec![Some("Value".to_string())]);
            assert!(window.try_find(HEADER_FORMAT_CHIP_ID).is_none());
            assert!(window.try_find("copy-cell-0-2").is_none());
        })
        .expect("split render");

        // Even with inspector closed, a narrow Value column (< 140px) suppresses them too.
        table_state.update(cx, |state, cx| {
            let delegate = state.delegate_mut();
            delegate.set_inspector_open(false);
            delegate.set_columns(with_leading_columns(
                vec![
                    KvTableColumn::new("Field", Some(120.)),
                    KvTableColumn::new("Value", Some(120.)),
                ],
                false,
            ));
            state.refresh(cx);
            cx.notify();
        });
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(HEADER_FORMAT_CHIP_ID).is_none());
            assert!(window.try_find("copy-cell-0-2").is_none());
        })
        .expect("narrow render");
    }
}
