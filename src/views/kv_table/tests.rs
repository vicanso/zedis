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

use super::dispatch::{
    STREAM_IDMP_IID_FIELD, STREAM_IDMP_MODE_FIELD, STREAM_IDMP_PRODUCER_FIELD, field_ttl_input, parse_score,
    parse_stream_add_submission,
};
use super::entry_panel::{
    KV_BINARY_HEX_HINT_ID, KV_EDIT_NOTICE_ID, KV_EDIT_RAW_TOGGLE_ID, PreviewMode, build_kv_add_batches,
    element_json_document, opening_preview, preview_modes, row_holds, tree_editable,
};
use super::layout::{
    DATA_COLUMN_MIN_WIDTH, ENTRY_PANEL_MIN_WIDTH, PanelSplit, TABLE_MIN_WIDTH, entry_panel_split, fit_columns,
};
use super::operations::STREAM_DELETE_POLICY_SELECT_ID;
use super::toolbar::KV_TABLE_LOADED_ONLY_ID;
use super::{DecodeFormat, JsonView, KeyType, ZedisKvTable};
use crate::components::{
    KvTableColumn, KvTableMode, hash_columns, single_value_columns, with_leading_columns, zset_columns,
};
use crate::connection::{
    RedisServer, ScriptedRespCarrier, StreamIdmpOption, register_test_server, resp_array, resp_bulk,
};
use crate::helpers::{DEFAULT_UI_FONT_SIZE, new_hot_keys};
use crate::states::{
    DataFormat, KvElement, PagedCollection, RedisHashValue, RedisListValue, RedisValue, RedisValueData, RowDensity,
    ServerEvent, ZedisGlobalStore, ZedisServerState, i18n_kv_table, i18n_stream_editor,
};
use crate::test_support::{init_ui, record_events, take_events};
use gpui::{
    AnyWindowHandle, AppContext, Entity, Focusable, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    PlatformInput, Role, SharedString, TestAppContext, px, size,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::test_support::texts;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::table::TableDelegate;
use gpui_kit::component::{Root, Theme, ThemeMode, WindowExt};
use gpui_kit::test::{TestAppContextExt, TestWindowExt};
use indexmap::IndexMap;
use rust_i18n::t;
use std::collections::HashMap;
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant as WallInstant};
use zedis_core::codec::{NoopViewer, WrapperLayer, decode_value, encode_layers, peel_inner_bytes};
use zedis_ui::ZedisFormFieldType;

fn hash_value(rows: Vec<(KvElement, KvElement)>) -> RedisValue {
    let size = rows.len();
    RedisValue {
        key_type: KeyType::Hash,
        data: Some(RedisValueData::Hash(Arc::new(RedisHashValue::from_loaded(
            rows, size, true,
        )))),
        ..Default::default()
    }
}

fn open_hash_table(
    cx: &mut TestAppContext,
    key: &str,
    rows: Vec<(KvElement, KvElement)>,
    columns: Vec<KvTableColumn>,
    win_size: gpui::Size<gpui::Pixels>,
) -> (AnyWindowHandle, Entity<ZedisServerState>, Entity<ZedisKvTable>) {
    init_ui(cx);
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select_key(key.to_string().into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, _| {
        state.show_value_for_test(hash_value(rows));
    });

    let mut table_slot = None;
    let handle = cx.open_window(win_size, |window, cx| {
        let table = cx.new(|cx| ZedisKvTable::new(columns, server_state.clone(), window, cx));
        table_slot = Some(table.clone());
        Root::new(table, window, cx)
    });
    (handle.into(), server_state, table_slot.expect("table opened"))
}

#[test]
fn the_entry_panel_leaves_the_table_its_columns() {
    let split = |pane, saved| entry_panel_split(pane, saved).expect("room for both");
    assert_eq!(
        split(1200., None),
        PanelSplit {
            panel: 600.,
            panel_min: ENTRY_PANEL_MIN_WIDTH,
            panel_max: 880.,
        }
    );
    assert_eq!(split(649., None).panel, 324.5);
    assert_eq!(split(649., Some(600.)).panel, 329.);
    assert_eq!(split(1200., Some(600.)).panel, 600.);
    assert_eq!(split(1200., Some(200.)).panel, ENTRY_PANEL_MIN_WIDTH);

    let least = ENTRY_PANEL_MIN_WIDTH + TABLE_MIN_WIDTH;
    assert_eq!(split(least, Some(600.)).panel, ENTRY_PANEL_MIN_WIDTH);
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

    assert_eq!(widths(hash(), 700.), vec![32., 72., 200., 381.]);
    let beside_panel = widths(hash(), TABLE_MIN_WIDTH);
    assert_eq!(beside_panel, vec![32., 72., DATA_COLUMN_MIN_WIDTH, 105.]);
    assert!(beside_panel.iter().sum::<f32>() <= TABLE_MIN_WIDTH);
    let between = widths(hash(), 414.);
    assert!(
        (between[2] - 120.).abs() < 0.01 && (between[3] - 175.).abs() < 0.01,
        "{between:?}"
    );

    let with_ttl = || {
        let mut columns = hash();
        columns.push(KvTableColumn::new("ttl", Some(90.)));
        columns
    };
    assert_eq!(
        widths(with_ttl(), TABLE_MIN_WIDTH),
        vec![32., 72., DATA_COLUMN_MIN_WIDTH, DATA_COLUMN_MIN_WIDTH, 90.]
    );
    let fitted = widths(with_ttl(), 440.);
    assert!(fitted.iter().sum::<f32>() <= 440., "{fitted:?}");
    assert!(fitted[3] >= DATA_COLUMN_MIN_WIDTH, "{fitted:?}");

    let zset = vec![
        KvTableColumn::new_flex("value"),
        KvTableColumn::new("score", Some(196.)),
    ];
    assert_eq!(
        widths(zset, TABLE_MIN_WIDTH),
        vec![32., 72., 105., DATA_COLUMN_MIN_WIDTH]
    );

    let mut stream = vec![KvTableColumn::new("id", Some(196.))];
    stream.extend((0..10).map(|ix| KvTableColumn::new(&format!("f{ix}"), None)));
    let fitted = widths(stream, 700.);
    assert_eq!(fitted[2], 196.);
    assert!(fitted[3..].iter().all(|width| *width == DATA_COLUMN_MIN_WIDTH));

    let fixed = vec![KvTableColumn::new("a", Some(120.)), KvTableColumn::new("b", Some(80.))];
    assert_eq!(widths(fixed, 100.), vec![32., 72., 120., 80.]);
}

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

    let same = |ix: usize| Some(SharedString::from(["name", "zedis"][ix]));
    assert!(row_holds(&columns, &original, same));

    let other = |ix: usize| Some(SharedString::from(["age", "42"][ix]));
    assert!(!row_holds(&columns, &original, other));

    let changed = |ix: usize| Some(SharedString::from(["name", "other"][ix]));
    assert!(!row_holds(&columns, &original, changed));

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

#[test]
fn a_json_element_opens_in_the_view_settings_names() {
    assert_eq!(opening_preview(true, true, JsonView::Tree), PreviewMode::Tree);
    assert_eq!(opening_preview(true, true, JsonView::Text), PreviewMode::Decoded);
    assert_eq!(opening_preview(true, false, JsonView::Tree), PreviewMode::Decoded);
    assert_eq!(opening_preview(false, false, JsonView::Tree), PreviewMode::Hex);
}

#[test]
fn only_a_json_element_gets_an_editable_tree() {
    assert!(tree_editable(DataFormat::Json, false, false, false));
    assert!(!tree_editable(DataFormat::MessagePack, false, false, false));
    assert!(!tree_editable(DataFormat::Gzip, false, false, false));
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

    assert_eq!(element_json_document(&KvElement::from_text("plain"), 1024), None);
}

#[test]
fn a_field_ttl_is_empty_a_real_ttl_or_refused() {
    assert_eq!(field_ttl_input("  "), Ok(None));
    assert_eq!(field_ttl_input("90"), Ok(Some(90)));
    assert_eq!(field_ttl_input("1h30m"), Ok(Some(5400)));
    for text in ["1,5h", "30mm", "500ms", "0"] {
        assert_eq!(field_ttl_input(text), Err(()), "{text}");
    }
}

#[test]
fn only_a_number_is_a_score() {
    assert_eq!(parse_score(" 1.5 "), Some(1.5));
    assert_eq!(parse_score("-3"), Some(-3.0));
    assert_eq!(parse_score("inf"), Some(f64::INFINITY));
    assert_eq!(parse_score("-inf"), Some(f64::NEG_INFINITY));
    for text in ["1,5", "1.2.3", "10分", "", "NaN"] {
        assert_eq!(parse_score(text), None, "{text}");
    }
}

#[test]
fn parse_stream_add_submission_extracts_idmp_options_without_leaking_fields() {
    let plain: Vec<SharedString> = vec![
        "Entry ID".into(),
        "1000-0".into(),
        "msg".into(),
        "hi".into(),
        "empty".into(),
        "".into(),
    ];
    let (id, idmp, fields) = parse_stream_add_submission(&plain);
    assert_eq!(id.as_deref(), Some("1000-0"));
    assert_eq!(idmp, StreamIdmpOption::None);
    assert_eq!(fields, vec![("msg".into(), "hi".into())]);

    let auto: Vec<SharedString> = vec![
        "Entry ID".into(),
        "".into(),
        STREAM_IDMP_MODE_FIELD.into(),
        "1".into(),
        STREAM_IDMP_PRODUCER_FIELD.into(),
        "worker-1".into(),
        "msg".into(),
        "hello".into(),
    ];
    let (id, idmp, fields) = parse_stream_add_submission(&auto);
    assert_eq!(id, None);
    assert_eq!(
        idmp,
        StreamIdmpOption::Auto {
            producer_id: "worker-1".to_string()
        }
    );
    assert_eq!(fields, vec![("msg".into(), "hello".into())]);

    let explicit: Vec<SharedString> = vec![
        "Entry ID".into(),
        "*".into(),
        STREAM_IDMP_MODE_FIELD.into(),
        "2".into(),
        STREAM_IDMP_PRODUCER_FIELD.into(),
        "worker-1".into(),
        STREAM_IDMP_IID_FIELD.into(),
        "iid-9".into(),
        "msg".into(),
        "world".into(),
    ];
    let (id, idmp, fields) = parse_stream_add_submission(&explicit);
    assert_eq!(id.as_deref(), Some("*"));
    assert_eq!(
        idmp,
        StreamIdmpOption::Explicit {
            producer_id: "worker-1".to_string(),
            idempotent_id: "iid-9".to_string(),
        }
    );
    assert_eq!(fields, vec![("msg".into(), "world".into())]);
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

#[gpui::test]
fn binary_element_preview_shows_hex_ascii_dump_and_readable_text_tab(cx: &mut TestAppContext) {
    let mut raw = vec![0x00, 0x0f, 0xfc, 0x07];
    raw.extend_from_slice(b"EV-H606");
    raw.extend_from_slice(&[0xf7, 0x28]);
    raw.extend_from_slice("温度".as_bytes());
    let (handle, _, table) = open_hash_table(
        cx,
        "hash:bin",
        vec![(KvElement::from_text("device:1"), KvElement::from_raw(raw))],
        vec![
            KvTableColumn::new("Field", Some(160.)),
            KvTableColumn::new_flex("Value"),
        ],
        size(px(1200.), px(700.)),
    );

    table.update(cx, |table, cx| table.handle_select_row(0, cx));
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("window is open");

    table.read_with(cx, |table, _| {
        assert_eq!(table.preview, PreviewMode::Hex);
        let editor = table.preview_editor.as_ref().expect("preview editor");
        assert!(!editor.soft_wrap());
        let editor_text = editor.text();
        assert!(
            editor_text.contains("|....EV-H"),
            "hex preview should include ASCII column: {editor_text}"
        );
    });

    table.update(cx, |table, cx| table.set_preview(PreviewMode::Text, cx));
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("window is open");

    table.read_with(cx, |table, _| {
        assert_eq!(table.preview, PreviewMode::Text);
        let editor = table.preview_editor.as_ref().expect("preview editor");
        assert!(editor.soft_wrap());
        assert_eq!(editor.text().as_ref(), "\\x00\\x0f\\xfc\\x07EV-H606\\xf7(温度");
    });
}

#[gpui::test]
fn client_side_filter_with_zero_matches_keeps_loaded_count_in_toolbar(cx: &mut TestAppContext) {
    init_ui(cx);
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select_key("list:filter".into(), cx));
    cx.run_until_parked();

    let mut page = PagedCollection::from_loaded(
        vec![KvElement::from_text("alpha"), KvElement::from_text("beta")],
        2,
        true,
    );
    let none_match = |_: &KvElement| false;
    page.set_client_filter(Some("zzz".into()), Some(&none_match));
    server_state.update(cx, |state, _| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::List,
            data: Some(RedisValueData::List(Arc::new(RedisListValue { page }))),
            ..Default::default()
        });
    });

    let mut table_view = None;
    let handle = cx.open_window(size(px(900.), px(500.)), |window, cx| {
        let table = cx.new(|cx| ZedisKvTable::new(vec![KvTableColumn::new_flex("Value")], server_state, window, cx));
        table_view = Some(table.clone());
        Root::new(table, window, cx)
    });
    let table = table_view.expect("table view should open");
    let expected = t!("kv_table.filter_loaded_only", count = 2, locale = "en").to_string();
    let wrong = t!("kv_table.filter_loaded_only", count = 0, locale = "en").to_string();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(KV_TABLE_LOADED_ONLY_ID).visible());
    })
    .expect("window renders");

    table.read_with(cx, |table, cx| {
        assert_eq!(table.items_count, 0);
        assert_eq!(table.projection.loaded_count(), 2);
        let actual = table.filter_loaded_only_label(cx);
        assert_eq!(actual.as_ref(), expected.as_str());
        assert_ne!(actual.as_ref(), wrong.as_str());
    });
}

#[gpui::test]
fn kv_element_detail_panel_supports_view_as_and_errors(cx: &mut TestAppContext) {
    let mut vec_bytes = Vec::new();
    vec_bytes.extend_from_slice(&3.0_f32.to_le_bytes());
    vec_bytes.extend_from_slice(&4.0_f32.to_le_bytes());
    let (handle, _, table) = open_hash_table(
        cx,
        "hash:vec",
        vec![
            (KvElement::from_text("emb"), KvElement::from_raw(vec_bytes)),
            (KvElement::from_text("plain"), KvElement::from_text("hello")),
        ],
        vec![
            KvTableColumn::new("Field", Some(160.)),
            KvTableColumn::new_flex("Value"),
        ],
        size(px(1200.), px(700.)),
    );

    table.update(cx, |table, cx| table.handle_select_row(0, cx));
    table.update(cx, |table, cx| table.set_element_view_as(DecodeFormat::Json, cx));
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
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

    table.update(cx, |table, cx| table.set_element_view_as(DecodeFormat::Float32Le, cx));
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render vector");
    table.read_with(cx, |table, _| {
        assert_eq!(table.preview, PreviewMode::Decoded);
        let editor = table.preview_editor.as_ref().expect("preview editor");
        assert_eq!(editor.text().as_ref(), "[3, 4]");
        let detail = table.edit_element_detail.as_ref().expect("detail");
        assert!(detail.view_as_error.is_none());
        assert_eq!(detail.vector_stats.expect("stats").dimensions, 2);
    });

    table.update(cx, |table, cx| table.handle_select_row(1, cx));
    table.read_with(cx, |table, _| {
        assert_eq!(table.edit_element_view_as, DecodeFormat::Auto);
    });
    table.update(cx, |table, cx| table.handle_select_row(0, cx));
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render restored element");
    table.read_with(cx, |table, _| {
        assert_eq!(table.edit_element_view_as, DecodeFormat::Float32Le);
        let editor = table.preview_editor.as_ref().expect("preview editor");
        assert_eq!(editor.text().as_ref(), "[3, 4]");
    });
}

#[gpui::test]
fn kv_table_updates_hoisted_format_on_load_and_pagination(cx: &mut TestAppContext) {
    let msgpack = |val: serde_json::Value| KvElement::from_raw(rmp_serde::to_vec(&val).expect("serialize msgpack"));
    let hash_with_ttl = |rows: Vec<(KvElement, KvElement)>| {
        let size = rows.len();
        RedisValue {
            key_type: KeyType::Hash,
            data: Some(RedisValueData::Hash(Arc::new(
                RedisHashValue::from_loaded(rows, size, true).with_field_ttls(HashMap::from([("f1".into(), 60)])),
            ))),
            ..Default::default()
        }
    };
    let (handle, server_state, table) = open_hash_table(
        cx,
        "hash:msgpack",
        vec![
            (KvElement::from_text("f1"), msgpack(serde_json::json!({"a": 1}))),
            (KvElement::from_text("f2"), msgpack(serde_json::json!({"b": 2}))),
        ],
        vec![
            KvTableColumn::new("Field", Some(160.)),
            KvTableColumn::new_flex("Value"),
            KvTableColumn::new("TTL", Some(90.)),
        ],
        size(px(900.), px(500.)),
    );
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(hash_with_ttl(vec![
            (KvElement::from_text("f1"), msgpack(serde_json::json!({"a": 1}))),
            (KvElement::from_text("f2"), msgpack(serde_json::json!({"b": 2}))),
        ]));
        cx.emit(ServerEvent::ValueLoaded);
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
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

    server_state.update(cx, |state, cx| {
        state.show_value_for_test(hash_with_ttl(vec![
            (KvElement::from_text("f1"), msgpack(serde_json::json!({"a": 1}))),
            (KvElement::from_text("f2"), msgpack(serde_json::json!({"b": 2}))),
            (KvElement::from_text("f3"), KvElement::from_text("plain")),
        ]));
        cx.emit(ServerEvent::ValuePaginationFinished);
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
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

#[gpui::test]
fn kv_table_multi_select_toggle_controls_checkbox_column_and_resets_on_key_switch(cx: &mut TestAppContext) {
    let (handle, server_state, table) = open_hash_table(
        cx,
        "hash:a",
        vec![
            (KvElement::from_text("f1"), KvElement::from_text("v1")),
            (KvElement::from_text("f2"), KvElement::from_text("v2")),
        ],
        vec![
            KvTableColumn::new("Field", Some(160.)),
            KvTableColumn::new_flex("Value"),
        ],
        size(px(900.), px(500.)),
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("kv-select-all").is_none());
        assert!(window.try_find(("kv-select", 0usize)).is_none());
        let toggle = window.find("kv-table-multi-select-toggle");
        assert!(toggle.visible());
        assert_eq!(toggle.checked(), Some(false));
        window.click("kv-table-multi-select-toggle", cx);
    })
    .expect("initial render and toggle on");

    cx.update_window(handle, |_, window, cx| {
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

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("kv-table-remove-selected").visible());
        assert!(window.find("kv-table-clear-selection").visible());
        window.click("kv-table-clear-selection", cx);
    })
    .expect("clear selection while multi-select active");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("kv-table-clear-selection").is_none());
        assert!(window.find("kv-select-all").visible());
        window.click(("kv-select", 0usize), cx);
    })
    .expect("re-tick row 0");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("kv-table-multi-select-toggle", cx);
    })
    .expect("toggle multi-select off");

    cx.update_window(handle, |_, window, cx| {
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

    table.update(cx, |table, cx| {
        table.multi_select_mode = true;
        table.columns_dirty = true;
        cx.notify();
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(("kv-select", 0usize), cx);
    })
    .expect("tick row 0");
    table.update(cx, |table, cx| {
        table.multi_select_mode = false;
        cx.notify();
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("kv-select-all").visible());
        window.click("kv-table-clear-selection", cx);
    })
    .expect("clear selection when !multi_select_mode");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("kv-select-all").is_none());
    })
    .expect("checkbox column collapsed after clear");

    cx.update_window(handle, |_, window, cx| {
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
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("kv-select-all").is_none());
        assert_eq!(window.find("kv-table-multi-select-toggle").checked(), Some(false));
    })
    .expect("reset on key switch");
    table.read_with(cx, |table, cx| {
        assert!(!table.multi_select_mode_for_test());
        assert!(!table.table_state.read(cx).delegate().has_select_column());
    });

    let readonly_handle = cx.open_window(size(px(900.), px(500.)), |window, cx| {
        let columns = vec![
            KvTableColumn::new("Field", Some(160.)),
            KvTableColumn::new_flex("Value"),
        ];
        let table = cx.new(|cx| ZedisKvTable::new(columns, server_state.clone(), window, cx).mode(KvTableMode::FILTER));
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
fn row_density_change_updates_kv_table_row_height_and_layout(cx: &mut TestAppContext) {
    let values: Vec<(KvElement, KvElement)> = (0..30)
        .map(|i| {
            let field = format!("f{i}");
            let val = format!("v{i}");
            (KvElement::from_text(field.as_str()), KvElement::from_text(val.as_str()))
        })
        .collect();
    let (handle, _, table) = open_hash_table(
        cx,
        "hash:density",
        values,
        vec![
            KvTableColumn::new("Field", Some(160.)),
            KvTableColumn::new_flex("Value"),
        ],
        size(px(900.), px(400.)),
    );

    let row_pitch = |cx: &mut TestAppContext| -> f32 {
        cx.update_window(handle, |_, window, cx| {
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
fn kv_table_key_context_bindings_and_filter_input_isolation(cx: &mut TestAppContext) {
    let values: Vec<(KvElement, KvElement)> = (0..40)
        .map(|i| {
            let field = format!("f{i:02}");
            let val = format!("val-{i:02}");
            (KvElement::from_text(field.as_str()), KvElement::from_text(val.as_str()))
        })
        .collect();
    let (handle, _, table) = open_hash_table(
        cx,
        "hash:keys",
        values,
        vec![
            KvTableColumn::new("Field", Some(160.)),
            KvTableColumn::new_flex("Value"),
        ],
        size(px(900.), px(280.)),
    );
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));

    cx.update_window(handle, |_, window, cx| {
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

    cx.update_window(handle, |_, window, cx| {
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

    let expected_offset = px(-120.);
    cx.update_window(handle, |_, window, cx| {
        let table_focus = table.read(cx).focus_handle.clone();
        table_focus.focus(window, cx);
        window.render_frame(cx);
        window.dispatch_keystroke(key("down"), cx);
    })
    .expect("down selects first row");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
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
        .update_window(handle, |_, window, cx| {
            table.read(cx).table_state.focus_handle(cx).is_focused(window)
        })
        .expect("window is open");
    assert!(focused, "table focus should be restored after Escape");

    cx.update_window(handle, |_, window, cx| {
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

    cx.update_window(handle, |_, window, cx| {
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
fn footer_toolbar_controls_share_medium_height_with_small_nested_search(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| {
        gpui_kit::component::Theme::update(cx, |theme| {
            theme.font_size = px(DEFAULT_UI_FONT_SIZE);
        });
    });
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select_key("hash:footer".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, _| {
        state.show_value_for_test(hash_value(vec![(
            KvElement::from_text("f1"),
            KvElement::from_text("v1"),
        )]));
    });

    let mut table_slot = None;
    let handle = cx.open_window(size(px(900.), px(500.)), |window, cx| {
        let columns = vec![
            KvTableColumn::new("Field", Some(160.)),
            KvTableColumn::new_flex("Value"),
        ];
        let table = cx.new(|cx| {
            let mut table = ZedisKvTable::new(columns, server_state.clone(), window, cx);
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
fn writable_json_entry_panel_avoids_duplicate_preview_and_preserves_tree_and_edits(cx: &mut TestAppContext) {
    let (handle, _, table) = open_hash_table(
        cx,
        "hash:json",
        vec![
            (
                KvElement::from_text("item:1"),
                KvElement::from_text(r#"{"sku":"ABC","qty":5}"#),
            ),
            (
                KvElement::from_text("item:2"),
                KvElement::from_text(r#"{"sku":"XYZ","qty":1}"#),
            ),
        ],
        vec![
            KvTableColumn::new("Field", Some(160.)),
            KvTableColumn::new_flex("Value").field_type(ZedisFormFieldType::Editor),
        ],
        size(px(900.), px(600.)),
    );

    table.update(cx, |table, cx| table.handle_select_row(0, cx));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("kv-header-format").is_none());
        assert!(window.try_find("copy-cell-0-2").is_none());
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

    cx.update_window(handle, |_, window, cx| {
        window.click("kv-preview-tree", cx);
    })
    .expect("switch to tree");
    cx.run_until_parked();
    table.read_with(cx, |table, _| {
        assert_eq!(table.preview, PreviewMode::Tree);
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("kv-preview-decoded", cx);
    })
    .expect("switch back to text");
    cx.run_until_parked();
    table.read_with(cx, |table, _| {
        assert_eq!(table.preview, PreviewMode::Decoded);
    });
}

#[gpui::test]
fn kv_table_detail_panel_applies_and_updates_persisted_view_as_rules(cx: &mut TestAppContext) {
    use crate::db::{MatchMode, ViewAsRuleManager};
    use crate::states::GlobalEvent;
    use std::sync::Arc;

    init_ui(cx);
    let srv = "srv-kv-rule-ui";
    let key = "hash:vec:1";
    let mut f32_bytes = Vec::new();
    f32_bytes.extend_from_slice(&3.0_f32.to_le_bytes());
    f32_bytes.extend_from_slice(&4.0_f32.to_le_bytes());

    let server_state = cx.new(|_| ZedisServerState::new_for_test(srv));
    let rows = vec![(KvElement::from_text("f1"), KvElement::from_raw(f32_bytes))];
    server_state.update(cx, |state, cx| state.select_key(key.into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, _| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::Hash,
            data: Some(RedisValueData::Hash(Arc::new(RedisHashValue::from_loaded(
                rows, 1, true,
            )))),
            ..Default::default()
        });
    });

    let mut table_slot = None;
    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let cols = vec![
            KvTableColumn::new("Field", Some(160.)),
            KvTableColumn::new_flex("Value"),
        ];
        let table = cx.new(|cx| ZedisKvTable::new(cols, server_state.clone(), window, cx));
        table_slot = Some(table.clone());
        Root::new(table, window, cx)
    });
    let table = table_slot.expect("open table");
    table.update(cx, |table, cx| table.handle_select_row(0, cx));
    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
        .expect("render initial row");
    table.read_with(cx, |table, _| {
        assert_eq!(table.edit_element_view_as, DecodeFormat::Auto);
    });

    let rule_id = ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "hash:vec:", DecodeFormat::Float32Le)
        .expect("save rule");
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |_, cx| cx.emit(GlobalEvent::ViewAsRulesChanged));
    });
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
        .expect("render ruled detail");

    table.read_with(cx, |table, _| {
        assert_eq!(table.edit_element_view_as, DecodeFormat::Float32Le);
        let editor = table.preview_editor.as_ref().expect("preview editor");
        assert_eq!(editor.text().as_ref(), "[3, 4]");
    });

    ViewAsRuleManager::delete(&rule_id).expect("delete rule");
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |_, cx| cx.emit(GlobalEvent::ViewAsRulesChanged));
    });
    cx.run_until_parked();
    table.read_with(cx, |table, _| {
        assert_eq!(table.edit_element_view_as, DecodeFormat::Auto);
    });
}

#[gpui::test]
fn kv_table_offline_filter_and_load_more_clear_loading_state(cx: &mut TestAppContext) {
    init_ui(cx);
    let server_state = cx.new(|_| ZedisServerState::new_for_test("srv-offline"));
    let rows = vec![
        (KvElement::from_text("f1"), KvElement::from_text("v1")),
        (KvElement::from_text("f2"), KvElement::from_text("v2")),
    ];
    server_state.update(cx, |state, cx| state.select_key("hash:offline".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::Hash,
            data: Some(RedisValueData::Hash(Arc::new(RedisHashValue::from_loaded(
                rows, 10, false,
            )))),
            ..Default::default()
        });
        state.disconnect(cx);
    });

    let mut table_slot = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(900.), px(500.)), |window, cx| {
            let cols = vec![
                KvTableColumn::new("Field", Some(160.)),
                KvTableColumn::new_flex("Value"),
            ];
            let table = cx.new(|cx| ZedisKvTable::new(cols, server_state.clone(), window, cx));
            table_slot = Some(table.clone());
            Root::new(table, window, cx)
        })
        .into();
    let table = table_slot.expect("open table");

    let table_state = table.read_with(cx, |table, _| table.table_state.clone());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        table.update(cx, |table, cx| {
            table
                .keyword_state
                .update(cx, |input, cx| input.set_value("f1", window, cx));
            table.handle_filter(cx);
            assert!(!table.loading, "offline filter must not leave search button spinning");
            assert_eq!(table.applied_keyword.as_ref(), "");
        });
        table_state.update(cx, |state, cx| {
            state.delegate_mut().load_more(window, cx);
        });
    })
    .expect("offline filter and load_more");

    server_state.read_with(cx, |state, _| {
        let value = state.value().expect("value");
        assert!(!value.is_loading());
        assert_eq!(value.hash_value().map(|h| h.values().len()), Some(2));
    });

    // Verify delegate `processing` was cleared so a follow-up load_more can still fire.
    let mut fired_after_reconnect = false;
    cx.update_window(handle, |_, window, cx| {
        table_state.update(cx, |state, cx| {
            let delegate = state.delegate_mut();
            let flag = std::rc::Rc::new(std::cell::Cell::new(false));
            let flag_clone = flag.clone();
            delegate.on_load_more(std::rc::Rc::new(move |_, _| {
                flag_clone.set(true);
                false
            }));
            delegate.load_more(window, cx);
            fired_after_reconnect = flag.get();
        });
    })
    .expect("delegate load_more fires again");
    assert!(
        fired_after_reconnect,
        "delegate processing must not stay wedged after offline refusal"
    );
}

#[gpui::test]
fn row_update_validation_failure_keeps_entry_panel_open_with_draft(cx: &mut TestAppContext) {
    use crate::states::RedisZsetValue;
    use crate::test_support::{record_events, take_events};

    // 1. Invalid ZSet score keeps the entry panel open with the edited member & score draft intact.
    init_ui(cx);
    let zset_server = cx.new(|_| ZedisServerState::default());
    zset_server.update(cx, |state, cx| state.select_key("zset:edit".into(), cx));
    cx.run_until_parked();
    zset_server.update(cx, |state, _| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::Zset,
            data: Some(RedisValueData::Zset(Arc::new(RedisZsetValue::from_loaded(
                vec![(KvElement::from_text("alice"), 10.0)],
                1,
                true,
            )))),
            ..Default::default()
        });
    });

    let zset_cols = vec![
        KvTableColumn::new_flex("Value").field_type(ZedisFormFieldType::Editor),
        KvTableColumn::new("Score", Some(196.)),
    ];
    let mut zset_table_slot = None;
    let zset_handle: AnyWindowHandle = cx
        .open_window(size(px(960.), px(600.)), |window, cx| {
            let table = cx.new(|cx| ZedisKvTable::new(zset_cols, zset_server.clone(), window, cx));
            zset_table_slot = Some(table.clone());
            Root::new(table, window, cx)
        })
        .into();
    let zset_table = zset_table_slot.expect("zset table opened");
    let zset_log = record_events(cx, &zset_server);

    zset_table.update(cx, |table, cx| table.handle_select_row(0, cx));
    cx.update_window(zset_handle, |_, window, cx| {
        window.render_frame(cx);
        let form = zset_table.read(cx).editor_form.clone().expect("zset edit form created");
        form.update(cx, |form, cx| {
            form.set_field_value("Value", "alice-draft", window, cx);
            form.set_field_value("Score", "not-a-number", window, cx);
            form.submit(window, cx);
        });
    })
    .expect("submit invalid zset score");
    cx.run_until_parked();

    let events = take_events(&zset_log);
    assert!(
        events.iter().any(|e| e.starts_with("notice Error:")),
        "expected score validation error notice: {events:?}"
    );
    zset_table.read_with(cx, |table, cx| {
        assert_eq!(table.edit_row, Some(0), "entry panel must stay open on invalid score");
        let form = table.editor_form.as_ref().expect("editor_form preserved");
        let form_read = form.read(cx);
        assert_eq!(form_read.get_field_value("Value", cx).as_ref(), "alice-draft");
        assert_eq!(form_read.get_field_value("Score", cx).as_ref(), "not-a-number");
    });
    zset_server.read_with(cx, |state, _| {
        let zset = state.value().and_then(|v| v.zset_value()).expect("zset");
        assert_eq!(zset.values()[0].0.text().as_ref(), "alice");
        assert_eq!(zset.values()[0].1, 10.0);
    });

    // 2. Invalid Hash field TTL keeps the entry panel open with the edited field/value/TTL draft intact.
    let (hash_handle, hash_server, hash_table) = open_hash_table(
        cx,
        "hash:edit",
        vec![(KvElement::from_text("f1"), KvElement::from_text("v1"))],
        vec![
            KvTableColumn::new("Field", Some(160.)),
            KvTableColumn::new_flex("Value").field_type(ZedisFormFieldType::Editor),
            KvTableColumn::new("TTL", Some(90.)).optional().placeholder("TTL"),
        ],
        size(px(960.), px(600.)),
    );
    hash_server.update(cx, |state, cx| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::Hash,
            data: Some(RedisValueData::Hash(Arc::new(
                RedisHashValue::from_loaded(vec![(KvElement::from_text("f1"), KvElement::from_text("v1"))], 1, true)
                    .with_field_ttls(HashMap::from([("f1".into(), 60)])),
            ))),
            ..Default::default()
        });
        cx.emit(ServerEvent::ValueLoaded);
    });
    cx.run_until_parked();
    let hash_log = record_events(cx, &hash_server);

    hash_table.update(cx, |table, cx| table.handle_select_row(0, cx));
    cx.update_window(hash_handle, |_, window, cx| {
        window.render_frame(cx);
        let form = hash_table.read(cx).editor_form.clone().expect("hash edit form created");
        form.update(cx, |form, cx| {
            form.set_field_value("Value", "v1-edited", window, cx);
            form.set_field_value("TTL", "0", window, cx);
            form.submit(window, cx);
        });
    })
    .expect("submit invalid hash ttl");
    cx.run_until_parked();

    let events = take_events(&hash_log);
    assert!(
        events.iter().any(|e| e.starts_with("notice Error:")),
        "expected TTL validation error notice: {events:?}"
    );
    hash_table.read_with(cx, |table, cx| {
        assert_eq!(
            table.edit_row,
            Some(0),
            "entry panel must stay open on invalid hash TTL"
        );
        let form = table.editor_form.as_ref().expect("editor_form preserved");
        let form_read = form.read(cx);
        assert_eq!(form_read.get_field_value("Field", cx).as_ref(), "f1");
        assert_eq!(form_read.get_field_value("Value", cx).as_ref(), "v1-edited");
        assert_eq!(form_read.get_field_value("TTL", cx).as_ref(), "0");
    });
    hash_server.read_with(cx, |state, _| {
        let hash = state.value().and_then(|v| v.hash_value()).expect("hash");
        assert_eq!(hash.values()[0].1.text().as_ref(), "v1");
    });
}

#[gpui::test]
fn wrapped_protobuf_elements_render_preview_and_schema_json_tree(cx: &mut TestAppContext) {
    use crate::db::{MatchMode, ProtoConfig, ProtoManager};
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    init_ui(cx);
    let srv = "srv-kv-wrapped-proto";
    let proto_id = "test-kv-wrapped-proto";
    ProtoManager::upsert_proto(
        proto_id,
        ProtoConfig {
            server_id: srv.to_string(),
            name: "wrapped-ping".to_string(),
            match_pattern: "hash:proto:".to_string(),
            mode: MatchMode::Prefix,
            includes: None,
            content: Some("syntax = \"proto3\"; message WrappedPing { string msg = 1; }".to_string()),
            target_message: Some("WrappedPing".to_string()),
        },
    )
    .expect("upsert proto");

    // 1) Base64-wrapped protobuf (>= 16 Base64 chars; `KvElement` format stays Text).
    let mut b64_wire = vec![0x0a, 16];
    b64_wire.extend_from_slice(b"pong-payload-123");
    let b64_pb = BASE64.encode(&b64_wire);
    let b64_el = KvElement::from_raw(b64_pb);
    assert_eq!(b64_el.format(), DataFormat::Text);

    // 2) Gzip-wrapped protobuf.
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(&[0x0a, 0x04, b'b', b'o', b'o', b'm']).expect("gz proto");
    let gz_el = KvElement::from_raw(gz.finish().expect("finish gz proto"));
    assert_eq!(gz_el.format(), DataFormat::Gzip);

    let server_state = cx.new(|_| ZedisServerState::new_for_test(srv));
    server_state.update(cx, |state, cx| state.select_key("hash:proto:1".into(), cx));
    cx.run_until_parked();
    server_state.update(cx, |state, _| {
        state.show_value_for_test(hash_value(vec![
            (KvElement::from_text("b64"), b64_el),
            (KvElement::from_text("gz"), gz_el),
        ]));
    });

    let mut table_slot = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(1100.), px(700.)), |window, cx| {
            let cols = vec![
                KvTableColumn::new("Field", Some(160.)),
                KvTableColumn::new_flex("Value"),
            ];
            let table = cx.new(|cx| ZedisKvTable::new(cols, server_state.clone(), window, cx));
            table_slot = Some(table.clone());
            Root::new(table, window, cx)
        })
        .into();
    let table = table_slot.expect("open table");

    for (row_ix, expected_word) in [(0usize, "pong"), (1usize, "boom")] {
        table.update(cx, |table, cx| table.handle_select_row(row_ix, cx));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("kv-preview-decoded").visible());
            assert!(window.find("kv-preview-tree").visible());
            assert!(window.find("kv-preview-hex").visible());
        })
        .expect("render wrapped proto decoded preview");

        table.read_with(cx, |table, _| {
            assert!(table.previewed_element().is_some(), "row {row_ix} preview must show");
            assert_eq!(table.preview, PreviewMode::Decoded);
            let editor = table.preview_editor.as_ref().expect("preview editor");
            assert!(editor.text().contains(expected_word), "got {}", editor.text());
        });

        cx.update_window(handle, |_, window, cx| {
            window.click("kv-preview-tree", cx);
        })
        .expect("click tree tab");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("render tree tab");

        table.read_with(cx, |table, cx| {
            assert_eq!(table.preview, PreviewMode::Tree);
            let (has_doc, row_count) = table.json_tree.read(cx).retention_counts();
            assert!(has_doc, "row {row_ix} schema-decoded JSON tree must have doc");
            assert!(row_count > 0, "row {row_ix} JSON tree must populate rows");
        });
    }

    ProtoManager::delete_proto(proto_id).expect("delete proto");
}

fn stream_unused_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("bind ephemeral port")
        .port()
}

fn wait_until_stream(cx: &mut TestAppContext, mut predicate: impl FnMut(&mut TestAppContext) -> bool) {
    let deadline = WallInstant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if predicate(cx) || WallInstant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(predicate(cx), "timed out waiting for stream test condition");
}

fn count_stream_commands(carrier: &ScriptedRespCarrier, cmd_word: &str) -> usize {
    carrier
        .recorded_commands()
        .iter()
        .filter(|args| args.first().map(String::as_str) == Some(cmd_word))
        .count()
}

fn encode_stream_entries(entries: &[(&str, &str)]) -> Vec<u8> {
    let encoded: Vec<Vec<u8>> = entries
        .iter()
        .map(|(id, msg)| {
            resp_array(&[
                resp_bulk(id.as_bytes()).as_slice(),
                resp_array(&[resp_bulk(b"msg").as_slice(), resp_bulk(msg.as_bytes()).as_slice()]).as_slice(),
            ])
        })
        .collect();
    let refs: Vec<&[u8]> = encoded.iter().map(Vec::as_slice).collect();
    resp_array(&refs)
}

fn setup_stream_table(
    cx: &mut TestAppContext,
    server: RedisServer,
    carrier: &Arc<ScriptedRespCarrier>,
    key: &str,
    entries: &[(&str, &str)],
) -> (
    crate::connection::TestServerGuard,
    AnyWindowHandle,
    Entity<ZedisServerState>,
    Entity<ZedisKvTable>,
) {
    carrier.on_command(&["DBSIZE"], b":1\r\n".to_vec());
    carrier.on_command(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(key.as_bytes())])]),
    );
    carrier.on_command(&["TYPE", key], b"+stream\r\n".to_vec());
    carrier.on_command(&["TTL", key], b":-1\r\n".to_vec());
    carrier.on_command(&["XLEN", key], format!(":{}\r\n", entries.len()).into_bytes());
    carrier.on_command(&["XREVRANGE", key], encode_stream_entries(entries));

    let guard = register_test_server(server, carrier.clone());
    let server_id: SharedString = guard.server_id().to_string().into();
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select(server_id, 0, cx));
    wait_until_stream(cx, |cx| {
        server_state.read_with(cx, |s, _| {
            !s.version().is_empty() && !s.is_busy() && !s.scanning() && s.features().probed
        })
    });

    let expected_len = entries.len();
    server_state.update(cx, |state, cx| state.select_key(key.to_string().into(), cx));
    wait_until_stream(cx, |cx| {
        server_state.read_with(cx, |s, _| {
            s.value()
                .and_then(|v| v.stream_value())
                .is_some_and(|st| st.values().len() == expected_len)
        })
    });

    let mut table_slot = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(960.), px(640.)), |window, cx| {
            let cols = vec![KvTableColumn::new("ID", Some(180.)), KvTableColumn::new_flex("msg")];
            let table = cx.new(|cx| {
                ZedisKvTable::new(cols, server_state.clone(), window, cx)
                    .mode(KvTableMode::ADD | KvTableMode::REMOVE | KvTableMode::FILTER)
            });
            table_slot = Some(table.clone());
            Root::new(table, window, cx)
        })
        .into();
    cx.run_until_parked();
    (guard, handle, server_state, table_slot.expect("stream table opened"))
}

#[gpui::test]
fn stream_delete_confirm_shows_policy_select_only_when_supported(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();
    let key = "stream:policy:ui";
    let entries = [("1700-2", "two"), ("1700-1", "one")];

    // 1) Redis 8.6.1 shows the reference-policy Select defaulting to KEEPREF;
    //    Prod tag escalates the warning copy; plain Enter cancels without deleting.
    let carrier_86 = ScriptedRespCarrier::standalone("8.6.1");
    let prod_server = RedisServer {
        port: stream_unused_port(),
        tag_color: Some("magenta".to_string()),
        write_lock: Some(false),
        ..Default::default()
    };
    let (_g86, handle_86, _s86, table_86) = setup_stream_table(cx, prod_server, &carrier_86, key, &entries);
    cx.update_window(handle_86, |_, window, cx| {
        table_86.update(cx, |table, cx| table.confirm_remove_row(0, window, cx));
    })
    .expect("open confirm 8.6.1");
    cx.run_until_parked();

    cx.update_window(handle_86, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert!(window.find(STREAM_DELETE_POLICY_SELECT_ID).visible());
        assert_eq!(
            window.find(STREAM_DELETE_POLICY_SELECT_ID).value(),
            Some("KEEPREF"),
            "Stream delete policy picker must default to KEEPREF"
        );
        let rendered: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let high_risk = t!("danger.high_risk_warning", locale = locale).to_string();
        let keepref_hint = i18n_stream_editor(cx, "delete_policy_keepref_hint").to_string();
        assert!(rendered.iter().any(|txt| txt.contains(&keepref_hint)), "{rendered:?}");
        assert!(rendered.iter().any(|txt| txt.contains(&high_risk)), "{rendered:?}");
        window.press("enter", cx);
        assert!(!window.has_active_dialog(cx), "plain Enter must cancel danger dialog");
    })
    .expect("inspect 8.6.1 confirm dialog");
    cx.run_until_parked();

    // Verify Dark theme + enlarged 20px font keep the picker visible cleanly.
    cx.update(|cx| {
        Theme::change(ThemeMode::Dark, None, cx);
        Theme::update(cx, |theme| theme.font_size = px(20.));
    });
    cx.update_window(handle_86, |_, window, cx| {
        window.set_rem_size(px(20.));
        table_86.update(cx, |table, cx| table.confirm_remove_row(0, window, cx));
    })
    .expect("reopen dark 20px");
    cx.run_until_parked();
    cx.update_window(handle_86, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(STREAM_DELETE_POLICY_SELECT_ID).visible());
        window.press("escape", cx);
    })
    .expect("close dark 20px");
    cx.run_until_parked();
    assert_eq!(count_stream_commands(&carrier_86, "XDELEX"), 0);
    assert_eq!(count_stream_commands(&carrier_86, "XDEL"), 0);

    // 2) Read-only server disables row removal entirely.
    let carrier_ro = ScriptedRespCarrier::standalone("8.6.1");
    let ro_server = RedisServer {
        port: stream_unused_port(),
        readonly: Some(true),
        ..Default::default()
    };
    let (_gro, handle_ro, _sro, table_ro) = setup_stream_table(cx, ro_server, &carrier_ro, key, &entries);
    cx.update_window(handle_ro, |_, window, cx| {
        table_ro.update(cx, |table, cx| table.confirm_remove_row(0, window, cx));
        assert!(
            !window.has_active_dialog(cx),
            "readonly server must not open delete dialog"
        );
    })
    .expect("readonly check");

    // 3) Redis 7.2.4 and Valkey 9.0.0 omit the Select and confirm with plain XDEL.
    let carrier_valkey = ScriptedRespCarrier::standalone("9.0.0");
    carrier_valkey.on_command(
        &["INFO"],
        resp_bulk(b"# Server\r\nserver_name:valkey\r\nvalkey_version:9.0.0\r\n# Clients\r\nconnected_clients:1\r\n# Memory\r\nused_memory:1024\r\n# Stats\r\ninstantaneous_ops_per_sec:0\r\n# Replication\r\nrole:master\r\n# Keyspace\r\n"),
    );
    let carriers = [
        (ScriptedRespCarrier::standalone("7.2.4"), "redis-7.2.4"),
        (carrier_valkey, "valkey-9.0.0"),
    ];
    for (carrier, label) in carriers {
        carrier.on_command(&["XDEL", key], b":1\r\n".to_vec());
        let srv = RedisServer {
            port: stream_unused_port(),
            ..Default::default()
        };
        let (_g, handle, _state, table) = setup_stream_table(cx, srv, &carrier, key, &entries);
        cx.update_window(handle, |_, window, cx| {
            table.update(cx, |table, cx| table.confirm_remove_row(0, window, cx));
        })
        .expect("open legacy confirm");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx), "{label}");
            assert!(
                window.try_find(STREAM_DELETE_POLICY_SELECT_ID).is_none(),
                "{label} must hide XDELEX policy Select"
            );
            window.press("secondary-enter", cx);
        })
        .expect("confirm legacy XDEL");
        wait_until_stream(cx, |_| count_stream_commands(&carrier, "XDEL") == 1);
        assert_eq!(count_stream_commands(&carrier, "XDELEX"), 0, "{label}");
    }
}

fn open_multi_stream_delete(cx: &mut TestAppContext, handle: AnyWindowHandle, table: &Entity<ZedisKvTable>) {
    cx.update_window(handle, |_, window, cx| {
        table.update(cx, |table, cx| {
            table.table_state.update(cx, |state, _| {
                state.delegate_mut().toggle_row_selection(0);
                state.delegate_mut().toggle_row_selection(1);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.click("kv-table-remove-selected", cx);
    })
    .expect("open multi stream delete");
    cx.run_until_parked();
}

async fn pick_policy_and_confirm(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    downs: usize,
    expected_word: &str,
    hint_key: &str,
) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within(STREAM_DELETE_POLICY_SELECT_ID).click("input", cx);
        for _ in 0..downs {
            window.press("down", cx);
        }
        window.press("enter", cx);
    })
    .expect("select stream delete policy");
    cx.wait_for(handle, Duration::from_millis(500), |window, _| {
        window.find(STREAM_DELETE_POLICY_SELECT_ID).expanded() == Some(false)
            && window.find(STREAM_DELETE_POLICY_SELECT_ID).value() == Some(expected_word)
    })
    .await;
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let hint = i18n_stream_editor(cx, hint_key).to_string();
        assert!(texts(window).iter().any(|t| t.text().contains(&hint)));
        window.press("secondary-enter", cx);
        assert!(
            !window.has_active_dialog(cx),
            "secondary-enter must confirm after selecting {expected_word}"
        );
    })
    .expect("confirm stream delete dialog");
}

fn recorded_xdelex_commands(carrier: &ScriptedRespCarrier) -> Vec<Vec<String>> {
    carrier
        .recorded_commands()
        .into_iter()
        .filter(|args| args.first().map(String::as_str) == Some("XDELEX"))
        .collect()
}

#[gpui::test]
async fn stream_delete_with_acked_and_delref_policies_handle_retained_single_and_multi(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();
    let key = "stream:delex:ui";
    let entries = [("1700-2", "two"), ("1700-1", "one")];
    let carrier = ScriptedRespCarrier::standalone("8.6.1");
    let srv = RedisServer {
        port: stream_unused_port(),
        ..Default::default()
    };
    let (_guard, handle, server_state, table) = setup_stream_table(cx, srv, &carrier, key, &entries);
    let log = record_events(cx, &server_state);

    // 1) Single-row delete with ACKED where Redis returns [2] (Retained) emits warning & reloads.
    carrier.enqueue_reply(&["XDELEX", key], resp_array(&[b":2\r\n"]));
    cx.update_window(handle, |_, window, cx| {
        table.update(cx, |table, cx| table.confirm_remove_row(0, window, cx));
    })
    .expect("open single stream delete");
    cx.run_until_parked();
    pick_policy_and_confirm(cx, handle, 2, "ACKED", "delete_policy_acked_hint").await;

    wait_until_stream(cx, |cx| {
        count_stream_commands(&carrier, "XDELEX") == 1
            && count_stream_commands(&carrier, "XREVRANGE") >= 2
            && server_state.read_with(cx, |s, _| {
                s.value()
                    .and_then(|v| v.stream_value())
                    .is_some_and(|st| st.values().len() == 2)
            })
    });
    assert_eq!(
        recorded_xdelex_commands(&carrier)[0],
        vec!["XDELEX", key, "ACKED", "IDS", "1", "1700-2"]
    );
    let retained_one = cx.read(|cx| i18n_stream_editor(cx, "delex_retained_one").to_string());
    let events = take_events(&log);
    assert!(
        events.iter().any(|e| e == &format!("notice Warning: {retained_one}")),
        "expected retained single warning in {events:?}"
    );

    // 2) Multi-select delete returning [2, 2] emits plural warning & preserves rows after reload.
    carrier.enqueue_reply(&["XDELEX", key], resp_array(&[b":2\r\n", b":2\r\n"]));
    open_multi_stream_delete(cx, handle, &table);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("secondary-enter", cx);
    })
    .expect("confirm KEEPREF multi retain");

    wait_until_stream(cx, |cx| {
        count_stream_commands(&carrier, "XDELEX") == 2
            && count_stream_commands(&carrier, "XREVRANGE") >= 3
            && server_state.read_with(cx, |s, _| {
                s.value()
                    .and_then(|v| v.stream_value())
                    .is_some_and(|st| st.values().len() == 2)
            })
    });
    let retained_many = cx.read(|cx| {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        t!("stream_editor.delex_retained_many", count = 2, locale = locale).to_string()
    });
    let multi_events = take_events(&log);
    assert!(
        multi_events
            .iter()
            .any(|e| e == &format!("notice Warning: {retained_many}")),
        "expected retained many warning in {multi_events:?}"
    );

    // 3) Multi-select delete with DELREF deletes both cleanly without warning.
    carrier.enqueue_reply(&["XDELEX", key], resp_array(&[b":1\r\n", b":1\r\n"]));
    open_multi_stream_delete(cx, handle, &table);
    pick_policy_and_confirm(cx, handle, 1, "DELREF", "delete_policy_delref_hint").await;

    wait_until_stream(cx, |cx| {
        count_stream_commands(&carrier, "XDELEX") == 3
            && server_state.read_with(cx, |s, _| {
                s.value()
                    .and_then(|v| v.stream_value())
                    .is_some_and(|st| st.values().is_empty() && st.size() == 0)
            })
    });
    assert_eq!(
        recorded_xdelex_commands(&carrier)[2],
        vec!["XDELEX", key, "DELREF", "IDS", "2", "1700-2", "1700-1"]
    );
    let clean_events = take_events(&log);
    assert!(
        !clean_events.iter().any(|e| e.starts_with("notice Warning:")),
        "clean delete must not warn: {clean_events:?}"
    );
}

fn setup_collection_table(
    cx: &mut TestAppContext,
    carrier: &Arc<ScriptedRespCarrier>,
    key: &str,
    build_columns: impl FnOnce(&gpui::App) -> Vec<KvTableColumn>,
    is_loaded: impl Fn(&RedisValue) -> bool,
) -> (
    crate::connection::TestServerGuard,
    AnyWindowHandle,
    Entity<ZedisServerState>,
    Entity<ZedisKvTable>,
) {
    carrier.on_command(&["DBSIZE"], b":1\r\n".to_vec());
    carrier.on_command(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(key.as_bytes())])]),
    );
    carrier.on_command(&["TTL", key], b":-1\r\n".to_vec());

    let guard = register_test_server(
        RedisServer {
            port: stream_unused_port(),
            ..Default::default()
        },
        carrier.clone(),
    );
    let server_id: SharedString = guard.server_id().to_string().into();
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select(server_id, 0, cx));
    wait_until_stream(cx, |cx| {
        server_state.read_with(cx, |s, _| {
            !s.version().is_empty() && !s.is_busy() && !s.scanning() && s.features().probed
        })
    });

    server_state.update(cx, |state, cx| state.select_key(key.to_string().into(), cx));
    wait_until_stream(cx, |cx| {
        server_state.read_with(cx, |s, _| s.value().is_some_and(&is_loaded))
    });

    let cols = cx.read(build_columns);
    let mut table_slot = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(1100.), px(700.)), |window, cx| {
            let table = cx.new(|cx| ZedisKvTable::new(cols, server_state.clone(), window, cx));
            table_slot = Some(table.clone());
            Root::new(table, window, cx)
        })
        .into();
    cx.run_until_parked();
    (
        guard,
        handle,
        server_state,
        table_slot.expect("collection table opened"),
    )
}

fn select_row_and_render(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    table: &Entity<ZedisKvTable>,
    row_ix: usize,
) {
    table.update(cx, |table, cx| table.handle_select_row(row_ix, cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render selected row");
}

fn submit_edit_form(cx: &mut TestAppContext, handle: AnyWindowHandle, table: &Entity<ZedisKvTable>, value: &str) {
    cx.update_window(handle, |_, window, cx| {
        let form = table.read(cx).editor_form.clone().expect("edit form open");
        let col = table.read(cx).edit_element_column.clone().expect("edit column");
        form.update(cx, |form, cx| {
            form.set_field_value(&col, value.to_string(), window, cx);
            form.submit(window, cx);
        });
    })
    .expect("submit edit form");
}

#[gpui::test]
fn entry_panel_saves_gzip_json_hash_preserving_field_and_raw_toggle(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();
    let key = "hash:wrap:save";
    let gz = encode_layers(&[WrapperLayer::Gzip], br#"{"a":1}"#).expect("gz json");
    let carrier = ScriptedRespCarrier::standalone("8.6.1");
    carrier.on_command(&["TYPE", key], b"+hash\r\n".to_vec());
    carrier.on_command(&["HLEN", key], b":1\r\n".to_vec());
    carrier.on_command(
        &["HSCAN", key],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"f1"), &resp_bulk(&gz)])]),
    );
    carrier.on_command(&["HEXISTS", key], b":1\r\n".to_vec());
    carrier.on_command(&["HSETEX", key], b":1\r\n".to_vec());

    let (_guard, handle, server_state, table) = setup_collection_table(
        cx,
        &carrier,
        key,
        |cx| hash_columns(false, cx),
        |v| v.hash_value().is_some_and(|h| h.values().len() == 1),
    );
    select_row_and_render(cx, handle, &table, 0);

    let raw_hex = table.read_with(cx, |t, cx| {
        let form = t.editor_form.as_ref().expect("form").read(cx);
        assert_eq!(form.get_field_value("Field", cx).as_ref(), "f1");
        assert_eq!(form.get_field_value("Value", cx).as_ref(), "{\n  \"a\": 1\n}");
        t.edit_element.as_ref().expect("element").raw_edit_text()
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(KV_EDIT_NOTICE_ID).visible());
        assert_eq!(window.find(KV_EDIT_RAW_TOGGLE_ID).checked(), Some(false));
        let notice = t!(
            "editor.wrapper_save_notice",
            chain = "gzip → JSON",
            locale = cx.global::<ZedisGlobalStore>().read(cx).locale()
        )
        .to_string();
        assert!(texts(window).iter().any(|t| t.text() == notice));
        assert!(
            window.try_find(KV_BINARY_HEX_HINT_ID).is_none(),
            "decoded-editable wrapper must not show the conflicting binary hex hint"
        );
    })
    .expect("inspect decoded edit bar");

    // Unmodified Raw toggle switches cleanly back and forth between hex and decoded text.
    cx.update_window(handle, |_, window, cx| window.click(KV_EDIT_RAW_TOGGLE_ID, cx))
        .expect("toggle raw on");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(KV_EDIT_RAW_TOGGLE_ID).checked(), Some(true));
        let raw_notice = i18n_kv_table(cx, "raw_edit_notice").to_string();
        assert!(texts(window).iter().any(|t| t.text() == raw_notice));
        assert!(
            window.try_find(KV_BINARY_HEX_HINT_ID).is_none(),
            "decoded-editable element in Raw mode uses KV_EDIT_NOTICE_ID instead of binary hex hint"
        );
    })
    .expect("verify raw mode notice");
    table.read_with(cx, |t, cx| {
        assert_eq!(
            t.editor_form
                .as_ref()
                .expect("form")
                .read(cx)
                .get_field_value("Value", cx),
            raw_hex
        );
    });

    cx.update_window(handle, |_, window, cx| window.click(KV_EDIT_RAW_TOGGLE_ID, cx))
        .expect("toggle raw off");
    cx.run_until_parked();
    table.read_with(cx, |t, cx| {
        assert_eq!(
            t.editor_form
                .as_ref()
                .expect("form")
                .read(cx)
                .get_field_value("Value", cx)
                .as_ref(),
            "{\n  \"a\": 1\n}"
        );
    });

    // Dark theme + 20px font keep the edit bar visible cleanly.
    cx.update(|cx| {
        Theme::change(ThemeMode::Dark, None, cx);
        Theme::update(cx, |t| t.font_size = px(20.));
    });
    cx.update_window(handle, |_, window, cx| {
        window.set_rem_size(px(20.));
        window.render_frame(cx);
        assert!(window.find(KV_EDIT_NOTICE_ID).visible());
        assert!(window.find(KV_EDIT_RAW_TOGGLE_ID).visible());
    })
    .expect("dark 20px font check");

    // Modified draft prompts before discarding on Raw toggle; Cancel preserves draft.
    cx.update_window(handle, |_, window, cx| {
        let form = table.read(cx).editor_form.clone().expect("form");
        form.update(cx, |f, cx| f.set_field_value("Value", "{\"a\":2}", window, cx));
        window.click(KV_EDIT_RAW_TOGGLE_ID, cx);
    })
    .expect("toggle raw with unsaved draft");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        window.click("cancel", cx);
        assert!(!window.has_active_dialog(cx));
        assert_eq!(window.find(KV_EDIT_RAW_TOGGLE_ID).checked(), Some(false));
    })
    .expect("cancel raw switch");

    // Save edited JSON -> re-encoded gzip + compact JSON layout sent via HSETEX.
    submit_edit_form(cx, handle, &table, "{\n  \"a\": 2,\n  \"ok\": true\n}");
    wait_until_stream(cx, |_| count_stream_commands(&carrier, "HSETEX") == 1);

    let saved_raw = server_state.read_with(cx, |s, _| {
        s.value().and_then(|v| v.hash_value()).expect("hash").values()[0]
            .1
            .raw()
            .clone()
    });
    let decoded = decode_value(&saved_raw, DecodeFormat::Auto, 1000, true, &NoopViewer);
    assert_eq!(decoded.layers, vec![WrapperLayer::Gzip]);
    assert_eq!(decoded.inner_format, DataFormat::Json);
    assert_eq!(
        peel_inner_bytes(&saved_raw, &[WrapperLayer::Gzip]).as_deref(),
        Some(br#"{"a":2,"ok":true}"#.as_slice())
    );
}

#[gpui::test]
fn entry_panel_saves_gzip_json_list_item_and_raw_hex_bytes_when_raw_enabled(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();
    let key = "list:wrap:save";
    let gz = encode_layers(&[WrapperLayer::Gzip], br#"{"item":1}"#).expect("gz list json");
    let carrier = ScriptedRespCarrier::standalone("8.6.1");
    carrier.on_command(&["TYPE", key], b"+list\r\n".to_vec());
    carrier.on_command(&["LLEN", key], b":1\r\n".to_vec());
    carrier.on_command(&["LRANGE", key], resp_array(&[&resp_bulk(&gz)]));
    carrier.on_command(&["LINDEX", key], resp_bulk(&gz));
    carrier.on_command(&["LSET", key], b"+OK\r\n".to_vec());

    let (_guard, handle, server_state, table) = setup_collection_table(cx, &carrier, key, single_value_columns, |v| {
        v.list_value().is_some_and(|l| l.values().len() == 1)
    });
    select_row_and_render(cx, handle, &table, 0);

    submit_edit_form(cx, handle, &table, "{\n  \"item\": 9\n}");
    wait_until_stream(cx, |_| count_stream_commands(&carrier, "LSET") == 1);
    let after_wrapped = server_state.read_with(cx, |s, _| {
        s.value().and_then(|v| v.list_value()).expect("list").values()[0]
            .raw()
            .clone()
    });
    assert_eq!(
        peel_inner_bytes(&after_wrapped, &[WrapperLayer::Gzip]).as_deref(),
        Some(br#"{"item":9}"#.as_slice())
    );

    // Reopen, switch to Raw, save raw hex bytes `{"raw":1}` directly without gzip.
    carrier.on_command(&["LINDEX", key], resp_bulk(&after_wrapped));
    select_row_and_render(cx, handle, &table, 0);
    cx.update_window(handle, |_, window, cx| window.click(KV_EDIT_RAW_TOGGLE_ID, cx))
        .expect("switch list item to raw");
    cx.run_until_parked();
    submit_edit_form(cx, handle, &table, "7b 22 72 61 77 22 3a 31 7d");
    wait_until_stream(cx, |_| count_stream_commands(&carrier, "LSET") == 2);

    let after_raw = server_state.read_with(cx, |s, _| {
        s.value().and_then(|v| v.list_value()).expect("list").values()[0]
            .raw()
            .clone()
    });
    assert_eq!(after_raw.as_ref(), br#"{"raw":1}"#);
}

#[gpui::test]
fn entry_panel_keeps_zset_score_raw_while_saving_base64_gzip_member(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();
    let key = "zset:wrap:save";
    let layers = [
        WrapperLayer::Base64 {
            url_safe: false,
            padded: true,
        },
        WrapperLayer::Gzip,
    ];
    let encoded_member = encode_layers(&layers, b"member-v1").expect("b64 gz member");
    let carrier = ScriptedRespCarrier::standalone("8.6.1");
    carrier.on_command(&["TYPE", key], b"+zset\r\n".to_vec());
    carrier.on_command(&["ZCARD", key], b":1\r\n".to_vec());
    carrier.on_command(
        &["ZRANGE", key],
        resp_array(&[&resp_bulk(&encoded_member), &resp_bulk(b"42.5")]),
    );
    carrier.on_command(&["ZREM", key], b":1\r\n".to_vec());
    carrier.on_command(&["ZADD", key], b":1\r\n".to_vec());

    let (_guard, handle, server_state, table) = setup_collection_table(cx, &carrier, key, zset_columns, |v| {
        v.zset_value().is_some_and(|z| z.values().len() == 1)
    });
    select_row_and_render(cx, handle, &table, 0);

    table.read_with(cx, |t, cx| {
        let form = t.editor_form.as_ref().expect("form").read(cx);
        assert_eq!(form.get_field_value("Value", cx).as_ref(), "member-v1");
        assert_eq!(form.get_field_value("Score", cx).as_ref(), "42.5");
    });
    cx.update_window(handle, |_, window, cx| {
        let form = table.read(cx).editor_form.clone().expect("form");
        form.update(cx, |f, cx| {
            f.set_field_value("Value", "member-v2", window, cx);
            f.set_field_value("Score", "99", window, cx);
            f.submit(window, cx);
        });
    })
    .expect("submit wrapped zset member and raw score");
    wait_until_stream(cx, |_| count_stream_commands(&carrier, "ZADD") == 1);

    let (saved_member, saved_score) = server_state.read_with(cx, |s, _| {
        let (m, score) = &s.value().and_then(|v| v.zset_value()).expect("zset").values()[0];
        (m.raw().clone(), *score)
    });
    assert_eq!(saved_score, 99.0);
    assert_eq!(
        peel_inner_bytes(&saved_member, &layers).as_deref(),
        Some(b"member-v2".as_slice())
    );
}

#[cfg(all(not(target_family = "wasm"), not(target_os = "windows")))]
#[gpui::test]
fn entry_panel_runs_desktop_script_encode_round_trip_and_aborts_on_failure(cx: &mut TestAppContext) {
    use crate::db::{MatchMode, ScriptConfig, ScriptManager};

    init_ui(cx);
    cx.executor().allow_parking();
    let key = "hash:script:save";
    let script_id = "test-kv-script-encode";
    let carrier = ScriptedRespCarrier::standalone("8.6.1");
    carrier.on_command(&["TYPE", key], b"+hash\r\n".to_vec());
    carrier.on_command(&["HLEN", key], b":1\r\n".to_vec());
    carrier.on_command(
        &["HSCAN", key],
        resp_array(&[
            &resp_bulk(b"0"),
            &resp_array(&[&resp_bulk(b"f1"), &resp_bulk(b"ENC:hello")]),
        ]),
    );
    carrier.on_command(&["HEXISTS", key], b":1\r\n".to_vec());
    carrier.on_command(&["HSETEX", key], b":1\r\n".to_vec());

    let guard = register_test_server(
        RedisServer {
            port: stream_unused_port(),
            ..Default::default()
        },
        carrier.clone(),
    );
    ScriptManager::upsert(
        script_id,
        ScriptConfig {
            server_id: guard.server_id().to_string(),
            name: "enc-prefix".to_string(),
            shell_command: "v=$(cat {RAW_FILE}); printf '%s' \"${v#ENC:}\"".to_string(),
            encode_command:
                "v={VALUE}; if [ \"$v\" = FAIL ]; then echo bad-payload >&2; exit 2; fi; printf 'ENC:%s' \"$v\""
                    .to_string(),
            match_pattern: "hash:script:".to_string(),
            mode: MatchMode::Prefix,
        },
    )
    .expect("upsert script");

    carrier.on_command(&["DBSIZE"], b":1\r\n".to_vec());
    carrier.on_command(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(key.as_bytes())])]),
    );
    carrier.on_command(&["TTL", key], b":-1\r\n".to_vec());

    let server_id: SharedString = guard.server_id().to_string().into();
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select(server_id, 0, cx));
    wait_until_stream(cx, |cx| {
        server_state.read_with(cx, |s, _| {
            !s.version().is_empty() && !s.is_busy() && !s.scanning() && s.features().probed
        })
    });
    server_state.update(cx, |state, cx| state.select_key(key.into(), cx));
    wait_until_stream(cx, |cx| {
        server_state.read_with(cx, |s, _| s.value().and_then(|v| v.hash_value()).is_some())
    });

    let mut table_slot = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(1100.), px(700.)), |window, cx| {
            let cols = hash_columns(false, cx);
            let table = cx.new(|cx| ZedisKvTable::new(cols, server_state.clone(), window, cx));
            table_slot = Some(table.clone());
            Root::new(table, window, cx)
        })
        .into();
    let table = table_slot.expect("table opened");
    let log = record_events(cx, &server_state);

    table.update(cx, |t, cx| t.handle_select_row(0, cx));
    wait_until_stream(cx, |cx| {
        table.read_with(cx, |t, _| {
            t.edit_element_detail
                .as_ref()
                .is_some_and(|d| d.script_editable && d.text.as_deref() == Some("hello"))
        })
    });
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render decoded script value");
    table.read_with(cx, |t, cx| {
        let form = t.editor_form.as_ref().expect("form").read(cx);
        assert_eq!(form.get_field_value("Value", cx).as_ref(), "hello");
    });

    // 1) Failing encode_command aborts write, emits error notice, and keeps draft open.
    let _ = take_events(&log);
    submit_edit_form(cx, handle, &table, "FAIL");
    wait_until_stream(cx, |cx| {
        table.read_with(cx, |t, cx| {
            t.editor_form.as_ref().is_some_and(|f| !f.read(cx).is_processing)
        })
    });
    assert_eq!(count_stream_commands(&carrier, "HSETEX"), 0);
    assert_eq!(count_stream_commands(&carrier, "HSET"), 0);
    let err_events = take_events(&log);
    assert!(
        err_events
            .iter()
            .any(|e| e.starts_with("notice Error:") && e.contains("bad-payload")),
        "expected script error in {err_events:?}"
    );
    table.read_with(cx, |t, cx| {
        assert_eq!(
            t.editor_form
                .as_ref()
                .expect("form stays open")
                .read(cx)
                .get_field_value("Value", cx)
                .as_ref(),
            "FAIL"
        );
    });

    // 2) Successful encode_command writes `ENC:world` via HSETEX.
    submit_edit_form(cx, handle, &table, "world");
    wait_until_stream(cx, |_| count_stream_commands(&carrier, "HSETEX") == 1);
    let hsetex = carrier
        .recorded_commands()
        .into_iter()
        .find(|args| args.first().map(String::as_str) == Some("HSETEX"))
        .expect("HSETEX recorded");
    assert_eq!(hsetex, vec!["HSETEX", key, "KEEPTTL", "FIELDS", "1", "f1", "ENC:world"]);

    let _ = ScriptManager::delete(script_id);
}

#[gpui::test]
fn entry_panel_view_as_override_restores_raw_and_returning_to_auto_restores_decoded(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();
    let key = "hash:view_as:1";
    let gz = encode_layers(&[WrapperLayer::Gzip], br#"{"a":1}"#).expect("gz json");
    let carrier = ScriptedRespCarrier::standalone("8.6.1");
    carrier.on_command(&["TYPE", key], b"+hash\r\n".to_vec());
    carrier.on_command(&["HLEN", key], b":1\r\n".to_vec());
    carrier.on_command(
        &["HSCAN", key],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"f1"), &resp_bulk(&gz)])]),
    );

    let (_guard, handle, _server_state, table) = setup_collection_table(
        cx,
        &carrier,
        key,
        |cx| hash_columns(false, cx),
        |v| v.hash_value().is_some_and(|h| h.values().len() == 1),
    );
    select_row_and_render(cx, handle, &table, 0);

    let raw_hex = table.read_with(cx, |t, cx| {
        let form = t.editor_form.as_ref().expect("form").read(cx);
        assert_eq!(form.get_field_value("Value", cx).as_ref(), "{\n  \"a\": 1\n}");
        t.edit_element.as_ref().expect("element").raw_edit_text()
    });

    // Switching "View as" away from Auto hides the decoded-edit bar and restores raw text.
    table.update(cx, |t, cx| t.set_element_view_as(DecodeFormat::Gzip, cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(KV_EDIT_NOTICE_ID).is_none());
        assert!(window.try_find(KV_EDIT_RAW_TOGGLE_ID).is_none());
    })
    .expect("override hides bar");
    table.read_with(cx, |t, cx| {
        assert_eq!(
            t.editor_form
                .as_ref()
                .expect("form")
                .read(cx)
                .get_field_value("Value", cx),
            raw_hex
        );
    });

    // Returning to Auto restores the decoded value and edit bar.
    table.update(cx, |t, cx| t.set_element_view_as(DecodeFormat::Auto, cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(KV_EDIT_NOTICE_ID).is_some());
        assert_eq!(window.find(KV_EDIT_RAW_TOGGLE_ID).checked(), Some(false));
    })
    .expect("auto restores bar");
    table.read_with(cx, |t, cx| {
        assert_eq!(
            t.editor_form
                .as_ref()
                .expect("form")
                .read(cx)
                .get_field_value("Value", cx)
                .as_ref(),
            "{\n  \"a\": 1\n}"
        );
    });

    // Toggling Raw ON -> switching to override -> returning to Auto resets Raw mode cleanly.
    cx.update_window(handle, |_, window, cx| window.click(KV_EDIT_RAW_TOGGLE_ID, cx))
        .expect("toggle raw on");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(KV_EDIT_RAW_TOGGLE_ID).checked(), Some(true));
    })
    .expect("raw toggle checked");

    table.update(cx, |t, cx| t.set_element_view_as(DecodeFormat::Gzip, cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render override after raw");

    table.update(cx, |t, cx| t.set_element_view_as(DecodeFormat::Auto, cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(KV_EDIT_RAW_TOGGLE_ID).checked(), Some(false));
    })
    .expect("auto resets raw toggle");
    table.read_with(cx, |t, cx| {
        assert_eq!(
            t.editor_form
                .as_ref()
                .expect("form")
                .read(cx)
                .get_field_value("Value", cx)
                .as_ref(),
            "{\n  \"a\": 1\n}"
        );
    });

    // Unsaved draft is preserved rather than overwritten when switching "View as" to an override.
    cx.update_window(handle, |_, window, cx| {
        let form = table.read(cx).editor_form.clone().expect("form");
        form.update(cx, |f, cx| f.set_field_value("Value", "{\"a\":99}", window, cx));
    })
    .expect("edit draft");
    table.update(cx, |t, cx| t.set_element_view_as(DecodeFormat::Gzip, cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render override with dirty draft");
    table.read_with(cx, |t, cx| {
        assert_eq!(
            t.editor_form
                .as_ref()
                .expect("form")
                .read(cx)
                .get_field_value("Value", cx)
                .as_ref(),
            "{\"a\":99}"
        );
    });
}

#[cfg(all(not(target_family = "wasm"), not(target_os = "windows")))]
#[gpui::test]
fn entry_panel_locks_raw_toggle_while_script_encode_is_in_flight(cx: &mut TestAppContext) {
    use crate::db::{MatchMode, ScriptConfig, ScriptManager};

    init_ui(cx);
    cx.executor().allow_parking();
    let key = "hash:scriptlock:1";
    let script_id = "test-kv-script-lock";
    let carrier = ScriptedRespCarrier::standalone("8.6.1");
    carrier.on_command(&["TYPE", key], b"+hash\r\n".to_vec());
    carrier.on_command(&["HLEN", key], b":1\r\n".to_vec());
    carrier.on_command(
        &["HSCAN", key],
        resp_array(&[
            &resp_bulk(b"0"),
            &resp_array(&[&resp_bulk(b"f1"), &resp_bulk(b"ENC:hello")]),
        ]),
    );
    carrier.on_command(&["HEXISTS", key], b":1\r\n".to_vec());
    carrier.on_command(&["HSETEX", key], b":1\r\n".to_vec());

    let guard = register_test_server(
        RedisServer {
            port: stream_unused_port(),
            ..Default::default()
        },
        carrier.clone(),
    );
    ScriptManager::upsert(
        script_id,
        ScriptConfig {
            server_id: guard.server_id().to_string(),
            name: "enc-slow".to_string(),
            shell_command: "v=$(cat {RAW_FILE}); printf '%s' \"${v#ENC:}\"".to_string(),
            encode_command: "sleep 0.2; printf 'ENC:%s' \"{VALUE}\"".to_string(),
            match_pattern: "hash:scriptlock:".to_string(),
            mode: MatchMode::Prefix,
        },
    )
    .expect("upsert script");

    carrier.on_command(&["DBSIZE"], b":1\r\n".to_vec());
    carrier.on_command(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(key.as_bytes())])]),
    );
    carrier.on_command(&["TTL", key], b":-1\r\n".to_vec());

    let server_id: SharedString = guard.server_id().to_string().into();
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select(server_id, 0, cx));
    wait_until_stream(cx, |cx| {
        server_state.read_with(cx, |s, _| {
            !s.version().is_empty() && !s.is_busy() && !s.scanning() && s.features().probed
        })
    });
    server_state.update(cx, |state, cx| state.select_key(key.into(), cx));
    wait_until_stream(cx, |cx| {
        server_state.read_with(cx, |s, _| s.value().and_then(|v| v.hash_value()).is_some())
    });

    let mut table_slot = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(1100.), px(700.)), |window, cx| {
            let cols = hash_columns(false, cx);
            let table = cx.new(|cx| ZedisKvTable::new(cols, server_state.clone(), window, cx));
            table_slot = Some(table.clone());
            Root::new(table, window, cx)
        })
        .into();
    let table = table_slot.expect("table opened");

    table.update(cx, |t, cx| t.handle_select_row(0, cx));
    wait_until_stream(cx, |cx| {
        table.read_with(cx, |t, _| {
            t.edit_element_detail
                .as_ref()
                .is_some_and(|d| d.script_editable && d.text.as_deref() == Some("hello"))
        })
    });
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render decoded script value");

    submit_edit_form(cx, handle, &table, "world");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(table.read(cx).edit_encode_task.is_some(), "encode should be in flight");
        assert_eq!(window.find(KV_EDIT_RAW_TOGGLE_ID).disabled(), Some(true));
        window.click(KV_EDIT_RAW_TOGGLE_ID, cx);
        assert!(!table.read(cx).edit_raw_mode);
        assert!(!window.has_active_dialog(cx));
    })
    .expect("raw switch stays locked while encode is in flight");

    wait_until_stream(cx, |_| count_stream_commands(&carrier, "HSETEX") == 1);
    let _ = ScriptManager::delete(script_id);
}

#[gpui::test]
fn entry_panel_wraps_binary_hex_hint_for_non_editable_binary_element(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();
    let key = "hash:bin:readonly";
    let msgpack: &[u8] = b"\x82\xa3foo\xa3bar\xa1n\x2a";
    let carrier = ScriptedRespCarrier::standalone("8.6.1");
    carrier.on_command(&["TYPE", key], b"+hash\r\n".to_vec());
    carrier.on_command(&["HLEN", key], b":1\r\n".to_vec());
    carrier.on_command(
        &["HSCAN", key],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"f1"), &resp_bulk(msgpack)])]),
    );

    let (_guard, handle, _server_state, table) = setup_collection_table(
        cx,
        &carrier,
        key,
        |cx| hash_columns(false, cx),
        |v| v.hash_value().is_some_and(|h| h.values().len() == 1),
    );
    select_row_and_render(cx, handle, &table, 0);

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let hint = window.find(KV_BINARY_HEX_HINT_ID);
        assert!(hint.visible(), "non-editable binary element must show binary hex hint");
        assert!(
            hint.bounds().right() <= window.bounds().size.width,
            "binary hex hint must wrap within the entry panel instead of overflowing: hint={:?}, window={:?}",
            hint.bounds(),
            window.bounds()
        );
        let expected = i18n_kv_table(cx, "binary_hex_hint").to_string();
        assert!(texts(window).iter().any(|t| t.text() == expected));
    })
    .expect("verify wrapped binary hex hint");
}

#[gpui::test]
fn dirty_edit_drawer_guards_row_click_escape_and_filter(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();
    let key = "hash:dirty:guard";
    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["TYPE", key], b"+hash\r\n".to_vec());
    carrier.on_command(&["HLEN", key], b":2\r\n".to_vec());
    carrier.on_command(
        &["HSCAN", key],
        resp_array(&[
            &resp_bulk(b"0"),
            &resp_array(&[
                &resp_bulk(b"f1"),
                &resp_bulk(b"v1"),
                &resp_bulk(b"f2"),
                &resp_bulk(b"v2"),
            ]),
        ]),
    );

    let (_guard, handle, _server_state, table) = setup_collection_table(
        cx,
        &carrier,
        key,
        |cx| hash_columns(false, cx),
        |v| v.hash_value().is_some_and(|h| h.values().len() == 2),
    );
    select_row_and_render(cx, handle, &table, 0);

    // Clean row switch and clean Escape are instant with zero dialogs.
    cx.update_window(handle, |_, window, cx| {
        assert!(!table.read(cx).is_form_dirty(cx));
        table.update(cx, |t, cx| t.request_select_row(1, window, cx));
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert_eq!(table.read(cx).edit_row, Some(1));

        window.dispatch_keystroke(Keystroke::parse("escape").expect("escape"), cx);
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert_eq!(table.read(cx).edit_row, None);
    })
    .expect("clean row switch and escape");
    cx.run_until_parked();

    // Re-open row 0 and modify Value field -> dirty drawer guards row switch.
    select_row_and_render(cx, handle, &table, 0);
    cx.update_window(handle, |_, window, cx| {
        let form = table.read(cx).editor_form.clone().expect("edit form open");
        form.update(cx, |f, cx| f.set_field_value("Value", "v1-dirty", window, cx));
        window.render_frame(cx);
        assert!(table.read(cx).is_form_dirty(cx));

        table.update(cx, |t, cx| t.request_select_row(1, window, cx));
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx), "dirty row click must confirm");
        window.click("zedis-dialog-cancel", cx);
    })
    .expect("cancel row switch");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(table.read(cx).edit_row, Some(0));
        let val = table
            .read(cx)
            .editor_form
            .as_ref()
            .expect("form kept")
            .read(cx)
            .get_field_value("Value", cx);
        assert_eq!(val, "v1-dirty");

        // Confirm discard switches to row 1 cleanly.
        table.update(cx, |t, cx| t.request_select_row(1, window, cx));
        window.render_frame(cx);
        window.click("zedis-dialog-ok", cx);
    })
    .expect("confirm row switch");
    cx.run_until_parked();

    // Edit row 1 -> Escape opens confirm; Cancel keeps draft; OK closes drawer.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(table.read(cx).edit_row, Some(1));
        assert!(!table.read(cx).is_form_dirty(cx));
        let form = table.read(cx).editor_form.clone().expect("row 1 form open");
        form.update(cx, |f, cx| f.set_field_value("Value", "v2-dirty", window, cx));
        window.render_frame(cx);
        assert!(table.read(cx).is_form_dirty(cx));

        window.dispatch_keystroke(Keystroke::parse("escape").expect("escape"), cx);
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx), "dirty Escape must confirm");
        window.click("zedis-dialog-cancel", cx);
    })
    .expect("cancel dirty escape");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(table.read(cx).edit_row, Some(1));
        window.dispatch_keystroke(Keystroke::parse("escape").expect("escape"), cx);
        window.render_frame(cx);
        window.click("zedis-dialog-ok", cx);
    })
    .expect("confirm dirty escape");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(table.read(cx).edit_row, None);
        assert!(!table.read(cx).is_form_dirty(cx));
    })
    .expect("drawer closed after confirm");

    // Re-open row 0, edit Value, and trigger filter -> guards before replacing/closing drawer.
    select_row_and_render(cx, handle, &table, 0);
    cx.update_window(handle, |_, window, cx| {
        let form = table.read(cx).editor_form.clone().expect("row 0 form");
        form.update(cx, |f, cx| f.set_field_value("Value", "v1-filter-dirty", window, cx));
        table.read(cx).keyword_state.clone().update(cx, |input, cx| {
            input.set_value("f2", window, cx);
        });
        window.render_frame(cx);
        window.click("kv-table-search-btn", cx);
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx), "dirty filter must confirm");
        window.click("zedis-dialog-cancel", cx);
    })
    .expect("cancel dirty filter");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(table.read(cx).edit_row, Some(0));
        window.click("kv-table-search-btn", cx);
        window.render_frame(cx);
        window.click("zedis-dialog-ok", cx);
    })
    .expect("confirm dirty filter");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(table.read(cx).edit_row, None);
    })
    .expect("drawer closed after confirmed filter");
}

#[gpui::test]
fn add_drawer_dirty_tracks_static_and_dynamic_fields(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();
    let key = "hash:add:dirty";
    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["TYPE", key], b"+hash\r\n".to_vec());
    carrier.on_command(&["HLEN", key], b":1\r\n".to_vec());
    carrier.on_command(
        &["HSCAN", key],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"f1"), &resp_bulk(b"v1")])]),
    );

    let (_guard, handle, _server_state, table) = setup_collection_table(
        cx,
        &carrier,
        key,
        |cx| hash_columns(false, cx),
        |v| v.hash_value().is_some_and(|h| h.values().len() == 1),
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("add-value-btn", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(table.read(cx).is_adding_row());
        assert!(!table.read(cx).is_form_dirty(cx), "empty add form is clean");

        // Clean Add drawer closes immediately on Escape.
        window.dispatch_keystroke(Keystroke::parse("escape").expect("escape"), cx);
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert_eq!(table.read(cx).edit_row, None);

        // Open Add drawer again and fill dynamic add-field row.
        window.click("add-value-btn", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let form = table.read(cx).editor_form.clone().expect("add form");
        form.update(cx, |f, cx| {
            f.add_field(window, cx);
            f.set_add_field_values(0, "extra_field", "extra_val", window, cx);
        });
        window.render_frame(cx);
        assert!(table.read(cx).is_form_dirty(cx));

        window.dispatch_keystroke(Keystroke::parse("escape").expect("escape"), cx);
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx), "dirty add drawer must confirm on Escape");
        window.click("zedis-dialog-ok", cx);
    })
    .expect("add drawer dirty protection");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(table.read(cx).edit_row, None);
    })
    .expect("add drawer closed after confirm");
}

#[gpui::test]
fn data_table_escape_and_open_row_respect_dirty_drawer(cx: &mut TestAppContext) {
    use crate::helpers::KvTableAction;

    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    cx.executor().allow_parking();
    let key = "hash:table:escape";
    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["TYPE", key], b"+hash\r\n".to_vec());
    carrier.on_command(&["HLEN", key], b":2\r\n".to_vec());
    carrier.on_command(
        &["HSCAN", key],
        resp_array(&[
            &resp_bulk(b"0"),
            &resp_array(&[
                &resp_bulk(b"f1"),
                &resp_bulk(b"v1"),
                &resp_bulk(b"f2"),
                &resp_bulk(b"v2"),
            ]),
        ]),
    );

    let (_guard, handle, _server_state, table) = setup_collection_table(
        cx,
        &carrier,
        key,
        |cx| hash_columns(false, cx),
        |v| v.hash_value().is_some_and(|h| h.values().len() == 2),
    );
    table.update(cx, |t, cx| t.select_row(0, cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render selected row");

    // Dirty the drawer, focus the DataTable itself, and press Escape:
    // DataTable::Cancel -> ClearSelection must prompt instead of dropping edits.
    cx.update_window(handle, |_, window, cx| {
        let form = table.read(cx).editor_form.clone().expect("edit form open");
        form.update(cx, |f, cx| f.set_field_value("Value", "v1-table-esc-dirty", window, cx));
        table.read(cx).table_state.focus_handle(cx).focus(window, cx);
        window.render_frame(cx);
        assert_eq!(table.read(cx).table_state.read(cx).selected_row(), Some(0));

        window.dispatch_keystroke(Keystroke::parse("escape").expect("escape"), cx);
    })
    .expect("escape while DataTable focused");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.has_active_dialog(cx),
            "Escape while DataTable holds focus must confirm before clearing dirty drawer"
        );
        window.click("zedis-dialog-cancel", cx);
    })
    .expect("cancel DataTable escape dialog");
    cx.run_until_parked();

    // Cancel preserves the open dirty drawer, draft text, and restores row 0 selection.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(table.read(cx).edit_row, Some(0));
        assert_eq!(table.read(cx).table_state.read(cx).selected_row(), Some(0));
        assert!(table.read(cx).is_form_dirty(cx));
        let val = table
            .read(cx)
            .editor_form
            .as_ref()
            .expect("form preserved")
            .read(cx)
            .get_field_value("Value", cx);
        assert_eq!(val, "v1-table-esc-dirty");

        // Navigating down onto row 1 prompts once; Cancel keeps row 0 open.
        table.read(cx).table_state.focus_handle(cx).focus(window, cx);
        window.dispatch_action(Box::new(KvTableAction::Down), cx);
    })
    .expect("down action while dirty");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        window.click("zedis-dialog-cancel", cx);
    })
    .expect("cancel down action dialog");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(table.read(cx).edit_row, Some(0));
        assert_eq!(table.read(cx).table_state.read(cx).selected_row(), Some(0));

        // Pressing Escape on focused DataTable again and confirming Discard closes drawer cleanly.
        table.read(cx).table_state.focus_handle(cx).focus(window, cx);
        window.dispatch_keystroke(Keystroke::parse("escape").expect("escape"), cx);
    })
    .expect("escape again on focused DataTable");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        window.click("zedis-dialog-ok", cx);
    })
    .expect("confirm DataTable escape discard");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(table.read(cx).edit_row, None);
        assert!(!table.read(cx).is_form_dirty(cx));

        // Clean OpenRow opens row 0 cleanly via single SelectRow event.
        table.read(cx).table_state.focus_handle(cx).focus(window, cx);
        window.dispatch_action(Box::new(KvTableAction::OpenRow), cx);
    })
    .expect("clean OpenRow after confirm");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert_eq!(table.read(cx).edit_row, Some(0));
    })
    .expect("verify clean OpenRow");
}

#[gpui::test]
fn write_locked_kv_table_keeps_add_trigger_and_prompts_unlock_unlike_strict_readonly(cx: &mut TestAppContext) {
    use crate::connection::AccessMode;

    init_ui(cx);
    let server = RedisServer {
        name: "prod-kv-table".into(),
        host: "127.0.0.1".into(),
        port: 6379,
        write_lock: Some(true),
        ..Default::default()
    };
    let guard = register_test_server(server, ScriptedRespCarrier::standalone("7.2.4"));
    let server_id = guard.server_id().to_string();

    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| {
        state.select(server_id.into(), 0, cx);
        state.set_access_mode_for_test(AccessMode::SafeMode);
        state.select_key("hash:prod".into(), cx);
    });
    cx.run_until_parked();
    server_state.update(cx, |state, cx| {
        state.show_value_for_test(hash_value(vec![(
            KvElement::from_text("f1"),
            KvElement::from_text("v1"),
        )]));
        cx.emit(ServerEvent::ServerInfoUpdated);
    });

    let cols = cx.read(|cx| hash_columns(false, cx));
    let handle = cx.open_window(size(px(800.), px(520.)), |window, cx| {
        let table = cx.new(|cx| ZedisKvTable::new(cols, server_state.clone(), window, cx));
        Root::new(table, window, cx)
    });
    let handle: AnyWindowHandle = handle.into();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("add-value-btn").visible());
        window.click("add-value-btn", cx);
    })
    .expect("click add-value-btn while write-locked");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.has_active_dialog(cx),
            "clicking Add on write-locked table prompts unlock"
        );
        window.within("dialog").click("ok", cx);
    })
    .expect("confirm unlock from Add button");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!server_state.read(cx).is_write_locked());
    })
    .expect("unlocked via table add");

    server_state.update(cx, |state, cx| {
        state.set_access_mode_for_test(AccessMode::StrictReadOnly);
        cx.emit(ServerEvent::ServerInfoUpdated);
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("add-value-btn").is_none(),
            "StrictReadOnly hides Add button"
        );
    })
    .expect("strict readonly hides Add");
}

#[gpui::test]
fn client_filtered_list_and_stream_bound_auto_loads_and_support_manual_load_more(cx: &mut TestAppContext) {
    use crate::components::CLIENT_FILTER_AUTO_LOAD_CAP;

    init_ui(cx);
    cx.executor().allow_parking();

    // Part 1: Client-filtered List with 1..49 matching rows stops auto-loading after cap.
    let list_key = "list:bounded:auto";
    let list_carrier = ScriptedRespCarrier::standalone("8.6.1");
    list_carrier.on_command(&["TYPE", list_key], b"+list\r\n".to_vec());
    list_carrier.on_command(&["LLEN", list_key], b":1000\r\n".to_vec());
    let mut initial_items: Vec<Vec<u8>> = vec![b"needle:0".to_vec(), b"needle:1".to_vec()];
    for i in 2..100 {
        initial_items.push(format!("other:{i}").into_bytes());
    }
    let encode_lrange = |items: &[Vec<u8>]| -> Vec<u8> {
        let bulks: Vec<Vec<u8>> = items.iter().map(|b| resp_bulk(b)).collect();
        let refs: Vec<&[u8]> = bulks.iter().map(Vec::as_slice).collect();
        resp_array(&refs)
    };
    list_carrier.enqueue_reply(&["LRANGE", list_key], encode_lrange(&initial_items));
    for page in 1..=2 {
        let batch: Vec<Vec<u8>> = (0..100).map(|i| format!("filler:{page}:{i}").into_bytes()).collect();
        list_carrier.enqueue_reply(&["LRANGE", list_key], encode_lrange(&batch));
    }
    let mut page_3: Vec<Vec<u8>> = (0..99).map(|i| format!("filler:3:{i}").into_bytes()).collect();
    page_3.push(b"needle:late".to_vec());
    list_carrier.enqueue_reply(&["LRANGE", list_key], encode_lrange(&page_3));
    let extra_batch: Vec<Vec<u8>> = (0..100).map(|i| format!("filler:4:{i}").into_bytes()).collect();
    list_carrier.enqueue_reply(&["LRANGE", list_key], encode_lrange(&extra_batch));

    let (_list_guard, list_handle, _list_state, list_table) = {
        list_carrier.on_command(&["DBSIZE"], b":2\r\n".to_vec());
        list_carrier.on_command(
            &["SCAN"],
            resp_array(&[
                &resp_bulk(b"0"),
                &resp_array(&[&resp_bulk(list_key.as_bytes()), &resp_bulk(b"other:key")]),
            ]),
        );
        list_carrier.on_command(&["TYPE", "other:key"], b"+string\r\n".to_vec());
        list_carrier.on_command(&["TTL", list_key], b":-1\r\n".to_vec());
        let guard = register_test_server(
            RedisServer {
                port: stream_unused_port(),
                ..Default::default()
            },
            list_carrier.clone(),
        );
        let sid: SharedString = guard.server_id().to_string().into();
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |s, cx| s.select(sid, 0, cx));
        wait_until_stream(cx, |cx| {
            state.read_with(cx, |s, _| {
                !s.version().is_empty() && !s.is_busy() && !s.scanning() && s.features().probed
            })
        });
        state.update(cx, |s, cx| s.select_key(list_key.into(), cx));
        wait_until_stream(cx, |cx| {
            state.read_with(cx, |s, _| {
                s.value()
                    .and_then(|v| v.list_value())
                    .is_some_and(|l| l.values().len() == 100)
            })
        });
        let cols = cx.read(single_value_columns);
        let mut table_slot = None;
        let handle: AnyWindowHandle = cx
            .open_window(size(px(1100.), px(700.)), |window, cx| {
                let table = cx.new(|cx| ZedisKvTable::new(cols, state.clone(), window, cx));
                table_slot = Some(table.clone());
                Root::new(table, window, cx)
            })
            .into();
        cx.run_until_parked();
        (guard, handle, state, table_slot.expect("list table opened"))
    };

    cx.update_window(list_handle, |_, window, cx| {
        list_table.update(cx, |table, cx| {
            table
                .keyword_state
                .update(cx, |input, cx| input.set_value("needle", window, cx));
            table.request_filter(window, cx);
        });
    })
    .expect("apply list client filter");

    let expected_auto_total = 1 + CLIENT_FILTER_AUTO_LOAD_CAP;
    let list_deadline = WallInstant::now() + Duration::from_secs(5);
    loop {
        cx.update_window(list_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("render list frame for bounded auto-load");
        cx.run_until_parked();
        if count_stream_commands(&list_carrier, "LRANGE") >= expected_auto_total || WallInstant::now() >= list_deadline
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        count_stream_commands(&list_carrier, "LRANGE"),
        expected_auto_total,
        "client-filtered List with 2 matches must stop auto-loading at cap {CLIENT_FILTER_AUTO_LOAD_CAP}"
    );
    for _ in 0..4 {
        cx.update_window(list_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("render extra frames after auto-load cap");
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        count_stream_commands(&list_carrier, "LRANGE"),
        expected_auto_total,
        "client-filtered List with 2 matches must stop auto-loading at cap {CLIENT_FILTER_AUTO_LOAD_CAP}"
    );

    cx.update_window(list_handle, |_, window, cx| {
        window.render_frame(cx);
        let btn = window.find("kv-table-load-more-btn");
        assert_eq!(btn.disabled(), None);
        let add_h = window.find("add-value-btn").bounds().size.height.as_f32();
        let h = btn.bounds().size.height.as_f32();
        assert!(
            (h - add_h).abs() < 1.0,
            "Load more button height {h} should match add-value-btn {add_h}"
        );
        window.click("kv-table-load-more-btn", cx);
    })
    .expect("click manual Load more button on List");
    wait_until_stream(cx, |_| {
        count_stream_commands(&list_carrier, "LRANGE") == expected_auto_total + 1
    });
    cx.run_until_parked();
    cx.update_window(list_handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(list_table.read(cx).items_count, 3);
        assert_eq!(count_stream_commands(&list_carrier, "LRANGE"), expected_auto_total + 1);
    })
    .expect("manual List load_more fetches one page cleanly");

    // Part 2: Client-filtered Stream with 1..49 matching rows bounds auto-loads similarly.
    let stream_key = "stream:bounded:auto";
    let stream_carrier = ScriptedRespCarrier::standalone("8.6.1");
    let encode_stream_owned = |entries: &[(String, String)]| -> Vec<u8> {
        let refs: Vec<(&str, &str)> = entries.iter().map(|(id, m)| (id.as_str(), m.as_str())).collect();
        encode_stream_entries(&refs)
    };
    let page_entries = |start_id: usize, needle_at: &[usize], tag: &str| -> Vec<(String, String)> {
        (0..100)
            .map(|offset| {
                let id = format!("{}-0", start_id - offset);
                let msg = if needle_at.contains(&offset) {
                    format!("needle:{tag}:{offset}")
                } else {
                    format!("other:{tag}:{offset}")
                };
                (id, msg)
            })
            .collect()
    };
    let stream_page_0 = page_entries(1000, &[0, 1], "p0");
    let stream_page_1 = page_entries(900, &[], "p1");
    let stream_page_2 = page_entries(800, &[], "p2");
    let mut stream_page_3 = page_entries(700, &[99], "p3");
    stream_page_3[99].1 = "needle:late".to_string();
    let stream_page_4 = page_entries(600, &[], "p4");

    stream_carrier.enqueue_reply(&["XREVRANGE", stream_key], encode_stream_owned(&stream_page_0));
    stream_carrier.enqueue_reply(&["XREVRANGE", stream_key], encode_stream_owned(&stream_page_1));
    stream_carrier.enqueue_reply(&["XREVRANGE", stream_key], encode_stream_owned(&stream_page_2));
    stream_carrier.enqueue_reply(&["XREVRANGE", stream_key], encode_stream_owned(&stream_page_3));
    stream_carrier.enqueue_reply(&["XREVRANGE", stream_key], encode_stream_owned(&stream_page_4));

    stream_carrier.on_command(&["DBSIZE"], b":2\r\n".to_vec());
    stream_carrier.on_command(
        &["SCAN"],
        resp_array(&[
            &resp_bulk(b"0"),
            &resp_array(&[&resp_bulk(stream_key.as_bytes()), &resp_bulk(b"other:key")]),
        ]),
    );
    stream_carrier.on_command(&["TYPE", stream_key], b"+stream\r\n".to_vec());
    stream_carrier.on_command(&["TYPE", "other:key"], b"+string\r\n".to_vec());
    stream_carrier.on_command(&["TTL", stream_key], b":-1\r\n".to_vec());
    stream_carrier.on_command(&["XLEN", stream_key], b":1000\r\n".to_vec());

    let stream_guard = register_test_server(
        RedisServer {
            port: stream_unused_port(),
            ..Default::default()
        },
        stream_carrier.clone(),
    );
    let stream_server_id: SharedString = stream_guard.server_id().to_string().into();
    let stream_state = cx.new(|_| ZedisServerState::default());
    stream_state.update(cx, |state, cx| state.select(stream_server_id, 0, cx));
    wait_until_stream(cx, |cx| {
        stream_state.read_with(cx, |s, _| {
            !s.version().is_empty() && !s.is_busy() && !s.scanning() && s.features().probed
        })
    });
    stream_state.update(cx, |state, cx| state.select_key(stream_key.into(), cx));
    wait_until_stream(cx, |cx| {
        stream_state.read_with(cx, |s, _| {
            s.value()
                .and_then(|v| v.stream_value())
                .is_some_and(|st| st.values().len() == 100)
        })
    });

    let mut stream_table_slot = None;
    let stream_handle: AnyWindowHandle = cx
        .open_window(size(px(960.), px(640.)), |window, cx| {
            let cols = vec![KvTableColumn::new("ID", Some(180.)), KvTableColumn::new_flex("msg")];
            let table = cx.new(|cx| {
                ZedisKvTable::new(cols, stream_state.clone(), window, cx)
                    .mode(KvTableMode::ADD | KvTableMode::REMOVE | KvTableMode::FILTER)
            });
            stream_table_slot = Some(table.clone());
            Root::new(table, window, cx)
        })
        .into();
    let stream_table = stream_table_slot.expect("stream table opened");
    cx.run_until_parked();

    cx.update_window(stream_handle, |_, window, cx| {
        stream_table.update(cx, |table, cx| {
            table
                .keyword_state
                .update(cx, |input, cx| input.set_value("needle", window, cx));
            table.request_filter(window, cx);
        });
    })
    .expect("apply stream client filter");

    let stream_deadline = WallInstant::now() + Duration::from_secs(10);
    loop {
        cx.update_window(stream_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("render stream frame for bounded auto-load");
        cx.run_until_parked();
        if count_stream_commands(&stream_carrier, "XREVRANGE") >= expected_auto_total
            || WallInstant::now() >= stream_deadline
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(count_stream_commands(&stream_carrier, "XREVRANGE"), expected_auto_total);
    for _ in 0..4 {
        cx.update_window(stream_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("render extra frames after stream auto-load cap");
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        count_stream_commands(&stream_carrier, "XREVRANGE"),
        expected_auto_total,
        "client-filtered Stream with 2 matches must stop auto-loading at cap {CLIENT_FILTER_AUTO_LOAD_CAP}"
    );

    cx.update_window(stream_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("kv-table-load-more-btn", cx);
    })
    .expect("click manual Load more on Stream");
    wait_until_stream(cx, |_| {
        count_stream_commands(&stream_carrier, "XREVRANGE") == expected_auto_total + 1
    });
    cx.run_until_parked();
    cx.update_window(stream_handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(stream_table.read(cx).items_count, 3);
        assert_eq!(
            count_stream_commands(&stream_carrier, "XREVRANGE"),
            expected_auto_total + 1
        );
    })
    .expect("manual Stream load_more fetches one page cleanly");
}

#[gpui::test]
fn kv_table_empty_state_offers_load_more_clear_filter_and_add_respecting_write_lock(cx: &mut TestAppContext) {
    use crate::connection::AccessMode;

    init_ui(cx);
    cx.executor().allow_parking();

    // Case 1: Incomplete client-filtered List with 0 matches shows Load more & Clear filters.
    let key = "list:empty:filter";
    let carrier = ScriptedRespCarrier::standalone("8.6.1");
    carrier.on_command(&["TYPE", key], b"+list\r\n".to_vec());
    carrier.on_command(&["LLEN", key], b":150\r\n".to_vec());
    let encode_range = |prefix: &str, count: usize| -> Vec<u8> {
        let bulks: Vec<Vec<u8>> = (0..count)
            .map(|i| resp_bulk(format!("{prefix}:{i}").as_bytes()))
            .collect();
        let refs: Vec<&[u8]> = bulks.iter().map(Vec::as_slice).collect();
        resp_array(&refs)
    };
    carrier.enqueue_reply(&["LRANGE", key], encode_range("alpha", 100));
    carrier.enqueue_reply(&["LRANGE", key], encode_range("beta", 50));

    let (_guard, handle, _server_state, table) = {
        carrier.on_command(&["DBSIZE"], b":2\r\n".to_vec());
        carrier.on_command(
            &["SCAN"],
            resp_array(&[
                &resp_bulk(b"0"),
                &resp_array(&[&resp_bulk(key.as_bytes()), &resp_bulk(b"other:key")]),
            ]),
        );
        carrier.on_command(&["TYPE", "other:key"], b"+string\r\n".to_vec());
        carrier.on_command(&["TTL", key], b":-1\r\n".to_vec());
        let guard = register_test_server(
            RedisServer {
                port: stream_unused_port(),
                ..Default::default()
            },
            carrier.clone(),
        );
        let sid: SharedString = guard.server_id().to_string().into();
        let state = cx.new(|_| ZedisServerState::default());
        state.update(cx, |s, cx| s.select(sid, 0, cx));
        wait_until_stream(cx, |cx| {
            state.read_with(cx, |s, _| {
                !s.version().is_empty() && !s.is_busy() && !s.scanning() && s.features().probed
            })
        });
        state.update(cx, |s, cx| s.select_key(key.into(), cx));
        wait_until_stream(cx, |cx| {
            state.read_with(cx, |s, _| {
                s.value()
                    .and_then(|v| v.list_value())
                    .is_some_and(|l| l.values().len() == 100)
            })
        });
        let cols = cx.read(single_value_columns);
        let mut table_slot = None;
        let handle: AnyWindowHandle = cx
            .open_window(size(px(1100.), px(700.)), |window, cx| {
                let table = cx.new(|cx| ZedisKvTable::new(cols, state.clone(), window, cx));
                table_slot = Some(table.clone());
                Root::new(table, window, cx)
            })
            .into();
        cx.run_until_parked();
        (guard, handle, state, table_slot.expect("empty filter table opened"))
    };

    cx.update_window(handle, |_, window, cx| {
        table.update(cx, |table, cx| {
            table
                .keyword_state
                .update(cx, |input, cx| input.set_value("nomatch", window, cx));
            table.request_filter(window, cx);
        });
    })
    .expect("filter to zero matches");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(table.read(cx).items_count, 0);
        assert!(window.try_find("kv-table-empty-load-more").is_some());
        assert!(window.try_find("kv-table-empty-clear-filter").is_some());
        assert!(window.try_find("kv-table-empty-add-btn").is_none());
        window.click("kv-table-empty-load-more", cx);
    })
    .expect("click empty-state Load more");

    wait_until_stream(cx, |cx| {
        count_stream_commands(&carrier, "LRANGE") == 2 && table.read_with(cx, |t, _| t.done)
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(table.read(cx).done);
        assert!(window.try_find("kv-table-empty-load-more").is_none());
        assert!(window.try_find("kv-table-empty-clear-filter").is_some());
        window.click("kv-table-empty-clear-filter", cx);
    })
    .expect("click empty-state Clear filter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(table.read(cx).items_count, 150);
        assert!(window.try_find("kv-table-empty-clear-filter").is_none());
    })
    .expect("clearing empty filter restores all loaded rows");

    // Case 2: Empty completed Hash renders Add CTA respecting write_lock vs StrictReadOnly.
    let server = RedisServer {
        name: "prod-empty-hash".into(),
        host: "127.0.0.1".into(),
        port: stream_unused_port(),
        write_lock: Some(true),
        ..Default::default()
    };
    let hash_carrier = ScriptedRespCarrier::standalone("7.2.4");
    hash_carrier.on_command(&["DBSIZE"], b":0\r\n".to_vec());
    hash_carrier.on_command(&["SCAN"], resp_array(&[&resp_bulk(b"0"), &resp_array(&[])]));
    let hash_guard = register_test_server(server, hash_carrier);
    let hash_server_id: SharedString = hash_guard.server_id().to_string().into();
    let hash_server_state = cx.new(|_| ZedisServerState::default());
    hash_server_state.update(cx, |state, cx| {
        state.select(hash_server_id, 0, cx);
    });
    wait_until_stream(cx, |cx| {
        hash_server_state.read_with(cx, |s, _| {
            !s.version().is_empty() && !s.is_busy() && !s.scanning() && s.features().probed
        })
    });
    hash_server_state.update(cx, |state, cx| {
        state.set_access_mode_for_test(AccessMode::ReadWrite);
        state.select_key("hash:empty".into(), cx);
        state.show_value_for_test(hash_value(Vec::new()));
        cx.emit(ServerEvent::ServerInfoUpdated);
    });
    cx.run_until_parked();

    let cols = cx.read(|cx| hash_columns(false, cx));
    let mut hash_table_slot = None;
    let hash_handle: AnyWindowHandle = cx
        .open_window(size(px(800.), px(520.)), |window, cx| {
            let table = cx.new(|cx| ZedisKvTable::new(cols, hash_server_state.clone(), window, cx));
            hash_table_slot = Some(table.clone());
            Root::new(table, window, cx)
        })
        .into();
    let hash_table = hash_table_slot.expect("empty hash table opened");
    cx.run_until_parked();

    cx.update_window(hash_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("kv-table-empty-add-btn").is_some());
        window.click("kv-table-empty-add-btn", cx);
    })
    .expect("click empty Add button while writable");
    cx.run_until_parked();
    assert_eq!(hash_table.read_with(cx, |t, _| t.edit_row), Some(usize::MAX));

    // Close drawer and switch to SafeMode (write-locked): empty Add button triggers unlock prompt.
    hash_table.update(cx, |t, cx| {
        t.close_row_editor();
        cx.notify();
    });
    hash_server_state.update(cx, |state, cx| {
        state.set_access_mode_for_test(AccessMode::SafeMode);
        cx.emit(ServerEvent::ServerInfoUpdated);
    });
    cx.run_until_parked();
    cx.update_window(hash_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("kv-table-empty-add-btn").is_some());
        window.click("kv-table-empty-add-btn", cx);
    })
    .expect("click empty Add button while write-locked");
    cx.run_until_parked();
    cx.update_window(hash_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        window.within("dialog").click("cancel", cx);
    })
    .expect("cancel unlock dialog from empty Add");
    cx.run_until_parked();

    // StrictReadOnly hides empty Add CTA.
    hash_server_state.update(cx, |state, cx| {
        state.set_access_mode_for_test(AccessMode::StrictReadOnly);
        cx.emit(ServerEvent::ServerInfoUpdated);
    });
    cx.run_until_parked();
    cx.update_window(hash_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("kv-table-empty-add-btn").is_none());
    })
    .expect("StrictReadOnly hides empty Add button");
}
