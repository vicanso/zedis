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
use crate::helpers::DEFAULT_UI_FONT_SIZE;
use crate::test_support::init_ui;
use gpui::{AppContext, TestAppContext, size};
use gpui_kit::component::{Root, Theme};
use gpui_kit::test::TestWindowExt;
use std::time::Duration;

fn hit(key: &str) -> ValueMatch {
    ValueMatch {
        key: key.to_string(),
        key_type: "string".to_string(),
        location: MatchLocation::Value,
    }
}

/// The hits past the match cap are answered, not dropped: their page is
/// behind the cursors, so a continue is the only way back to them.
#[test]
fn hits_past_the_cap_are_held_for_a_continue() {
    let mut matches = vec![hit("a")];
    let held = admit_up_to(&mut matches, vec![hit("b"), hit("c"), hit("d")], 3);
    let keys = |hits: &[ValueMatch]| hits.iter().map(|m| m.key.clone()).collect::<Vec<_>>();
    assert_eq!(keys(&matches), ["a", "b", "c"]);
    assert_eq!(keys(&held), ["d"]);
    assert!(
        admit_up_to(&mut matches, vec![hit("e")], 3).len() == 1,
        "a full list takes none"
    );
}

/// A run that fills its match list stops for that, not for the scan cap
/// it may be far from: the status read "hit scan cap" after 1,024 of
/// 10,000 keys (#230).
#[test]
fn a_full_match_list_stops_for_the_match_cap_not_the_scan_cap() {
    let budget = SearchBudget {
        scan_cap: 10_000,
        time_budget_secs: 10,
        max_matches: 500,
    };
    let early = Duration::from_secs(1);
    assert_eq!(
        budget.stop_after_round(true, false, 1_024, early),
        Some(StopReason::MatchCapped(500))
    );
    assert_eq!(
        budget.stop_after_round(true, true, 1_024, early),
        Some(StopReason::MatchCapped(500)),
        "hits held past the cap outlast the keyspace's end"
    );
    assert_eq!(
        budget.stop_after_round(false, false, 10_000, early),
        Some(StopReason::ScanCapped)
    );
    assert_eq!(
        budget.stop_after_round(false, true, 10_000, early),
        Some(StopReason::Done)
    );
    assert_eq!(
        budget.stop_after_round(false, false, 1_024, Duration::from_secs(10)),
        Some(StopReason::Timeout)
    );
    assert_eq!(budget.stop_after_round(false, false, 1_024, early), None);
}

/// The status names the cap that stopped the search, and the match cap
/// its number.
#[gpui::test]
fn the_status_names_the_cap_that_stopped_the_search(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, _| state.set_locale("en".to_string()));
    });
    let server_state = cx.new(|_| ZedisServerState::default());
    let mut panel = None;
    cx.open_window(size(px(1000.), px(600.)), |window, cx| {
        let view = cx.new(|cx| ZedisValueSearch::new(server_state.clone(), window, cx));
        panel = Some(view.clone());
        Root::new(view, window, cx)
    });
    let panel = panel.expect("the window built the panel");
    let status = |reason: StopReason, cx: &mut TestAppContext| {
        panel.update(cx, |this, cx| {
            this.stop_reason = Some(reason);
            this.reason_label(cx).to_string()
        })
    };
    assert_eq!(status(StopReason::MatchCapped(500), cx), "hit match cap (500)");
    assert_eq!(status(StopReason::MatchCapped(2_000), cx), "hit match cap (2,000)");
    assert_eq!(status(StopReason::ScanCapped, cx), "hit scan cap");
}

/// Continue is offered for a search that stopped with something left to
/// read, and only while the form still asks what that search asked.
#[gpui::test]
fn continue_is_offered_while_the_form_asks_what_the_stopped_search_did(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
    let server_state = cx.new(|_| ZedisServerState::default());
    let mut panel = None;
    let handle = cx.open_window(size(px(1000.), px(600.)), |window, cx| {
        let view = cx.new(|cx| ZedisValueSearch::new(server_state.clone(), window, cx));
        panel = Some(view.clone());
        Root::new(view, window, cx)
    });
    let panel = panel.expect("the window built the panel");
    let shows_continue = |cx: &mut TestAppContext| {
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find(CONTINUE_BUTTON_ID).is_some()
        })
        .expect("the window is open")
    };
    let type_into = |cx: &mut TestAppContext, prefix: &'static str, query: &'static str| {
        cx.update_window(handle.into(), |_, window, cx| {
            panel.update(cx, |this, cx| {
                this.prefix_input.update(cx, |i, cx| i.set_value(prefix, window, cx));
                this.query_input.update(cx, |i, cx| i.set_value(query, window, cx));
            });
        })
        .expect("the window is open");
    };

    type_into(cx, "user:", "alice");
    assert!(!shows_continue(cx), "nothing has been searched");
    panel.update(cx, |this, _| {
        this.searched = Some((String::new(), 0));
        this.stop_reason = Some(StopReason::Timeout);
        this.resume = Some(Resume {
            prefix: "user:".to_string(),
            query: "alice".to_string(),
            spec: ValueSearchSpec {
                pattern: "user:*".to_string(),
                needle_lower: "alice".to_string(),
                only: None,
                max_value_bytes: MAX_VALUE_BYTES,
                max_container_elems: MAX_CONTAINER_ELEMS,
                page_count: PAGE_COUNT,
            },
            cursors: Some(vec![42]),
            held: Vec::new(),
        });
    });
    assert!(shows_continue(cx), "a search the budget stopped");

    type_into(cx, "user:", "bob");
    assert!(!shows_continue(cx), "another query is a new search");
    type_into(cx, "user:", "alice");
    assert!(shows_continue(cx));

    // The type is picked from the dropdown, whose items dispatch this.
    cx.update_window(handle.into(), |_, window, cx| {
        window.dispatch_action(Box::new(ValueSearchTypeFilter::Hash), cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("vs-type").label(), Some("Hash"));
        let (prefix_id, query_id, filter_id) = {
            let state = panel.read(cx);
            (
                ("input", state.prefix_input.entity_id()),
                ("input", state.query_input.entity_id()),
                ("input", state.filter_input.entity_id()),
            )
        };
        let vs_type = window.find("vs-type").bounds();
        assert_eq!(vs_type.size.height, px(28.));
        assert_eq!(window.find("vs-search").bounds().size.height, px(28.));
        for id in [prefix_id, query_id] {
            let b = window.find(id).bounds();
            assert_eq!(b.size.height, px(28.));
            assert!((b.center().y - vs_type.center().y).abs() < px(1.0));
        }
        assert_eq!(window.find(filter_id).bounds().size.height, px(28.));
    })
    .expect("the window is open");
    // And the query field says what a hash is searched for (#239).
    let placeholder = |cx: &mut TestAppContext| {
        panel.read_with(cx, |this, cx| {
            this.query_input.read(cx).presentation().placeholder().to_string()
        })
    };
    assert_eq!(placeholder(cx), "Text to find in hash field names or values");
    assert!(!shows_continue(cx), "another type is a new search");
    panel.update(cx, |this, _| this.only = None);
    assert!(shows_continue(cx));

    panel.update(cx, |this, _| {
        if let Some(resume) = this.resume.as_mut() {
            resume.cursors = Some(vec![0]);
        }
    });
    assert!(!shows_continue(cx), "the keyspace is covered");
    panel.update(cx, |this, _| {
        if let Some(resume) = this.resume.as_mut() {
            resume.held = vec![hit("user:9")];
        }
    });
    assert!(shows_continue(cx), "hits held past the cap are still to come");
    panel.update(cx, |this, _| this.stop_reason = Some(StopReason::Done));
    assert!(!shows_continue(cx), "a finished search");
}

#[test]
fn json_values_are_pretty_formatted_for_the_preview_editor() {
    let compact = r#"{"cookie":{"httpOnly":true,"path":"/"},"ticket":"abc"}"#.to_string();
    let payload = preview::prepare_preview_payload(compact);
    assert!(payload.is_json);
    assert!(payload.json_doc.is_some());
    assert!(payload.text.contains("\n  \"cookie\": {"));
    assert!(payload.text.contains("\"ticket\": \"abc\""));

    let plain = preview::prepare_preview_payload("field_a: hello\nfield_b: world".to_string());
    assert!(!plain.is_json);
    assert!(plain.json_doc.is_none());
    assert_eq!(plain.text.as_ref(), "field_a: hello\nfield_b: world");

    let huge_str = "x".repeat(preview::PREVIEW_MAX_BYTES + 128);
    let huge_json = format!(r#"{{"payload":"{huge_str}"}}"#);
    let clipped = preview::prepare_preview_payload(huge_json);
    assert!(clipped.is_json);
    assert!(
        clipped.json_doc.is_none(),
        "truncated JSON must not populate the tree document"
    );
    assert!(clipped.text.ends_with("\n… (truncated)"));
}

#[gpui::test]
fn preview_renders_json_in_code_editor_and_offers_tree_switch(cx: &mut TestAppContext) {
    init_ui(cx);
    let server_state = cx.new(|_| ZedisServerState::default());
    let mut panel = None;
    let handle = cx.open_window(size(px(1000.), px(600.)), |window, cx| {
        let view = cx.new(|cx| ZedisValueSearch::new(server_state.clone(), window, cx));
        panel = Some(view.clone());
        Root::new(view, window, cx)
    });
    let panel = panel.expect("the window built the panel");

    panel.update(cx, |this, cx| {
        this.matches = vec![hit("sess:1")];
        this.matches_rev += 1;
        this.stop_reason = Some(StopReason::Done);
        this.selected = Some("sess:1".into());
        this.selected_type = Some("string".into());
        this.selected_location = Some(MatchLocation::Value);
        this.preview_json_tree_mode = false;
        let payload = preview::prepare_preview_payload(r#"{"cookie":{"path":"/"},"ticket":"t-1"}"#.to_string());
        this.apply_preview_payload(payload, cx);
        cx.notify();
    });
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("vs-json-view-text").is_some(),
            "JSON preview shows the Text/Tree switcher"
        );
        assert!(window.try_find("vs-json-view-tree").is_some());
    })
    .expect("the window is open");

    let editor_value = panel.read_with(cx, |this, cx| this.preview_editor.editor().read(cx).value().to_string());
    assert!(
        editor_value.contains("\n  \"cookie\": {"),
        "editor holds formatted JSON: {editor_value}"
    );

    // Plain non-JSON previews hide the Text/Tree switcher while still populating the editor.
    panel.update(cx, |this, cx| {
        let payload = preview::prepare_preview_payload("plain text value".to_string());
        this.apply_preview_payload(payload, cx);
        cx.notify();
    });
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("vs-json-view-text").is_none(),
            "plain text preview hides the JSON view switcher"
        );
    })
    .expect("the window is open");

    let plain_value = panel.read_with(cx, |this, cx| this.preview_editor.editor().read(cx).value().to_string());
    assert_eq!(plain_value, "plain text value");
}

#[test]
fn sampled_preview_decodes_compressed_json_and_msgpack_and_bounds_partial_strings() {
    use crate::connection::SampledPayload;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(br#"{"user":"alice","ok":true}"#).expect("gzip json");
    let gz = gz.finish().expect("finish gzip");
    let gz_sample = KeySample {
        key: "sess:gz".to_string(),
        exists: true,
        key_type: "string".to_string(),
        ttl_seconds: Some(60),
        memory_bytes: None,
        encoding: None,
        length: Some(gz.len() as i64),
        partial: false,
        payload: SampledPayload::String(gz),
    };
    let gz_payload = preview::prepare_sampled_preview(&gz_sample, "");
    assert!(gz_payload.is_json);
    assert!(gz_payload.json_doc.is_some());
    assert_eq!(gz_payload.format_label.as_deref(), Some("gzip → json"));
    assert!(gz_payload.text.contains("\"user\": \"alice\""));

    let packed = rmp_serde::to_vec(&serde_json::json!({"score": 9, "tag": "mvp"})).expect("msgpack");
    let mp_sample = KeySample {
        key: "item:mp".to_string(),
        exists: true,
        key_type: "string".to_string(),
        ttl_seconds: None,
        memory_bytes: None,
        encoding: None,
        length: Some(packed.len() as i64),
        partial: false,
        payload: SampledPayload::String(packed),
    };
    let mp_payload = preview::prepare_sampled_preview(&mp_sample, "");
    assert!(mp_payload.is_json);
    assert!(mp_payload.json_doc.is_some());
    assert_eq!(mp_payload.format_label.as_deref(), Some("messagepack"));
    assert!(mp_payload.text.contains("\"score\": 9"));

    // Split right in the middle of the UTF-8 sequence for "度" after "温".
    let full = "温度".as_bytes();
    let partial_slice = full[..full.len() - 1].to_vec();
    let partial_sample = KeySample {
        key: "big:utf8".to_string(),
        exists: true,
        key_type: "string".to_string(),
        ttl_seconds: None,
        memory_bytes: None,
        encoding: None,
        length: Some(1_000_000),
        partial: true,
        payload: SampledPayload::String(partial_slice),
    };
    let partial_payload = preview::prepare_sampled_preview(&partial_sample, "");
    assert!(!partial_payload.text.contains('\u{FFFD}'));
    assert!(partial_payload.text.starts_with("温"));
    assert!(partial_payload.text.ends_with("\n… (truncated)"));
    assert!(partial_payload.json_doc.is_none());
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn runner_stops_on_match_cap_and_holds_overflow_for_continue() {
    use super::runner::ValueSearchRunRequest;
    use crate::connection::{RedisServer, ScriptedRespCarrier, register_test_server, resp_array, resp_bulk};
    use crate::helpers::channel;
    use futures::executor::block_on;

    let carrier = ScriptedRespCarrier::standalone("8.0.0");
    let guard = register_test_server(RedisServer::default(), carrier.clone());

    carrier.enqueue_reply(
        &["SCAN", "0"],
        resp_array(&[
            resp_bulk(b"9").as_slice(),
            resp_array(&[
                resp_bulk(b"u:1").as_slice(),
                resp_bulk(b"u:2").as_slice(),
                resp_bulk(b"u:3").as_slice(),
            ])
            .as_slice(),
        ]),
    );
    carrier.enqueue_reply(
        &["SCAN", "9"],
        resp_array(&[
            resp_bulk(b"0").as_slice(),
            resp_array(&[resp_bulk(b"u:4").as_slice()]).as_slice(),
        ]),
    );
    for key in ["u:1", "u:2", "u:3", "u:4"] {
        carrier.on_command(&["TYPE", key], b"+string\r\n");
        carrier.on_command(&["MEMORY", "USAGE", key], b":16\r\n");
        carrier.on_command(&["GET", key], resp_bulk(b"match-needle"));
    }

    let spec = ValueSearchSpec {
        pattern: "u:*".to_string(),
        needle_lower: "needle".to_string(),
        only: Some(SearchableType::String),
        max_value_bytes: MAX_VALUE_BYTES,
        max_container_elems: MAX_CONTAINER_ELEMS,
        page_count: PAGE_COUNT,
    };
    let budget = SearchBudget {
        scan_cap: 1_000,
        time_budget_secs: 30,
        max_matches: 2,
    };

    let (tx, rx) = channel::unbounded();
    let reason = block_on(run_value_search_rounds(
        ValueSearchRunRequest {
            at: ServerDb::new(guard.server_id(), 0),
            spec: spec.clone(),
            initial_cursors: None,
            budget,
            match_room: 2,
            cancel: Arc::new(AtomicBool::new(false)),
        },
        tx,
    ))
    .expect("first run succeeds");
    assert_eq!(reason, StopReason::MatchCapped(2));

    let first_batch = rx.try_recv().expect("received batch");
    assert_eq!(first_batch.next_cursors, vec![9]);
    let mut admitted = Vec::new();
    let held = admit_up_to(&mut admitted, first_batch.matches, 2);
    assert_eq!(admitted.len(), 2);
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].key, "u:3");

    // Continue from held overflow + remaining cursor 9.
    let overflow = admit_up_to(&mut admitted, held, 2 + 2);
    assert!(overflow.is_empty());
    let (tx2, rx2) = channel::unbounded();
    let reason2 = block_on(run_value_search_rounds(
        ValueSearchRunRequest {
            at: ServerDb::new(guard.server_id(), 0),
            spec,
            initial_cursors: Some(first_batch.next_cursors),
            budget,
            match_room: (2 + 2) - admitted.len(),
            cancel: Arc::new(AtomicBool::new(false)),
        },
        tx2,
    ))
    .expect("continue run succeeds");
    assert_eq!(reason2, StopReason::Done);

    let second_batch = rx2.try_recv().expect("received second batch");
    assert_eq!(second_batch.next_cursors, vec![0]);
    let final_overflow = admit_up_to(&mut admitted, second_batch.matches, 4);
    assert!(final_overflow.is_empty());
    let keys: Vec<&str> = admitted.iter().map(|m| m.key.as_str()).collect();
    assert_eq!(keys, vec!["u:1", "u:2", "u:3", "u:4"]);
}
