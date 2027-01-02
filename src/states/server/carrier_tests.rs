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

use super::element::KvElement;
use super::value::{
    RedisHashValue, RedisListValue, RedisSetValue, RedisStreamValue, RedisValueStatus, RedisZsetValue, SortOrder,
};
use super::*;
use crate::connection::{
    RedisServer, SERVER_TYPE_SENTINEL, ScriptedRespCarrier, register_test_server, resp_array, resp_bulk,
};
use crate::test_support::{EventLog, init_ui, record_events, take_events};
use gpui::TestAppContext;
use std::net::TcpListener;
use std::time::{Duration, Instant as WallInstant};
use zedis_connection::error::Error as ConnectionError;

fn unused_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("bind ephemeral port")
        .port()
}

fn test_server_config(server_type: Option<usize>) -> RedisServer {
    RedisServer {
        port: unused_port(),
        server_type,
        ..Default::default()
    }
}

fn wait_until(cx: &mut TestAppContext, mut predicate: impl FnMut(&mut TestAppContext) -> bool) {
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

fn count_commands(carrier: &ScriptedRespCarrier, cmd_word: &str) -> usize {
    carrier
        .recorded_commands()
        .iter()
        .filter(|args| args.first().map(String::as_str) == Some(cmd_word))
        .count()
}

#[gpui::test]
fn note_command_error_degrades_feature_matrix_once_and_ignores_unrelated_errors(cx: &mut TestAppContext) {
    init_ui(cx);
    let server_id = format!("carrier-cmd-err-{}", std::process::id());
    invalidate_server_features(&server_id);
    let state = cx.new(|_| ZedisServerState::new_for_test(server_id.as_str()));
    let log = record_events(cx, &state);

    let unknown_slowlog = Error::Connection {
        source: ConnectionError::server_reply("ERR", "unknown command 'SLOWLOG'"),
    };
    state.update(cx, |state, cx| {
        assert!(state.note_command_error(&unknown_slowlog, cx));
        assert_eq!(
            state.features().status(ServerCommand::SlowlogGet),
            CommandStatus::Missing
        );
    });
    let events = take_events(&log);
    assert!(events.iter().any(|e| e.starts_with("notice Warning:")), "{events:?}");
    assert!(events.iter().any(|e| e == "FeaturesProbed"), "{events:?}");

    state.update(cx, |state, cx| {
        assert!(state.note_command_error(&unknown_slowlog, cx));
    });
    assert!(
        take_events(&log).is_empty(),
        "already-explained command errors must not toast twice"
    );

    let wrongtype = Error::Connection {
        source: ConnectionError::server_reply("WRONGTYPE", "Operation against a key holding the wrong kind of value"),
    };
    state.update(cx, |state, cx| {
        assert!(!state.note_command_error(&wrongtype, cx));
    });
    assert!(take_events(&log).is_empty());

    invalidate_server_features(&server_id);
}

#[gpui::test]
fn select_connects_probes_and_scans_keys_over_scripted_resp_carrier(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let rw_carrier = ScriptedRespCarrier::standalone("7.2.4");
    rw_carrier.on_command(&["DBSIZE"], b":2\r\n".to_vec());
    rw_carrier.on_command(
        &["SCAN"],
        resp_array(&[
            &resp_bulk(b"0"),
            &resp_array(&[&resp_bulk(b"user:1"), &resp_bulk(b"cart:1")]),
        ]),
    );
    rw_carrier.on_command(&["TYPE", "user:1"], b"+string\r\n".to_vec());
    rw_carrier.on_command(&["TYPE", "cart:1"], b"+hash\r\n".to_vec());
    let _rw_guard = register_test_server(test_server_config(None), rw_carrier);

    let state = cx.new(|_| ZedisServerState::default());
    let rw_id: SharedString = _rw_guard.server_id().to_string().into();
    state.update(cx, |state, cx| state.select(rw_id, 0, cx));

    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.link.server_status == RedisServerStatus::Idle && !state.scanning() && state.features().probed
        })
    });

    state.read_with(cx, |state, _| {
        assert_eq!(state.version(), "7.2.4");
        assert_eq!(state.lock.access_mode(), AccessMode::ReadWrite);
        assert!(state.can(Capability::CreateKey));
        assert_eq!(state.dbsize(), Some(2));
        assert_eq!(state.keys().get("user:1"), Some(&KeyType::String));
        assert_eq!(state.keys().get("cart:1"), Some(&KeyType::Hash));
    });

    let ro_carrier = ScriptedRespCarrier::standalone("7.2.4").with_read_only_user(true);
    let _ro_guard = register_test_server(test_server_config(None), ro_carrier);
    let ro_id: SharedString = _ro_guard.server_id().to_string().into();
    state.update(cx, |state, cx| state.select(ro_id, 0, cx));

    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.link.server_status == RedisServerStatus::Idle && !state.scanning() && state.features().probed
        })
    });

    state.read_with(cx, |state, _| {
        assert_eq!(state.lock.access_mode(), AccessMode::StrictReadOnly);
        assert!(state.strict_readonly());
        assert!(state.can(Capability::RefreshKeys));
        assert!(!state.can(Capability::CreateKey));
    });
}

#[gpui::test]
fn sentinel_readonly_error_evicts_stale_client_and_reconnects_on_next_call(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let carrier = ScriptedRespCarrier::standalone("7.2.4").with_server_type(SERVER_TYPE_SENTINEL);
    carrier.on_command(&["TYPE", "user:1"], b"+string\r\n".to_vec());
    carrier.on_command(&["TTL", "user:1"], b":60\r\n".to_vec());
    carrier.on_command(&["GET", "user:1"], resp_bulk(b"alice"));
    carrier.on_command(&["EXPIRE"], b":1\r\n".to_vec());

    let _guard = register_test_server(test_server_config(Some(SERVER_TYPE_SENTINEL)), carrier.clone());
    let server_id: SharedString = _guard.server_id().to_string().into();
    let state = cx.new(|_| ZedisServerState::default());
    state.update(cx, |state, cx| state.select(server_id, 0, cx));

    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.link.server_status == RedisServerStatus::Idle && !state.scanning() && state.features().probed
        })
    });

    state.update(cx, |state, cx| state.select_key("user:1".into(), cx));
    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state
                .value()
                .is_some_and(|v| v.status == RedisValueStatus::Idle && v.data.is_some())
        })
    });

    let log = record_events(cx, &state);
    let infos_before = count_commands(&carrier, "INFO");
    carrier.enqueue_reply(
        &["EXPIRE"],
        b"-READONLY You can't write against a read only replica.\r\n".to_vec(),
    );

    state.update(cx, |state, cx| {
        state.update_key_ttl("user:1".into(), "120s".into(), cx);
    });
    wait_until(cx, |cx| {
        count_commands(&carrier, "EXPIRE") >= 1
            && state.read_with(cx, |state, _| {
                state.value().is_some_and(|v| v.status == RedisValueStatus::Idle)
            })
    });

    let events = take_events(&log);
    let expected_notice = cx.update(|cx| i18n_status_bar(cx, "conn_master_changed"));
    assert!(
        events
            .iter()
            .any(|e| e == &format!("notice Warning: {expected_notice}")),
        "expected failover notice in {events:?}"
    );
    assert!(
        !events.iter().any(|e| e.starts_with("ErrorOccurred(")),
        "failover notice should replace raw error event: {events:?}"
    );

    state.update(cx, |state, cx| {
        state.update_key_ttl("user:1".into(), "120s".into(), cx);
    });
    wait_until(cx, |cx| {
        count_commands(&carrier, "EXPIRE") >= 2
            && state.read_with(cx, |state, _| {
                state.value().is_some_and(|v| v.status == RedisValueStatus::Idle)
            })
    });

    let infos_after = count_commands(&carrier, "INFO");
    assert!(
        infos_after > infos_before,
        "evicted client must reconnect and re-run INFO (before={infos_before}, after={infos_after})"
    );

    state.update(cx, |state, _| state.stop_sentinel_watch());
}

#[gpui::test]
fn failed_collection_write_rolls_back_optimistic_mutation_by_reloading_server_value(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["TYPE", "cart:1"], b"+hash\r\n".to_vec());
    carrier.on_command(&["HLEN", "cart:1"], b":2\r\n".to_vec());
    carrier.on_command(
        &["HSCAN", "cart:1"],
        resp_array(&[
            &resp_bulk(b"0"),
            &resp_array(&[
                &resp_bulk(b"sku-1"),
                &resp_bulk(b"2"),
                &resp_bulk(b"sku-2"),
                &resp_bulk(b"1"),
            ]),
        ]),
    );

    let _guard = register_test_server(test_server_config(None), carrier.clone());
    let server_id: SharedString = _guard.server_id().to_string().into();
    let state = cx.new(|_| ZedisServerState::default());
    state.update(cx, |state, cx| state.select(server_id, 0, cx));

    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.link.server_status == RedisServerStatus::Idle && !state.scanning() && state.features().probed
        })
    });

    state.update(cx, |state, cx| state.select_key("cart:1".into(), cx));
    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.value().is_some_and(|v| {
                v.status == RedisValueStatus::Idle && v.hash_value().is_some_and(|h| h.values().len() == 2)
            })
        })
    });

    let log = record_events(cx, &state);
    carrier.enqueue_reply(
        &["HDEL"],
        b"-OOM command not allowed when used memory > 'maxmemory'.\r\n".to_vec(),
    );

    state.update(cx, |state, cx| {
        state.remove_hash_value(KvElement::from_text("sku-1"), cx);
        assert_eq!(
            state.value().and_then(|v| v.hash_value()).map(|h| h.values().len()),
            Some(1),
            "optimistic update should remove field immediately before background write completes"
        );
    });

    wait_until(cx, |cx| {
        count_commands(&carrier, "HDEL") >= 1
            && state.read_with(cx, |state, _| {
                state.value().is_some_and(|v| {
                    v.status == RedisValueStatus::Idle && v.hash_value().is_some_and(|h| h.values().len() == 2)
                })
            })
    });

    let events = take_events(&log);
    assert_eq!(
        events.iter().filter(|e| e.starts_with("notice Error:")).count(),
        1,
        "failed collection write must report error once through settle_task: {events:?}"
    );
    assert!(events.iter().any(|e| e.starts_with("ErrorOccurred(")), "{events:?}");
}

#[gpui::test]
fn prefix_query_paginates_and_load_more_resumes_prefix_match_over_resp_carrier(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["DBSIZE"], b":500\r\n".to_vec());
    carrier.on_command(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"other:1")])]),
    );
    carrier.on_command(&["TYPE", "other:1"], b"+string\r\n".to_vec());
    carrier.on_command(&["TYPE", "user:1"], b"+string\r\n".to_vec());
    carrier.on_command(&["TYPE", "user:2"], b"+hash\r\n".to_vec());

    let _guard = register_test_server(test_server_config(None), carrier.clone());
    let server_id: SharedString = _guard.server_id().to_string().into();
    let state = cx.new(|_| ZedisServerState::default());
    state.update(cx, |state, cx| state.select(server_id, 0, cx));

    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.link.server_status == RedisServerStatus::Idle && !state.scanning() && state.features().probed
        })
    });

    let scans_before = count_commands(&carrier, "SCAN");
    carrier.enqueue_reply(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"1"), &resp_array(&[&resp_bulk(b"user:1")])]),
    );
    for cursor in 2..=15 {
        let next = cursor.to_string();
        carrier.enqueue_reply(&["SCAN"], resp_array(&[&resp_bulk(next.as_bytes()), &resp_array(&[])]));
    }

    state.update(cx, |state, cx| {
        state.set_query_mode(QueryMode::Prefix, cx);
        state.handle_filter("user:".into(), false, cx);
    });

    wait_until(cx, |cx| {
        count_commands(&carrier, "SCAN") == scans_before + 15 && state.read_with(cx, |state, _| !state.scanning())
    });

    state.read_with(cx, |state, _| {
        assert!(!state.scan_completed(), "cap reached with open cursor 15");
        assert!(!state.keys().contains_key("other:1"));
        assert_eq!(state.keys().get("user:1"), Some(&KeyType::String));
        assert!(!state.folder_scan_snapshot().has_scanning());
    });

    // Resume via top-level "Load more": must send SCAN 15 MATCH user:* ...
    carrier.enqueue_reply(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"user:2")])]),
    );
    state.update(cx, |state, cx| state.scan_next(cx));

    wait_until(cx, |cx| {
        count_commands(&carrier, "SCAN") == scans_before + 16
            && state.read_with(cx, |state, _| !state.scanning() && state.scan_completed())
    });

    state.read_with(cx, |state, _| {
        assert_eq!(state.keys().get("user:1"), Some(&KeyType::String));
        assert_eq!(state.keys().get("user:2"), Some(&KeyType::Hash));
    });

    let scan_cmds: Vec<Vec<String>> = carrier
        .recorded_commands()
        .into_iter()
        .filter(|args| args.first().map(String::as_str) == Some("SCAN"))
        .skip(scans_before)
        .collect();
    assert_eq!(scan_cmds.len(), 16, "15 initial capped pages + 1 Load more page");
    for (idx, cmd) in scan_cmds.iter().enumerate() {
        let match_pos = cmd
            .windows(2)
            .position(|pair| pair[0].eq_ignore_ascii_case("MATCH") && pair[1] == "user:*");
        assert!(match_pos.is_some(), "page {idx} must send MATCH user:*: {cmd:?}");
    }
    assert_eq!(scan_cmds[15].get(1).map(String::as_str), Some("15"));
}

#[gpui::test]
fn opening_an_expired_key_keeps_its_row_and_known_type_in_key_tree(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["DBSIZE"], b":1\r\n".to_vec());
    carrier.on_command(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"ephemeral:1")])]),
    );
    carrier.on_command(&["TYPE", "ephemeral:1"], b"+hash\r\n".to_vec());

    let _guard = register_test_server(test_server_config(None), carrier.clone());
    let server_id: SharedString = _guard.server_id().to_string().into();
    let state = cx.new(|_| ZedisServerState::default());
    state.update(cx, |state, cx| state.select(server_id, 0, cx));

    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.link.server_status == RedisServerStatus::Idle && !state.scanning() && state.features().probed
        })
    });

    state.read_with(cx, |state, _| {
        assert_eq!(state.keys().get("ephemeral:1"), Some(&KeyType::Hash));
    });

    carrier.enqueue_reply(&["TYPE", "ephemeral:1"], b"+none\r\n".to_vec());
    carrier.enqueue_reply(&["TTL", "ephemeral:1"], b":-2\r\n".to_vec());

    state.update(cx, |state, cx| state.select_key("ephemeral:1".into(), cx));

    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| state.value().is_some_and(|v| v.is_expired()))
    });

    state.read_with(cx, |state, _| {
        assert_eq!(
            state.keys().get("ephemeral:1"),
            Some(&KeyType::Hash),
            "expired key retains both its tree row and known Hash type"
        );
    });
}

fn stream_entry_resp(id: &str, field: &str, value: &str) -> Vec<u8> {
    resp_array(&[
        &resp_bulk(id.as_bytes()),
        &resp_array(&[&resp_bulk(field.as_bytes()), &resp_bulk(value.as_bytes())]),
    ])
}

#[gpui::test]
fn failed_stream_delete_rolls_back_optimistic_removal_and_guards_epoch(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["TYPE", "stream:1"], b"+stream\r\n".to_vec());
    carrier.on_command(&["XLEN", "stream:1"], b":2\r\n".to_vec());
    let e2 = stream_entry_resp("2-0", "ev", "two");
    let e1 = stream_entry_resp("1-0", "ev", "one");
    carrier.on_command(&["XREVRANGE", "stream:1"], resp_array(&[&e2, &e1]));
    carrier.on_command(&["TYPE", "other:str"], b"+string\r\n".to_vec());
    carrier.on_command(&["GET", "other:str"], resp_bulk(b"hello"));

    let _guard = register_test_server(test_server_config(None), carrier.clone());
    let server_id: SharedString = _guard.server_id().to_string().into();
    let state = cx.new(|_| ZedisServerState::default());
    state.update(cx, |state, cx| state.select(server_id, 0, cx));

    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.link.server_status == RedisServerStatus::Idle && !state.scanning() && state.features().probed
        })
    });

    state.update(cx, |state, cx| state.select_key("stream:1".into(), cx));
    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.value().is_some_and(|v| {
                v.status == RedisValueStatus::Idle && v.stream_value().is_some_and(|s| s.values().len() == 2)
            })
        })
    });

    let log = record_events(cx, &state);
    carrier.enqueue_reply(
        &["XDEL"],
        b"-OOM command not allowed when used memory > 'maxmemory'.\r\n".to_vec(),
    );

    state.update(cx, |state, cx| {
        state.remove_stream_value("2-0".into(), cx);
        assert_eq!(
            state.value().and_then(|v| v.stream_value()).map(|s| s.values().len()),
            Some(1),
            "optimistic removal should hide deleted stream entry before server replies"
        );
    });

    wait_until(cx, |cx| {
        count_commands(&carrier, "XDEL") >= 1
            && state.read_with(cx, |state, _| {
                state.value().is_some_and(|v| {
                    v.status == RedisValueStatus::Idle && v.stream_value().is_some_and(|s| s.values().len() == 2)
                })
            })
    });

    let events = take_events(&log);
    assert_eq!(
        events.iter().filter(|e| e.starts_with("notice Error:")).count(),
        1,
        "stream failure must notify once and reload: {events:?}"
    );

    // Switching keys immediately after starting a stream XDEL advances value_epoch so
    // the stale failure callback never reloads stream:1 over other:str.
    carrier.enqueue_reply(&["XDEL"], b"-ERR late failure\r\n".to_vec());
    let xdel_before = count_commands(&carrier, "XDEL");
    state.update(cx, |state, cx| {
        state.remove_stream_value("1-0".into(), cx);
        state.select_key("other:str".into(), cx);
    });

    wait_until(cx, |cx| {
        count_commands(&carrier, "XDEL") > xdel_before
            && state.read_with(cx, |state, _| {
                state.key().as_deref() == Some("other:str")
                    && state.value().is_some_and(|v| {
                        v.status == RedisValueStatus::Idle
                            && v.bytes_value().is_some_and(|b| b.bytes.as_ref() == b"hello")
                    })
            })
    });
}

#[gpui::test]
fn list_load_more_marks_done_when_server_shrinks_below_initial_llen(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["TYPE", "list:shrink"], b"+list\r\n".to_vec());
    carrier.on_command(&["LLEN", "list:shrink"], b":150\r\n".to_vec());

    let page1_items: Vec<Vec<u8>> = (0..100).map(|i| resp_bulk(format!("item-{i}").as_bytes())).collect();
    let page1_refs: Vec<&[u8]> = page1_items.iter().map(Vec::as_slice).collect();
    carrier.enqueue_reply(&["LRANGE"], resp_array(&page1_refs));

    let page2_items: Vec<Vec<u8>> = vec![resp_bulk(b"item-100"), resp_bulk(b"item-101")];
    let page2_refs: Vec<&[u8]> = page2_items.iter().map(Vec::as_slice).collect();
    carrier.enqueue_reply(&["LRANGE"], resp_array(&page2_refs));

    let _guard = register_test_server(test_server_config(None), carrier.clone());
    let server_id: SharedString = _guard.server_id().to_string().into();
    let state = cx.new(|_| ZedisServerState::default());
    state.update(cx, |state, cx| state.select(server_id, 0, cx));

    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.link.server_status == RedisServerStatus::Idle && !state.scanning() && state.features().probed
        })
    });

    state.update(cx, |state, cx| state.select_key("list:shrink".into(), cx));
    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.value().is_some_and(|v| {
                v.status == RedisValueStatus::Idle && v.list_value().is_some_and(|l| l.values().len() == 100)
            })
        })
    });

    state.read_with(cx, |state, _| {
        let list = state.value().and_then(|v| v.list_value()).expect("list loaded");
        assert!(!list.is_done(), "full first page with LLEN=150 stays open");
        assert_eq!(list.size(), 150);
    });

    state.update(cx, |state, cx| state.load_more_list_value(cx));
    wait_until(cx, |cx| {
        count_commands(&carrier, "LRANGE") >= 2
            && state.read_with(cx, |state, _| {
                state.value().is_some_and(|v| {
                    v.status == RedisValueStatus::Idle && v.list_value().is_some_and(|l| l.values().len() == 102)
                })
            })
    });

    state.read_with(cx, |state, _| {
        let list = state.value().and_then(|v| v.list_value()).expect("list loaded");
        assert!(list.is_done(), "short follow-up LRANGE page must mark List done");
    });
}

#[gpui::test]
fn folder_scan_isolated_from_root_scan_and_prefix_refresh_reloads_expanded_folders(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["DBSIZE"], b":500\r\n".to_vec());
    carrier.on_command(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"user:1")])]),
    );
    carrier.on_command(&["TYPE", "user:1"], b"+string\r\n".to_vec());
    carrier.on_command(&["TYPE", "user:active:1"], b"+hash\r\n".to_vec());

    let _guard = register_test_server(test_server_config(None), carrier.clone());
    let server_id: SharedString = _guard.server_id().to_string().into();
    let state = cx.new(|_| ZedisServerState::default());
    state.update(cx, |state, cx| state.select(server_id, 0, cx));

    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.link.server_status == RedisServerStatus::Idle && !state.scanning() && state.features().probed
        })
    });

    // Switch to Prefix mode and keep scan partial (15 pages with open cursor 15).
    for cursor in 1..=15 {
        let next = cursor.to_string();
        let keys = if cursor == 1 {
            resp_array(&[&resp_bulk(b"user:1")])
        } else {
            resp_array(&[])
        };
        carrier.enqueue_reply(&["SCAN"], resp_array(&[&resp_bulk(next.as_bytes()), &keys]));
    }
    state.update(cx, |state, cx| {
        state.set_query_mode(QueryMode::Prefix, cx);
        state.handle_filter("user:".into(), false, cx);
    });
    wait_until(cx, |cx| state.read_with(cx, |state, _| !state.scanning()));

    // Expanding/scanning a folder must emit KeysListed + KeyTreeUpdated (not KeyScanStarted/Finished).
    let log = record_events(cx, &state);
    carrier.enqueue_reply(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"user:active:1")])]),
    );
    state.update(cx, |state, cx| state.scan_folder("user:active".into(), cx));
    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| !state.folder_scan_snapshot().has_scanning())
    });

    let folder_events = take_events(&log);
    assert!(
        !folder_events
            .iter()
            .any(|e| e == "KeyScanStarted" || e == "KeyScanFinished"),
        "folder scan must not emit root scan lifecycle events: {folder_events:?}"
    );
    assert!(folder_events.iter().any(|e| e == "KeysListed"), "{folder_events:?}");
    assert!(folder_events.iter().any(|e| e == "KeyTreeUpdated"), "{folder_events:?}");
    state.read_with(cx, |state, _| {
        assert!(state.folder_scan_snapshot().is_folder_fully_loaded("user:active"));
    });

    // Prefix-mode refresh (`⌘R`) must retain and reload expanded lazy folders.
    let expanded: AHashSet<SharedString> = ["user".into(), "user:active".into()].into_iter().collect();
    for cursor in 1..=15 {
        let next = cursor.to_string();
        carrier.enqueue_reply(&["SCAN"], resp_array(&[&resp_bulk(next.as_bytes()), &resp_array(&[])]));
    }
    state.update(cx, |state, cx| {
        state.handle_filter("user:".into(), true, cx);
    });
    wait_until(cx, |cx| state.read_with(cx, |state, _| !state.scanning()));

    let scans_before_reload = count_commands(&carrier, "SCAN");
    carrier.enqueue_reply(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"user:active:1")])]),
    );
    state.update(cx, |state, cx| state.reload_expanded_folders(&expanded, cx));
    wait_until(cx, |cx| {
        count_commands(&carrier, "SCAN") == scans_before_reload + 1
            && state.read_with(cx, |state, _| !state.folder_scan_snapshot().has_scanning())
    });
    let reload_cmds: Vec<Vec<String>> = carrier
        .recorded_commands()
        .into_iter()
        .filter(|args| args.first().map(String::as_str) == Some("SCAN"))
        .skip(scans_before_reload)
        .collect();
    assert_eq!(reload_cmds.len(), 1);
    assert!(
        reload_cmds[0]
            .windows(2)
            .any(|pair| pair[0].eq_ignore_ascii_case("MATCH") && pair[1] == "user:active:*"),
        "expected folder reload SCAN MATCH user:active:*: {reload_cmds:?}"
    );
}

#[gpui::test]
fn select_with_blocked_scan_clears_scanning_without_issuing_scan(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["DBSIZE"], b":10\r\n".to_vec());
    carrier.on_command(&["SCAN"], b"-ERR unknown command 'SCAN'\r\n".to_vec());

    let guard = register_test_server(test_server_config(None), carrier.clone());
    let server_id: SharedString = guard.server_id().to_string().into();

    // Pre-mark SCAN as blocked for this server (simulating a cached probed server).
    let state = cx.new(|_| ZedisServerState::new_for_test(server_id.as_str()));
    let unknown_scan = Error::Connection {
        source: ConnectionError::server_reply("ERR", "unknown command 'SCAN'"),
    };
    state.update(cx, |state, cx| {
        assert!(state.note_command_error(&unknown_scan, cx));
    });
    assert_eq!(
        get_server_features(server_id.as_str()).status(ServerCommand::Scan),
        CommandStatus::Missing
    );

    let scans_before = count_commands(&carrier, "SCAN");
    state.update(cx, |state, cx| state.select(server_id.clone(), 0, cx));
    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| state.link.server_status == RedisServerStatus::Idle)
    });

    state.read_with(cx, |state, _| {
        assert!(!state.scanning(), "blocked SCAN must abort root scan flag on select");
        assert!(state.command_block(ServerCommand::Scan).is_some());
    });
    assert_eq!(
        count_commands(&carrier, "SCAN"),
        scans_before,
        "select must not issue SCAN when SCAN is blocked"
    );
    invalidate_server_features(server_id.as_str());
}

#[gpui::test]
fn filtered_stream_load_more_does_not_auto_continue(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["TYPE", "stream:filtered"], b"+stream\r\n".to_vec());
    carrier.on_command(&["XLEN", "stream:filtered"], b":500\r\n".to_vec());

    let page_reply = |start: usize| {
        let entries: Vec<Vec<u8>> = (start..start + 100)
            .map(|i| {
                let id = format!("{i}-0");
                let val = format!("row-{i}");
                resp_array(&[
                    &resp_bulk(id.as_bytes()),
                    &resp_array(&[&resp_bulk(b"v"), &resp_bulk(val.as_bytes())]),
                ])
            })
            .collect();
        let refs: Vec<&[u8]> = entries.iter().map(Vec::as_slice).collect();
        resp_array(&refs)
    };
    carrier.enqueue_reply(&["XREVRANGE"], page_reply(1));
    carrier.enqueue_reply(&["XREVRANGE"], page_reply(101));
    carrier.enqueue_reply(&["XREVRANGE"], page_reply(201));

    let _guard = register_test_server(test_server_config(None), carrier.clone());
    let server_id: SharedString = _guard.server_id().to_string().into();
    let state = cx.new(|_| ZedisServerState::default());
    state.update(cx, |state, cx| state.select(server_id, 0, cx));

    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.link.server_status == RedisServerStatus::Idle && !state.scanning() && state.features().probed
        })
    });

    state.update(cx, |state, cx| state.select_key("stream:filtered".into(), cx));
    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.value().is_some_and(|v| {
                v.status == RedisValueStatus::Idle && v.stream_value().is_some_and(|s| s.values().len() == 100)
            })
        })
    });

    state.update(cx, |state, cx| {
        assert!(state.filter_stream_value("no-such-match".into(), cx));
        assert!(state.load_more_stream_value(cx));
    });

    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.value().is_some_and(|v| {
                v.status == RedisValueStatus::Idle && v.stream_value().is_some_and(|s| s.values().len() == 200)
            })
        })
    });

    assert_eq!(
        count_commands(&carrier, "XREVRANGE"),
        2,
        "client-filtered stream load_more must fetch exactly one page without auto-continuing"
    );
    state.read_with(cx, |state, _| {
        let s = state.value().and_then(|v| v.stream_value()).expect("stream");
        assert_eq!(s.page.visible_len(), 0);
        assert!(!s.is_done());
    });
}

#[gpui::test]
fn hash_keyword_filter_preserves_expiring_only(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let carrier = ScriptedRespCarrier::standalone("7.4.0");
    carrier.on_command(&["TYPE", "hash:exp"], b"+hash\r\n".to_vec());
    carrier.on_command(&["HLEN", "hash:exp"], b":3\r\n".to_vec());

    // Initial HSCAN + HTTL
    carrier.enqueue_reply(
        &["HSCAN"],
        resp_array(&[
            &resp_bulk(b"0"),
            &resp_array(&[
                &resp_bulk(b"f1"),
                &resp_bulk(b"v1"),
                &resp_bulk(b"f2"),
                &resp_bulk(b"v2"),
                &resp_bulk(b"other"),
                &resp_bulk(b"v3"),
            ]),
        ]),
    );
    carrier.enqueue_reply(&["HTTL"], resp_array(&[b":60\r\n", b":-1\r\n", b":120\r\n"]));

    // Filtered HSCAN + HTTL
    carrier.enqueue_reply(
        &["HSCAN"],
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
    carrier.enqueue_reply(&["HTTL"], resp_array(&[b":60\r\n", b":-1\r\n"]));

    let _guard = register_test_server(test_server_config(None), carrier.clone());
    let server_id: SharedString = _guard.server_id().to_string().into();
    let state = cx.new(|_| ZedisServerState::default());
    state.update(cx, |state, cx| state.select(server_id, 0, cx));

    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.link.server_status == RedisServerStatus::Idle && !state.scanning() && state.features().probed
        })
    });

    state.update(cx, |state, cx| state.select_key("hash:exp".into(), cx));
    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.value().is_some_and(|v| {
                v.status == RedisValueStatus::Idle && v.hash_value().is_some_and(|h| h.values().len() == 3)
            })
        })
    });

    state.update(cx, |state, cx| {
        state.toggle_hash_expiring_only(cx);
        assert!(state.hash_expiring_only());
        assert!(state.filter_hash_value("f".into(), cx));
    });

    wait_until(cx, |cx| {
        count_commands(&carrier, "HSCAN") >= 2
            && state.read_with(cx, |state, _| {
                state.value().is_some_and(|v| {
                    v.status == RedisValueStatus::Idle && v.hash_value().is_some_and(|h| h.values().len() == 2)
                })
            })
    });

    state.read_with(cx, |state, _| {
        let hash = state.value().and_then(|v| v.hash_value()).expect("hash");
        assert!(hash.expiring_only);
        assert!(hash.page.is_client_filtered());
        assert_eq!(hash.page.loaded_len(), 2);
        assert_eq!(hash.page.visible_len(), 1);
        assert_eq!(hash.page.visible_row(0).map(|(f, _)| f.text().as_ref()), Some("f1"));
    });
}

#[gpui::test]
fn zset_range_pagination_advances_past_concurrent_head_inserts(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let zrange_reply = |start: usize, count: usize| {
        let mut items: Vec<Vec<u8>> = Vec::with_capacity(count * 2);
        for i in start..start + count {
            items.push(resp_bulk(format!("m{i}").as_bytes()));
            items.push(resp_bulk(format!("{i}").as_bytes()));
        }
        let refs: Vec<&[u8]> = items.iter().map(Vec::as_slice).collect();
        resp_array(&refs)
    };

    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["TYPE", "zset:head"], b"+zset\r\n".to_vec());
    carrier.on_command(&["ZCARD", "zset:head"], b":200\r\n".to_vec());
    // Page 1 (0..99): m0..m99
    carrier.enqueue_reply(&["ZRANGE"], zrange_reply(0, 100));
    // Page 2 (100..199): 100 concurrent head inserts shifted m0..m99 into 100..199 (all duplicates!)
    carrier.enqueue_reply(&["ZRANGE"], zrange_reply(0, 100));
    // Page 3 (200..299): m100..m149 (short page -> done)
    carrier.enqueue_reply(&["ZRANGE"], zrange_reply(100, 50));

    let _guard = register_test_server(test_server_config(None), carrier.clone());
    let server_id: SharedString = _guard.server_id().to_string().into();
    let state = cx.new(|_| ZedisServerState::default());
    state.update(cx, |state, cx| state.select(server_id, 0, cx));

    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.link.server_status == RedisServerStatus::Idle && !state.scanning() && state.features().probed
        })
    });

    state.update(cx, |state, cx| state.select_key("zset:head".into(), cx));
    wait_until(cx, |cx| {
        state.read_with(cx, |state, _| {
            state.value().is_some_and(|v| {
                v.status == RedisValueStatus::Idle && v.zset_value().is_some_and(|z| z.values().len() == 100)
            })
        })
    });

    // Page 2 returns 100 duplicates: offset must still advance from 100 to 200.
    state.update(cx, |state, cx| {
        assert!(state.load_more_zset_value(cx));
    });
    wait_until(cx, |cx| {
        count_commands(&carrier, "ZRANGE") >= 2
            && state.read_with(cx, |state, _| {
                state.value().is_some_and(|v| v.status == RedisValueStatus::Idle)
            })
    });
    state.read_with(cx, |state, _| {
        let zset = state.value().and_then(|v| v.zset_value()).expect("zset");
        assert_eq!(zset.values().len(), 100);
        assert_eq!(zset.page.range_offset(), 200);
        assert!(!zset.is_done());
    });

    // Page 3 must query ZRANGE 200 299 (not stall at 100) and finish on short page.
    state.update(cx, |state, cx| {
        assert!(state.load_more_zset_value(cx));
    });
    wait_until(cx, |cx| {
        count_commands(&carrier, "ZRANGE") >= 3
            && state.read_with(cx, |state, _| {
                state.value().is_some_and(|v| {
                    v.status == RedisValueStatus::Idle && v.zset_value().is_some_and(|z| z.values().len() == 150)
                })
            })
    });

    let zrange_cmds: Vec<Vec<String>> = carrier
        .recorded_commands()
        .into_iter()
        .filter(|args| args.first().map(String::as_str) == Some("ZRANGE"))
        .collect();
    assert_eq!(zrange_cmds[1][2..4], ["100", "199"]);
    assert_eq!(zrange_cmds[2][2..4], ["200", "299"]);
    state.read_with(cx, |state, _| {
        let zset = state.value().and_then(|v| v.zset_value()).expect("zset");
        assert!(zset.is_done());
        assert_eq!(zset.page.range_offset(), 250);
    });
}

#[gpui::test]
fn offline_collection_ops_do_not_wedge_loading_or_wipe_data(cx: &mut TestAppContext) {
    init_ui(cx);
    let state = cx.new(|_| ZedisServerState::default());

    let no_pagination_events = |log: &EventLog| {
        take_events(log)
            .into_iter()
            .filter(|e| e.contains("Pagination"))
            .collect::<Vec<_>>()
    };

    let log = record_events(cx, &state);
    state.update(cx, |state, cx| {
        state.link.manually_offline = true;
        state.link.last_offline_notice = unix_ts();

        // Hash
        state.open.key = Some("h:1".into());
        state.open.value = Some(RedisValue {
            key_type: KeyType::Hash,
            data: Some(RedisValueData::Hash(Arc::new(RedisHashValue::from_loaded(
                vec![(KvElement::from_text("f"), KvElement::from_text("v"))],
                5,
                false,
            )))),
            ..Default::default()
        });
        assert!(!state.load_more_hash_value(cx));
        assert!(!state.filter_hash_value("k".into(), cx));
        let v = state.value().expect("hash value");
        assert_eq!(v.status, RedisValueStatus::Idle);
        assert_eq!(v.hash_value().map(|h| h.values().len()), Some(1));

        // Set
        state.open.key = Some("s:1".into());
        state.open.value = Some(RedisValue {
            key_type: KeyType::Set,
            data: Some(RedisValueData::Set(Arc::new(RedisSetValue::from_loaded(
                vec![KvElement::from_text("m1")],
                5,
                false,
            )))),
            ..Default::default()
        });
        assert!(!state.load_more_set_value(cx));
        assert!(!state.filter_set_value("k".into(), cx));
        let v = state.value().expect("set value");
        assert_eq!(v.status, RedisValueStatus::Idle);
        assert_eq!(v.set_value().map(|s| s.values().len()), Some(1));

        // ZSet
        state.open.key = Some("z:1".into());
        state.open.value = Some(RedisValue {
            key_type: KeyType::Zset,
            data: Some(RedisValueData::Zset(Arc::new(RedisZsetValue::from_loaded(
                vec![(KvElement::from_text("a"), 1.0)],
                5,
                false,
            )))),
            ..Default::default()
        });
        assert!(!state.load_more_zset_value(cx));
        assert!(!state.filter_zset_value("k".into(), cx));
        state.set_zset_sort_order(SortOrder::Desc, cx);
        state.filter_zset_by_score("1".into(), "10".into(), cx);
        let v = state.value().expect("zset value");
        assert_eq!(v.status, RedisValueStatus::Idle);
        let z = v.zset_value().expect("zset");
        assert_eq!(z.values().len(), 1);
        assert_eq!(z.sort_order, SortOrder::Asc);
        assert_eq!(z.score_range, None);

        // List
        state.open.key = Some("l:1".into());
        state.open.value = Some(RedisValue {
            key_type: KeyType::List,
            data: Some(RedisValueData::List(Arc::new(RedisListValue::from_loaded(
                vec![KvElement::from_text("x")],
                5,
                false,
            )))),
            ..Default::default()
        });
        assert!(!state.load_more_list_value(cx));
        let v = state.value().expect("list value");
        assert_eq!(v.status, RedisValueStatus::Idle);

        // Stream
        state.open.key = Some("st:1".into());
        state.open.value = Some(RedisValue {
            key_type: KeyType::Stream,
            data: Some(RedisValueData::Stream(Arc::new(RedisStreamValue::from_loaded(
                vec![("1-0".into(), vec![("f".into(), "v".into())])],
                5,
                false,
            )))),
            ..Default::default()
        });
        assert!(!state.load_more_stream_value(cx));
        state.reload_stream_value(true, cx);
        let v = state.value().expect("stream value");
        assert_eq!(v.status, RedisValueStatus::Idle);
        assert_eq!(v.stream_value().map(|s| s.values().len()), Some(1));
        assert!(!v.stream_value().expect("stream").reverse);
    });

    assert!(
        no_pagination_events(&log).is_empty(),
        "offline calls must not emit pagination events"
    );
}

#[gpui::test]
fn guarded_delex_protects_open_string_key_and_leaves_tree_and_other_types_plain_del(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let carrier = ScriptedRespCarrier::standalone("8.6.1");
    carrier.on_command(&["DBSIZE"], b":4\r\n".to_vec());
    carrier.on_command(
        &["SCAN"],
        resp_array(&[
            &resp_bulk(b"0"),
            &resp_array(&[
                &resp_bulk(b"str:match"),
                &resp_bulk(b"str:gone"),
                &resp_bulk(b"str:tree"),
                &resp_bulk(b"hash:1"),
            ]),
        ]),
    );
    for key in ["str:match", "str:gone", "str:tree"] {
        carrier.on_command(&["TYPE", key], b"+string\r\n".to_vec());
        carrier.on_command(&["TTL", key], b":-1\r\n".to_vec());
        carrier.on_command(&["STRLEN", key], b":5\r\n".to_vec());
    }
    carrier.on_command(&["TYPE", "hash:1"], b"+hash\r\n".to_vec());
    carrier.on_command(&["TTL", "hash:1"], b":-1\r\n".to_vec());
    carrier.on_command(&["HLEN", "hash:1"], b":1\r\n".to_vec());
    carrier.on_command(
        &["HSCAN", "hash:1"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"f"), &resp_bulk(b"v")])]),
    );
    carrier.on_command(&["GET", "str:match"], resp_bulk(b"hello"));
    carrier.on_command(&["GET", "str:gone"], resp_bulk(b"vanish"));
    let guard = register_test_server(test_server_config(None), carrier.clone());

    let state = cx.new(|_| ZedisServerState::default());
    let server_id: SharedString = guard.server_id().to_string().into();
    state.update(cx, |state, cx| state.select(server_id, 0, cx));
    wait_until(cx, |cx| {
        state.read_with(cx, |s, _| {
            s.link.server_status == RedisServerStatus::Idle && !s.scanning() && s.features().probed
        })
    });

    // 1. Open string match -> sends DELEX <key> IFDEQ <digest>, removes key.
    state.update(cx, |s, cx| s.select_key("str:match".into(), cx));
    wait_until(cx, |cx| {
        state.read_with(cx, |s, _| {
            s.value()
                .and_then(|v| v.bytes_value())
                .is_some_and(|b| b.bytes.as_ref() == b"hello")
        })
    });
    carrier.on_command(
        &["DELEX", "str:match", "IFDEQ", &zedis_core::value_digest(b"hello")],
        b":1\r\n".to_vec(),
    );
    state.update(cx, |s, cx| s.delete_select_key("str:match".into(), cx));
    wait_until(cx, |cx| state.read_with(cx, |s, _| s.keys().get("str:match").is_none()));
    assert_eq!(count_commands(&carrier, "DELEX"), 1);

    // 2. Open string already missing/expired when DELEX returns 0 -> removes cleanly without ValueDeleteConflict.
    let log = record_events(cx, &state);
    state.update(cx, |s, cx| s.select_key("str:gone".into(), cx));
    wait_until(cx, |cx| {
        state.read_with(cx, |s, _| {
            s.value()
                .and_then(|v| v.bytes_value())
                .is_some_and(|b| b.bytes.as_ref() == b"vanish")
        })
    });
    let _ = take_events(&log);
    carrier.on_command(
        &["DELEX", "str:gone", "IFDEQ", &zedis_core::value_digest(b"vanish")],
        b":0\r\n".to_vec(),
    );
    carrier.on_command(&["TYPE", "str:gone"], b"+none\r\n".to_vec());
    carrier.on_command(&["TTL", "str:gone"], b":-2\r\n".to_vec());
    state.update(cx, |s, cx| s.delete_select_key("str:gone".into(), cx));
    wait_until(cx, |cx| state.read_with(cx, |s, _| s.keys().get("str:gone").is_none()));
    let events = take_events(&log);
    assert!(
        !events.iter().any(|e| e.contains("ValueDeleteConflict")),
        "missing key must not trigger conflict: {events:?}"
    );

    // 3. Tree delete (delete_key) on string key uses plain DEL, never DELEX.
    let delex_before = count_commands(&carrier, "DELEX");
    carrier.on_command(&["DEL", "str:tree"], b":1\r\n".to_vec());
    state.update(cx, |s, cx| s.delete_key("str:tree".into(), cx));
    wait_until(cx, |cx| state.read_with(cx, |s, _| s.keys().get("str:tree").is_none()));
    assert_eq!(count_commands(&carrier, "DELEX"), delex_before);
    assert!(count_commands(&carrier, "DEL") >= 1);

    // 4. Open hash key delete_select_key uses plain DEL, never DELEX.
    state.update(cx, |s, cx| s.select_key("hash:1".into(), cx));
    wait_until(cx, |cx| {
        state.read_with(cx, |s, _| s.value().and_then(|v| v.hash_value()).is_some())
    });
    carrier.on_command(&["DEL", "hash:1"], b":1\r\n".to_vec());
    state.update(cx, |s, cx| s.delete_select_key("hash:1".into(), cx));
    wait_until(cx, |cx| state.read_with(cx, |s, _| s.keys().get("hash:1").is_none()));
    assert_eq!(count_commands(&carrier, "DELEX"), delex_before);
}

#[gpui::test]
fn update_key_ttl_accepts_minus_one_and_persist_case_insensitively(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.executor().allow_parking();

    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["PERSIST", "session:1"], b":1\r\n".to_vec());
    let guard = register_test_server(test_server_config(None), carrier.clone());

    let state = cx.new(|_| ZedisServerState::default());
    let server_id: SharedString = guard.server_id().to_string().into();
    state.update(cx, |state, cx| state.select(server_id, 0, cx));
    wait_until(cx, |cx| {
        state.read_with(cx, |s, _| {
            s.link.server_status == RedisServerStatus::Idle && !s.scanning()
        })
    });
    state.update(cx, |s, cx| s.select_key("session:1".into(), cx));
    cx.run_until_parked();
    state.update(cx, |s, _| {
        s.show_value_for_test(RedisValue {
            key_type: KeyType::String,
            expire_at: Some(unix_ts() + 600),
            ..Default::default()
        });
    });

    for input in ["-1", " PERSIST "] {
        let before = count_commands(&carrier, "PERSIST");
        state.update(cx, |s, cx| s.update_key_ttl("session:1".into(), input.into(), cx));
        wait_until(cx, |cx| {
            count_commands(&carrier, "PERSIST") == before + 1
                && state.read_with(cx, |s, _| s.value().is_some_and(|v| v.status == RedisValueStatus::Idle))
        });
        assert_eq!(count_commands(&carrier, "EXPIRE"), 0);
        assert_eq!(
            state.read_with(cx, |s, _| s.value().and_then(|v| v.expire_at)),
            Some(-1)
        );
    }
}
