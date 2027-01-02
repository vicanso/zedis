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

use super::*;
use crate::helpers::{apply_default_ui_font_size, apply_editor_font_size, new_hot_keys};
use crate::states::{JsonView, KeyType, RedisBytesValue, RedisValue, RedisValueData};
use crate::test_support::{init_ui, record_events, take_events};
use bars::WRAPPER_EDIT_NOTICE_ID;
use bytes::Bytes;
use data::{BROKEN_JSON_HIGHLIGHT_MAX_BYTES, format_byte_editor_data, should_use_plain_highlighter};
use gpui::{AnyWindowHandle, Keystroke, TestAppContext, px, size};
use gpui_kit::component::Root;
use gpui_kit::test::TestWindowExt;
use hex_dump::{HEX_ASCII_ID_PREFIX, HEX_HSCROLL_ID};
use render::small_image_scale;
use std::sync::Arc;
use zedis_core::codec::{DecodeFormat, NoopViewer, WrapperLayer, decode_value, encode_layers};

fn json_value(text: &'static str) -> RedisValue {
    RedisValue {
        key_type: KeyType::Json,
        data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
            format: DataFormat::Text,
            bytes: Bytes::from_static(text.as_bytes()),
            text: Some(SharedString::from(text)),
            ..Default::default()
        }))),
        ..Default::default()
    }
}

fn hex_value(bytes: &'static [u8]) -> RedisValue {
    RedisValue {
        key_type: KeyType::String,
        data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
            format: DataFormat::Bytes,
            bytes: Bytes::from_static(bytes),
            view_mode: ViewMode::Hex,
            ..Default::default()
        }))),
        ..Default::default()
    }
}

/// The Hex format opens on the read-only dump — offset, bytes, ASCII —
/// and edits the bytes as hex text only once asked to (#215). Once the
/// stored bytes are the edited ones — the save landed — it is back on
/// the dump; edits not saved stay on screen.
#[gpui::test]
fn hex_opens_on_its_dump_and_edits_on_request(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select_key("blob".into(), cx));
    // The load that selecting starts finds no server and gives up; the
    // value goes on screen once it has.
    cx.run_until_parked();
    server_state.update(cx, |state, _| state.show_value_for_test(hex_value(b"\x00\x01zedis")));

    let mut view = None;
    let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    let editor = view.expect("the window built the editor");
    let frame = |cx: &mut TestAppContext| {
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
    };
    editor.read_with(cx, |editor, _| {
        assert!(editor.shows_hex_dump(), "opens on the dump");
        assert!(editor.readonly && !editor.is_hex_text);
        // Read-only on screen, but not a value that cannot be edited: no
        // lock beside its size, history and replace still offered.
        assert!(!editor.is_readonly());
    });

    editor.update(cx, |editor, cx| editor.set_hex_editing(true, cx));
    frame(cx);
    editor.read_with(cx, |editor, cx| {
        assert!(!editor.readonly && editor.is_hex_text);
        assert_eq!(editor.editor.read(cx).value().as_ref(), "00 01 7a 65 64 69 73");
    });

    // Something else about the value changed, and the text holds edits
    // that are not saved: they stay.
    cx.update_window(handle.into(), |_, window, cx| {
        editor.update(cx, |editor, cx| {
            editor.editor.update(cx, |state, cx| state.set_value("ff", window, cx))
        })
    })
    .expect("the window is open");
    server_state.update(cx, |_, cx| cx.emit(ServerEvent::ValueUpdated));
    editor.read_with(cx, |editor, _| assert!(editor.hex_editing, "unsaved edits stay"));

    // Saved: the stored bytes are the edited ones.
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(hex_value(b"\xff"));
        cx.emit(ServerEvent::ValueUpdated);
    });
    frame(cx);
    editor.read_with(cx, |editor, _| {
        assert!(!editor.hex_editing, "back on the dump");
        assert!(matches!(editor.data, ByteEditorData::Hex(_)));
    });
}

/// A key opens in the JSON view Settings names (`json_view`), not in
/// the one the last key was switched to; the switch changes only the
/// value on screen.
#[gpui::test]
fn a_key_opens_in_the_json_view_settings_name(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let server_state = cx.new(|_| ZedisServerState::default());
    let mut view = None;
    cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    let editor = view.expect("the window built the editor");
    editor.read_with(cx, |editor, _| assert!(!editor.json_tree_mode, "text by default"));

    // Switched to the tree, then another key: back to the default.
    editor.update(cx, |editor, cx| editor.set_json_tree_mode(true, cx));
    server_state.update(cx, |state, cx| state.select_key("orders:1".into(), cx));
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| {
        assert!(!editor.json_tree_mode, "the next key opens as text")
    });

    // Settings says tree: the next key opens as one.
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, _| state.set_json_view(JsonView::Tree));
    });
    server_state.update(cx, |state, cx| state.select_key("orders:2".into(), cx));
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| {
        assert!(editor.json_tree_mode, "the next key opens as a tree")
    });
}

#[test]
fn only_a_small_image_is_enlarged_and_by_a_whole_step() {
    assert_eq!(small_image_scale(16, 16), Some(16));
    assert_eq!(small_image_scale(100, 40), Some(2));
    assert_eq!(small_image_scale(128, 128), Some(2));
    // Already large enough to read, or nothing to draw.
    assert_eq!(small_image_scale(129, 10), None);
    assert_eq!(small_image_scale(0, 10), None);
}

#[gpui::test]
fn editor_font_size_scales_rendered_editor(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select_key("doc:1".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, _| state.show_value_for_test(json_value(r#"{"a":1}"#)));

    let mut view = None;
    let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    let editor = view.expect("the window built the editor");
    let frame = |cx: &mut TestAppContext| {
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
    };

    cx.update(|cx| apply_editor_font_size(cx, Some(24.0)));
    frame(cx);
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.editor.read(cx).line_height()),
        Some(px(36.0))
    );

    cx.update(|cx| apply_editor_font_size(cx, None));
    frame(cx);
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.editor.read(cx).line_height()),
        Some(px(20.0))
    );
}

#[gpui::test]
fn json_tree_releases_dom_on_key_switch_and_defers_hidden_text_editor(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, _| state.set_json_view(JsonView::Tree));
    });
    let server_state = cx.new(|_| ZedisServerState::default());
    let mut view = None;
    let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    let editor = view.expect("the window built the editor");
    let frame = |cx: &mut TestAppContext| {
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
    };

    server_state.update(cx, |state, cx| {
        state.select_key("doc:json".into(), cx);
    });
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(json_value(r#"{"alpha":1,"nested":{"ok":true}}"#));
        cx.emit(ServerEvent::ValueLoaded);
    });
    frame(cx);

    editor.read_with(cx, |editor, cx| {
        let (has_doc, rows_len, editor_len) = editor.json_tree_and_editor_state(cx);
        assert!(has_doc && rows_len > 0, "tree mode should hold parsed DOM");
        assert_eq!(
            editor_len, 0,
            "hidden text editor should stay deferred while in Tree mode"
        );
    });
    editor.update(cx, |editor, cx| {
        assert_eq!(editor.value(cx).as_ref(), r#"{"alpha":1,"nested":{"ok":true}}"#);
    });

    // Toggling to Text materializes the editor immediately and releases the tree DOM.
    editor.update(cx, |editor, cx| editor.set_json_tree_mode(false, cx));
    frame(cx);
    editor.read_with(cx, |editor, cx| {
        let (has_doc, rows_len, editor_len) = editor.json_tree_and_editor_state(cx);
        assert!(!has_doc && rows_len == 0, "leaving tree mode clears DOM");
        assert!(editor_len > 0, "text mode populates editor on demand");
    });

    // Switch back to Tree then switch to plain text key: neither tree DOM nor old text remains.
    editor.update(cx, |editor, cx| editor.set_json_tree_mode(true, cx));
    frame(cx);
    server_state.update(cx, |state, cx| state.select_key("doc:plain".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::String,
            data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                format: DataFormat::Text,
                bytes: Bytes::from_static(b"plain"),
                text: Some(SharedString::from("plain")),
                ..Default::default()
            }))),
            ..Default::default()
        });
        cx.emit(ServerEvent::ValueLoaded);
    });
    frame(cx);
    editor.read_with(cx, |editor, cx| {
        let (has_doc, rows_len, _) = editor.json_tree_and_editor_state(cx);
        assert!(
            !has_doc && rows_len == 0,
            "switching to non-JSON key must clear stale tree DOM"
        );
    });
    editor.update(cx, |editor, cx| {
        assert_eq!(editor.value(cx).as_ref(), "plain");
    });
}

#[gpui::test]
fn hex_dump_reflows_and_scales_row_height_with_editor_font_size(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(apply_default_ui_font_size);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select_key("hex:clip".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, _| {
        state.show_value_for_test(hex_value(b"Updated Zedis Value 0.18! 012345"))
    });

    let mut view = None;
    let handle = cx.open_window(size(px(1200.), px(640.)), |window, cx| {
        let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    let editor = view.expect("the window built the editor");

    let mut prev_height = px(0.0);
    for (font_size, expected_width, expected_rows) in [(13.0, 16, 2), (18.0, 8, 4), (20.0, 8, 4), (28.0, 4, 8)] {
        cx.update(|cx| apply_editor_font_size(cx, Some(font_size)));
        let ascii_bounds = cx
            .update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                window.find((HEX_ASCII_ID_PREFIX, 0usize)).bounds()
            })
            .expect("the window is open");

        editor.read_with(cx, |editor, _| match &editor.data {
            ByteEditorData::Hex(delegate) => {
                assert_eq!(delegate.bytes_per_row, expected_width, "at {font_size}px");
                assert_eq!(delegate.row_count(), expected_rows, "at {font_size}px");
            }
            _ => panic!("expected hex dump mode at {font_size}px"),
        });
        assert!(
            ascii_bounds.right() <= px(1200.),
            "ASCII column right edge ({:?}) must stay inside viewport at {font_size}px",
            ascii_bounds.right()
        );
        assert!(
            ascii_bounds.size.height >= px(font_size),
            "row height ({:?}) must not clip {font_size}px text",
            ascii_bounds.size.height
        );
        assert!(
            ascii_bounds.size.height > prev_height,
            "row height must grow with font size ({:?} > {:?} at {font_size}px)",
            ascii_bounds.size.height,
            prev_height
        );
        prev_height = ascii_bounds.size.height;
    }

    // Extreme narrow pane (e.g. 960px window with enlarged 20px UI font or wide key tree):
    // when even 4 bytes/row exceeds pane width, horizontal scroll container wraps the list
    // so the ASCII column still never clips.
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, _| state.set_key_tree_width(px(620.0)));
        apply_editor_font_size(cx, Some(28.0));
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let ascii = window.find((HEX_ASCII_ID_PREFIX, 0usize));
        assert!(
            ascii.path().contains(&HEX_HSCROLL_ID.into()),
            "horizontal scroll wrapper should activate when 4 bytes/row exceeds pane width: {:?}",
            ascii.path()
        );
    })
    .expect("the window is open");

    cx.update(|cx| apply_editor_font_size(cx, None));
}

#[gpui::test]
fn plain_view_renders_binary_bytes_with_escaped_control_and_readable_text(cx: &mut TestAppContext) {
    init_ui(cx);

    let mut binary_raw = vec![0x00, 0x0f, 0xfc, 0x07];
    binary_raw.extend_from_slice(b"EV-H606");
    binary_raw.extend_from_slice(&[0xff]);
    binary_raw.extend_from_slice("温度".as_bytes());
    let binary_value = Arc::new(RedisBytesValue {
        format: DataFormat::Bytes,
        bytes: Bytes::from(binary_raw),
        view_mode: ViewMode::Plain,
        ..Default::default()
    });

    let utf8_value = Arc::new(RedisBytesValue {
        format: DataFormat::Text,
        bytes: Bytes::from_static(b"line one\nline two"),
        view_mode: ViewMode::Plain,
        ..Default::default()
    });

    cx.read(|cx| {
        let binary_text = match format_byte_editor_data(&binary_value, 0, cx) {
            ByteEditorData::Text(t) => t,
            _ => panic!("expected text output in ViewMode::Plain"),
        };
        assert_eq!(binary_text.as_ref(), "\\x00\\x0f\\xfc\\x07EV-H606\\xff温度");

        let utf8_text = match format_byte_editor_data(&utf8_value, 0, cx) {
            ByteEditorData::Text(t) => t,
            _ => panic!("expected text output in ViewMode::Plain"),
        };
        assert_eq!(utf8_text.as_ref(), "line one\nline two");
    });
}

#[gpui::test]
fn unified_value_bar_offers_viewer_wrap_json_and_hex_controls(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select_key("doc:json".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(json_value(r#"{"a":1}"#));
        cx.emit(ServerEvent::ValueLoaded);
    });

    let mut view = None;
    let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    let handle = handle.into();
    let editor = view.expect("the window built the editor");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for id in [
            "bytes-editor-data-format",
            "bytes-viewer-auto",
            "bytes-viewer-plain",
            "bytes-viewer-hex",
            "bytes-soft-wrap",
            "bytes-json-format",
            "bytes-json-minify",
            "jsonpath-expand",
            "json-view-text",
            "json-view-tree",
        ] {
            assert!(window.try_find(id).is_some(), "{id} must render on JSON key");
        }
    })
    .expect("the window is open");

    server_state.update(cx, |state, cx| {
        state.toggle_readonly(cx);
        state.show_value_for_test(hex_value(b"\x00\x01zedis"));
        cx.emit(ServerEvent::ValueLoaded);
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("bytes-json-format").is_none());
        assert!(window.try_find("bytes-soft-wrap").is_none());
        assert_eq!(window.find("hex-view-edit").disabled(), Some(true));
    })
    .expect("the window is open");
    editor.read_with(cx, |editor, _| {
        assert!(editor.hex_disabled_reason.is_some());
    });
}

#[gpui::test]
fn json_code_folding_controls_fold_and_unfold_document(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select_key("doc:fold".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(json_value("{\n  \"user\": {\n    \"name\": \"zedis\"\n  }\n}"));
        cx.emit(ServerEvent::ValueLoaded);
    });

    let mut view = None;
    let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    let handle = handle.into();
    let editor = view.expect("the window built the editor");

    // Let the highlighter report fold candidates, then re-render so the toolbar picks them up.
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("bytes-fold-all").is_some(),
            "multi-line JSON should expose Fold all button"
        );
        assert!(
            window.try_find("bytes-unfold-all").is_some(),
            "multi-line JSON should expose Unfold all button"
        );
        window.click("bytes-fold-all", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    editor.read_with(cx, |editor, cx| {
        assert!(
            !editor.editor.read(cx).display_map().folded_ranges().is_empty(),
            "clicking Fold all should collapse foldable ranges"
        );
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("bytes-unfold-all", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    editor.read_with(cx, |editor, cx| {
        assert!(
            editor.editor.read(cx).display_map().folded_ranges().is_empty(),
            "clicking Unfold all should expand all folded ranges"
        );
    });
}

#[gpui::test]
fn value_bar_wraps_without_clipping_on_narrow_pane(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select_key("doc:narrow".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(json_value("{\n  \"user\": {\n    \"name\": \"zedis\"\n  }\n}"));
        cx.emit(ServerEvent::ValueLoaded);
    });

    let handle = cx.open_window(size(px(420.), px(500.)), |window, cx| {
        window.set_rem_size(px(18.0));
        let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
        Root::new(editor, window, cx)
    });
    let handle = handle.into();

    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.set_rem_size(px(18.0));
        window.render_frame(cx);
        let format_btn = window.find("bytes-json-format");
        let tree_btn = window.find("json-view-tree");
        assert!(
            format_btn.bounds().right() <= px(420.0),
            "bytes-json-format right edge ({:?}) must stay inside 420px narrow pane",
            format_btn.bounds().right()
        );
        assert!(
            tree_btn.bounds().right() <= px(420.0),
            "json-view-tree right edge ({:?}) must stay inside 420px narrow pane",
            tree_btn.bounds().right()
        );
    })
    .expect("the window is open");
}

#[gpui::test]
fn value_editor_key_context_handles_save_and_escape_without_hijacking_typing(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select_key("doc:save".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(json_value(r#"{"a":1}"#));
        cx.emit(ServerEvent::ValueLoaded);
    });

    let mut view = None;
    let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    let editor = view.expect("the window built the editor");
    let handle: AnyWindowHandle = handle.into();
    let save_chord =
        Keystroke::parse(if cfg!(target_os = "macos") { "cmd-s" } else { "ctrl-s" }).expect("valid save keystroke");
    let escape_key = Keystroke::parse("escape").expect("valid escape keystroke");

    // Clean editor: cmd-s does nothing (value is not dirty).
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let ed = editor.read(cx).editor.clone();
        ed.update(cx, |state, cx| state.focus(window, cx));
        window.render_frame(cx);
        window.dispatch_keystroke(save_chord.clone(), cx);
    })
    .expect("clean cmd-s");
    cx.run_until_parked();
    assert!(
        !server_state.read_with(cx, |s, _| s.value().is_some_and(|v| v.is_busy())),
        "clean ValueEditor must not write on cmd-s"
    );
    assert!(
        server_state.read_with(cx, |s, _| s.value_history_for(&"doc:save".into()).is_none()),
        "clean cmd-s must not push save history"
    );

    // Read-only editor: cmd-s cannot write.
    editor.update(cx, |state, _| state.readonly = true);
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_keystroke(save_chord.clone(), cx);
    })
    .expect("readonly cmd-s");
    cx.run_until_parked();
    assert!(
        !server_state.read_with(cx, |s, _| s.value().is_some_and(|v| v.is_busy())),
        "readonly ValueEditor must not write on cmd-s"
    );
    assert!(
        server_state.read_with(cx, |s, _| s.value_history_for(&"doc:save".into()).is_none()),
        "readonly cmd-s must not push save history"
    );

    // Writable & dirty: editor receives typing (Space/Backspace/text) cleanly and cmd-s saves.
    editor.update(cx, |state, _| state.readonly = false);
    cx.update_window(handle, |_, window, cx| {
        let ed = editor.read(cx).editor.clone();
        ed.update(cx, |state, cx| {
            state.set_value(r#"{"a":2}"#, window, cx);
            state.focus(window, cx);
        });
        window.render_frame(cx);
        window.input(" ", cx);
        window.press("backspace", cx);
    })
    .expect("typing space/backspace works in ValueEditor");
    cx.run_until_parked();
    assert!(editor.read_with(cx, |e, _| e.is_value_modified()));

    cx.update_window(handle, |_, window, cx| {
        window.dispatch_keystroke(save_chord, cx);
    })
    .expect("dirty cmd-s saves");
    let (is_updating, optimistic_bytes) = server_state.read_with(cx, |s, _| {
        let busy = s.value().is_some_and(|v| v.is_busy());
        let bytes = s.value().and_then(|v| v.bytes_value()).map(|b| b.bytes.clone());
        (busy, bytes)
    });
    assert!(is_updating, "dirty ValueEditor cmd-s must issue update_value");
    assert_eq!(optimistic_bytes.as_deref(), Some(&br#"{"a":2}"#[..]));
    cx.run_until_parked();
    assert!(
        server_state.read_with(cx, |s, _| s.value_history_for(&"doc:save".into()).is_some()),
        "dirty cmd-s recorded value history before network attempt"
    );

    // Escape closes open search bar and restores focus to editor, and closes JSONPath bar.
    cx.update_window(handle, |_, window, cx| {
        editor.update(cx, |state, cx| {
            state.editor.update(cx, |ed, cx| {
                ed.focus(window, cx);
                ed.open_search(false, cx);
            });
        });
        window.render_frame(cx);
        assert!(editor.read(cx).editor.read(cx).search_session().open);
        window.dispatch_keystroke(escape_key.clone(), cx);
        window.render_frame(cx);
        assert!(!editor.read(cx).editor.read(cx).search_session().open);
        assert!(editor.read(cx).editor.focus_handle(cx).is_focused(window));

        editor.update(cx, |state, cx| {
            state.jsonpath_open = true;
            cx.notify();
        });
        window.render_frame(cx);
        let jp = editor.read(cx).jsonpath_input.clone();
        jp.update(cx, |jp, cx| jp.focus(window, cx));
        window.render_frame(cx);
        window.input("$.a", cx);
        window.press("space", cx);
        window.press("backspace", cx);
        assert_eq!(editor.read(cx).jsonpath_input.read(cx).value(), "$.a");
        // First Escape clears/dismisses autocomplete and query text via `clean_on_escape`;
        // once empty, Escape propagates to `ValueEditor` to close the JSONPath bar and restore focus.
        for _ in 0..3 {
            if !editor.read(cx).jsonpath_open {
                break;
            }
            window.dispatch_keystroke(escape_key.clone(), cx);
            window.render_frame(cx);
        }
        assert!(!editor.read(cx).jsonpath_open);
        assert!(editor.read(cx).editor.focus_handle(cx).is_focused(window));

        // Pressing Escape inside the focused code editor exits editor focus back to ValueEditor.
        window.dispatch_keystroke(escape_key, cx);
        window.render_frame(cx);
        assert!(editor.read(cx).focus_handle.is_focused(window));
    })
    .expect("escape closes search and jsonpath bars cleanly");
}

#[gpui::test]
fn json_tree_mode_declutters_toolbar_and_folds_and_unfolds_tree(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select_key("doc:tree".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(json_value(
            r#"{"user":{"profile":{"name":"zedis"}},"items":[{"id":1}]}"#,
        ));
        cx.emit(ServerEvent::ValueLoaded);
    });

    let mut view = None;
    let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    let handle = handle.into();
    let editor = view.expect("editor created");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("bytes-soft-wrap").is_some());
        assert!(window.try_find("bytes-viewer-auto").is_some());
        window.click("json-view-tree", cx);
    })
    .expect("switch to tree");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("bytes-soft-wrap").is_none(),
            "Tree mode must hide text-only Soft wrap"
        );
        assert!(
            window.try_find("bytes-viewer-auto").is_none(),
            "Tree mode must hide raw/plain viewer switch"
        );
        assert!(
            window.try_find("bytes-viewer-plain").is_none(),
            "Tree mode must hide plain viewer option"
        );
        assert!(window.try_find("json-view-text").is_some());
        assert!(window.try_find("json-view-tree").is_some());
        assert!(window.try_find("json-view-hex").is_some());
        assert!(window.try_find("bytes-fold-all").is_some());
        assert!(window.try_find("bytes-unfold-all").is_some());
        window.click("bytes-unfold-all", cx);
    })
    .expect("unfold tree");
    cx.run_until_parked();

    editor.read_with(cx, |editor, cx| {
        assert!(
            editor.json_tree.read(cx).expanded_count() >= 3,
            "Unfold all should expand nested containers in ZedisJsonTree"
        );
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("bytes-fold-all", cx);
    })
    .expect("fold tree");
    cx.run_until_parked();

    editor.read_with(cx, |editor, cx| {
        assert_eq!(
            editor.json_tree.read(cx).expanded_count(),
            0,
            "Fold all should collapse nested containers in ZedisJsonTree"
        );
    });
}

#[test]
fn plain_highlighter_skips_non_json_prose_and_hex_text() {
    assert!(
        !should_use_plain_highlighter(r#"{"ok":true}"#, true, false),
        "valid JSON under HIGHLIGHT_MAX_BYTES keeps JSON highlighting"
    );
    assert!(
        !should_use_plain_highlighter(r#"{"draft": "#, false, false),
        "small in-progress JSON drafts keep JSON highlighting"
    );
    assert!(
        should_use_plain_highlighter("2026-12-25 INFO server started", false, false),
        "plain log text skips JSON highlighting"
    );
    assert!(
        should_use_plain_highlighter("<root><item>1</item></root>", false, false),
        "XML text skips JSON highlighting"
    );
    assert!(
        should_use_plain_highlighter(r#"{"ok":true}"#, true, true),
        "editable hex text always uses plain highlighting"
    );
    let huge_broken = format!("{{{}", "a".repeat(BROKEN_JSON_HIGHLIGHT_MAX_BYTES + 16));
    assert!(
        should_use_plain_highlighter(&huge_broken, false, false),
        "large non-JSON text past 64 KiB drops to plain highlighting"
    );
}

#[gpui::test]
fn view_as_controls_only_appear_on_full_strings_and_rule_updates_preserve_unsaved_drafts(cx: &mut TestAppContext) {
    use crate::db::{MatchMode, ViewAsRuleManager};

    init_ui(cx);
    let srv = "srv-bytes-editor-view-as-guard";
    let mut f32_bytes = Vec::new();
    f32_bytes.extend_from_slice(&3.0_f32.to_le_bytes());
    f32_bytes.extend_from_slice(&4.0_f32.to_le_bytes());
    let vec_bytes = Bytes::from(f32_bytes);

    let server_state = cx.new(|_| ZedisServerState::new_for_test(srv));
    server_state.update(cx, |state, cx| state.select_key("doc:item".into(), cx));
    cx.run_until_parked();

    let mut view = None;
    let handle = cx.open_window(size(px(1080.), px(640.)), |window, cx| {
        let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    let handle: AnyWindowHandle = handle.into();
    let editor = view.expect("open editor");

    // 1) KeyType::Json, 256 kB GETRANGE preview, and KeyType::Module(_) hide ViewAs controls
    //    and stay untouched even when a matching ViewAsRule is added.
    let rule_id =
        ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "doc:", DecodeFormat::Float32Le).expect("save rule");

    for (label, val) in [
        ("json", json_value(r#"{"a":1}"#)),
        (
            "preview",
            RedisValue {
                key_type: KeyType::String,
                preview_of: Some(1_000_000),
                data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                    format: DataFormat::Bytes,
                    bytes: vec_bytes.clone(),
                    ..Default::default()
                }))),
                ..Default::default()
            },
        ),
        (
            "module",
            RedisValue {
                key_type: KeyType::from("TairHash"),
                data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                    format: DataFormat::Bytes,
                    bytes: vec_bytes.clone(),
                    ..Default::default()
                }))),
                ..Default::default()
            },
        ),
    ] {
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(val);
            cx.emit(ServerEvent::ValueLoaded);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .state()
                .update(cx, |_, cx| cx.emit(GlobalEvent::ViewAsRulesChanged));
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("bytes-view-as-select").is_none(),
                "{label}: ViewAs select must stay hidden"
            );
            assert!(
                window.try_find("bytes-view-as-rules").is_none(),
                "{label}: ViewAs rule button must stay hidden"
            );
        })
        .expect("render non-full-string");
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.view_as, DecodeFormat::Auto, "{label}: view_as stays Auto");
        });
    }
    let _ = ViewAsRuleManager::delete(&rule_id);

    // 2) Full String key shows controls, and ViewAsRulesChanged / PageDataRefreshed
    //    preserves unsaved drafts and ignores unaffected keys.
    server_state.update(cx, |state, cx| state.select_key("draft:1".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::String,
            data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                format: DataFormat::Text,
                bytes: Bytes::from_static(b"original"),
                text: Some(SharedString::from("original")),
                ..Default::default()
            }))),
            ..Default::default()
        });
        cx.emit(ServerEvent::ValueLoaded);
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("bytes-view-as-select").is_some());
        assert!(window.try_find("bytes-view-as-rules").is_some());
        let ed = editor.read(cx).editor.clone();
        ed.update(cx, |state, cx| state.focus(window, cx));
        window.render_frame(cx);
        window.input("unsaved-", cx);
        window.render_frame(cx);
    })
    .expect("edit draft");
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| {
        assert!(editor.is_value_modified());
    });

    // Even adding a matching rule + emitting both global events preserves the unsaved draft.
    let draft_rule_id = ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "draft:", DecodeFormat::Base64)
        .expect("save draft rule");
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().state();
        store.update(cx, |_, cx| {
            cx.emit(GlobalEvent::ViewAsRulesChanged);
            cx.emit(GlobalEvent::PageDataRefreshed {
                key_notes_of: Vec::new(),
                rows: false,
                scripts: false,
                protos: false,
                view_as_rules: true,
            });
        });
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render after rule events");

    editor.read_with(cx, |editor, cx| {
        assert!(editor.is_value_modified(), "unsaved flag preserved");
        assert_eq!(editor.editor.read(cx).value().as_ref(), "unsaved-original");
    });

    // With no unsaved edits, an unrelated rule leaves editor untouched (no pending reset),
    // while a matching rule refreshes a clean full-String key live.
    let _ = ViewAsRuleManager::delete(&draft_rule_id);
    server_state.update(cx, |state, cx| state.select_key("text:clean".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::String,
            data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                format: DataFormat::Text,
                bytes: Bytes::from_static(b"hello"),
                text: Some(SharedString::from("hello")),
                ..Default::default()
            }))),
            ..Default::default()
        });
        cx.emit(ServerEvent::ValueLoaded);
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render clean text key");
    editor.read_with(cx, |editor, _| {
        assert!(!editor.should_update_editor, "text editor flushed initial load");
    });

    let unrelated_rule_id =
        ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "other:", DecodeFormat::Json).expect("unrelated");
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .state()
            .update(cx, |_, cx| cx.emit(GlobalEvent::ViewAsRulesChanged));
    });
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| {
        assert!(!editor.should_update_editor, "unrelated rule must not reload editor");
        assert_eq!(editor.view_as, DecodeFormat::Auto);
    });

    server_state.update(cx, |state, cx| state.select_key("vec:clean".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::String,
            data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                format: DataFormat::Bytes,
                bytes: vec_bytes.clone(),
                ..Default::default()
            }))),
            ..Default::default()
        });
        cx.emit(ServerEvent::ValueLoaded);
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render clean bytes key");

    let matching_rule_id =
        ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "vec:", DecodeFormat::Float32Le).expect("matching");
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>().state().update(cx, |_, cx| {
            cx.emit(GlobalEvent::PageDataRefreshed {
                key_notes_of: Vec::new(),
                rows: false,
                scripts: false,
                protos: false,
                view_as_rules: true,
            });
        });
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render matching rule");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.view_as, DecodeFormat::Float32Le);
        assert_eq!(editor.data_text().as_deref(), Some("[3, 4]"));
    });

    let _ = ViewAsRuleManager::delete(&unrelated_rule_id);
    let _ = ViewAsRuleManager::delete(&matching_rule_id);
}

#[gpui::test]
fn wrapper_edit_notice_shows_in_text_mode_and_hides_in_hex_and_readonly_views(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));

    let server_state = cx.new(|_| ZedisServerState::new_for_test("srv-wrapper-notice"));
    let mut view = None;
    let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    let handle: AnyWindowHandle = handle.into();
    let editor = view.expect("open editor");

    // 1) Editable gzip -> JSON shows muted notice in text & tree modes, hides in Plain & Hex modes.
    let gz_json = encode_layers(&[WrapperLayer::Gzip], br#"{"service":"zedis"}"#).expect("gz json");
    let mut bv = RedisBytesValue {
        bytes: Bytes::from(gz_json),
        ..Default::default()
    };
    bv.detect_and_update("srv-wrapper-notice", "cfg:gz", 1000);
    server_state.update(cx, |state, cx| state.select_key("cfg:gz".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::String,
            data: Some(RedisValueData::Bytes(Arc::new(bv))),
            ..Default::default()
        });
        cx.emit(ServerEvent::ValueLoaded);
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(WRAPPER_EDIT_NOTICE_ID).is_some());
    })
    .expect("render auto gzip json");
    editor.read_with(cx, |editor, _| {
        assert!(!editor.readonly);
        assert_eq!(editor.wrapper_save_chain.as_deref(), Some("gzip → JSON"));
    });

    editor.update(cx, |editor, cx| editor.set_json_tree_mode(true, cx));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(WRAPPER_EDIT_NOTICE_ID).is_some());
    })
    .expect("render tree gzip json");

    editor.update(cx, |editor, cx| editor.set_json_tree_mode(false, cx));
    editor.update(cx, |editor, cx| editor.set_view_mode(ViewMode::Plain, cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(WRAPPER_EDIT_NOTICE_ID).is_none());
    })
    .expect("render plain mode");
    editor.read_with(cx, |editor, _| {
        assert!(editor.readonly);
    });

    editor.update(cx, |editor, cx| editor.set_view_mode(ViewMode::Hex, cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(WRAPPER_EDIT_NOTICE_ID).is_none());
    })
    .expect("render hex mode");

    // 2) Truncated gzip -> JSON stays read-only with no edit notice.
    editor.update(cx, |editor, cx| editor.set_view_mode(ViewMode::Auto, cx));
    let long_json = format!(r#"{{"payload":"{}"}}"#, "a".repeat(200));
    let gz_clipped = encode_layers(&[WrapperLayer::Gzip], long_json.as_bytes()).expect("gz clipped");
    let mut clipped_bv = RedisBytesValue {
        bytes: Bytes::from(gz_clipped),
        ..Default::default()
    };
    clipped_bv.detect_and_update("srv-wrapper-notice", "cfg:clipped", 64);
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::String,
            data: Some(RedisValueData::Bytes(Arc::new(clipped_bv))),
            ..Default::default()
        });
        cx.emit(ServerEvent::ValueLoaded);
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(WRAPPER_EDIT_NOTICE_ID).is_none());
    })
    .expect("render truncated gzip json");
    editor.read_with(cx, |editor, _| {
        assert!(editor.is_readonly());
        assert!(editor.wrapper_save_chain.is_none());
    });

    // 3) MessagePack inside gzip stays read-only with no edit notice.
    let packed = rmp_serde::to_vec(&serde_json::json!({"ok": true})).expect("msgpack");
    let gz_mp = encode_layers(&[WrapperLayer::Gzip], &packed).expect("gz mp");
    let mut mp_bv = RedisBytesValue {
        bytes: Bytes::from(gz_mp),
        ..Default::default()
    };
    mp_bv.detect_and_update("srv-wrapper-notice", "cfg:mp", 1000);
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::String,
            data: Some(RedisValueData::Bytes(Arc::new(mp_bv))),
            ..Default::default()
        });
        cx.emit(ServerEvent::ValueLoaded);
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(WRAPPER_EDIT_NOTICE_ID).is_none());
    })
    .expect("render gzip msgpack");
    editor.read_with(cx, |editor, _| {
        assert!(editor.is_readonly());
        assert!(editor.wrapper_save_chain.is_none());
    });
}

#[gpui::test]
fn history_restore_on_wrapped_key_decodes_to_inner_text_and_rejects_incompatible_history(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));

    let layers = [
        WrapperLayer::Base64 {
            url_safe: false,
            padded: true,
        },
        WrapperLayer::Gzip,
    ];
    let v1_encoded = Bytes::from(encode_layers(&layers, br#"{"step":1}"#).expect("v1 encoded"));
    let v2_encoded = Bytes::from(encode_layers(&layers, br#"{"step":2}"#).expect("v2 encoded"));

    let mut v2_bv = RedisBytesValue {
        bytes: v2_encoded,
        ..Default::default()
    };
    v2_bv.detect_and_update("srv-hist-wrap", "cfg:hist", 1000);

    let server_state = cx.new(|_| ZedisServerState::new_for_test("srv-hist-wrap"));
    server_state.update(cx, |state, cx| state.select_key("cfg:hist".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::String,
            data: Some(RedisValueData::Bytes(Arc::new(v2_bv))),
            ..Default::default()
        });
        cx.emit(ServerEvent::ValueLoaded);
    });

    let mut view = None;
    let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    let handle: AnyWindowHandle = handle.into();
    let editor = view.expect("open editor");
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render initial");

    // Restoring v1 historical bytes in Auto mode decodes to inner JSON instead of raw Base64.
    cx.update_window(handle, |_, window, cx| {
        editor.update(cx, |ed, cx| ed.load_bytes_into_editor(v1_encoded, window, cx));
    })
    .expect("restore v1");

    let restored_text = editor.update(cx, |ed, cx| {
        assert!(ed.is_value_modified());
        ed.value(cx)
    });
    assert_eq!(restored_text.as_ref(), "{\n  \"step\": 1\n}");

    // Saving the restored text preserves single-wrapped [Base64, Gzip] -> JSON (no double wrapping).
    cx.update_window(handle, |_, window, cx| {
        editor.update(cx, |ed, cx| assert!(ed.save(false, window, cx)));
    })
    .expect("save restored");
    let saved_bytes = server_state.read_with(cx, |state, _| {
        state
            .value()
            .and_then(|v| v.bytes_value())
            .expect("optimistic saved value")
            .bytes
            .clone()
    });
    let redecoded = decode_value(saved_bytes.as_ref(), DecodeFormat::Auto, 1000, true, &NoopViewer);
    assert_eq!(redecoded.layers, layers);
    assert_eq!(redecoded.inner_format, DataFormat::Json);
    assert_eq!(redecoded.text.as_deref(), Some("{\n  \"step\": 1\n}"));
    cx.run_until_parked();

    // Incompatible historical snapshot (e.g. unwrapped bytes) warns and leaves editor text untouched.
    let log = record_events(cx, &server_state);
    cx.update_window(handle, |_, window, cx| {
        editor.update(cx, |ed, cx| {
            ed.load_bytes_into_editor(Bytes::from_static(b"unwrapped-plain"), window, cx)
        });
    })
    .expect("incompatible restore");
    let events = take_events(&log);
    assert!(
        events.iter().any(|e| e.starts_with("notice Warning:")),
        "expected warning notice for incompatible history in {events:?}"
    );
    let after_incompatible = editor.update(cx, |ed, cx| ed.value(cx));
    assert_eq!(after_incompatible.as_ref(), "{\n  \"step\": 1\n}");
}

#[gpui::test]
fn copy_value_button_copies_displayed_or_decoded_value_across_modes(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select_key("copy:doc".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(json_value(r#"{"alpha":1,"beta":true}"#));
        cx.emit(ServerEvent::ValueLoaded);
    });

    let mut view = None;
    let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    let editor = view.expect("the window built the editor");
    let frame = |cx: &mut TestAppContext| {
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
    };

    // 1. Formatted JSON text view.
    frame(cx);
    let expected_json = editor.update(cx, |ed, cx| ed.value(cx).to_string());
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("bytes-copy-value", cx);
    })
    .expect("click copy in text view");
    cx.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()),
        Some(expected_json.clone())
    );

    // 2. JSON tree view (with deferred text editor).
    editor.update(cx, |ed, cx| ed.set_json_tree_mode(true, cx));
    frame(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("bytes-copy-value", cx);
    })
    .expect("click copy in tree view");
    cx.run_until_parked();
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()), Some(expected_json));

    // 3. Edited plain text copies live editor contents.
    editor.update(cx, |ed, cx| ed.set_json_tree_mode(false, cx));
    frame(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        editor.update(cx, |ed, cx| {
            ed.editor
                .update(cx, |state, cx| state.set_value("{\"edited\":42}", window, cx));
        });
        window.render_frame(cx);
        window.click("bytes-copy-value", cx);
    })
    .expect("click copy after edit");
    cx.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()),
        Some("{\"edited\":42}".to_string())
    );

    // 4. Hex dump view copies formatted hex bytes.
    server_state.update(cx, |state, cx| state.select_key("copy:bin".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(hex_value(b"\x00\x01zedis"));
        cx.emit(ServerEvent::ValueLoaded);
    });
    cx.run_until_parked();
    frame(cx);
    let expected_hex = editor.read_with(cx, |ed, cx| {
        ed.copy_value_text(cx).expect("hex dump produces copy text").to_string()
    });
    assert_eq!(
        crate::helpers::parse_hex_text(&expected_hex),
        Ok(b"\x00\x01zedis".to_vec())
    );
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("bytes-copy-value", cx);
    })
    .expect("click copy in hex dump");
    cx.run_until_parked();
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()), Some(expected_hex));

    // 5. Hex edit view copies edited hex buffer.
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("hex-view-edit", cx);
    })
    .expect("switch to hex edit");
    frame(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        editor.update(cx, |ed, cx| {
            ed.editor
                .update(cx, |state, cx| state.set_value("ff 00 aa", window, cx));
        });
        window.render_frame(cx);
        window.click("bytes-copy-value", cx);
    })
    .expect("click copy in hex edit");
    cx.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()),
        Some("ff 00 aa".to_string())
    );
}
