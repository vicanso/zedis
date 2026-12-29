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

//! Session-scoped `"View as"` decoder selector, decode-failure banner, and
//! floating-point vector summary header shared between [`ZedisBytesEditor`]
//! and the collection element detail panel.

use crate::helpers::get_mono_font_family;
use crate::states::{ZedisGlobalStore, i18n_editor};
use gpui::{AnyElement, App, Entity, SharedString, Window, div, prelude::*, rems};
use gpui_kit::component::alert::Alert;
use gpui_kit::component::label::Label;
use gpui_kit::component::select::{Select, SelectItem, SelectState};
use gpui_kit::component::{ActiveTheme, IndexPath, Sizable, h_flex};
use rust_i18n::t;
use zedis_core::codec::{DecodeFormat, VectorStats, format_summary_number};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ViewAsOption {
    pub(crate) format: DecodeFormat,
    pub(crate) title: SharedString,
}

impl SelectItem for ViewAsOption {
    type Value = DecodeFormat;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.format
    }
}

/// Builds the full `"View as"` item list with localized `Auto`.
pub(crate) fn view_as_options(cx: &App) -> Vec<ViewAsOption> {
    DecodeFormat::ALL
        .into_iter()
        .map(|format| ViewAsOption {
            format,
            title: if format == DecodeFormat::Auto {
                i18n_editor(cx, "view_mode_auto")
            } else {
                SharedString::from(format.label())
            },
        })
        .collect()
}

/// Returns the list index matching `format` inside [`view_as_options`].
pub(crate) fn view_as_index(format: DecodeFormat) -> Option<IndexPath> {
    DecodeFormat::ALL
        .iter()
        .position(|candidate| *candidate == format)
        .map(IndexPath::new)
}

/// Builds a searchable `SelectState` holding every [`DecodeFormat`].
pub(crate) fn new_view_as_select(
    initial: DecodeFormat,
    window: &mut Window,
    cx: &mut App,
) -> Entity<SelectState<Vec<ViewAsOption>>> {
    let options = view_as_options(cx);
    let selected = view_as_index(initial);
    cx.new(|cx| SelectState::new(options, selected, window, cx).searchable(true))
}

/// Synchronizes `state`'s selection to `format` when external state (e.g.
/// opening a previously-configured key) changed it.
pub(crate) fn sync_view_as_select(
    state: &Entity<SelectState<Vec<ViewAsOption>>>,
    format: DecodeFormat,
    window: &mut Window,
    cx: &mut App,
) {
    if state.read(cx).selected_value().copied() == Some(format) {
        return;
    }
    state.update(cx, |select, cx| {
        select.set_selected_index(view_as_index(format), window, cx);
    });
}

/// Renders the compact `"View as"` searchable dropdown control.
pub(crate) fn render_view_as_picker(
    id: &'static str,
    state: &Entity<SelectState<Vec<ViewAsOption>>>,
    xsmall: bool,
    cx: &App,
) -> AnyElement {
    let prefix = format!("{}: ", i18n_editor(cx, "view_as_label"));
    let mut select = Select::new(state)
        .id(id)
        .title_prefix(prefix)
        .menu_width(rems(15.5))
        .w(rems(14.5));
    select = if xsmall { select.xsmall() } else { select.small() };
    div().id((id, 1usize)).flex_none().child(select).into_any_element()
}

/// Localized `"Not valid <format>: <reason>"` error string.
pub(crate) fn view_as_error_text(format: DecodeFormat, reason: &str, cx: &App) -> SharedString {
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
    t!(
        "editor.view_as_error",
        format = format.label(),
        reason = reason,
        locale = locale
    )
    .to_string()
    .into()
}

/// Renders a concise inline error banner when manual `"View as"` decoding fails.
pub(crate) fn render_view_as_error_banner(
    id: &'static str,
    format: DecodeFormat,
    reason: &str,
    cx: &App,
) -> AnyElement {
    let message = view_as_error_text(format, reason, cx);
    div()
        .w_full()
        .px_3()
        .py_1()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(Alert::error(id, message).small())
        .into_any_element()
}

/// Formatted vector metrics string (`dims`, `min`, `max`, `L2 norm`).
pub(crate) fn vector_stats_text(stats: &VectorStats, cx: &App) -> SharedString {
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
    t!(
        "editor.view_as_vector_stats",
        kind = stats.kind.label(),
        dims = stats.dimensions,
        min = format_summary_number(stats.min),
        max = format_summary_number(stats.max),
        norm = format_summary_number(stats.l2_norm),
        locale = locale
    )
    .to_string()
    .into()
}

/// Renders the read-only floating-point vector stats header above numeric values.
pub(crate) fn render_vector_stats_bar(id: &'static str, stats: &VectorStats, cx: &App) -> AnyElement {
    let text = vector_stats_text(stats, cx);
    h_flex()
        .id(id)
        .w_full()
        .px_3()
        .py_1()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            Label::new(text)
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .font_family(get_mono_font_family()),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use bytes::Bytes;
    use gpui::{TestAppContext, prelude::*, px, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::{TestAppContextExt, TestWindowExt};
    use zedis_core::codec::{DecodeFormat, WrapperLayer, encode_layers};

    use super::view_as_options;
    use crate::states::{
        DataFormat, KeyType, RedisBytesValue, RedisValue, RedisValueData, ServerEvent, ZedisServerState,
    };
    use crate::test_support::init_ui;
    use crate::views::bytes_editor::ZedisBytesEditor;
    use crate::views::bytes_editor::bars::WRAPPER_EDIT_NOTICE_ID;

    fn raw_bytes_value(bytes: Vec<u8>) -> RedisValue {
        let mut inner = RedisBytesValue {
            format: DataFormat::Bytes,
            bytes: Bytes::from(bytes),
            ..Default::default()
        };
        inner.detect_and_update("srv-view-as", "k:raw", 1000);
        RedisValue {
            key_type: KeyType::String,
            data: Some(RedisValueData::Bytes(Arc::new(inner))),
            ..Default::default()
        }
    }

    #[gpui::test]
    async fn view_as_picker_decodes_handles_errors_and_persists_per_key(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut f32_bytes = Vec::new();
        f32_bytes.extend_from_slice(&3.0_f32.to_le_bytes());
        f32_bytes.extend_from_slice(&4.0_f32.to_le_bytes());

        server_state.update(cx, |state, cx| state.select_key("vec:1".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, _| {
            state.show_value_for_test(raw_bytes_value(f32_bytes.clone()))
        });

        let mut view = None;
        let handle = cx.open_window(size(px(1080.), px(640.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            view = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = view.expect("open editor");
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("render frame");

        // Initial Auto state on opaque 8-byte blob shows hex dump with no error.
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.view_as, DecodeFormat::Auto);
            assert!(editor.view_as_error.is_none());
            assert!(editor.is_hex_data());
        });

        // Drive the Select widget via its real trigger click + keyboard navigation to JSON (index 1).
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.within("bytes-view-as-select").click("input", cx);
            window.press("down", cx);
            window.press("enter", cx);
        })
        .expect("select json via UI");

        cx.wait_for(handle.into(), Duration::from_millis(500), |window, _| {
            window.find("bytes-view-as-select").expanded() == Some(false)
        })
        .await;
        cx.run_until_parked();

        // Choosing JSON on raw binary bytes fails with inline error and keeps the hex dump visible.
        editor.read_with(cx, |editor, cx| {
            assert_eq!(editor.view_as, DecodeFormat::Json);
            assert!(editor.view_as_error.is_some());
            assert!(editor.readonly, "manual View as keeps editor read-only");
            assert!(editor.is_hex_data());
            assert_eq!(
                editor.view_as_select.read(cx).selected_value(),
                Some(&DecodeFormat::Json)
            );
        });

        // Switching to float32 LE vector clears the error, shows stats header and numeric values.
        editor.update(cx, |editor, cx| editor.set_view_as(DecodeFormat::Float32Le, cx));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("render vector");

        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.view_as, DecodeFormat::Float32Le);
            assert!(editor.view_as_error.is_none());
            assert!(editor.readonly, "decoded vector stays read-only");
            let stats = editor.vector_stats.expect("vector stats");
            assert_eq!(stats.dimensions, 2);
            assert!((stats.l2_norm - 5.0).abs() < 1e-6);
            assert_eq!(editor.data_text().as_deref(), Some("[3, 4]"));
        });

        // Switch away to another key (`other:1`), then switch back to `vec:1` — session remembers Float32Le!
        server_state.update(cx, |state, cx| state.select_key("other:1".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(raw_bytes_value(b"hello".to_vec()));
            cx.emit(ServerEvent::ValueLoaded);
        });
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("render other key");
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.view_as, DecodeFormat::Auto);
        });

        server_state.update(cx, |state, cx| state.select_key("vec:1".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(raw_bytes_value(f32_bytes));
            cx.emit(ServerEvent::ValueLoaded);
        });
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("render restored key");
        editor.read_with(cx, |editor, cx| {
            assert_eq!(editor.view_as, DecodeFormat::Float32Le);
            assert_eq!(
                editor.view_as_select.read(cx).selected_value(),
                Some(&DecodeFormat::Float32Le)
            );
            assert_eq!(editor.data_text().as_deref(), Some("[3, 4]"));
        });

        // Selecting Auto restores auto-detection cleanly.
        editor.update(cx, |editor, cx| editor.set_view_as(DecodeFormat::Auto, cx));
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.view_as, DecodeFormat::Auto);
            assert!(editor.vector_stats.is_none());
            assert!(editor.is_hex_data());
        });

        // Manual View as -> Hessian2 decodes bare ASCII-only Hessian2 maps read-only (ADR 8).
        server_state.update(cx, |state, cx| state.select_key("hessian:1".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(raw_bytes_value(b"H\x03foo\x03barZ".to_vec()));
            cx.emit(ServerEvent::ValueLoaded);
        });
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("render hessian key");
        editor.update(cx, |editor, cx| editor.set_view_as(DecodeFormat::Hessian2, cx));
        cx.run_until_parked();
        editor.read_with(cx, |editor, cx| {
            assert_eq!(editor.view_as, DecodeFormat::Hessian2);
            assert!(editor.view_as_error.is_none());
            assert!(editor.readonly, "manual Hessian2 stays read-only");
            assert!(
                view_as_options(cx)
                    .iter()
                    .any(|opt| opt.format == DecodeFormat::Hessian2)
            );
            assert!(editor.data_text().as_deref().unwrap_or("").contains("\"foo\": \"bar\""));
        });

        // Manual View as -> Brotli stays read-only with no wrapper edit notice.
        let valid_br: &[u8] = &[
            0xD0, 0x00, 0x10, b'h', b'e', b'l', b'l', b'o', b' ', b'b', b'r', b'o', b't', b'l', b'i', b'!', b'\n', 0x03,
        ];
        server_state.update(cx, |state, cx| state.select_key("brotli:1".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(raw_bytes_value(valid_br.to_vec()));
            cx.emit(ServerEvent::ValueLoaded);
        });
        editor.update(cx, |editor, cx| editor.set_view_as(DecodeFormat::Brotli, cx));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(WRAPPER_EDIT_NOTICE_ID).is_none());
        })
        .expect("render brotli key");
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.view_as, DecodeFormat::Brotli);
            assert!(editor.readonly, "manual Brotli stays read-only");
            assert_eq!(editor.data_text().as_deref(), Some("hello brotli!\n"));
        });

        // Auto-detected gzip+JSON is editable with notice, while manual View as -> Gzip stays read-only.
        let gz_json = encode_layers(&[WrapperLayer::Gzip], br#"{"ok":true}"#).expect("gz json");
        server_state.update(cx, |state, cx| state.select_key("gz:manual".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(raw_bytes_value(gz_json));
            cx.emit(ServerEvent::ValueLoaded);
        });
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(WRAPPER_EDIT_NOTICE_ID).is_some());
        })
        .expect("render auto gzip json");
        editor.read_with(cx, |editor, _| {
            assert!(!editor.readonly, "auto gzip+JSON must be editable");
        });

        editor.update(cx, |editor, cx| editor.set_view_as(DecodeFormat::Gzip, cx));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(WRAPPER_EDIT_NOTICE_ID).is_none());
        })
        .expect("render manual gzip override");
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.view_as, DecodeFormat::Gzip);
            assert!(editor.readonly, "manual gzip View-as override stays read-only");
        });
    }
}
