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

//! A read-only grid of text cells — the shape most observability panels
//! (MONITOR, keyspace events, clients, slow log, INFO, pub/sub) share:
//! fixed columns, rows of strings, sort by column, a keyword filter, a
//! hover copy button on every cell, and an optional extra action on some
//! cells. One `TableDelegate` for all of them, so a panel only builds rows.
//!
//! Text first: cells are strings, and the escape hatches are hooks — a
//! colour / icon per cell, a whole custom element for a column (a kill
//! button, a navigation chip), a sort key that is another cell, a row
//! predicate for structured filters. A row may carry more cells than
//! there are columns: the extra ones are **payload** — raw numbers to
//! sort by, ids for an action — never drawn, exported only if a panel
//! zips them with its own keys. Column titles arrive localized — this
//! crate has no i18n — so a panel rebuilds the table on a locale change,
//! which the route switch already does.

use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, Div, Edges, Entity, Focusable, Hsla, KeyDownEvent, Pixels,
    SharedString, Subscription, TextStyle, Window, canvas, div, prelude::*, px, rems,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    label::Label,
    menu::{PopupMenu, PopupMenuItem},
    notification::Notification,
    table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState},
    tag::Tag,
};
use std::collections::VecDeque;
use std::rc::Rc;
use zedis_core::string::fast_contains_ignore_case;

/// What the columns leave free at the table's edge, for its scrollbar.
const EDGE_RESERVE: f32 = 10.;
/// The rows a double-click on a column's edge measures (`fit_column`): the
/// first screens of a MONITOR of 10,000 lines say what the column holds.
const FIT_ROWS: usize = 5_000;
/// The characters of a cell measured: a column is capped far short of what
/// this many take, and a 10 kB argument would be shaped whole otherwise.
const FIT_CHARS: usize = 300;

/// One column: a stable `key` (what exports and sort callers name), the
/// title to draw, and a width in pixels.
#[derive(Clone)]
pub struct TextColumn {
    key: &'static str,
    title: SharedString,
    width: f32,
    /// Takes the room the other columns leave; `width` is then the least
    /// it is drawn at.
    fills: bool,
    sortable: bool,
    numeric: bool,
    /// Cell index the sort reads (a payload cell holding the raw value);
    /// the column's own cell when `None`.
    sort_cell: Option<usize>,
    padded: bool,
}

impl TextColumn {
    pub fn new(key: &'static str, title: impl Into<SharedString>, width: f32) -> Self {
        Self {
            key,
            title: title.into(),
            width,
            fills: false,
            sortable: false,
            numeric: false,
            sort_cell: None,
            padded: true,
        }
    }

    /// This column takes the room the others leave — the one a row is read
    /// for (a command's arguments, a value). Its `width` becomes the least
    /// it is drawn at: in a table too narrow for that, the table scrolls
    /// sideways. Several filling columns share the room evenly.
    ///
    /// The table has to be drawn with [`fitted_table`] for the column to
    /// follow its width; a panel used to work the width out itself, once,
    /// from the window as it was when the panel opened.
    pub fn fills(mut self) -> Self {
        self.fills = true;
        self
    }

    /// Clicking the header sorts by this column.
    pub fn sortable(mut self) -> Self {
        self.sortable = true;
        self
    }

    /// Sort by the cell parsed as a number (unparsable cells sort last),
    /// not by its text — for counts and durations.
    pub fn numeric(mut self) -> Self {
        self.numeric = true;
        self
    }

    /// Sort by another cell of the row — a payload cell with the raw
    /// value behind a formatted display ("1.2 MB" sorts by its bytes).
    /// Implies `sortable` and `numeric`.
    pub fn sort_by_cell(mut self, cell: usize) -> Self {
        self.sort_cell = Some(cell);
        self.sortable = true;
        self.numeric = true;
        self
    }

    /// No side paddings — for a column whose cell is a centered control.
    pub fn unpadded(mut self) -> Self {
        self.padded = false;
        self
    }

    pub fn key(&self) -> &'static str {
        self.key
    }
}

/// What a [`CellAction`] runs when clicked.
pub type CellClick = Rc<dyn Fn(&mut Window, &mut App)>;

/// What runs when a visible row is activated via `Enter` or double-click.
pub type RowClick = Rc<dyn Fn(&[SharedString], &mut Window, &mut App)>;

enum RowActivation {
    Handler(RowClick, Vec<SharedString>),
    Action(CellClick),
}

impl RowActivation {
    fn run(self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Handler(handler, row) => handler(&row, window, cx),
            Self::Action(on_click) => on_click(window, cx),
        }
    }
}

/// An extra hover button on a cell, beside the copy button — "open this
/// key", "jump to that event" — decided per cell by the panel.
pub struct CellAction {
    pub icon: IconName,
    pub tooltip: SharedString,
    pub on_click: CellClick,
}

/// `(column index, the row's cells)` → the actions for that cell, in the
/// order they are drawn before the copy button. Empty for a plain cell.
pub type CellActionProvider = Rc<dyn Fn(usize, &[SharedString]) -> Vec<CellAction>>;

/// How a text cell is drawn beyond its text.
#[derive(Default)]
pub struct CellStyle {
    pub color: Option<Hsla>,
    /// Drawn before the text — or instead of it with `icon_only`.
    pub icon: Option<Icon>,
    pub icon_only: bool,
    /// Optional quiet neutral badge rendered after the text (e.g. `"This app"`).
    pub badge: Option<SharedString>,
}

/// `(column index, the row's cells, the app)` → the cell's style. The app
/// is there for the theme's colours.
pub type CellStyleProvider = Rc<dyn Fn(usize, &[SharedString], &App) -> CellStyle>;

/// `(row index, column index, the row's cells, window, app)` → a whole
/// element for the cell, or `None` to draw the text cell. The element
/// fills the cell; the column's paddings are not applied to it.
pub type CellRenderer = Rc<dyn Fn(usize, usize, &[SharedString], &mut Window, &mut App) -> Option<AnyElement>>;

/// A structured filter over a row, combined with the keyword.
pub type RowPredicate = Rc<dyn Fn(&[SharedString]) -> bool>;

pub struct ZedisTextTable {
    columns: Vec<TextColumn>,
    gpui_columns: Vec<Column>,
    /// Every row, in insertion order (a panel decides whether new rows go
    /// to the front or the back).
    rows: VecDeque<Vec<SharedString>>,
    /// The rows matching `keyword`, only maintained while one is set.
    filtered: Vec<Vec<SharedString>>,
    /// `filtered` lists its rows in the order `rows` does — false while a
    /// sort orders the view.
    filtered_in_row_order: bool,
    /// The column the view is sorted by and whether ascending. A sort is a
    /// view like a filter: `rows` keep their insertion order, so the header's
    /// third click (unsorted) can give it back — it used to sort the rows
    /// themselves and leave them descending.
    sort: Option<(usize, bool)>,
    keyword: String,
    /// Column indices the keyword is matched against; empty = all.
    filter_columns: Vec<usize>,
    /// Ring-buffer cap; 0 = unbounded.
    max_rows: usize,
    copied_message: SharedString,
    /// Tooltip of the hover copy button; none when empty.
    copy_tooltip: SharedString,
    cell_action: Option<CellActionProvider>,
    on_row_activate: Option<RowClick>,
    cell_style: Option<CellStyleProvider>,
    cell_render: Option<CellRenderer>,
    row_filter: Option<RowPredicate>,
    /// The table width the filling columns were last fitted to.
    fitted_width: Option<Pixels>,
    /// The text style the cells are drawn in, as the header last found it.
    /// `fit_column` runs in a click, where the styles the table's ancestors
    /// push — the theme's font, a panel's `text_sm` — are not on the stack.
    text_style: Option<TextStyle>,
}

/// Runs the primary activation for visible row `row_ix` in `state` after
/// releasing the read borrow on `state`, so handlers may mutate `state` or
/// close a hosting dialog safely. Returns `true` if any action ran.
pub fn activate_text_table_row(
    state: &Entity<TableState<ZedisTextTable>>,
    row_ix: usize,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let target = state.read(cx).delegate().row_activation(row_ix);
    let Some(target) = target else {
        return false;
    };
    target.run(window, cx);
    true
}

/// Subscribes to [`TableEvent::DoubleClickedRow`] on `state` and activates the
/// clicked row via [`activate_text_table_row`].
pub fn bind_text_table_double_click(
    state: &Entity<TableState<ZedisTextTable>>,
    window: &mut Window,
    cx: &mut App,
) -> Subscription {
    window.subscribe(state, cx, |table, event: &TableEvent, window, cx| {
        if let TableEvent::DoubleClickedRow(row_ix) = event {
            activate_text_table_row(&table, *row_ix, window, cx);
        }
    })
}

/// Wraps `table` so pressing `Enter` while the table holds focus and a row is
/// selected runs [`activate_text_table_row`].
pub fn text_table(state: &Entity<TableState<ZedisTextTable>>, table: DataTable<ZedisTextTable>) -> Div {
    let table_state = state.clone();
    div()
        .size_full()
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if window.default_prevented()
                || event.keystroke.modifiers.modified()
                || !matches!(event.keystroke.key.as_str(), "enter" | "return")
            {
                return;
            }
            let (focused, selected_row) = {
                let table = table_state.read(cx);
                (table.focus_handle(cx).is_focused(window), table.selected_row())
            };
            if !focused {
                return;
            }
            let Some(row_ix) = selected_row else {
                return;
            };
            if activate_text_table_row(&table_state, row_ix, window, cx) {
                cx.stop_propagation();
                window.prevent_default();
            }
        })
        .child(table)
}

/// Draw `table` — a `DataTable` over `state` — so that its filling columns
/// ([`TextColumn::fills`]) follow the width it is laid out at: a window
/// resized, or a sidebar folded, gives the table another width, and the
/// columns are fitted to it on the next frame. Takes the place the bare
/// `DataTable` had (both fill their parent).
///
/// A refit lays every column out again, so widths dragged by hand last
/// until the table's own width next changes.
pub fn fitted_table(state: &Entity<TableState<ZedisTextTable>>, table: DataTable<ZedisTextTable>) -> Div {
    let state_probe = state.clone();
    let probe = canvas(
        move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
            let width = bounds.size.width;
            if state_probe.read(cx).delegate().fitted_width == Some(width) {
                return;
            }
            // After layout is where the width is known, and too late to
            // change this frame's columns: the next one has them.
            let state_probe = state_probe.clone();
            window.on_next_frame(move |_, cx| {
                state_probe.update(cx, |table, cx| {
                    if table.delegate_mut().fit_to(width) {
                        table.refresh(cx);
                    }
                    cx.notify();
                });
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    text_table(state, table).relative().child(probe)
}

impl ZedisTextTable {
    /// `copied_message` is the toast shown after a cell is copied — passed
    /// in localized, as every string this crate shows.
    pub fn new(columns: Vec<TextColumn>, copied_message: impl Into<SharedString>) -> Self {
        let paddings = Some(Edges {
            top: px(2.),
            bottom: px(2.),
            left: px(10.),
            right: px(10.),
        });
        let gpui_columns = columns
            .iter()
            .map(|c| {
                let mut column = Column::new(c.key, c.title.clone()).width(c.width);
                if c.padded {
                    column.paddings = paddings;
                }
                if c.sortable { column.sortable() } else { column }
            })
            .collect();
        Self {
            columns,
            gpui_columns,
            rows: VecDeque::new(),
            filtered: Vec::new(),
            filtered_in_row_order: true,
            sort: None,
            keyword: String::new(),
            filter_columns: Vec::new(),
            max_rows: 0,
            copied_message: copied_message.into(),
            copy_tooltip: SharedString::default(),
            cell_action: None,
            on_row_activate: None,
            cell_style: None,
            cell_render: None,
            row_filter: None,
            fitted_width: None,
            text_style: None,
        }
    }

    /// Fit the filling columns for the first frame, from the caller's
    /// estimate of the table's width — [`fitted_table`] measures the real
    /// one after it. Without this they start at their least width and grow
    /// a frame later.
    pub fn fitted_to(mut self, width: Pixels) -> Self {
        self.fit_to(width);
        self
    }

    /// Give the filling columns what the others leave of a table `width`
    /// wide, shared evenly and never under their own width. Answers whether
    /// a column's width changed.
    fn fit_to(&mut self, width: Pixels) -> bool {
        self.fitted_width = Some(width);
        let filling = self.columns.iter().filter(|column| column.fills).count();
        if filling == 0 {
            return false;
        }
        let fixed: f32 = self
            .columns
            .iter()
            .filter(|column| !column.fills)
            .map(|column| column.width)
            .sum();
        let share = (width.as_f32() - EDGE_RESERVE - fixed) / filling as f32;
        let mut changed = false;
        for (column, drawn) in self.columns.iter().zip(self.gpui_columns.iter_mut()) {
            if !column.fills {
                continue;
            }
            let width = px(share.max(column.width));
            if drawn.width != width {
                drawn.width = width;
                changed = true;
            }
        }
        changed
    }

    pub fn cell_style(mut self, provider: CellStyleProvider) -> Self {
        self.cell_style = Some(provider);
        self
    }

    pub fn cell_render(mut self, renderer: CellRenderer) -> Self {
        self.cell_render = Some(renderer);
        self
    }

    /// Tooltip for the copy button on every cell — passed in localized.
    pub fn copy_tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.copy_tooltip = text.into();
        self
    }

    /// Keep at most `n` rows: a push past the cap drops from the opposite
    /// end, so the table is a ring buffer for live feeds.
    pub fn max_rows(mut self, n: usize) -> Self {
        self.max_rows = n;
        self
    }

    /// Match the keyword against these columns only (by key).
    pub fn filter_columns(mut self, keys: &[&str]) -> Self {
        self.filter_columns = self
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| keys.contains(&c.key))
            .map(|(ix, _)| ix)
            .collect();
        self
    }

    pub fn cell_action(mut self, provider: CellActionProvider) -> Self {
        self.cell_action = Some(provider);
        self
    }

    pub fn on_row_activate(mut self, handler: RowClick) -> Self {
        self.on_row_activate = Some(handler);
        self
    }

    pub fn visible_row_cell(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
        self.visible_row(row_ix).and_then(|row| row.get(col_ix)).cloned()
    }

    pub fn row_actions(&self, row_ix: usize) -> Vec<CellAction> {
        let Some(provider) = self.cell_action.as_ref() else {
            return Vec::new();
        };
        let Some(row) = self.visible_row(row_ix) else {
            return Vec::new();
        };
        (0..self.columns.len())
            .flat_map(|col_ix| provider(col_ix, row))
            .collect()
    }

    fn row_activation(&self, row_ix: usize) -> Option<RowActivation> {
        let row = self.visible_row(row_ix)?;
        if let Some(handler) = self.on_row_activate.as_ref() {
            return Some(RowActivation::Handler(handler.clone(), row.clone()));
        }
        self.row_actions(row_ix)
            .into_iter()
            .next()
            .map(|action| RowActivation::Action(action.on_click))
    }

    /// Triggers the primary activation for visible row `row_ix`: `on_row_activate`
    /// if set, otherwise the row's first [`CellAction`]. Returns `true` if any
    /// action ran.
    pub fn activate_row(&self, row_ix: usize, window: &mut Window, cx: &mut App) -> bool {
        let Some(target) = self.row_activation(row_ix) else {
            return false;
        };
        target.run(window, cx);
        true
    }

    pub fn column_keys(&self) -> Vec<&'static str> {
        self.columns.iter().map(|c| c.key).collect()
    }

    /// Newest row first (live feeds); trims the oldest past the cap. The
    /// filter is *not* re-applied per push — call [`refilter`](Self::refilter)
    /// once after a batch.
    pub fn push_front(&mut self, row: Vec<SharedString>) {
        self.rows.push_front(row);
        if self.max_rows > 0 {
            while self.rows.len() > self.max_rows {
                self.rows.pop_back();
            }
        }
    }

    /// [`push_front`](Self::push_front) for a batch, keeping the visible
    /// rows in step as it goes: the batch's matches join the front of the
    /// filtered view and a trimmed row that matched leaves its end. A live
    /// feed with a filter set used to re-scan (and re-clone) every kept row
    /// per batch.
    pub fn push_front_batch(&mut self, rows: impl IntoIterator<Item = Vec<SharedString>>) {
        let filtered = self.shows_view();
        if filtered && !self.filtered_in_row_order {
            // A sorted view has no place for "newest first": redo it whole.
            for row in rows {
                self.push_front(row);
            }
            self.refilter();
            return;
        }
        let mut matched = Vec::new();
        for row in rows {
            if filtered && self.passes(&row) {
                matched.push(row.clone());
            }
            self.rows.push_front(row);
        }
        if filtered {
            matched.reverse();
            self.filtered.splice(0..0, matched);
        }
        // `filtered` is `rows` filtered, in order, so the oldest row — if it
        // matched — is the filtered view's last.
        if self.max_rows > 0 {
            while self.rows.len() > self.max_rows {
                if let Some(oldest) = self.rows.pop_back()
                    && filtered
                    && self.passes(&oldest)
                {
                    self.filtered.pop();
                }
            }
        }
    }

    /// Append a row; trims the oldest (front) past the cap.
    pub fn push_back(&mut self, row: Vec<SharedString>) {
        self.rows.push_back(row);
        if self.max_rows > 0 {
            while self.rows.len() > self.max_rows {
                self.rows.pop_front();
            }
        }
    }

    /// Replace every row.
    pub fn set_rows(&mut self, rows: Vec<Vec<SharedString>>) {
        self.rows = rows.into();
        self.refilter();
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        self.filtered.clear();
    }

    /// Sort the view by a column, or (`ColumnSort::Default`) give back the
    /// rows' own order.
    pub fn set_sort(&mut self, col_ix: usize, sort: ColumnSort) {
        self.sort = match sort {
            ColumnSort::Ascending => Some((col_ix, true)),
            ColumnSort::Descending => Some((col_ix, false)),
            ColumnSort::Default => None,
        };
        // The header's arrow is drawn from the table's own copy of these,
        // which a refit replaces with ours: keep ours saying the same.
        for (ix, column) in self.gpui_columns.iter_mut().enumerate() {
            if column.sort.is_some() {
                column.sort = Some(if ix == col_ix { sort } else { ColumnSort::Default });
            }
        }
        self.refilter();
    }

    /// Set (or clear, with `""`) the keyword and recompute the visible rows.
    pub fn set_filter(&mut self, keyword: &str) {
        self.keyword = keyword.trim().to_lowercase();
        self.refilter();
    }

    /// Set (or clear) the structured filter; rows must pass it *and* the
    /// keyword. Recomputes the visible rows.
    pub fn set_row_filter(&mut self, predicate: Option<RowPredicate>) {
        self.row_filter = predicate;
        self.refilter();
    }

    /// Every row, filtered or not — for a panel that aggregates over the
    /// whole set.
    pub fn all_rows(&self) -> Vec<Vec<SharedString>> {
        self.rows.iter().cloned().collect()
    }

    /// Recompute the visible rows against the keyword and the row filter,
    /// in the sort's order if one is set.
    pub fn refilter(&mut self) {
        self.filtered_in_row_order = self.sort.is_none();
        if !self.shows_view() {
            self.filtered.clear();
            return;
        }
        self.filtered = self.rows.iter().filter(|row| self.passes(row)).cloned().collect();
        if let Some((col_ix, ascending)) = self.sort {
            self.sort_view(col_ix, ascending);
        }
    }

    /// Whether the table shows `filtered` rather than `rows`: a filter or
    /// a sort is set.
    fn shows_view(&self) -> bool {
        self.is_filtered() || self.sort.is_some()
    }

    fn sort_view(&mut self, col_ix: usize, ascending: bool) {
        let Some(column) = self.columns.get(col_ix) else {
            return;
        };
        let numeric = column.numeric;
        let cell_ix = column.sort_cell.unwrap_or(col_ix);
        let empty = SharedString::default();
        let cmp = |a: &Vec<SharedString>, b: &Vec<SharedString>| {
            Self::compare(
                numeric,
                a.get(cell_ix).unwrap_or(&empty),
                b.get(cell_ix).unwrap_or(&empty),
            )
        };
        self.filtered
            .sort_by(|a, b| if ascending { cmp(a, b) } else { cmp(b, a) });
    }

    /// Whether `row` passes the keyword and the row filter.
    fn passes(&self, row: &[SharedString]) -> bool {
        let matches_keyword = self.keyword.is_empty()
            || if self.filter_columns.is_empty() {
                row.iter().any(|cell| fast_contains_ignore_case(cell, &self.keyword))
            } else {
                self.filter_columns
                    .iter()
                    .filter_map(|&ix| row.get(ix))
                    .any(|cell| fast_contains_ignore_case(cell, &self.keyword))
            };
        matches_keyword && self.row_filter.as_ref().is_none_or(|p| p(row))
    }

    pub fn is_filtered(&self) -> bool {
        !self.keyword.is_empty() || self.row_filter.is_some()
    }

    /// Rows the table shows: the filtered set while a keyword is active.
    pub fn visible_len(&self) -> usize {
        if self.shows_view() {
            self.filtered.len()
        } else {
            self.rows.len()
        }
    }

    pub fn total_len(&self) -> usize {
        self.rows.len()
    }

    /// A copy of the visible rows, for exports.
    pub fn visible_rows(&self) -> Vec<Vec<SharedString>> {
        self.visible_iter().map(<[SharedString]>::to_vec).collect()
    }

    /// The visible rows, borrowed, in display order — for a caller that
    /// counts or picks a few of them, which [`Self::visible_rows`] would
    /// make copy every row first.
    pub fn visible_iter(&self) -> impl Iterator<Item = &[SharedString]> + '_ {
        let (view, rows) = if self.shows_view() {
            (Some(self.filtered.iter()), None)
        } else {
            (None, Some(self.rows.iter()))
        };
        view.into_iter()
            .flatten()
            .chain(rows.into_iter().flatten())
            .map(Vec::as_slice)
    }

    fn visible_row(&self, ix: usize) -> Option<&Vec<SharedString>> {
        if self.shows_view() {
            self.filtered.get(ix)
        } else {
            self.rows.get(ix)
        }
    }

    fn compare(numeric: bool, a: &SharedString, b: &SharedString) -> std::cmp::Ordering {
        if numeric {
            let parse = |s: &SharedString| s.trim().parse::<f64>().ok();
            match (parse(a), parse(b)) {
                (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => a.cmp(b),
            }
        } else {
            a.cmp(b)
        }
    }
}

/// How wide `text` is drawn on one line in `style` at `size`. Cut at
/// [`FIT_CHARS`], and a line break drawn as a space, as the cell draws it.
fn text_width(window: &Window, style: &TextStyle, text: &str, size: Pixels) -> Pixels {
    let line: String = text
        .chars()
        .take(FIT_CHARS)
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    if line.is_empty() {
        return px(0.);
    }
    let run = style.to_run(line.len());
    window.text_system().shape_line(line.into(), size, &[run], None).width
}

impl TableDelegate for ZedisTextTable {
    fn columns_count(&self, _cx: &App) -> usize {
        self.gpui_columns.len()
    }

    fn rows_count(&self, _cx: &App) -> usize {
        self.visible_len()
    }

    fn column(&self, index: usize, _cx: &App) -> Column {
        self.gpui_columns[index].clone()
    }

    fn perform_sort(&mut self, col_ix: usize, sort: ColumnSort, _: &mut Window, _: &mut Context<TableState<Self>>) {
        self.set_sort(col_ix, sort);
    }

    /// Fit a column to its widest cell and its title, as a double-click on
    /// its edge asks — the cells in the style the table was last drawn in,
    /// so nothing is fitted before its first frame.
    fn fit_column(&mut self, col_ix: usize, window: &mut Window, cx: &mut Context<TableState<Self>>) -> Option<Pixels> {
        let style = self.text_style.clone()?;
        let column = self.columns.get(col_ix)?;
        let rem = window.rem_size();
        let cell_size = style.font_size.to_pixels(rem);
        // The title is drawn `text_sm`, beside the sort arrow when the column
        // sorts: a 0.75rem icon with 2px on each side.
        let mut widest = text_width(window, &style, &column.title, rems(0.875).to_pixels(rem));
        if column.sortable {
            widest += rems(0.75).to_pixels(rem) + px(4.);
        }
        let icon = rems(1.).to_pixels(rem);
        for row in self.visible_iter().take(FIT_ROWS) {
            let style_of = self.cell_style.as_ref().map(|provider| provider(col_ix, row, cx));
            let icon_only = style_of.as_ref().is_some_and(|cell| cell.icon_only);
            let mut width = if icon_only {
                px(0.)
            } else {
                row.get(col_ix)
                    .map_or(px(0.), |text| text_width(window, &style, text, cell_size))
            };
            if style_of.is_some_and(|cell| cell.icon.is_some()) {
                width += icon;
            }
            widest = widest.max(width);
        }
        Some(widest)
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if col_ix == 0 {
            self.text_style = Some(window.text_style());
        }
        let column = &self.gpui_columns[col_ix];
        // h_flex (items_center) matches render_td, so header text is
        // vertically centered like the cells.
        h_flex()
            .size_full()
            .when_some(column.paddings, |this, paddings| this.paddings(paddings))
            .child(
                Label::new(column.name.clone())
                    .text_align(column.align)
                    .text_color(cx.theme().muted_foreground)
                    .text_sm()
                    .flex_1(),
            )
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if let Some(renderer) = &self.cell_render
            && let Some(row) = self.visible_row(row_ix)
            && let Some(element) = renderer(row_ix, col_ix, row, window, cx)
        {
            return element;
        }
        let column = &self.gpui_columns[col_ix];
        let (value, actions, style): (SharedString, Vec<CellAction>, CellStyle) = match self.visible_row(row_ix) {
            Some(row) => (
                row.get(col_ix).cloned().unwrap_or_else(|| "--".into()),
                self.cell_action
                    .as_ref()
                    .map(|provider| provider(col_ix, row))
                    .unwrap_or_default(),
                self.cell_style
                    .as_ref()
                    .map(|provider| provider(col_ix, row, cx))
                    .unwrap_or_default(),
            ),
            None => ("--".into(), Vec::new(), CellStyle::default()),
        };
        let group_name: SharedString = format!("text-td-{row_ix}-{col_ix}").into();
        let copied_message = self.copied_message.clone();
        let copy_id: SharedString = format!("text-td-copy-{row_ix}-{col_ix}").into();
        let actions_id: SharedString = format!("text-td-actions-{row_ix}-{col_ix}").into();
        let mut copy_button =
            Button::new(copy_id)
                .ghost()
                .xsmall()
                .icon(IconName::Copy)
                .on_click(move |_, window, cx: &mut App| {
                    cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()));
                    window.push_notification(Notification::info(copied_message.clone()), cx);
                });
        if !self.copy_tooltip.is_empty() {
            copy_button = copy_button.tooltip(self.copy_tooltip.clone());
        }
        let label_value = self
            .visible_row(row_ix)
            .and_then(|row| row.get(col_ix).cloned())
            .unwrap_or_else(|| "--".into());
        let mut label = Label::new(label_value).text_align(column.align).text_ellipsis();
        if let Some(color) = style.color {
            label = label.text_color(color);
        }
        let badge_text_color = cx.theme().foreground.opacity(0.75);
        // The fill under the hover buttons: the hovered row's own colour,
        // made opaque so the text they sit on does not show through.
        let actions_bg = cx.theme().background.blend(cx.theme().table_hover);
        let actions_inset = column.paddings.map(|paddings| paddings.right).unwrap_or_default();
        h_flex()
            .size_full()
            .relative()
            .when_some(column.paddings, |this, paddings| this.paddings(paddings))
            .group(group_name.clone())
            .overflow_hidden()
            .when_some(style.icon, |this, icon| this.child(icon))
            .when(!style.icon_only, |this| {
                if let Some(badge) = style.badge {
                    this.child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_1p5()
                            .child(label.whitespace_nowrap().min_w_0())
                            .child(
                                Tag::secondary()
                                    .small()
                                    .flex_none()
                                    .px_1()
                                    .py_0()
                                    .child(Label::new(badge).text_xs().text_color(badge_text_color)),
                            ),
                    )
                } else {
                    this.child(label.flex_1().min_w_0())
                }
            })
            .when(style.icon_only, |this| this.child(h_flex().flex_1()))
            .child(
                // Hover-only buttons: copy, plus the panel's own action. A
                // flex row on purpose — a bare `div()` is block layout and
                // stacks the two buttons vertically inside a one-line cell,
                // clipping both. Drawn over the end of the cell, not beside
                // the label: reserving their width for the moment the
                // pointer arrives cost every cell of every table ~32px of
                // text, and cut "5.4h idle" in a column 130px wide.
                h_flex()
                    .id(actions_id)
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(actions_inset)
                    .gap_0p5()
                    .bg(actions_bg)
                    .invisible()
                    .group_hover(group_name, |style| style.visible())
                    .on_click(|_, _, cx: &mut App| cx.stop_propagation())
                    .children(actions.into_iter().enumerate().map(|(ix, action)| {
                        let on_click = action.on_click.clone();
                        let action_id: SharedString = format!("text-td-action-{row_ix}-{col_ix}-{ix}").into();
                        Button::new(action_id)
                            .ghost()
                            .xsmall()
                            .icon(action.icon)
                            .tooltip(action.tooltip.clone())
                            .on_click(move |_, window, cx: &mut App| on_click(window, cx))
                    }))
                    .child(copy_button),
            )
            .into_any_element()
    }

    fn has_more(&self, _cx: &App) -> bool {
        false
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        mut menu: PopupMenu,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        for action in self.row_actions(row_ix) {
            let on_click = action.on_click;
            menu = menu.item(
                PopupMenuItem::new(action.tooltip)
                    .icon(action.icon)
                    .on_click(move |_, window, cx| on_click(window, cx)),
            );
        }
        menu
    }

    fn load_more_threshold(&self) -> usize {
        0
    }

    fn load_more(&mut self, _window: &mut Window, _cx: &mut Context<TableState<Self>>) {}
}

#[cfg(test)]
mod tests {
    use super::{ColumnSort, TextColumn, ZedisTextTable};
    use gpui::{AnyWindowHandle, AppContext as _, SharedString, TestAppContext, px};
    use gpui_kit::component::table::TableState;
    use gpui_kit::test::TestWindowExt;

    /// A double-click on a column's edge fits it to its widest cell, and to
    /// its title where every cell is shorter — measured in the style the
    /// table is drawn in.
    #[gpui::test]
    fn a_column_fits_its_widest_cell_as_drawn(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let mut table = ZedisTextTable::new(
            vec![
                TextColumn::new("cmd", "Command", 40.),
                TextColumn::new("rate", "Calls per second", 40.),
            ],
            "copied",
        );
        let rows = |command: &str| -> Vec<Vec<SharedString>> {
            vec![
                vec!["GET".into(), "1".into()],
                vec![command.to_string().into(), "2".into()],
            ]
        };
        table.set_rows(rows("CLIENT KILL ID 4242 SKIPME no TYPE normal"));
        let window = cx.add_window(|window, cx| TableState::new(table, window, cx));
        let any: AnyWindowHandle = window.into();
        let fit = |cx: &mut TestAppContext, col_ix: usize| {
            window
                .update(cx, |table, window, cx| {
                    let fitted = table.fit_col(col_ix, window, cx);
                    (fitted, table.col_width(col_ix).expect("a column").as_f32())
                })
                .expect("the window is open")
        };
        let draw = |cx: &mut TestAppContext| {
            cx.update_window(any, |_, window, cx| window.render_frame(cx))
                .expect("the window is open");
        };

        draw(cx);
        let (fitted, long) = fit(cx, 0);
        assert!(fitted);
        assert!(long > 150., "the long command is far wider than 40px: {long}");

        window
            .update(cx, |table, _, _| table.delegate_mut().set_rows(rows("SET")))
            .expect("the window is open");
        draw(cx);
        let (_, short) = fit(cx, 0);
        assert!(short < long, "shorter cells, a narrower column: {short} < {long}");
        let (_, rate) = fit(cx, 1);
        assert!(rate > short, "one-digit cells under a long title fit the title: {rate}");
    }

    /// A filling column has what the others leave of the table's width and
    /// never less than its own; the others keep theirs. A panel used to
    /// work this out once, from the window as it was when it opened.
    #[test]
    fn a_filling_column_takes_what_the_others_leave() {
        let mut table = ZedisTextTable::new(
            vec![
                TextColumn::new("time", "Time", 180.),
                TextColumn::new("args", "Args", 200.).fills(),
                TextColumn::new("client", "Client", 220.),
            ],
            "copied",
        );
        let widths = |table: &ZedisTextTable| -> Vec<f32> {
            table.gpui_columns.iter().map(|column| column.width.as_f32()).collect()
        };
        assert_eq!(widths(&table), vec![180., 200., 220.]);

        assert!(table.fit_to(px(1000.)));
        assert_eq!(widths(&table), vec![180., 590., 220.]);
        // The same width again is no change, and no reason to redraw.
        assert!(!table.fit_to(px(1000.)));
        // Narrower than everything at its least: the column keeps that,
        // and the table scrolls sideways.
        assert!(table.fit_to(px(500.)));
        assert_eq!(widths(&table), vec![180., 200., 220.]);

        // Nothing fills: the widths are the ones that were asked for.
        let mut fixed = ZedisTextTable::new(vec![TextColumn::new("a", "A", 100.)], "copied");
        assert!(!fixed.fit_to(px(1000.)));
    }

    /// A refit hands the table its columns again, so they have to carry
    /// the sort its header shows — the arrow would otherwise go back to
    /// "unsorted" over rows that are still sorted.
    #[test]
    fn the_columns_carry_the_sort_the_header_shows() {
        let mut table = ZedisTextTable::new(
            vec![
                TextColumn::new("a", "A", 100.).sortable(),
                TextColumn::new("b", "B", 100.).sortable(),
                TextColumn::new("c", "C", 100.),
            ],
            "copied",
        );
        table.set_sort(1, ColumnSort::Descending);
        let sorts: Vec<_> = table.gpui_columns.iter().map(|column| column.sort).collect();
        assert!(matches!(sorts[0], Some(ColumnSort::Default)));
        assert!(matches!(sorts[1], Some(ColumnSort::Descending)));
        assert!(sorts[2].is_none());
    }

    fn row(cells: &[&str]) -> Vec<SharedString> {
        cells.iter().map(|c| SharedString::from(c.to_string())).collect()
    }

    fn table() -> ZedisTextTable {
        ZedisTextTable::new(
            vec![
                TextColumn::new("time", "Time", 100.),
                TextColumn::new("cmd", "Command", 100.).sortable(),
                TextColumn::new("n", "Calls", 60.).sortable().numeric(),
            ],
            "copied",
        )
        .filter_columns(&["cmd"])
    }

    #[test]
    fn ring_buffer_keeps_the_newest() {
        let mut t = table().max_rows(2);
        t.push_front(row(&["1", "GET", "1"]));
        t.push_front(row(&["2", "SET", "2"]));
        t.push_front(row(&["3", "DEL", "3"]));
        assert_eq!(t.total_len(), 2);
        assert_eq!(t.visible_rows()[0][0].as_ref(), "3");
        assert_eq!(t.visible_rows()[1][0].as_ref(), "2");
        let mut t = table().max_rows(2);
        t.push_back(row(&["1", "GET", "1"]));
        t.push_back(row(&["2", "SET", "2"]));
        t.push_back(row(&["3", "DEL", "3"]));
        assert_eq!(t.visible_rows()[0][0].as_ref(), "2");
    }

    #[test]
    fn keyword_filters_only_the_chosen_columns_case_insensitively() {
        let mut t = table();
        t.set_rows(vec![
            row(&["1", "GET", "1"]),
            row(&["2", "get-ish", "2"]),
            row(&["3", "SET", "3"]),
        ]);
        t.set_filter("get");
        assert!(t.is_filtered());
        assert_eq!(t.visible_len(), 2);
        assert_eq!(t.total_len(), 3);
        // The time column is not searched.
        t.set_filter("3");
        assert_eq!(t.visible_len(), 0);
        t.set_filter("");
        assert_eq!(t.visible_len(), 3);
        // A push after a filter shows up once refiltered.
        t.set_filter("del");
        t.push_front(row(&["4", "DEL", "4"]));
        assert_eq!(t.visible_len(), 0);
        t.refilter();
        assert_eq!(t.visible_len(), 1);
    }

    /// Asc, desc, then unsorted: the third click gives the rows back in
    /// the order they came, and a sort holds across new rows and a filter.
    #[test]
    fn the_third_header_click_gives_back_the_rows_own_order() {
        let firsts =
            |t: &ZedisTextTable| -> Vec<String> { t.visible_rows().iter().map(|row| row[0].to_string()).collect() };
        let mut t = table();
        t.set_rows(vec![
            row(&["1", "b", "20"]),
            row(&["2", "a", "3"]),
            row(&["3", "c", "100"]),
        ]);
        t.set_sort(2, ColumnSort::Ascending);
        assert_eq!(firsts(&t), ["2", "1", "3"], "numeric, ascending");
        t.set_sort(2, ColumnSort::Descending);
        assert_eq!(firsts(&t), ["3", "1", "2"]);
        t.push_front_batch(vec![row(&["4", "d", "50"])]);
        assert_eq!(firsts(&t), ["3", "4", "1", "2"], "a new row takes its sorted place");
        t.set_filter("a");
        assert_eq!(firsts(&t), ["2"]);
        t.set_filter("");
        t.set_sort(2, ColumnSort::Default);
        assert_eq!(firsts(&t), ["4", "1", "2", "3"], "insertion order, newest pushed first");
        assert!(!t.is_filtered());
    }

    /// A batch keeps the filtered view in step without a full refilter —
    /// the matches join its front, a trimmed match leaves its end — and
    /// ends where a push-then-refilter would.
    #[test]
    fn a_pushed_batch_keeps_the_filtered_view_in_step() {
        let mut t = table().max_rows(4);
        t.set_filter("get");
        t.push_front_batch(vec![
            row(&["1", "GET", "1"]),
            row(&["2", "SET", "2"]),
            row(&["3", "get-x", "3"]),
        ]);
        assert_eq!(t.visible_len(), 2);
        assert_eq!(t.visible_rows()[0][0].as_ref(), "3", "newest first");
        // Past the cap: row 1 (a match) and row 2 are trimmed.
        t.push_front_batch(vec![
            row(&["4", "DEL", "4"]),
            row(&["5", "GET", "5"]),
            row(&["6", "SET", "6"]),
        ]);
        let incremental = t.visible_rows();
        t.refilter();
        assert_eq!(incremental, t.visible_rows(), "the same as a full refilter");
        let firsts: Vec<&str> = incremental.iter().map(|row| row[0].as_ref()).collect();
        assert_eq!(firsts, ["5", "3"]);
        // More than the cap in one batch.
        t.push_front_batch((10..20).map(|n| row(&[&n.to_string(), "GET", "0"])));
        let incremental = t.visible_rows();
        t.refilter();
        assert_eq!(incremental, t.visible_rows());
        assert_eq!(t.visible_len(), 4);
        // Unfiltered, it is plain pushes.
        t.set_filter("");
        t.push_front_batch(vec![row(&["30", "SET", "0"])]);
        assert_eq!(t.visible_rows()[0][0].as_ref(), "30");
        assert_eq!(t.total_len(), 4);
    }

    #[test]
    fn row_filter_combines_with_the_keyword_and_sort_reads_a_payload_cell() {
        use std::rc::Rc;
        let mut t = ZedisTextTable::new(
            vec![
                TextColumn::new("name", "Name", 100.),
                // Displays "1.2 MB" but sorts by the raw bytes in cell 2.
                TextColumn::new("size", "Size", 100.).sort_by_cell(2),
            ],
            "copied",
        );
        t.set_rows(vec![
            row(&["a", "9 B", "9"]),
            row(&["b", "1.2 KB", "1200"]),
            row(&["c", "10 B", "10"]),
        ]);
        t.set_row_filter(Some(Rc::new(|cells: &[SharedString]| cells[0].as_ref() != "b")));
        assert!(t.is_filtered());
        assert_eq!(t.visible_len(), 2);
        t.set_filter("c");
        assert_eq!(t.visible_len(), 1, "keyword and predicate both apply");
        t.set_filter("");
        t.set_row_filter(None);
        assert!(!t.is_filtered());
        // Payload cells are carried but not counted as columns.
        assert_eq!(t.column_keys().len(), 2);
        assert_eq!(t.visible_rows()[1].len(), 3);
    }

    #[test]
    fn numeric_columns_compare_as_numbers() {
        use super::ZedisTextTable as T;
        let a = SharedString::from("9");
        let b = SharedString::from("10");
        assert_eq!(
            T::compare(false, &a, &b),
            std::cmp::Ordering::Greater,
            "text: \"9\" > \"10\""
        );
        assert_eq!(T::compare(true, &a, &b), std::cmp::Ordering::Less, "number: 9 < 10");
        // Unparsable cells sort after numbers.
        let n = SharedString::from("n/a");
        assert_eq!(T::compare(true, &b, &n), std::cmp::Ordering::Less);
    }

    #[gpui::test]
    fn keyboard_enter_context_menu_and_double_click_activate_rows(cx: &mut TestAppContext) {
        use super::{CellAction, bind_text_table_double_click, text_table};
        use gpui::{Context, Entity, Focusable, Render, Subscription, Window, div, prelude::*};
        use gpui_kit::assets::IconName;
        use gpui_kit::component::Root;
        use gpui_kit::component::table::{DataTable, TableEvent};
        use std::cell::RefCell;
        use std::rc::Rc;

        cx.update(gpui_kit::component::init);

        let picked = Rc::new(RefCell::new(Vec::<String>::new()));
        let picked_for_action = picked.clone();

        let mut table = ZedisTextTable::new(
            vec![
                TextColumn::new("name", "Name", 180.),
                TextColumn::new("count", "Count", 80.),
            ],
            "copied",
        )
        .cell_action(Rc::new(move |col_ix, cells| {
            if col_ix != 0 {
                return Vec::new();
            }
            let Some(name) = cells.first().cloned() else {
                return Vec::new();
            };
            let picked = picked_for_action.clone();
            vec![CellAction {
                icon: IconName::Play,
                tooltip: "Open item".into(),
                on_click: Rc::new(move |_, _| picked.borrow_mut().push(name.to_string())),
            }]
        }));
        table.set_rows(vec![vec!["events".into(), "3".into()], vec!["jobs".into(), "1".into()]]);

        struct Host {
            table_state: Entity<TableState<ZedisTextTable>>,
            _sub: Subscription,
        }
        impl Render for Host {
            fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .w(px(320.))
                    .h(px(200.))
                    .child(text_table(&self.table_state, DataTable::new(&self.table_state)))
            }
        }

        let mut table_state_out = None;
        let window = cx.add_window(|window, cx| {
            let table_state = cx.new(|cx| TableState::new(table, window, cx));
            let _sub = bind_text_table_double_click(&table_state, window, cx);
            table_state_out = Some(table_state.clone());
            let host = cx.new(|_| Host { table_state, _sub });
            Root::new(host, window, cx)
        });
        let any: AnyWindowHandle = window.into();
        let table_state = table_state_out.expect("table_state initialized");

        // Enter on focused row invokes its primary CellAction.
        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            table_state.update(cx, |table, cx| {
                table.set_selected_row(1, cx);
                table.focus_handle(cx).focus(window, cx);
            });
            window.render_frame(cx);
        })
        .expect("focus row 1");
        cx.simulate_keystrokes(any, "enter");
        cx.run_until_parked();
        assert_eq!(*picked.borrow(), vec!["jobs"]);

        // Right-clicking a row exposes CellActions in the PopupMenu.
        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            window.right_click(("row", 0usize), cx);
        })
        .expect("right click row 0");
        cx.run_until_parked();
        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            let mut menu = window.within("popup-menu");
            assert!(menu.find_by_label("Open item").visible());
            menu.click(0usize, cx);
        })
        .expect("click context menu item");
        cx.run_until_parked();
        assert_eq!(*picked.borrow(), vec!["jobs", "events"]);

        // DoubleClickedRow also triggers row activation, prioritizing on_row_activate.
        let activated = Rc::new(RefCell::new(Vec::<String>::new()));
        let activated_cb = activated.clone();
        table_state.update(cx, |table, cx| {
            *table.delegate_mut() = ZedisTextTable::new(vec![TextColumn::new("name", "Name", 180.)], "copied")
                .on_row_activate(Rc::new(move |cells, _, _| {
                    if let Some(name) = cells.first() {
                        activated_cb.borrow_mut().push(format!("activate:{name}"));
                    }
                }));
            table
                .delegate_mut()
                .set_rows(vec![vec!["alpha".into()], vec!["beta".into()]]);
            cx.emit(TableEvent::DoubleClickedRow(0));
        });
        cx.run_until_parked();
        assert_eq!(*activated.borrow(), vec!["activate:alpha"]);
    }
}
