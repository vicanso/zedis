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

use super::save::merge_patch_is_faithful;
use super::*;
use crate::helpers::contrast_ratio;
use crate::states::ZedisServerState;
use crate::test_support::init_ui;
use bytes::Bytes;
use gpui::{AppContext, Hsla, TestAppContext, rgb};
use jiff::Timestamp;
use serde_json::Value as JsonValue;
use zedis_core::codec::DecodeFormat;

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
