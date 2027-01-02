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

#[cfg(test)]
mod tests;

use super::{CollectionProjection, KvTableColumn, KvTableColumnType, PRIMARY_COL_IX, select_offset};
use crate::helpers::{get_mono_font_family, group_thousands};
use crate::states::{DataFormat, RowDensity, ZedisGlobalStore, i18n_common, i18n_key_tree, i18n_kv_table};
use gpui::{AnyElement, App, ClipboardItem, Edges, Hsla, Pixels, SharedString, TextAlign, Window, prelude::*, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    h_flex,
    label::Label,
    menu::{PopupMenu, PopupMenuItem},
    notification::Notification,
    table::{Column, ColumnSort, TableDelegate, TableState},
    tag::Tag,
};
use rust_i18n::t;
use std::{cell::Cell, collections::HashSet, rc::Rc, sync::Arc};

/// Maximum automatic `DataTable` scroll-continuation batches per filter query
/// on client-filtered collections (`List` / `Stream`). Prevents an unbounded
/// fetch loop when 1..49 rows match while pausing for explicit "Load more".
pub(crate) const CLIENT_FILTER_AUTO_LOAD_CAP: usize = 2;

/// Test/element ID for a uniform format badge hoisted into a column header.
const HEADER_FORMAT_CHIP_ID: &str = "kv-header-format";
/// Test/element ID for a per-cell format badge shown when formats are mixed.
const CELL_FORMAT_CHIP_ID: &str = "kv-cell-format";
/// Minimum column width (in pixels) needed to display inline header format
/// tags and hover copy buttons without truncating the header or occluding
/// cell prefixes.
const NARROW_COLUMN_THRESHOLD: f32 = 140.0;

/// What a row's right-click menu offers besides copying.
#[derive(Clone, Copy, Default)]
pub struct KvRowMenu {
    pub openable: bool,
    pub editable: bool,
    pub removable: bool,
    pub ttl: bool,
}

/// A row-menu choice the table carries out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KvRowAction {
    Open(usize),
    Remove(usize),
    SetTtl(usize),
    RemoveTtl(usize),
}

pub type KvRowActionHandler = Rc<dyn Fn(KvRowAction, &mut Window, &mut App)>;
pub type KvLoadMoreHandler = Rc<dyn Fn(&mut Window, &mut App) -> bool>;
pub type KvToggleReverseHandler = Rc<dyn Fn(bool, &mut App)>;
pub type KvActionCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Empty-state metadata mirrored from [`ZedisKvTable`] so `DataTable::render_empty`
/// can offer contextual Load more / Clear filter / + Add actions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KvEmptyState {
    pub has_filter: bool,
    pub keyword: SharedString,
    pub can_add: bool,
    pub is_write_locked: bool,
    pub loading: bool,
}

/// Non-generic table delegate bridging gpui-kit `DataTable` and [`CollectionProjection`].
pub struct ZedisKvDelegate {
    table_columns: Vec<KvTableColumn>,
    projection_cols: Vec<usize>,
    processing: Rc<Cell<bool>>,
    projection: Arc<CollectionProjection>,
    columns: Vec<Column>,
    uniform_formats: Vec<Option<DataFormat>>,
    selected_rows: HashSet<usize>,
    row_density: RowDensity,
    open_row: Option<usize>,
    inspector_open: bool,
    row_menu: KvRowMenu,
    client_filter_auto_loads: usize,
    empty_state: KvEmptyState,
    on_row_action: Option<KvRowActionHandler>,
    on_load_more: Option<KvLoadMoreHandler>,
    on_toggle_reverse: Option<KvToggleReverseHandler>,
    on_clear_filter: Option<KvActionCallback>,
    on_add_row: Option<KvActionCallback>,
}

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

/// Builds the default 1-based projection column mapping (`0` for `Select`/`Index`, `1..` for `Value`).
pub(crate) fn default_projection_cols(columns: &[KvTableColumn]) -> Vec<usize> {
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

fn build_ui_columns(
    columns: &[KvTableColumn],
    projection_cols: &[usize],
    projection: &CollectionProjection,
    row_density: RowDensity,
) -> Vec<Column> {
    let support_reverse = projection.spec().support_reverse;
    let is_reverse = projection.current_reverse();
    columns
        .iter()
        .enumerate()
        .map(|(ix, item)| {
            let is_primary = item.column_type == KvTableColumnType::Value
                && projection_cols.get(ix).copied() == Some(PRIMARY_COL_IX);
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
fn compute_uniform_formats(
    table_columns: &[KvTableColumn],
    projection_cols: &[usize],
    projection: &CollectionProjection,
) -> Vec<Option<DataFormat>> {
    let rows_count = projection.rows_count();
    table_columns
        .iter()
        .enumerate()
        .map(|(col_ix, column)| {
            if column.column_type != KvTableColumnType::Value || rows_count == 0 {
                return None;
            }
            let proj_col = projection_cols.get(col_ix).copied().unwrap_or(0);
            let first = projection.element(0, proj_col).map(|element| element.format())?;
            if first == DataFormat::Text {
                return None;
            }
            for row_ix in 1..rows_count {
                match projection.element(row_ix, proj_col).map(|element| element.format()) {
                    Some(format) if format == first => {}
                    _ => return None,
                }
            }
            Some(first)
        })
        .collect()
}

fn format_chip(format: DataFormat, label_id: &'static str, text_color: Hsla) -> Tag {
    Tag::secondary().small().flex_none().px_1().py_0().child(
        Label::new(format.as_str())
            .id(label_id)
            .text_xs()
            .text_color(text_color),
    )
}

impl ZedisKvDelegate {
    pub fn new(
        columns: Vec<KvTableColumn>,
        projection: Arc<CollectionProjection>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let projection_cols = default_projection_cols(&columns);
        Self::new_with_projection_cols(columns, projection_cols, projection, window, cx)
    }

    pub fn new_with_projection_cols(
        columns: Vec<KvTableColumn>,
        projection_cols: Vec<usize>,
        projection: Arc<CollectionProjection>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let row_density = cx
            .try_global::<ZedisGlobalStore>()
            .map(|store| store.read(cx).row_density())
            .unwrap_or_default();
        let ui_columns = build_ui_columns(&columns, &projection_cols, projection.as_ref(), row_density);
        let uniform_formats = compute_uniform_formats(&columns, &projection_cols, projection.as_ref());

        Self {
            table_columns: columns,
            projection_cols,
            columns: ui_columns,
            uniform_formats,
            projection,
            processing: Rc::new(Cell::new(false)),
            selected_rows: HashSet::new(),
            row_density,
            open_row: None,
            inspector_open: false,
            row_menu: KvRowMenu::default(),
            client_filter_auto_loads: 0,
            empty_state: KvEmptyState::default(),
            on_row_action: None,
            on_load_more: None,
            on_toggle_reverse: None,
            on_clear_filter: None,
            on_add_row: None,
        }
    }

    pub fn set_row_density(&mut self, density: RowDensity) {
        if self.row_density == density {
            return;
        }
        self.row_density = density;
        for (col, table_col) in self.columns.iter_mut().zip(self.table_columns.iter()) {
            col.paddings = Some(column_paddings(table_col.column_type, density));
        }
    }

    pub fn toggle_row_selection(&mut self, row_ix: usize) -> bool {
        if row_ix >= self.projection.rows_count() {
            return false;
        }
        if !self.selected_rows.remove(&row_ix) {
            self.selected_rows.insert(row_ix);
        }
        true
    }

    pub fn set_open_row(&mut self, row: Option<usize>) {
        self.open_row = row;
    }

    pub fn set_inspector_open(&mut self, open: bool) {
        self.inspector_open = open;
    }

    fn suppress_inline_chrome(&self, column: &Column) -> bool {
        self.inspector_open || self.open_row.is_some() || column.width < px(NARROW_COLUMN_THRESHOLD)
    }

    pub fn set_row_menu(&mut self, menu: KvRowMenu) {
        self.row_menu = menu;
    }

    pub fn set_empty_state(&mut self, empty_state: KvEmptyState) {
        self.empty_state = empty_state;
    }

    pub fn reset_client_filter_auto_loads(&mut self) {
        self.client_filter_auto_loads = 0;
    }

    pub fn on_row_action(&mut self, handler: KvRowActionHandler) {
        self.on_row_action = Some(handler);
    }

    pub fn on_load_more(&mut self, handler: KvLoadMoreHandler) {
        self.on_load_more = Some(handler);
    }

    pub fn on_toggle_reverse(&mut self, handler: KvToggleReverseHandler) {
        self.on_toggle_reverse = Some(handler);
    }

    pub fn on_clear_filter(&mut self, handler: KvActionCallback) {
        self.on_clear_filter = Some(handler);
    }

    pub fn on_add_row(&mut self, handler: KvActionCallback) {
        self.on_add_row = Some(handler);
    }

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

    pub fn projection(&self) -> Arc<CollectionProjection> {
        self.projection.clone()
    }

    pub fn uniform_format(&self, col_ix: usize) -> Option<DataFormat> {
        self.uniform_formats.get(col_ix).copied().flatten()
    }

    fn refresh_uniform_formats(&mut self) {
        self.uniform_formats =
            compute_uniform_formats(&self.table_columns, &self.projection_cols, self.projection.as_ref());
    }

    pub fn set_projection(&mut self, projection: Arc<CollectionProjection>) {
        let filter_changed = self.projection.filter_keyword() != projection.filter_keyword();
        let reloaded_or_switched = self.projection.key_type() != projection.key_type()
            || projection.loaded_count() < self.projection.loaded_count();
        if filter_changed || reloaded_or_switched {
            self.client_filter_auto_loads = 0;
        }
        self.projection = projection;
        self.processing = Rc::new(Cell::new(false));
        self.refresh_uniform_formats();
    }

    fn trigger_manual_load_more(
        done: bool,
        processing: &Rc<Cell<bool>>,
        on_load_more: Option<&KvLoadMoreHandler>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if done || processing.replace(true) {
            return;
        }
        let started = on_load_more.is_some_and(|handler| handler(window, cx));
        if !started {
            processing.set(false);
        }
    }

    fn empty_state_copy(&self, cx: &App) -> (SharedString, Option<SharedString>) {
        let has_filter = self.empty_state.has_filter || self.projection.has_active_keyword();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        if has_filter {
            let title = i18n_kv_table(cx, "empty_filter_title");
            let desc = if !self.projection.is_done() && self.projection.spec().filters_client_side {
                Some(
                    t!(
                        "kv_table.empty_filter_partial_desc",
                        loaded = group_thousands(self.projection.loaded_count() as u64),
                        locale = &locale
                    )
                    .to_string()
                    .into(),
                )
            } else {
                let keyword = self
                    .projection
                    .filter_keyword()
                    .filter(|kw| !kw.is_empty())
                    .cloned()
                    .unwrap_or_else(|| self.empty_state.keyword.clone());
                (!keyword.is_empty()).then(|| {
                    t!(
                        "kv_table.empty_filter_desc",
                        keyword = keyword.as_ref(),
                        locale = &locale
                    )
                    .to_string()
                    .into()
                })
            };
            return (title, desc);
        }
        if !self.projection.is_done() {
            return (i18n_kv_table(cx, "empty_partial_title"), None);
        }
        (i18n_kv_table(cx, "empty_title"), Some(i18n_kv_table(cx, "empty_desc")))
    }

    fn render_empty_actions(&self, cx: &mut Context<TableState<Self>>) -> Vec<AnyElement> {
        let mut actions = Vec::new();
        let has_more = !self.projection.is_done();
        let has_filter = self.empty_state.has_filter || self.projection.has_active_keyword();
        let is_loading = self.processing.get() || self.empty_state.loading;

        if has_more {
            let processing = self.processing.clone();
            let on_load_more = self.on_load_more.clone();
            let done = self.projection.is_done();
            actions.push(
                Button::new("kv-table-empty-load-more")
                    .primary()
                    .small()
                    .icon(IconName::ChevronsDown)
                    .label(i18n_key_tree(cx, "load_more"))
                    .loading(is_loading)
                    .disabled(is_loading)
                    .on_click(move |_, window, cx| {
                        Self::trigger_manual_load_more(done, &processing, on_load_more.as_ref(), window, cx);
                    })
                    .into_any_element(),
            );
        }
        if has_filter {
            let on_clear_filter = self.on_clear_filter.clone();
            actions.push(
                Button::new("kv-table-empty-clear-filter")
                    .outline()
                    .small()
                    .label(i18n_key_tree(cx, "clear_all_filters"))
                    .on_click(move |_, window, cx| {
                        if let Some(handler) = on_clear_filter.as_ref() {
                            handler(window, cx);
                        }
                    })
                    .into_any_element(),
            );
        } else if self.empty_state.can_add || self.empty_state.is_write_locked {
            let is_write_locked = self.empty_state.is_write_locked;
            let on_add_row = self.on_add_row.clone();
            let tooltip = if is_write_locked {
                i18n_common(cx, "unlock_to_continue")
            } else {
                i18n_kv_table(cx, "add_value_tooltip")
            };
            let btn = Button::new("kv-table-empty-add-btn");
            let btn = if has_more { btn.outline() } else { btn.primary() };
            actions.push(
                btn.small()
                    .icon(IconName::FilePlusCorner)
                    .label(i18n_common(cx, "add"))
                    .tooltip(tooltip)
                    .on_click(move |_, window, cx| {
                        if let Some(handler) = on_add_row.as_ref() {
                            handler(window, cx);
                        }
                    })
                    .into_any_element(),
            );
        }
        actions
    }

    pub fn clear_processing(&mut self) {
        self.processing.set(false);
    }

    pub fn has_select_column(&self) -> bool {
        self.select_column().is_some()
    }

    pub fn visible_projection_cols(&self) -> Vec<usize> {
        self.table_columns
            .iter()
            .zip(self.projection_cols.iter())
            .filter(|(column, _)| column.column_type == KvTableColumnType::Value)
            .map(|(_, &proj_col)| proj_col)
            .collect()
    }

    fn select_column(&self) -> Option<usize> {
        self.table_columns
            .iter()
            .position(|column| column.column_type == KvTableColumnType::Select)
    }

    fn projection_col(&self, col_ix: usize) -> usize {
        self.projection_cols
            .get(col_ix)
            .copied()
            .unwrap_or_else(|| col_ix.saturating_sub(select_offset(&self.table_columns)))
    }

    pub fn set_columns(&mut self, columns: Vec<KvTableColumn>) {
        let projection_cols = default_projection_cols(&columns);
        self.set_columns_with_projection_cols(columns, projection_cols);
    }

    pub fn set_columns_with_projection_cols(&mut self, columns: Vec<KvTableColumn>, projection_cols: Vec<usize>) {
        self.columns = build_ui_columns(&columns, &projection_cols, self.projection.as_ref(), self.row_density);
        self.table_columns = columns;
        self.projection_cols = projection_cols;
        self.refresh_uniform_formats();
    }
}

impl TableDelegate for ZedisKvDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.projection.rows_count()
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

        let compact = self.row_density == RowDensity::Compact;
        if self.select_column() == Some(col_ix) {
            let rows = self.projection.rows_count();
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

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        if self.projection_col(col_ix) == PRIMARY_COL_IX && self.projection.spec().support_reverse {
            let reverse = matches!(sort, ColumnSort::Descending | ColumnSort::Default);
            if let Some(handler) = self.on_toggle_reverse.as_ref() {
                handler(reverse, cx);
            }
        }
    }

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

        let compact = self.row_density == RowDensity::Compact;
        let column_type = self.table_columns.get(col_ix).map(|item| item.column_type);
        if column_type == Some(KvTableColumnType::Select) {
            let checked = self.selected_rows.contains(&row_ix);
            return base
                .justify_center()
                .items_center()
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

        let proj_col = self.projection_col(col_ix);
        let value = self.projection.get(row_ix, proj_col).unwrap_or_else(|| "--".into());
        let row_format = if self.uniform_format(col_ix).is_some() {
            None
        } else {
            self.projection
                .element(row_ix, proj_col)
                .map(|element| element.format())
                .filter(|format| *format != DataFormat::Text)
        };
        let chip_text = cx.theme().foreground.opacity(0.7);
        let group_name: SharedString = format!("td-{}-{}", row_ix, col_ix).into();
        let copied_message = i18n_common(cx, "copied_to_clipboard");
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

    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        if row_ix >= self.projection.rows_count() {
            return menu;
        }
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let copied = i18n_common(cx, "copied_to_clipboard");
        let mut menu = menu;
        for (col_ix, column) in self.table_columns.iter().enumerate() {
            if column.column_type != KvTableColumnType::Value {
                continue;
            }
            let Some(value) = self
                .projection
                .get(row_ix, self.projection_col(col_ix))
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
            if self.projection.row_expires(row_ix) {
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

    fn render_empty(&mut self, _window: &mut Window, cx: &mut Context<TableState<Self>>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let (title, description) = self.empty_state_copy(cx);
        let mut header = EmptyHeader::new()
            .media(
                EmptyMedia::new()
                    .with_variant(EmptyMediaVariant::Icon)
                    .child(Icon::new(IconName::Info)),
            )
            .title(
                EmptyTitle::new().child(
                    Label::new(title)
                        .text_sm()
                        .font_semibold()
                        .text_center()
                        .whitespace_normal(),
                ),
            );
        if let Some(desc) = description {
            header = header.description(
                EmptyDescription::new().child(
                    Label::new(desc)
                        .text_xs()
                        .text_color(muted)
                        .text_center()
                        .whitespace_normal(),
                ),
            );
        }
        let actions = self.render_empty_actions(cx);
        let mut empty = Empty::new().size_full().header(header);
        if !actions.is_empty() {
            empty = empty.content(
                EmptyContent::new().child(h_flex().w_full().flex_wrap().justify_center().gap_2().children(actions)),
            );
        }
        empty
    }

    fn has_more(&self, _: &App) -> bool {
        if self.projection.is_done() {
            return false;
        }
        if self.projection.is_client_filtered() {
            return self.client_filter_auto_loads < CLIENT_FILTER_AUTO_LOAD_CAP;
        }
        true
    }

    fn load_more_threshold(&self) -> usize {
        50
    }

    fn load_more(&mut self, window: &mut Window, cx: &mut Context<TableState<ZedisKvDelegate>>) {
        if !self.has_more(cx) || self.processing.replace(true) {
            return;
        }
        let started = self.on_load_more.as_ref().is_some_and(|handler| handler(window, cx));
        if started {
            if self.projection.is_client_filtered() {
                self.client_filter_auto_loads += 1;
            }
        } else {
            self.processing.set(false);
        }
    }
}
