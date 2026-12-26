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

use super::ZedisArrayEditor;
use super::table::{ArrayRow, row_copy_text};
use crate::{
    helpers::{get_mono_font_family, humanize_keystroke},
    states::{i18n_array_editor, i18n_common},
};
use gpui::{App, ClipboardItem, Context, Entity, SharedString, Window, prelude::*, rems};
use gpui_kit::{
    TestSupportExt,
    base::SelectableText,
    component::{
        ActiveTheme, Sizable, WindowExt,
        alert::Alert,
        input::{Input, InputState, Textarea, TextareaState},
        label::Label,
        notification::Notification,
        scroll::ScrollableElement,
        v_flex,
    },
};
use zedis_ui::ZedisDialog;

pub(super) fn parse_non_negative_index(raw: &str) -> Result<i64, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(());
    }
    let val = trimmed.parse::<i64>().map_err(|_| ())?;
    if val < 0 { Err(()) } else { Ok(val) }
}

pub(super) fn parse_positive_ring_size(raw: &str) -> Result<usize, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(());
    }
    let val = trimmed.parse::<usize>().map_err(|_| ())?;
    if val == 0 { Err(()) } else { Ok(val) }
}

pub(super) fn parse_inclusive_range(start_raw: &str, end_raw: &str) -> Result<(i64, i64), ()> {
    let start = parse_non_negative_index(start_raw)?;
    let end = parse_non_negative_index(end_raw)?;
    if start > end { Err(()) } else { Ok((start, end)) }
}

pub(super) fn format_hex_dump(bytes: &[u8]) -> String {
    const CHUNK: usize = 16;
    let mut out = String::new();
    for (line_ix, chunk) in bytes.chunks(CHUNK).enumerate() {
        if line_ix > 0 {
            out.push('\n');
        }
        let offset = line_ix * CHUNK;
        out.push_str(&format!("{offset:08x}  "));
        for i in 0..CHUNK {
            if let Some(byte) = chunk.get(i) {
                out.push_str(&format!("{byte:02x} "));
            } else {
                out.push_str("   ");
            }
            if i == 7 {
                out.push(' ');
            }
        }
        out.push(' ');
        for &byte in chunk {
            let ch = if byte.is_ascii_graphic() || byte == b' ' {
                byte as char
            } else {
                '.'
            };
            out.push(ch);
        }
    }
    out
}

fn form_label(text: SharedString, cx: &App) -> impl IntoElement {
    Label::new(text).text_xs().text_color(cx.theme().muted_foreground)
}

fn form_hint(text: SharedString, cx: &App) -> impl IntoElement {
    Label::new(text).text_xs().text_color(cx.theme().muted_foreground)
}

fn form_error(error: &Option<SharedString>) -> Option<impl IntoElement> {
    error
        .as_ref()
        .map(|err| Alert::error("array-dialog-error", err.clone()).small())
}

struct AppendForm {
    label: SharedString,
    value_input: Entity<TextareaState>,
    error: Option<SharedString>,
}

impl Render for AppendForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("array-append-form")
            .w_full()
            .gap_2()
            .child(form_label(self.label.clone(), cx))
            .child(Textarea::new(&self.value_input))
            .children(form_error(&self.error))
    }
}

struct SetElementForm {
    index_label: SharedString,
    index_input: Option<Entity<InputState>>,
    fixed_index: Option<i64>,
    value_label: SharedString,
    value_input: Entity<TextareaState>,
    binary_warning: Option<SharedString>,
    error: Option<SharedString>,
}

impl Render for SetElementForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut col = v_flex().id("array-set-form").w_full().gap_2();
        if let Some(warning) = self.binary_warning.as_ref() {
            col = col.child(Alert::warning("array-binary-edit-warning", warning.clone()).small());
        }
        if let Some(index_input) = self.index_input.as_ref() {
            col = col
                .child(form_label(self.index_label.clone(), cx))
                .child(Input::new(index_input));
        } else if let Some(idx) = self.fixed_index {
            col = col.child(form_label(format!("{}: #{idx}", self.index_label).into(), cx));
        }
        col.child(form_label(self.value_label.clone(), cx))
            .child(Textarea::new(&self.value_input))
            .children(form_error(&self.error))
    }
}

struct InspectValueView {
    index: u64,
    content: SharedString,
    binary_note: Option<SharedString>,
}

impl Render for InspectValueView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut col = v_flex().id("array-inspect-view").test_support().w_full().gap_2();
        if let Some(note) = self.binary_note.as_ref() {
            col = col.child(Alert::info("array-binary-inspect-note", note.clone()).small());
        }
        col.child(
            v_flex()
                .id("array-inspect-scroll")
                .test_support()
                .w_full()
                .h(rems(15.))
                .rounded(cx.theme().radius)
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().muted.opacity(0.35))
                .overflow_hidden()
                .child(
                    v_flex()
                        .size_full()
                        .overflow_y_scrollbar()
                        .p_2()
                        .font_family(get_mono_font_family())
                        .text_xs()
                        .child(SelectableText::new(
                            ("array-inspect-text", self.index),
                            self.content.clone(),
                        )),
                ),
        )
    }
}

struct SeekForm {
    label: SharedString,
    index_input: Entity<InputState>,
    hint: SharedString,
    error: Option<SharedString>,
}

impl Render for SeekForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("array-seek-form")
            .w_full()
            .gap_2()
            .child(form_label(self.label.clone(), cx))
            .child(Input::new(&self.index_input))
            .child(form_hint(self.hint.clone(), cx))
            .children(form_error(&self.error))
    }
}

struct RingForm {
    size_label: SharedString,
    size_input: Entity<InputState>,
    value_label: SharedString,
    value_input: Entity<TextareaState>,
    hint: SharedString,
    error: Option<SharedString>,
}

impl Render for RingForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("array-ring-form")
            .w_full()
            .gap_2()
            .child(form_label(self.size_label.clone(), cx))
            .child(Input::new(&self.size_input))
            .child(form_label(self.value_label.clone(), cx))
            .child(Textarea::new(&self.value_input))
            .child(form_hint(self.hint.clone(), cx))
            .children(form_error(&self.error))
    }
}

struct DelRangeForm {
    start_label: SharedString,
    start_input: Entity<InputState>,
    end_label: SharedString,
    end_input: Entity<InputState>,
    hint: SharedString,
    error: Option<SharedString>,
}

impl Render for DelRangeForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("array-del-range-form")
            .w_full()
            .gap_2()
            .child(form_label(self.start_label.clone(), cx))
            .child(Input::new(&self.start_input))
            .child(form_label(self.end_label.clone(), cx))
            .child(Input::new(&self.end_input))
            .child(form_hint(self.hint.clone(), cx))
            .children(form_error(&self.error))
    }
}

impl ZedisArrayEditor {
    pub(super) fn open_append_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.readonly(cx) {
            return;
        }
        let placeholder = i18n_array_editor(cx, "append_placeholder");
        let label = i18n_array_editor(cx, "append_label");
        let value_input = cx.new(|cx| TextareaState::new(window, cx).placeholder(placeholder).rows(4));
        let focus_target = value_input.clone();
        let form = cx.new(|_| AppendForm {
            label,
            value_input: value_input.clone(),
            error: None,
        });
        let form_render = form.clone();
        let editor = cx.entity().downgrade();

        ZedisDialog::new(i18n_array_editor(cx, "append_title"))
            .ok_text(i18n_array_editor(cx, "append_action"))
            .cancel_text(i18n_common(cx, "cancel"))
            .child(move || form_render.clone())
            .on_ok(move |_, _, cx| {
                let raw = value_input.read(cx).value().to_string();
                let _ = editor.update(cx, |this, cx| {
                    this.execute_append(vec![raw.into_bytes()], cx);
                });
                true
            })
            .open(window, cx);
        focus_target.update(cx, |state, cx| state.focus(window, cx));
    }

    pub(super) fn open_set_dialog(&mut self, default_index: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        if self.readonly(cx) {
            return;
        }
        let index_placeholder = i18n_array_editor(cx, "index_placeholder");
        let index_default = default_index
            .map(|i| i.to_string())
            .or_else(|| self.info.as_ref().map(|info| info.next_insert_index.to_string()))
            .unwrap_or_else(|| "0".to_string());
        let index_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(index_placeholder)
                .default_value(index_default)
        });
        let value_placeholder = i18n_array_editor(cx, "value_placeholder");
        let index_label = i18n_array_editor(cx, "index_label");
        let value_label = i18n_array_editor(cx, "value_label");
        let value_input = cx.new(|cx| TextareaState::new(window, cx).placeholder(value_placeholder).rows(4));
        let focus_target = value_input.clone();
        let form = cx.new(|_| SetElementForm {
            index_label,
            index_input: Some(index_input.clone()),
            fixed_index: None,
            value_label,
            value_input: value_input.clone(),
            binary_warning: None,
            error: None,
        });
        let form_render = form.clone();
        let editor = cx.entity().downgrade();

        ZedisDialog::new(i18n_array_editor(cx, "set_title"))
            .ok_text(i18n_common(cx, "save"))
            .cancel_text(i18n_common(cx, "cancel"))
            .child(move || form_render.clone())
            .on_ok(move |_, _, cx| {
                let raw_idx = index_input.read(cx).value().to_string();
                let Ok(index) = parse_non_negative_index(&raw_idx) else {
                    let msg = i18n_array_editor(cx, "invalid_index_error");
                    form.update(cx, |f, cx| {
                        f.error = Some(msg);
                        cx.notify();
                    });
                    return false;
                };
                let value = value_input.read(cx).value().to_string().into_bytes();
                let _ = editor.update(cx, |this, cx| {
                    this.execute_set_at(index, value, cx);
                });
                true
            })
            .open(window, cx);
        focus_target.update(cx, |state, cx| state.focus(window, cx));
    }

    pub(super) fn open_edit_dialog(&mut self, row: &ArrayRow, window: &mut Window, cx: &mut Context<Self>) {
        if self.readonly(cx) {
            self.open_inspect_dialog(row, window, cx);
            return;
        }
        let initial_value = if row.is_utf8 {
            String::from_utf8_lossy(&row.raw).into_owned()
        } else {
            String::new()
        };
        let value_placeholder = i18n_array_editor(cx, "value_placeholder");
        let value_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(value_placeholder)
                .default_value(initial_value)
                .rows(6)
        });
        let focus_target = value_input.clone();
        let binary_warning = (!row.is_utf8).then(|| i18n_array_editor(cx, "binary_edit_warning"));
        let index_label = i18n_array_editor(cx, "index_label");
        let value_label = i18n_array_editor(cx, "value_label");
        let index = row.index;
        let form = cx.new(|_| SetElementForm {
            index_label,
            index_input: None,
            fixed_index: Some(index),
            value_label,
            value_input: value_input.clone(),
            binary_warning,
            error: None,
        });
        let form_render = form.clone();
        let editor = cx.entity().downgrade();
        let title = i18n_array_editor(cx, "edit_title").replace("%{index}", &index.to_string());

        ZedisDialog::new(title)
            .ok_text(i18n_common(cx, "save"))
            .cancel_text(i18n_common(cx, "cancel"))
            .child(move || form_render.clone())
            .on_ok(move |_, _, cx| {
                let value = value_input.read(cx).value().to_string().into_bytes();
                let _ = editor.update(cx, |this, cx| {
                    this.execute_set_at(index, value, cx);
                });
                true
            })
            .open(window, cx);
        focus_target.update(cx, |state, cx| state.focus(window, cx));
    }

    pub(super) fn open_inspect_dialog(&mut self, row: &ArrayRow, window: &mut Window, cx: &mut App) {
        let content: SharedString = if row.is_utf8 {
            String::from_utf8_lossy(&row.raw).into_owned().into()
        } else {
            format_hex_dump(&row.raw).into()
        };
        let binary_note = (!row.is_utf8).then(|| {
            i18n_array_editor(cx, "binary_hex_note")
                .replace("%{bytes}", &row.raw.len().to_string())
                .into()
        });
        let copy_payload = row_copy_text(row);
        let copied_msg = i18n_array_editor(cx, "copied_value");
        let view = cx.new(|_| InspectValueView {
            index: row.row_id(),
            content,
            binary_note,
        });
        let title = i18n_array_editor(cx, "inspect_title").replace("%{index}", &row.index.to_string());

        ZedisDialog::new(title)
            .w(rems(33.75).to_pixels(window.rem_size()))
            .ok_text(i18n_array_editor(cx, "copy_action"))
            .cancel_text(i18n_common(cx, "close"))
            .child(move || view.clone())
            .on_ok(move |_, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy_payload.clone()));
                window.push_notification(Notification::info(copied_msg.clone()), cx);
                true
            })
            .open(window, cx);
    }

    pub(super) fn open_seek_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.readonly(cx) {
            return;
        }
        let default_idx = self
            .info
            .as_ref()
            .map(|info| info.next_insert_index.to_string())
            .unwrap_or_else(|| "0".to_string());
        let placeholder = i18n_array_editor(cx, "index_placeholder");
        let index_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(default_idx)
        });
        let focus_target = index_input.clone();
        let label = i18n_array_editor(cx, "seek_index_label");
        let hint = i18n_array_editor(cx, "seek_hint");
        let form = cx.new(|_| SeekForm {
            label,
            index_input: index_input.clone(),
            hint,
            error: None,
        });
        let form_render = form.clone();
        let editor = cx.entity().downgrade();

        ZedisDialog::new(i18n_array_editor(cx, "seek_title"))
            .ok_text(i18n_array_editor(cx, "seek_btn"))
            .cancel_text(i18n_common(cx, "cancel"))
            .child(move || form_render.clone())
            .on_ok(move |_, _, cx| {
                let raw_idx = index_input.read(cx).value().to_string();
                let Ok(index) = parse_non_negative_index(&raw_idx) else {
                    let msg = i18n_array_editor(cx, "invalid_index_error");
                    form.update(cx, |f, cx| {
                        f.error = Some(msg);
                        cx.notify();
                    });
                    return false;
                };
                let _ = editor.update(cx, |this, cx| {
                    this.execute_seek(index, cx);
                });
                true
            })
            .open(window, cx);
        focus_target.update(cx, |state, cx| state.focus(window, cx));
    }

    pub(super) fn open_ring_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.readonly(cx) {
            return;
        }
        let default_size = self
            .ring_capacity
            .or_else(|| self.info.as_ref().map(|i| i.len.max(1)))
            .unwrap_or(100)
            .to_string();
        let size_placeholder = i18n_array_editor(cx, "ring_size_placeholder");
        let size_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(size_placeholder)
                .default_value(default_size)
        });
        let value_placeholder = i18n_array_editor(cx, "value_placeholder");
        let value_input = cx.new(|cx| TextareaState::new(window, cx).placeholder(value_placeholder).rows(3));
        let focus_target = value_input.clone();
        let size_label = i18n_array_editor(cx, "ring_size_label");
        let value_label = i18n_array_editor(cx, "ring_value_label");
        let hint = i18n_array_editor(cx, "ring_hint");
        let form = cx.new(|_| RingForm {
            size_label,
            size_input: size_input.clone(),
            value_label,
            value_input: value_input.clone(),
            hint,
            error: None,
        });
        let form_render = form.clone();
        let editor = cx.entity().downgrade();

        ZedisDialog::new(i18n_array_editor(cx, "ring_title"))
            .ok_text(i18n_array_editor(cx, "ring_btn"))
            .cancel_text(i18n_common(cx, "cancel"))
            .child(move || form_render.clone())
            .on_ok(move |_, _, cx| {
                let raw_size = size_input.read(cx).value().to_string();
                let Ok(size) = parse_positive_ring_size(&raw_size) else {
                    let msg = i18n_array_editor(cx, "invalid_ring_size_error");
                    form.update(cx, |f, cx| {
                        f.error = Some(msg);
                        cx.notify();
                    });
                    return false;
                };
                let value = value_input.read(cx).value().to_string();
                if value.is_empty() {
                    let msg = i18n_array_editor(cx, "empty_value_error");
                    form.update(cx, |f, cx| {
                        f.error = Some(msg);
                        cx.notify();
                    });
                    return false;
                }
                let _ = editor.update(cx, |this, cx| {
                    this.execute_ring(size, vec![value.into_bytes()], cx);
                });
                true
            })
            .open(window, cx);
        focus_target.update(cx, |state, cx| state.focus(window, cx));
    }

    pub(super) fn open_del_range_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.readonly(cx) {
            return;
        }
        let default_start = self
            .rows
            .first()
            .map(|row| row.index.to_string())
            .unwrap_or_else(|| "0".to_string());
        let default_end = self
            .rows
            .last()
            .map(|row| row.index.to_string())
            .unwrap_or_else(|| "0".to_string());
        let start_input = cx.new(|cx| InputState::new(window, cx).default_value(default_start));
        let end_input = cx.new(|cx| InputState::new(window, cx).default_value(default_end));
        let focus_target = start_input.clone();
        let start_label = i18n_array_editor(cx, "del_range_start_label");
        let end_label = i18n_array_editor(cx, "del_range_end_label");
        let hint = i18n_array_editor(cx, "del_range_hint");
        let form = cx.new(|_| DelRangeForm {
            start_label,
            start_input: start_input.clone(),
            end_label,
            end_input: end_input.clone(),
            hint,
            error: None,
        });
        let form_render = form.clone();
        let key = self.key.to_string();
        let editor = cx.entity().downgrade();

        ZedisDialog::new(i18n_array_editor(cx, "del_range_title"))
            .ok_text(i18n_array_editor(cx, "delete_action"))
            .cancel_text(i18n_common(cx, "cancel"))
            .child(move || form_render.clone())
            .on_ok(move |_, window, cx| {
                let raw_start = start_input.read(cx).value().to_string();
                let raw_end = end_input.read(cx).value().to_string();
                let Ok((start, end)) = parse_inclusive_range(&raw_start, &raw_end) else {
                    let msg = i18n_array_editor(cx, "invalid_range_error");
                    form.update(cx, |f, cx| {
                        f.error = Some(msg);
                        cx.notify();
                    });
                    return false;
                };
                window.close_dialog(cx);
                let title = i18n_array_editor(cx, "del_range_confirm_title")
                    .replace("%{start}", &start.to_string())
                    .replace("%{end}", &end.to_string());
                let body = i18n_array_editor(cx, "del_range_confirm_body")
                    .replace("%{start}", &start.to_string())
                    .replace("%{end}", &end.to_string())
                    .replace("%{key}", &key);
                let editor = editor.clone();
                ZedisDialog::new_alert(title, body)
                    .danger()
                    .ok_text(i18n_array_editor(cx, "delete_action"))
                    .cancel_text(i18n_common(cx, "cancel"))
                    .ok_shortcut(humanize_keystroke("secondary-enter"))
                    .on_ok(move |_, _, cx| {
                        let _ = editor.update(cx, |this, cx| {
                            this.execute_del_range(start, end, cx);
                        });
                        true
                    })
                    .open(window, cx);
                false
            })
            .open(window, cx);
        focus_target.update(cx, |state, cx| state.focus(window, cx));
    }

    pub(super) fn confirm_delete_index(&mut self, index: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.readonly(cx) {
            return;
        }
        let key = self.key.to_string();
        let title = i18n_array_editor(cx, "delete_row_title").replace("%{index}", &index.to_string());
        let body = i18n_array_editor(cx, "delete_row_body")
            .replace("%{index}", &index.to_string())
            .replace("%{key}", &key);
        let editor = cx.entity().downgrade();

        ZedisDialog::new_alert(title, body)
            .danger()
            .ok_text(i18n_array_editor(cx, "delete_action"))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .on_ok(move |_, _, cx| {
                let _ = editor.update(cx, |this, cx| {
                    this.execute_delete_index(index, cx);
                });
                true
            })
            .open(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ArrayRow, ZedisArrayEditor, format_hex_dump, parse_inclusive_range, parse_non_negative_index,
        parse_positive_ring_size,
    };
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::states::ZedisServerState;
    use crate::test_support::init_ui;
    use gpui::{AppContext, TestAppContext, px, size};
    use gpui_kit::component::{Root, Theme, WindowExt};
    use gpui_kit::test::TestWindowExt;

    #[test]
    fn parses_non_negative_indices_and_rejects_invalid_values() {
        assert_eq!(parse_non_negative_index("0"), Ok(0));
        assert_eq!(parse_non_negative_index(" 42 "), Ok(42));
        assert_eq!(parse_non_negative_index("-1"), Err(()));
        assert_eq!(parse_non_negative_index(""), Err(()));
        assert_eq!(parse_non_negative_index("abc"), Err(()));
    }

    #[test]
    fn parses_ring_sizes_and_inclusive_ranges() {
        assert_eq!(parse_positive_ring_size("1"), Ok(1));
        assert_eq!(parse_positive_ring_size("128"), Ok(128));
        assert_eq!(parse_positive_ring_size("0"), Err(()));
        assert_eq!(parse_positive_ring_size("-5"), Err(()));

        assert_eq!(parse_inclusive_range("0", "0"), Ok((0, 0)));
        assert_eq!(parse_inclusive_range("5", "20"), Ok((5, 20)));
        assert_eq!(parse_inclusive_range("20", "5"), Err(()));
        assert_eq!(parse_inclusive_range("-1", "5"), Err(()));
    }

    #[test]
    fn formats_hex_dump_with_offsets_and_ascii_sidebar() {
        let dump = format_hex_dump(&[0x41, 0x00, 0xff, b'!']);
        assert!(dump.starts_with("00000000  41 00 ff 21"));
        assert!(dump.ends_with("A..!"));
    }

    #[gpui::test]
    fn inspect_dialog_scales_with_enlarged_rem_size(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut editor_slot = None;
        let handle = cx.open_window(size(px(960.), px(720.)), |window, cx| {
            let view = cx.new(|cx| ZedisArrayEditor::new(server_state.clone(), window, cx));
            editor_slot = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        let editor = editor_slot.expect("array editor created");
        let row = ArrayRow {
            index: 0,
            raw: b"hello array element".to_vec(),
            preview: "hello array element".into(),
            is_utf8: true,
        };

        cx.update_window(handle.into(), |_, window, cx| {
            editor.update(cx, |this, cx| this.open_inspect_dialog(&row, window, cx));
        })
        .expect("window is open");
        cx.run_until_parked();

        let (view_w_14, scroll_h_14) = cx
            .update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                let w = window.find("array-inspect-view").bounds().size.width;
                let h = window.find("array-inspect-scroll").bounds().size.height;
                assert_eq!(h, px(15. * DEFAULT_UI_FONT_SIZE));
                window.close_dialog(cx);
                (w, h)
            })
            .expect("window is open");
        cx.run_until_parked();

        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(20.)));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            editor.update(cx, |this, cx| this.open_inspect_dialog(&row, window, cx));
        })
        .expect("window is open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let view = window.find("array-inspect-view");
            let scroll = window.find("array-inspect-scroll");
            assert!(view.visible());
            assert!(scroll.visible());
            assert_eq!(scroll.bounds().size.height, px(15. * 20.));
            assert!(scroll.bounds().size.height > scroll_h_14);
            assert!(view.bounds().size.width > view_w_14);
            window.close_dialog(cx);
        })
        .expect("window is open");
    }
}
