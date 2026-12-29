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

use super::super::RedisServerStatus;
use super::save::merge_patch_is_faithful;
use super::*;
use crate::connection::{RedisServer, ScriptedRespCarrier, register_test_server, resp_array, resp_bulk};
use crate::helpers::contrast_ratio;
use crate::states::ZedisServerState;
use crate::test_support::{init_ui, record_events, take_events};
use bytes::Bytes;
use gpui::{AppContext, Hsla, TestAppContext, rgb};
use jiff::Timestamp;
use serde_json::{Value as JsonValue, json};
use std::net::TcpListener;
use std::time::{Duration, Instant as WallInstant};
use zedis_core::codec::{DecodeFormat, NoopViewer, WrapperLayer, decode_value, encode_layers, peel_inner_bytes};

#[test]
fn unknown_type_names_are_interned_not_dropped() {
    let a = KeyType::from("graphdata");
    let b = KeyType::from("graphdata");
    assert_eq!(a, b, "the same name interns to the same id");
    let KeyType::Module(id) = a else {
        panic!("a module type");
    };
    assert_eq!(id.name(), "graphdata");
    assert_eq!(a.as_str(), "graphdata");
    assert_eq!(a.badge_code().as_ref(), "GRAPHD");
    assert_eq!(KeyType::from("TairHash-").badge_code().as_ref(), "TAIRHA");
    assert_ne!(KeyType::from("TairHash-"), a);
    assert_eq!(intern_module_type("graphdata"), id);
    // Missing keys and known types are untouched.
    assert_eq!(KeyType::from("none"), KeyType::Unknown);
    assert_eq!(KeyType::from("hash"), KeyType::Hash);
}

fn list_value() -> RedisValue {
    RedisValue {
        status: RedisValueStatus::Idle,
        key_type: KeyType::List,
        data: Some(RedisValueData::List(Arc::new(RedisListValue::default()))),
        size: 12,
        ..Default::default()
    }
}

#[test]
fn switching_keys_drops_the_previous_payload() {
    let next = RedisValue::for_select(false, Some(list_value()), KeyType::Set);
    assert_eq!(next.key_type, KeyType::Set);
    assert!(next.is_pending_first_load());
    assert!(next.data.is_none());
    assert_eq!(next.size, 0);
}

#[test]
fn reselecting_the_same_key_keeps_its_rows() {
    let next = RedisValue::for_select(true, Some(list_value()), KeyType::List);
    assert_eq!(next.key_type, KeyType::List);
    assert!(next.is_busy());
    assert!(next.data.is_some());
    assert!(!next.is_pending_first_load());
}

#[test]
fn first_select_uses_the_tree_type() {
    let next = RedisValue::for_select(false, None, KeyType::Hash);
    assert_eq!(next.key_type, KeyType::Hash);
    assert!(next.is_pending_first_load());
}

#[test]
fn ttl_secs_matches_the_tree_cache_encoding() {
    assert_eq!(RedisValue::default().ttl_secs(), None);
    assert_eq!(
        RedisValue {
            expire_at: Some(-1),
            ..Default::default()
        }
        .ttl_secs(),
        Some(-1)
    );
    assert_eq!(
        RedisValue {
            expire_at: Some(-2),
            ..Default::default()
        }
        .ttl_secs(),
        Some(-2)
    );
    let remaining = RedisValue {
        expire_at: Some(Timestamp::now().as_second() + 90),
        ..Default::default()
    }
    .ttl_secs()
    .expect("a live expiry");
    assert!((89..=90).contains(&remaining), "got {remaining}");
}

/// A string saved in the Hex viewer is still in it: the value the save
/// puts on screen used to start over in Auto (#215).
#[gpui::test]
fn saving_a_string_keeps_its_viewer(cx: &mut TestAppContext) {
    init_ui(cx);
    let state = cx.new(|_| ZedisServerState::default());
    state.update(cx, |state, cx| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::String,
            data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                bytes: Bytes::from_static(b"a"),
                view_mode: ViewMode::Hex,
                ..Default::default()
            }))),
            ..Default::default()
        });
        state.update_value_bytes("blob".into(), b"b".to_vec(), false, cx);
        let saved = state.value().and_then(|value| value.bytes_value()).expect("a string");
        assert_eq!(saved.bytes.as_ref(), b"b");
        assert_eq!(saved.view_mode, ViewMode::Hex);
    });
}

/// The cap is on what the editor shows: the decoded text where the
/// value has one, its bytes otherwise.
#[test]
fn a_large_text_is_not_soft_wrapped() {
    assert!(soft_wrap_fits(SOFT_WRAP_MAX_BYTES));
    assert!(!soft_wrap_fits(SOFT_WRAP_MAX_BYTES + 1));
    let value = |bytes: usize, text: Option<usize>| RedisBytesValue {
        bytes: Bytes::from(vec![b'x'; bytes]),
        text: text.map(|len| "y".repeat(len).into()),
        ..Default::default()
    };
    assert!(value(10, None).soft_wrap_fits());
    assert!(!value(SOFT_WRAP_MAX_BYTES + 1, None).soft_wrap_fits());
    assert!(!value(10, Some(SOFT_WRAP_MAX_BYTES + 1)).soft_wrap_fits());
    assert!(value(SOFT_WRAP_MAX_BYTES + 1, Some(10)).soft_wrap_fits());
}

#[test]
fn a_type_color_reads_on_the_selected_row_of_its_theme() {
    // The key tree's selected row: the foreground at 10% over the panel.
    let light_row: Hsla = rgb(0xe2e2e2).into();
    let dark_row: Hsla = rgb(0x222222).into();
    let types = [
        KeyType::String,
        KeyType::List,
        KeyType::Set,
        KeyType::Zset,
        KeyType::Hash,
        KeyType::Stream,
        KeyType::Array,
        KeyType::Vectorset,
        KeyType::Channel,
        KeyType::Json,
        KeyType::TimeSeries,
        KeyType::Probabilistic(ProbKind::Bloom),
        KeyType::from("graphdata"),
    ];
    for key_type in types {
        let light = contrast_ratio(key_type.color(false), light_row);
        let dark = contrast_ratio(key_type.color(true), dark_row);
        assert!(light >= 4.5, "{key_type:?} is {light:.2}:1 on the light row");
        assert!(dark >= 4.5, "{key_type:?} is {dark:.2}:1 on the dark row");
    }
}

fn merge_writes(old: &str, new: &str) -> Option<bool> {
    let old: JsonValue = serde_json::from_str(old).expect("old json");
    let new: JsonValue = serde_json::from_str(new).expect("new json");
    json_merge_diff(&old, &new).map(|patch| merge_patch_is_faithful(&patch, &new))
}

#[test]
fn a_merge_patch_is_used_only_when_it_writes_the_edited_document() {
    // Ordinary edits and a real deletion are what a merge patch is for.
    assert_eq!(merge_writes(r#"{"a":1,"b":2}"#, r#"{"a":3,"b":2}"#), Some(true));
    assert_eq!(merge_writes(r#"{"a":1,"b":2}"#, r#"{"a":1}"#), Some(true));
    assert_eq!(merge_writes(r#"{"a":1}"#, r#"{"a":[1,null]}"#), Some(true));
    // Setting a member to null, adding a null member, or a new object
    // carrying one would all be deleted by JSON.MERGE instead.
    assert_eq!(merge_writes(r#"{"a":1}"#, r#"{"a":null}"#), Some(false));
    assert_eq!(merge_writes(r#"{"a":1}"#, r#"{"a":1,"c":null}"#), Some(false));
    assert_eq!(merge_writes(r#"{"a":1}"#, r#"{"a":{"x":null}}"#), Some(false));
    assert_eq!(merge_writes(r#"{"o":{"x":1}}"#, r#"{"o":{"x":null}}"#), Some(false));
    // A null that was already there is not part of the patch at all.
    assert_eq!(merge_writes(r#"{"a":null,"b":1}"#, r#"{"a":null,"b":2}"#), Some(true));
}

fn fmt(s: &str) -> DataFormat {
    detect_format(s.as_bytes()).0
}

#[test]
fn detects_unix_timestamps() {
    assert_eq!(fmt("1700000000"), DataFormat::Timestamp); // 10-digit seconds
    assert_eq!(fmt("1700000000000"), DataFormat::Timestamp); // 13-digit milliseconds
}

#[test]
fn rejects_non_timestamps() {
    // Wrong digit lengths.
    assert_ne!(fmt("170000000"), DataFormat::Timestamp); // 9
    assert_ne!(fmt("17000000000"), DataFormat::Timestamp); // 11
    // Leading zero reads as a zero-padded id, not an epoch.
    assert_ne!(fmt("0700000000"), DataFormat::Timestamp);
    // Non-digit content.
    assert_ne!(fmt("170000000a"), DataFormat::Timestamp);
    assert_ne!(fmt("hello world"), DataFormat::Timestamp);
}

#[gpui::test]
fn view_as_in_place_ignores_json_partial_preview_and_module_dump_values(cx: &mut TestAppContext) {
    use crate::db::{MatchMode, ViewAsRuleManager};

    init_ui(cx);
    let srv = "srv-value-view-as-gate";
    let rule_id =
        ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "gate:", DecodeFormat::Float32Le).expect("save rule");

    let mut f32_bytes = Vec::new();
    f32_bytes.extend_from_slice(&3.0_f32.to_le_bytes());
    f32_bytes.extend_from_slice(&4.0_f32.to_le_bytes());
    let bytes = Bytes::from(f32_bytes);

    let state = cx.new(|_| ZedisServerState::new_for_test(srv));
    state.update(cx, |state, cx| {
        state.select_key("gate:item".into(), cx);
    });
    cx.run_until_parked();

    for (label, value) in [
        (
            "json",
            RedisValue {
                key_type: KeyType::Json,
                data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                    format: DataFormat::Json,
                    bytes: Bytes::from_static(br#"{"a":1}"#),
                    text: Some(SharedString::from(r#"{"a":1}"#)),
                    ..Default::default()
                }))),
                ..Default::default()
            },
        ),
        (
            "preview",
            RedisValue {
                key_type: KeyType::String,
                preview_of: Some(1_000_000),
                data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                    format: DataFormat::Bytes,
                    bytes: bytes.clone(),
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
                    bytes: bytes.clone(),
                    ..Default::default()
                }))),
                ..Default::default()
            },
        ),
    ] {
        state.update(cx, |state, cx| {
            state.show_value_for_test(value);
            assert!(
                !state.value().expect("value present").supports_view_as_rules(),
                "{label} must not support ViewAs rules"
            );
            state.restore_bytes_value_view_as(Some(DecodeFormat::Base64), cx);
            state.update_bytes_value_view_as(DecodeFormat::Float32Le, cx);
            let after = state
                .value()
                .and_then(|v| v.bytes_value())
                .expect("bytes value remains intact");
            assert_eq!(after.view_as, DecodeFormat::Auto, "{label}: view_as untouched");
            assert_eq!(after.view_as_rule, None, "{label}: view_as_rule untouched");
            assert_eq!(after.view_as_override, None, "{label}: view_as_override untouched");
        });
    }

    // Full String key applies the rule and manual override cleanly.
    state.update(cx, |state, cx| {
        state.show_value_for_test(RedisValue {
            key_type: KeyType::String,
            data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                format: DataFormat::Bytes,
                bytes: bytes.clone(),
                ..Default::default()
            }))),
            ..Default::default()
        });
        assert!(state.value().expect("value present").supports_view_as_rules());
        state.restore_bytes_value_view_as(None, cx);
        let after = state.value().and_then(|v| v.bytes_value()).expect("bytes value");
        assert_eq!(after.view_as, DecodeFormat::Float32Le);
        assert_eq!(after.view_as_rule, Some(DecodeFormat::Float32Le));
    });

    let _ = ViewAsRuleManager::delete(&rule_id);
}

fn unused_test_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("bind ephemeral port")
        .port()
}

fn wait_for_condition(cx: &mut TestAppContext, mut predicate: impl FnMut(&mut TestAppContext) -> bool) {
    let deadline = WallInstant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if predicate(cx) || WallInstant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(predicate(cx), "timed out waiting for server state condition");
}

#[gpui::test]
fn saving_edited_base64_gzip_json_writes_round_tripping_bytes_with_same_layers(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let layers = [
        WrapperLayer::Base64 {
            url_safe: false,
            padded: true,
        },
        WrapperLayer::Gzip,
    ];
    let initial_bytes = encode_layers(&layers, br#"{"count":1,"note":"old"}"#).expect("encode initial");

    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["DBSIZE"], b":1\r\n".to_vec());
    carrier.on_command(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"cfg:wrapped")])]),
    );
    carrier.on_command(&["TYPE", "cfg:wrapped"], b"+string\r\n".to_vec());
    carrier.on_command(&["TTL", "cfg:wrapped"], b":-1\r\n".to_vec());
    carrier.on_command(&["GET", "cfg:wrapped"], resp_bulk(&initial_bytes));

    let _guard = register_test_server(
        RedisServer {
            port: unused_test_port(),
            ..Default::default()
        },
        carrier.clone(),
    );
    let server_id: SharedString = _guard.server_id().to_string().into();
    let state = cx.new(|_| ZedisServerState::default());
    state.update(cx, |state, cx| state.select(server_id, 0, cx));

    wait_for_condition(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.link.server_status == RedisServerStatus::Idle && !state.scanning()
        })
    });

    state.update(cx, |state, cx| state.select_key("cfg:wrapped".into(), cx));
    wait_for_condition(cx, |cx| {
        state.read_with(cx, |state, _| {
            state
                .value()
                .is_some_and(|v| v.status == RedisValueStatus::Idle && v.bytes_value().is_some())
        })
    });

    state.read_with(cx, |state, _| {
        let bv = state
            .value()
            .and_then(|v| v.bytes_value())
            .expect("loaded wrapped bytes");
        assert!(bv.wrapper_editable);
        assert!(bv.is_text_editable());
        assert_eq!(bv.wrapper_layers, layers);
        assert_eq!(bv.inner_format, DataFormat::Json);
    });

    let edited_json = "{\n  \"count\": 42,\n  \"note\": \"updated\"\n}";
    state.update(cx, |state, cx| {
        state.update_value("cfg:wrapped".into(), edited_json.into(), cx);
    });

    wait_for_condition(cx, |cx| {
        carrier
            .recorded_commands()
            .iter()
            .any(|args| args.first().map(String::as_str) == Some("SET"))
            && state.read_with(cx, |state, _| {
                state.value().is_some_and(|v| v.status == RedisValueStatus::Idle)
            })
    });

    let set_cmd = carrier
        .recorded_commands()
        .into_iter()
        .find(|args| args.first().map(String::as_str) == Some("SET"))
        .expect("SET command recorded");
    assert_eq!(set_cmd.get(1).map(String::as_str), Some("cfg:wrapped"));
    let written_payload = set_cmd.get(2).expect("SET payload").as_bytes();

    let decoded = decode_value(written_payload, DecodeFormat::Auto, 1000, true, &NoopViewer);
    assert!(!decoded.truncated);
    assert_eq!(decoded.layers, layers);
    assert_eq!(decoded.inner_format, DataFormat::Json);
    assert_eq!(decoded.json_doc, Some(json!({"count": 42, "note": "updated"})));
    // Compact single-line layout was preserved across the gzip+base64 round-trip.
    assert_eq!(
        peel_inner_bytes(written_payload, &layers).as_deref(),
        Some(br#"{"count":42,"note":"updated"}"#.as_slice())
    );
}

#[gpui::test]
fn saving_wrapped_value_aborts_on_roundtrip_verification_mismatch(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["DBSIZE"], b":1\r\n".to_vec());
    carrier.on_command(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"cfg:lz4")])]),
    );
    carrier.on_command(&["TYPE", "cfg:lz4"], b"+string\r\n".to_vec());
    carrier.on_command(&["TTL", "cfg:lz4"], b":-1\r\n".to_vec());
    let initial_bytes = encode_layers(&[WrapperLayer::Lz4Block], b"hello world").expect("encode lz4");
    carrier.on_command(&["GET", "cfg:lz4"], resp_bulk(&initial_bytes));

    let _guard = register_test_server(
        RedisServer {
            port: unused_test_port(),
            ..Default::default()
        },
        carrier.clone(),
    );
    let server_id: SharedString = _guard.server_id().to_string().into();
    let state = cx.new(|_| ZedisServerState::default());
    state.update(cx, |state, cx| state.select(server_id, 0, cx));

    wait_for_condition(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.link.server_status == RedisServerStatus::Idle && !state.scanning()
        })
    });

    state.update(cx, |state, cx| state.select_key("cfg:lz4".into(), cx));
    wait_for_condition(cx, |cx| {
        state.read_with(cx, |state, _| {
            state
                .value()
                .is_some_and(|v| v.status == RedisValueStatus::Idle && v.bytes_value().is_some())
        })
    });

    let log = record_events(cx, &state);
    // Empty text under Lz4Block fails auto-peel (size == 0 is rejected), so verification
    // must abort before mutating state or sending SET.
    state.update(cx, |state, cx| {
        state.update_value("cfg:lz4".into(), "".into(), cx);
    });
    cx.run_until_parked();

    let events = take_events(&log);
    assert!(
        events.iter().any(|e| matches!(e, s if s.starts_with("notice Error:")))
            || events.iter().any(|e| matches!(e, s if s.contains("Error"))),
        "expected error notification in {events:?}"
    );
    assert!(
        !carrier
            .recorded_commands()
            .iter()
            .any(|args| args.first().map(String::as_str) == Some("SET")),
        "aborted save must not write to Redis"
    );
    state.read_with(cx, |state, _| {
        let bv = state
            .value()
            .and_then(|v| v.bytes_value())
            .expect("original value retained");
        assert_eq!(bv.bytes.as_ref(), initial_bytes.as_slice());
        assert_eq!(bv.text.as_deref(), Some("hello world"));
    });
}
