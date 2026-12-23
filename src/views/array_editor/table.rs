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

use crate::{connection::ArrayEntry, helpers::get_mono_font_family, states::i18n_array_editor};
use gpui::{App, Context, Edges, SharedString, Window, prelude::*, px};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, SelectionKey, Sizable, StyledExt,
        button::{Button, ButtonVariants},
        h_flex,
        label::Label,
        menu::{PopupMenu, PopupMenuItem},
        table::{Column, TableDelegate, TableState},
        tag::Tag,
    },
};
use std::rc::Rc;

pub(super) const INDEX_COL_WIDTH: f32 = 104.0;
pub(super) const ACTIONS_COL_WIDTH: f32 = 112.0;
pub(super) const MIN_VALUE_COL_WIDTH: f32 = 220.0;
const MAX_PREVIEW_CHARS: usize = 240;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ArrayRow {
    pub(super) index: i64,
    pub(super) raw: Vec<u8>,
    pub(super) preview: SharedString,
    pub(super) is_utf8: bool,
}

impl ArrayRow {
    pub(super) fn from_entry(entry: ArrayEntry) -> Self {
        let is_utf8 = is_text_utf8(&entry.value);
        let preview = lossy_preview(&entry.value);
        Self {
            index: entry.index,
            raw: entry.value,
            preview,
            is_utf8,
        }
    }

    pub(super) fn row_id(&self) -> u64 {
        u64::try_from(self.index).unwrap_or(0)
    }
}

pub(super) fn row_copy_text(row: &ArrayRow) -> String {
    if row.is_utf8 {
        String::from_utf8_lossy(&row.raw).into_owned()
    } else {
        row.raw.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ArrayRowAction {
    Copy(i64),
    Inspect(i64),
    Edit(i64),
    Delete(i64),
}

pub(super) type RowActionCallback = Rc<dyn Fn(ArrayRowAction, &mut Window, &mut App)>;
pub(super) type LoadMoreCallback = Rc<dyn Fn(&mut Window, &mut App)>;

pub(super) struct ArrayTableDelegate {
    rows: Vec<ArrayRow>,
    columns: Vec<Column>,
    col_titles: [SharedString; 3],
    readonly: bool,
    has_more: bool,
    loading_more: bool,
    on_action: RowActionCallback,
    on_load_more: LoadMoreCallback,
    binary_badge: SharedString,
    copy_tooltip: SharedString,
    inspect_tooltip: SharedString,
    edit_tooltip: SharedString,
    delete_tooltip: SharedString,
}

impl ArrayTableDelegate {
    pub(super) fn new(readonly: bool, on_action: RowActionCallback, on_load_more: LoadMoreCallback, cx: &App) -> Self {
        let col_titles = [
            i18n_array_editor(cx, "col_index"),
            i18n_array_editor(cx, "col_value"),
            i18n_array_editor(cx, "col_actions"),
        ];
        let cell_pad = Edges {
            top: px(4.),
            right: px(8.),
            bottom: px(4.),
            left: px(8.),
        };
        let columns = vec![
            Column::new("index", col_titles[0].clone())
                .width(px(INDEX_COL_WIDTH))
                .min_width(px(72.))
                .text_right()
                .paddings(cell_pad),
            Column::new("value", col_titles[1].clone())
                .width(px(480.))
                .min_width(px(MIN_VALUE_COL_WIDTH))
                .max_width(px(2000.))
                .paddings(cell_pad),
            Column::new("actions", col_titles[2].clone())
                .width(px(ACTIONS_COL_WIDTH))
                .min_width(px(84.))
                .text_right()
                .paddings(cell_pad),
        ];

        Self {
            rows: Vec::new(),
            columns,
            col_titles,
            readonly,
            has_more: false,
            loading_more: false,
            on_action,
            on_load_more,
            binary_badge: i18n_array_editor(cx, "binary_badge"),
            copy_tooltip: i18n_array_editor(cx, "copy_value_tooltip"),
            inspect_tooltip: i18n_array_editor(cx, "inspect_value_tooltip"),
            edit_tooltip: i18n_array_editor(cx, "edit_value_tooltip"),
            delete_tooltip: i18n_array_editor(cx, "delete_row_tooltip"),
        }
    }

    pub(super) fn set_rows(&mut self, rows: Vec<ArrayRow>, has_more: bool, loading_more: bool) {
        self.rows = rows;
        self.has_more = has_more;
        self.loading_more = loading_more;
    }

    pub(super) fn set_loading_more(&mut self, loading_more: bool) {
        self.loading_more = loading_more;
    }

    pub(super) fn set_readonly(&mut self, readonly: bool) {
        self.readonly = readonly;
    }

    pub(super) fn set_value_width(&mut self, total_width: f32) {
        if total_width <= 0.0 {
            return;
        }
        let target = (total_width - INDEX_COL_WIDTH - ACTIONS_COL_WIDTH - 16.0).max(MIN_VALUE_COL_WIDTH);
        if let Some(col) = self.columns.get_mut(1) {
            col.width = px(target);
        }
    }

    fn render_actions_cell(&self, row: &ArrayRow) -> impl IntoElement {
        let row_id = row.row_id();
        let index = row.index;
        let on_copy = self.on_action.clone();
        let on_primary = self.on_action.clone();
        let on_delete = self.on_action.clone();
        let readonly = self.readonly;

        let primary_btn = if readonly {
            Button::new(("array-row-inspect", row_id))
                .ghost()
                .xsmall()
                .icon(IconName::Info)
                .tooltip(self.inspect_tooltip.clone())
                .on_click(move |_, window, cx| on_primary(ArrayRowAction::Inspect(index), window, cx))
        } else {
            Button::new(("array-row-edit", row_id))
                .ghost()
                .xsmall()
                .icon(IconName::FilePenLine)
                .tooltip(self.edit_tooltip.clone())
                .on_click(move |_, window, cx| on_primary(ArrayRowAction::Edit(index), window, cx))
        };

        h_flex()
            .id(("array-row-actions", row_id))
            .size_full()
            .justify_end()
            .items_center()
            .gap_0p5()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                Button::new(("array-row-copy", row_id))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Copy)
                    .tooltip(self.copy_tooltip.clone())
                    .on_click(move |_, window, cx| on_copy(ArrayRowAction::Copy(index), window, cx)),
            )
            .child(primary_btn)
            .when(!readonly, |this| {
                this.child(
                    Button::new(("array-row-delete", row_id))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Delete)
                        .tooltip(self.delete_tooltip.clone())
                        .on_click(move |_, window, cx| on_delete(ArrayRowAction::Delete(index), window, cx)),
                )
            })
    }
}

impl TableDelegate for ArrayTableDelegate {
    fn columns_count(&self, _cx: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _cx: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _cx: &App) -> Column {
        self.columns[col_ix].clone()
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _cx: &App) -> Option<SharedString> {
        let row = self.rows.get(row_ix)?;
        match col_ix {
            0 => Some(row.index.to_string().into()),
            1 => Some(row.preview.clone()),
            _ => None,
        }
    }

    fn row_key(&self, row_ix: usize, _cx: &App) -> Option<SelectionKey> {
        self.rows.get(row_ix).map(|row| SelectionKey::from(row.row_id()))
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let column = &self.columns[col_ix];
        let title = self.col_titles.get(col_ix).cloned().unwrap_or_default();
        h_flex()
            .size_full()
            .when_some(column.paddings, |this, paddings| this.paddings(paddings))
            .child(
                Label::new(title)
                    .text_align(column.align)
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .flex_1(),
            )
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let Some(row) = self.rows.get(row_ix) else {
            return menu;
        };
        let index = row.index;
        let on_copy = self.on_action.clone();
        let on_inspect = self.on_action.clone();
        let on_edit = self.on_action.clone();
        let on_delete = self.on_action.clone();

        let menu = menu
            .item(
                PopupMenuItem::new(self.copy_tooltip.clone())
                    .icon(IconName::Copy)
                    .on_click(move |_, window, cx| on_copy(ArrayRowAction::Copy(index), window, cx)),
            )
            .item(
                PopupMenuItem::new(self.inspect_tooltip.clone())
                    .icon(IconName::Info)
                    .on_click(move |_, window, cx| on_inspect(ArrayRowAction::Inspect(index), window, cx)),
            );

        if self.readonly {
            return menu;
        }

        menu.item(
            PopupMenuItem::new(self.edit_tooltip.clone())
                .icon(IconName::FilePenLine)
                .on_click(move |_, window, cx| on_edit(ArrayRowAction::Edit(index), window, cx)),
        )
        .separator()
        .item(
            PopupMenuItem::new(self.delete_tooltip.clone())
                .icon(IconName::Delete)
                .danger()
                .on_click(move |_, window, cx| on_delete(ArrayRowAction::Delete(index), window, cx)),
        )
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(row) = self.rows.get(row_ix) else {
            return h_flex().into_any_element();
        };
        let column = &self.columns[col_ix];
        let base = h_flex()
            .size_full()
            .items_center()
            .when_some(column.paddings, |this, paddings| this.paddings(paddings));

        match col_ix {
            0 => base
                .justify_end()
                .child(
                    Label::new(row.index.to_string())
                        .font_family(get_mono_font_family())
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .text_align(column.align),
                )
                .into_any_element(),
            1 => base
                .gap_1p5()
                .overflow_hidden()
                .when(!row.is_utf8, |this| {
                    this.child(
                        Tag::secondary()
                            .small()
                            .flex_none()
                            .px_1()
                            .py_0()
                            .child(Label::new(self.binary_badge.clone()).text_xs()),
                    )
                })
                .child(
                    Label::new(row.preview.clone())
                        .font_family(get_mono_font_family())
                        .text_xs()
                        .text_ellipsis()
                        .flex_1()
                        .min_w_0(),
                )
                .into_any_element(),
            2 => base.child(self.render_actions_cell(row)).into_any_element(),
            _ => base.into_any_element(),
        }
    }

    fn has_more(&self, _cx: &App) -> bool {
        self.has_more
    }

    fn load_more_threshold(&self) -> usize {
        10
    }

    fn load_more(&mut self, window: &mut Window, cx: &mut Context<TableState<Self>>) {
        if !self.loading_more && self.has_more {
            (self.on_load_more)(window, cx);
        }
    }
}

pub(super) fn is_text_utf8(bytes: &[u8]) -> bool {
    !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok()
}

pub(super) fn lossy_preview(bytes: &[u8]) -> SharedString {
    let lossy = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(lossy.len().min(MAX_PREVIEW_CHARS));
    for (count, ch) in lossy.chars().enumerate() {
        if count >= MAX_PREVIEW_CHARS {
            out.push('…');
            break;
        }
        match ch {
            '\r' | '\n' | '\t' => out.push(' '),
            c if c.is_control() => out.push('·'),
            c => out.push(c),
        }
    }
    out.into()
}

#[cfg(test)]
mod tests {
    use super::{ArrayRow, is_text_utf8, lossy_preview};
    use crate::connection::ArrayEntry;

    #[test]
    fn array_row_marks_utf8_and_binary_safely() {
        let utf8 = ArrayRow::from_entry(ArrayEntry {
            index: 7,
            value: b"hello\nworld".to_vec(),
        });
        assert!(utf8.is_utf8);
        assert_eq!(utf8.preview.as_ref(), "hello world");
        assert_eq!(utf8.row_id(), 7);

        let bin = ArrayRow::from_entry(ArrayEntry {
            index: 9,
            value: vec![0xff, 0x00, b'A', 0x07],
        });
        assert!(!bin.is_utf8);
        assert!(!is_text_utf8(&bin.raw));
        assert!(bin.preview.contains('A'));
    }

    #[test]
    fn lossy_preview_truncates_at_character_limit() {
        let long = vec![b'a'; 300];
        let preview = lossy_preview(&long);
        assert!(preview.ends_with('…'));
        assert_eq!(preview.chars().count(), 241);
    }
}
