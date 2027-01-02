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

use super::{ByteEditorData, ZedisBytesEditor};
use crate::helpers::{bytes_to_hex_text, effective_key_tree_width, get_mono_font_family, hex_address_color};
use crate::states::{ZedisGlobalStore, content_area_width};
use bytes::Bytes;
use gpui::{AnyElement, App, Context, SharedString, Window, div, prelude::*, px, relative};
use gpui_kit::component::label::Label;
use gpui_kit::component::list::{List, ListDelegate, ListItem, ListState};
use gpui_kit::component::{ActiveTheme, IndexPath, h_flex, v_flex};

const HEX_WIDTH_TINY: usize = 4; // Bytes per line when pane is very narrow or font is very large
const HEX_WIDTH_COMPACT: usize = 8; // Bytes per line for compact panes or enlarged fonts
const HEX_WIDTH_NARROW: usize = 16; // Bytes per line for standard panes (the `xxd` default)
const HEX_WIDTH_MEDIUM: usize = 24; // Bytes per line for medium panes
const HEX_WIDTH_WIDE: usize = 32; // Bytes per line for wide panes
/// Candidate hex dump widths tried largest-first until one fits the pane
/// without clipping the trailing ASCII column.
const HEX_ROW_WIDTH_STEPS: [usize; 5] = [
    HEX_WIDTH_WIDE,
    HEX_WIDTH_MEDIUM,
    HEX_WIDTH_NARROW,
    HEX_WIDTH_COMPACT,
    HEX_WIDTH_TINY,
];
/// Fallback pane width when `ZedisGlobalStore::content_width()` has not been
/// recorded yet (initial launch before resize, web, or headless tests):
/// matches a ~1200px window minus default sidebar (180) and key tree (330).
const DEFAULT_HEX_PANE_WIDTH: f32 = 690.0;
/// Conservative monospace glyph advance as a fraction of `mono_font_size`
/// (JetBrains Mono is 0.60; Menlo/Consolas/DejaVu are ~0.60–0.62; 0.64 leaves
/// headroom across monospace faces so the ASCII column never clips).
const HEX_CHAR_WIDTH_RATIO: f32 = 0.64;
/// Budgeted hex address digits (covers offsets up to 16 MiB, well past the
/// 5 MiB inline cap).
const HEX_ADDRESS_CHARS: usize = 6;
/// Horizontal rem overhead per row: `ListItem` `px_2()` (1.0rem) + address
/// `mr_4()` (1.0rem) + hex `mr_6()` (1.5rem) = 3.5rem.
const HEX_ROW_CHROME_REMS: f32 = 3.5;
/// Trailing vertical scrollbar + right-edge margin inside `List`.
const HEX_SCROLLBAR_ALLOWANCE: f32 = 20.0;
/// Relative line height matching `Editor` (~1.5x) so rows scale smoothly with
/// `mono_font_size` and never clip or overlap vertically up to 28px.
const HEX_ROW_LINE_HEIGHT: f32 = 1.5;
const HEX_ADDR_ID_PREFIX: &str = "hex-addr";
const HEX_BYTES_ID_PREFIX: &str = "hex-bytes";
pub(super) const HEX_ASCII_ID_PREFIX: &str = "hex-ascii";
pub(super) const HEX_HSCROLL_ID: &str = "hex-viewer-hscroll";

/// Minimum pane width (in logical pixels) needed to show `bytes_per_row` hex
/// bytes plus address and ASCII columns without clipping the trailing ASCII.
fn hex_row_width_px(bytes_per_row: usize, mono_font_size_px: f32, ui_font_size_px: f32) -> f32 {
    // address + (3 * n - 1) hex chars + n ASCII chars
    let chars = (HEX_ADDRESS_CHARS + bytes_per_row * 4).saturating_sub(1) as f32;
    let glyph_width = mono_font_size_px.max(1.0) * HEX_CHAR_WIDTH_RATIO;
    let chrome = ui_font_size_px.max(1.0) * HEX_ROW_CHROME_REMS + HEX_SCROLLBAR_ALLOWANCE;
    chars * glyph_width + chrome
}

/// Pick the widest power/multiple-of-4 bytes-per-row step that fits inside
/// `pane_width_px` at `mono_font_size_px` and `ui_font_size_px`, stepping down
/// from 32 → 24 → 16 → 8 → 4 so the ASCII column never clips.
fn hex_bytes_per_row_for(pane_width_px: f32, mono_font_size_px: f32, ui_font_size_px: f32) -> usize {
    HEX_ROW_WIDTH_STEPS
        .into_iter()
        .find(|&bytes| hex_row_width_px(bytes, mono_font_size_px, ui_font_size_px) <= pane_width_px)
        .unwrap_or(HEX_WIDTH_TINY)
}

fn hex_bytes_per_row_for_theme(pane_width_px: f32, cx: &App) -> usize {
    let theme = cx.theme();
    hex_bytes_per_row_for(pane_width_px, theme.mono_font_size.as_f32(), theme.font_size.as_f32())
}

/// Live width available to the editor pane inside `window`.
fn live_hex_pane_width(window: &Window, cx: &App) -> f32 {
    let store = cx.global::<ZedisGlobalStore>().read(cx);
    let content_width = content_area_width(window, cx);
    let (key_tree_width, _, _) = effective_key_tree_width(store.key_tree_width(), window.rem_size(), content_width);
    (content_width - key_tree_width).as_f32().max(0.0)
}

/// Pick a bytes-per-row that fits the current viewport and editor font size.
/// Shared by hex-dump rendering and history-load injection so both use the
/// same layout decision.
pub(super) fn hex_bytes_per_row(cx: &App) -> usize {
    let pane_width = cx
        .global::<ZedisGlobalStore>()
        .read(cx)
        .content_width()
        .map(|w| w.as_f32())
        .unwrap_or(DEFAULT_HEX_PANE_WIDTH);
    hex_bytes_per_row_for_theme(pane_width, cx)
}

/// The read-only hex dump: offset, bytes and their ASCII on each row, as
/// many bytes a row as the pane is wide enough for.
pub(super) fn hex_dump_data_with_width(bytes: Bytes, display_offset: usize, bytes_per_row: usize) -> ByteEditorData {
    ByteEditorData::Hex(HexViewerListDelegate::new(bytes, display_offset, bytes_per_row))
}

pub(super) fn hex_dump_data(bytes: Bytes, display_offset: usize, cx: &App) -> ByteEditorData {
    hex_dump_data_with_width(bytes, display_offset, hex_bytes_per_row(cx))
}

#[derive(Clone)]
pub(super) struct HexViewerListDelegate {
    bytes: Bytes,
    display_offset: usize,
    pub(super) bytes_per_row: usize,
    selected_index: Option<IndexPath>,
}

impl HexViewerListDelegate {
    fn new(bytes: Bytes, display_offset: usize, bytes_per_row: usize) -> Self {
        Self {
            bytes,
            display_offset,
            bytes_per_row: bytes_per_row.max(1),
            selected_index: None,
        }
    }

    pub(super) fn row_count(&self) -> usize {
        if self.bytes.is_empty() {
            0
        } else {
            self.bytes.len().div_ceil(self.bytes_per_row)
        }
    }

    pub(super) fn hex_text(&self) -> SharedString {
        bytes_to_hex_text(&self.bytes, self.bytes_per_row).into()
    }

    /// Formats one virtualized row on demand instead of materializing three
    /// `SharedString`s per 16 bytes for the whole payload up front.
    fn format_row(&self, row: usize) -> Option<(SharedString, SharedString, SharedString)> {
        const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

        let start = row.checked_mul(self.bytes_per_row)?;
        if start >= self.bytes.len() {
            return None;
        }
        let end = (start + self.bytes_per_row).min(self.bytes.len());
        let chunk = &self.bytes[start..end];
        let addr = self.display_offset.saturating_add(start);
        let max_addr = self.display_offset.saturating_add(self.bytes.len().saturating_sub(1));
        let address: SharedString = if max_addr <= 0xffff {
            format!("{addr:04X}").into()
        } else if max_addr <= 0xff_ffff {
            format!("{addr:06X}").into()
        } else if max_addr <= 0xffff_ffff {
            format!("{addr:08X}").into()
        } else {
            format!("{addr:016X}").into()
        };

        let hex_len = self.bytes_per_row * 3 - 1;
        let mut hex_data = String::with_capacity(hex_len);
        for (i, &b) in chunk.iter().enumerate() {
            if i > 0 {
                hex_data.push(' ');
            }
            hex_data.push(HEX_LOWER[(b >> 4) as usize] as char);
            hex_data.push(HEX_LOWER[(b & 0x0f) as usize] as char);
        }
        while hex_data.len() < hex_len {
            hex_data.push(' ');
        }

        let mut ascii_data = String::with_capacity(chunk.len());
        for &b in chunk {
            ascii_data.push(if (0x20..=0x7e).contains(&b) { b as char } else { '.' });
        }

        Some((address, hex_data.into(), ascii_data.into()))
    }
}

impl ListDelegate for HexViewerListDelegate {
    type Item = ListItem;

    fn items_count(&self, _section: usize, _cx: &App) -> usize {
        self.row_count()
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item> {
        let address_color = hex_address_color(cx.theme().is_dark());
        let font_size = cx.theme().mono_font_size;
        let (address, hex_data, ascii_data) = self.format_row(ix.row)?;
        Some(
            ListItem::new(ix).py_0().px_2().child(
                h_flex()
                    .child(
                        Label::new(address)
                            .id((HEX_ADDR_ID_PREFIX, ix.row))
                            .text_size(font_size)
                            .line_height(relative(HEX_ROW_LINE_HEIGHT))
                            .text_color(address_color)
                            .whitespace_nowrap()
                            .flex_shrink_0()
                            .mr_4(),
                    )
                    .child(
                        Label::new(hex_data)
                            .id((HEX_BYTES_ID_PREFIX, ix.row))
                            .text_size(font_size)
                            .line_height(relative(HEX_ROW_LINE_HEIGHT))
                            .text_color(cx.theme().muted_foreground)
                            .whitespace_nowrap()
                            .flex_shrink_0()
                            .mr_6(),
                    )
                    .child(
                        Label::new(ascii_data)
                            .id((HEX_ASCII_ID_PREFIX, ix.row))
                            .text_size(font_size)
                            .line_height(relative(HEX_ROW_LINE_HEIGHT))
                            .whitespace_nowrap()
                            .flex_shrink_0(),
                    ),
            ),
        )
    }

    fn set_selected_index(&mut self, ix: Option<IndexPath>, _window: &mut Window, _cx: &mut Context<ListState<Self>>) {
        self.selected_index = ix;
    }
}

impl ZedisBytesEditor {
    pub(super) fn render_hex_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let pane_width = live_hex_pane_width(window, cx);
        let bytes_per_row = hex_bytes_per_row_for_theme(pane_width, cx);
        if let ByteEditorData::Hex(delegate) = &mut self.data
            && delegate.bytes_per_row != bytes_per_row
        {
            delegate.bytes_per_row = bytes_per_row;
            delegate.selected_index = None;
            self.hex_viewer_state = None;
        }
        let ByteEditorData::Hex(value) = &self.data else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let min_row_width = hex_row_width_px(
            value.bytes_per_row,
            theme.mono_font_size.as_f32(),
            theme.font_size.as_f32(),
        );
        let state = self
            .hex_viewer_state
            .get_or_insert_with(|| cx.new(|cx| ListState::new(value.clone(), window, cx)))
            .clone();
        let list = List::new(&state)
            .font_family(get_mono_font_family())
            .text_size(cx.theme().mono_font_size);
        // When even the narrowest step (`HEX_WIDTH_TINY`) exceeds the pane
        // (e.g. key tree dragged very wide at 28px editor + 20px UI font),
        // allow horizontal scrolling instead of clipping the ASCII column.
        if min_row_width > pane_width && pane_width > 0.0 {
            v_flex()
                .id(HEX_HSCROLL_ID)
                .size_full()
                .overflow_x_scroll()
                .child(v_flex().h_full().flex_shrink_0().w(px(min_row_width)).child(list))
                .into_any_element()
        } else {
            list.into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_bytes_per_row_scales_with_viewport_and_font_size() {
        let ui_default = 14.0;
        let ui_large = 20.0;

        // Typical pane widths after default sidebar (180px) + key tree (330px):
        // 960px window -> 450px, 1200px -> 690px, 1440px -> 930px, 1920px -> 1410px.
        assert_eq!(hex_bytes_per_row_for(450.0, 13.0, ui_default), 8);
        assert_eq!(hex_bytes_per_row_for(450.0, 18.0, ui_default), 4);
        assert_eq!(hex_bytes_per_row_for(450.0, 20.0, ui_default), 4);
        assert_eq!(hex_bytes_per_row_for(450.0, 28.0, ui_default), 4);

        assert_eq!(hex_bytes_per_row_for(690.0, 13.0, ui_default), 16);
        assert_eq!(hex_bytes_per_row_for(690.0, 18.0, ui_default), 8);
        assert_eq!(hex_bytes_per_row_for(690.0, 20.0, ui_default), 8);
        assert_eq!(hex_bytes_per_row_for(690.0, 28.0, ui_default), 4);

        assert_eq!(hex_bytes_per_row_for(930.0, 13.0, ui_default), 24);
        assert_eq!(hex_bytes_per_row_for(930.0, 18.0, ui_default), 16);
        assert_eq!(hex_bytes_per_row_for(930.0, 20.0, ui_default), 8);
        assert_eq!(hex_bytes_per_row_for(930.0, 28.0, ui_default), 8);

        assert_eq!(hex_bytes_per_row_for(1410.0, 13.0, ui_default), 32);
        assert_eq!(hex_bytes_per_row_for(1410.0, 18.0, ui_default), 24);
        assert_eq!(hex_bytes_per_row_for(1410.0, 20.0, ui_default), 24);
        assert_eq!(hex_bytes_per_row_for(1410.0, 28.0, ui_default), 16);

        // Invariant: for every font/pane combination wide enough for the smallest
        // step, the chosen row width must fit inside the pane, and steps must be
        // monotonic in both font size and pane width.
        let panes = [450.0, 690.0, 930.0, 1410.0];
        let mono_sizes = [13.0, 18.0, 20.0, 28.0];
        for ui in [ui_default, ui_large] {
            for &pane in &panes {
                let mut prev = usize::MAX;
                for &mono in &mono_sizes {
                    let chosen = hex_bytes_per_row_for(pane, mono, ui);
                    assert!(chosen <= prev, "bytes/row must not grow as font grows ({mono}px)");
                    prev = chosen;
                    if pane >= hex_row_width_px(HEX_WIDTH_TINY, mono, ui) {
                        assert!(
                            hex_row_width_px(chosen, mono, ui) <= pane,
                            "row width for {chosen} bytes at {mono}px/{ui}px must fit in {pane}px"
                        );
                    }
                }
            }
            for &mono in &mono_sizes {
                let mut prev = 0;
                for &pane in &panes {
                    let chosen = hex_bytes_per_row_for(pane, mono, ui);
                    assert!(chosen >= prev, "bytes/row must not shrink as pane widens ({pane}px)");
                    prev = chosen;
                }
            }
        }
    }

    #[test]
    fn virtualized_rows_format_addresses_padding_and_ascii_accurately() {
        let empty = HexViewerListDelegate::new(Bytes::new(), 0, 16);
        assert_eq!(empty.row_count(), 0);
        assert!(empty.format_row(0).is_none());

        // Single byte: 4-digit address and hex column space-padded to 16 * 3 - 1 = 47 chars.
        let one = HexViewerListDelegate::new(Bytes::from_static(b"A"), 0, 16);
        assert_eq!(one.row_count(), 1);
        let (addr, hex, ascii) = one.format_row(0).expect("row 0");
        assert_eq!(addr.as_ref(), "0000");
        assert_eq!(hex.len(), 16 * 3 - 1);
        assert_eq!(hex.as_ref(), format!("{:<47}", "41"));
        assert_eq!(ascii.as_ref(), "A");
        assert!(one.format_row(1).is_none());

        // 15 bytes: trailing partial row stops one byte short of a full 16-byte line.
        let fifteen = HexViewerListDelegate::new(Bytes::from_static(b"0123456789abcde"), 0, 16);
        let (addr, hex, ascii) = fifteen.format_row(0).expect("row 0");
        assert_eq!(addr.as_ref(), "0000");
        assert_eq!(hex.len(), 47);
        assert_eq!(hex.as_ref(), "30 31 32 33 34 35 36 37 38 39 61 62 63 64 65   ");
        assert_eq!(ascii.as_ref(), "0123456789abcde");

        // Multi-row with non-zero display_offset, compact width 8, and partial tail row.
        let payload = b"Updated Zedis Value 0.18!";
        let multi = HexViewerListDelegate::new(Bytes::from_static(payload), 0x100, 8);
        assert_eq!(multi.row_count(), 4);
        let expected_rows = [
            ("0100", "55 70 64 61 74 65 64 20", "Updated "),
            ("0108", "5a 65 64 69 73 20 56 61", "Zedis Va"),
            ("0110", "6c 75 65 20 30 2e 31 38", "lue 0.18"),
            ("0118", "21                     ", "!"),
        ];
        for (row_ix, (exp_addr, exp_hex, exp_ascii)) in expected_rows.iter().enumerate() {
            let (addr, hex, ascii) = multi.format_row(row_ix).expect("row present");
            assert_eq!(addr.as_ref(), *exp_addr, "row {row_ix}");
            assert_eq!(hex.as_ref(), *exp_hex, "row {row_ix}");
            assert_eq!(ascii.as_ref(), *exp_ascii, "row {row_ix}");
        }

        // All byte values (0x00..=0xff): printable 0x20..=0x7e render literally, rest render '.'.
        let all_bytes: Vec<u8> = (0u8..=255).collect();
        let all = HexViewerListDelegate::new(Bytes::copy_from_slice(&all_bytes), 0x1234, 24);
        assert_eq!(all.row_count(), 256usize.div_ceil(24));
        let (addr0, hex0, ascii0) = all.format_row(0).expect("row 0");
        assert_eq!(addr0.as_ref(), "1234");
        assert!(hex0.starts_with("00 01 02 "));
        assert_eq!(ascii0.as_ref(), "........................");
        let (_, _, ascii1) = all.format_row(1).expect("row 1");
        assert_eq!(ascii1.as_ref(), "........ !\"#$%&'()*+,-./");

        // Crosses the 16-bit address width boundary cleanly (`0x0001_0000` -> 6 hex digits).
        let big = Bytes::from(vec![b'x'; 70_000]);
        let delegate = HexViewerListDelegate::new(big, 0, 16);
        assert_eq!(delegate.row_count(), 70_000usize.div_ceil(16));
        let (first_addr, _, _) = delegate.format_row(0).expect("row 0");
        assert_eq!(first_addr.as_ref(), "000000");
        let (last_addr, _, _) = delegate.format_row(delegate.row_count() - 1).expect("last row");
        assert_eq!(last_addr.as_ref(), "011160");

        // Crosses the 24-bit and 32-bit address boundaries cleanly (8 and 16 hex digits).
        let addr8 = HexViewerListDelegate::new(Bytes::from_static(b"hi"), 0x0100_0000, 16);
        assert_eq!(addr8.format_row(0).expect("row 0").0.as_ref(), "01000000");
        let addr16 = HexViewerListDelegate::new(Bytes::from_static(b"hi"), 0x1_0000_0000, 16);
        assert_eq!(addr16.format_row(0).expect("row 0").0.as_ref(), "0000000100000000");
    }
}
