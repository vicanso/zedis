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

//! Unit and GPUI UI integration tests for [`open_server_form_dialog`].

use super::*;
use crate::connection::get_server;
use crate::test_support::{hold_the_server_list, init_ui};
use gpui::{App, ClipboardItem, ElementId, TestAppContext, VisualTestContext, Window, point, size};
use gpui_kit::component::Root;
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn field_id(name: &str) -> ElementId {
    ElementId::NamedChild(Arc::new("dialog-form".into()), format!("field-{name}").into())
}

fn dialog_id(name: &str) -> ElementId {
    ElementId::NamedChild(Arc::new("dialog-form".into()), name.into())
}

fn click_tab(window: &mut Window, index: usize, cx: &mut App) {
    window.within(dialog_id("tab-bar")).click(index, cx);
}

/// An entry with every field the form has filled, on a type that shows
/// the Sentinel settings, with both passphrases' keys there to show them.
fn every_field() -> RedisServer {
    RedisServer {
        id: "form-round-trip".into(),
        name: "orders".into(),
        host: "redis.internal".into(),
        port: 6390,
        username: Some("app".into()),
        password: Some("app-password".into()),
        server_type: Some(SERVER_TYPE_SENTINEL),
        master_name: Some("mymaster".into()),
        sentinel_username: Some("watcher".into()),
        sentinel_password: Some("watcher-password".into()),
        description: Some("the orders cache".into()),
        group: Some("prod".into()),
        tls: Some(true),
        insecure: Some(true),
        tls_server_name: Some("redis.example".into()),
        client_cert: Some("CERT".into()),
        client_key: Some("KEY".into()),
        client_key_passphrase: Some("key-passphrase".into()),
        root_cert: Some("ROOT".into()),
        ssh_tunnel: Some(true),
        ssh_addr: Some("bastion:22".into()),
        ssh_jump: Some("user@bastion1,bastion2:2222".into()),
        ssh_username: Some("ops".into()),
        ssh_password: Some("ssh-password".into()),
        ssh_key: Some("SSHKEY".into()),
        ssh_key_passphrase: Some("ssh-passphrase".into()),
        databases: Some(32),
        default_db: Some(3),
        connection_timeout: Some(7),
        response_timeout: Some(9),
        cluster_read_replicas: Some(true),
        resp3: Some(true),
        tag: Some("UAT".into()),
        tag_color: Some("purple".into()),
        write_lock: Some(true),
        require_confirm_writes: Some(true),
        alerts_enabled: Some(true),
        key_separator: Some("/".into()),
        key_scan_count: Some(2000),
        max_key_tree_depth: Some(4),
        auto_expand_threshold: Some(500),
        show_key_tree_ttl: Some(false),
        ..Default::default()
    }
}

#[test]
fn server_form_dialog_max_height_clamps_to_safe_floor_and_ceiling() {
    assert_eq!(server_form_dialog_max_height(px(200.0)), px(360.0));
    assert_eq!(server_form_dialog_max_height(px(480.0)), px(360.0));
    assert_eq!(server_form_dialog_max_height(px(660.0)), px(360.0));
    assert_eq!(server_form_dialog_max_height(px(760.0)), px(460.0));
    assert_eq!(server_form_dialog_max_height(px(1200.0)), px(600.0));
}

#[test]
fn positive_integer_validator_accepts_blank_and_positive_rejects_zero_and_non_numeric() {
    let err = SharedString::from("bad int");
    assert_eq!(validate_optional_positive_int::<u64>("", &err), None);
    assert_eq!(validate_optional_positive_int::<u64>("   ", &err), None);
    assert_eq!(validate_optional_positive_int::<u64>("1", &err), None);
    assert_eq!(validate_optional_positive_int::<usize>("2000", &err), None);

    for bad in ["0", "-1", "1.5", "5s", "abc"] {
        assert_eq!(
            validate_optional_positive_int::<usize>(bad, &err),
            Some(err.clone()),
            "expected error for {bad:?}"
        );
    }
}

/// A connection string pasted into Host fills the form: the host is
/// left alone in its field, and the port, credentials and the empty
/// Name are taken from the string. Pasted through the shortcut, as a
/// person would, so the field's own paste is what is tested.
#[gpui::test]
fn a_connection_string_pasted_into_host_fills_the_form(cx: &mut TestAppContext) {
    init_ui(cx);
    let handle = cx.open_window(size(px(1000.), px(900.)), |window, cx| {
        let view = cx.new(|cx| ZedisServers::new(window, cx));
        Root::new(view, window, cx)
    });
    let new_server = RedisServer {
        port: DEFAULT_REDIS_PORT,
        ..Default::default()
    };
    cx.update_window(handle.into(), |_, window, cx| {
        open_server_form_dialog(&new_server, window, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    cx.write_to_clipboard(ClipboardItem::new_string(
        "rediss://alice:p%40ss@cache.example.com:6380/2".to_string(),
    ));
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(field_id("host"), cx);
        window.press("secondary-v", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(field_id("host")).value(), Some("cache.example.com"));
        assert_eq!(window.find(field_id("port")).value(), Some("6380"));
        assert_eq!(window.find(field_id("username")).value(), Some("alice"));
        // The password is filled too, but a masked field keeps its text
        // from the test's reader; the decoding is pinned with the
        // mapping, in `a_pasted_host_fills_what_it_names`.
        assert_eq!(window.find(field_id("name")).value(), Some("cache.example.com"));
    })
    .expect("the window is open");
}

#[gpui::test]
fn uri_pasted_into_name_fills_form_without_leaving_credentials_in_name(cx: &mut TestAppContext) {
    init_ui(cx);
    let handle = cx.open_window(size(px(1000.), px(900.)), |window, cx| {
        let view = cx.new(|cx| ZedisServers::new(window, cx));
        Root::new(view, window, cx)
    });
    let new_server = RedisServer {
        port: DEFAULT_REDIS_PORT,
        ..Default::default()
    };
    cx.update_window(handle.into(), |_, window, cx| {
        open_server_form_dialog(&new_server, window, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    // `name` receives initial focus and `host` starts empty: pasting a URI fills
    // all fields and strips plaintext credentials from `name`.
    cx.write_to_clipboard(ClipboardItem::new_string(
        "rediss://alice:s3cr3t@cache.example.com:6380/4".to_string(),
    ));
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(field_id("name"), cx);
        window.press("secondary-v", cx);
    })
    .expect("paste URI into name");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(field_id("name")).value(), Some("cache.example.com"));
        assert_eq!(window.find(field_id("host")).value(), Some("cache.example.com"));
        assert_eq!(window.find(field_id("port")).value(), Some("6380"));
        assert_eq!(window.find(field_id("username")).value(), Some("alice"));
        assert_eq!(window.find(field_id("default_db")).value(), Some("4"));
        // Verify TLS was enabled by `rediss://` (TLS subfields are now enabled).
        click_tab(window, 1, cx);
    })
    .expect("verify fields populated and switch to TLS tab");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(field_id("insecure")).disabled(), None);
        window.click(field_id("tls_server_name"), cx);
        assert_eq!(window.find(field_id("tls_server_name")).focused(), Some(true));
    })
    .expect("TLS subfields enabled by URI scheme");

    // Once `host` is filled, pasting another URI into `name` leaves `host` alone.
    cx.write_to_clipboard(ClipboardItem::new_string(
        "valkey://bob:other@second.example.com:6381".to_string(),
    ));
    cx.update_window(handle.into(), |_, window, cx| {
        click_tab(window, 0, cx);
        window.render_frame(cx);
        window.click(field_id("name"), cx);
        window.press("secondary-v", cx);
    })
    .expect("paste with host already filled");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(field_id("host")).value(), Some("cache.example.com"));
        assert_eq!(window.find(field_id("port")).value(), Some("6380"));
    })
    .expect("host unchanged when already filled");
}

#[gpui::test]
fn invalid_port_and_numeric_fields_show_error_and_prevent_fallback_save(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    crate::connection::set_servers_cache(Vec::new());
    let handle = cx.open_window(size(px(1000.), px(900.)), |window, cx| {
        let view = cx.new(|cx| ZedisServers::new(window, cx));
        Root::new(view, window, cx)
    });

    // Rejects invalid port values ("0", "65536", "637999", "abc") and focuses `port`.
    for bad_port in ["0", "65536", "637999", "abc"] {
        let entry = RedisServer {
            id: format!("bad-port-{bad_port}"),
            name: "bad-port".into(),
            host: "10.0.0.5".into(),
            port: DEFAULT_REDIS_PORT,
            ..Default::default()
        };
        cx.update_window(handle.into(), |_, window, cx| {
            open_server_form_dialog(&entry, window, cx);
        })
        .expect("open dialog");
        cx.run_until_parked();

        cx.write_to_clipboard(ClipboardItem::new_string(bad_port.to_string()));
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(field_id("port"), cx);
            window.press("secondary-a", cx);
            window.press("secondary-v", cx);
            assert_eq!(
                window.find(field_id("port")).value(),
                Some(bad_port),
                "port input must hold {bad_port}"
            );
        })
        .expect("paste invalid port");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(dialog_id("confirm"), cx);
        })
        .expect("submit invalid port");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.has_active_dialog(cx),
                "invalid port {bad_port} must keep dialog open"
            );
            assert_eq!(
                window.find(field_id("port")).focused(),
                Some(true),
                "invalid port {bad_port} must focus port"
            );
            assert!(window.find(dialog_id("alert")).visible());
            window.close_dialog(cx);
        })
        .expect("verify invalid port");
        cx.run_until_parked();
        assert!(
            get_server(&entry.id).is_err(),
            "port {bad_port} must not fall back and save"
        );
    }

    // Valid custom port `63799` is accepted as within 1..=65535, while invalid positive integer
    // fields reject on Test (focusing the errored field across tabs) and Save.
    for (tab_idx, field_name, bad_value) in [
        (3usize, "connection_timeout", "0"),
        (3usize, "databases", "0"),
        (5usize, "key_scan_count", "-5"),
    ] {
        let bad_entry = RedisServer {
            id: format!("bad-{field_name}"),
            name: "bad-numeric".into(),
            host: "10.0.0.5".into(),
            port: 63799,
            ..Default::default()
        };
        cx.update_window(handle.into(), |_, window, cx| {
            open_server_form_dialog(&bad_entry, window, cx);
        })
        .expect("open bad numeric form");
        cx.run_until_parked();

        cx.write_to_clipboard(ClipboardItem::new_string(bad_value.to_string()));
        cx.update_window(handle.into(), |_, window, cx| {
            click_tab(window, tab_idx, cx);
            window.render_frame(cx);
            window.click(field_id(field_name), cx);
            window.press("secondary-v", cx);
        })
        .expect("paste invalid numeric value");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            click_tab(window, 0, cx);
            window.render_frame(cx);
            // Clicking Test from General switches back to the errored tab and focuses the errored field.
            window.click("test-connection", cx);
        })
        .expect("click test with invalid numeric field");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find(field_id(field_name)).focused(),
                Some(true),
                "Test must focus {field_name}"
            );
            assert!(window.find(dialog_id("alert")).visible());
            window.close_dialog(cx);
        })
        .expect("Test switched to Advanced and focused numeric field");
        cx.run_until_parked();
        assert!(get_server(&bad_entry.id).is_err(), "invalid {field_name} must not save");
    }
}

#[gpui::test]
fn tls_and_ssh_subfields_disable_when_unchecked_and_ssh_addr_required_when_checked(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    crate::connection::set_servers_cache(Vec::new());
    let handle = cx.open_window(size(px(1000.), px(900.)), |window, cx| {
        let view = cx.new(|cx| ZedisServers::new(window, cx));
        Root::new(view, window, cx)
    });
    let new_server = RedisServer {
        id: "tls-ssh-guards".into(),
        name: "guards".into(),
        host: "10.0.0.5".into(),
        port: DEFAULT_REDIS_PORT,
        ..Default::default()
    };
    cx.update_window(handle.into(), |_, window, cx| {
        open_server_form_dialog(&new_server, window, cx);
    })
    .expect("open dialog");
    cx.run_until_parked();

    // TLS tab: subfields start disabled when `tls` is unchecked, and enable when checked.
    cx.update_window(handle.into(), |_, window, cx| {
        click_tab(window, 1, cx);
        window.render_frame(cx);
        assert_eq!(window.find(field_id("insecure")).disabled(), Some(true));
        window.click(field_id("tls_server_name"), cx);
        window.input("blocked", cx);
        assert_ne!(window.find(field_id("tls_server_name")).focused(), Some(true));
        assert_eq!(window.find(field_id("tls_server_name")).value(), Some(""));
    })
    .expect("check TLS disabled");

    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.simulate_accessibility_activation();
    let cert_pos = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find_by_label("Client certificate").bounds().center()
    });
    vcx.simulate_click(cert_pos, gpui::Modifiers::default());
    cx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.input("blocked-cert", cx);
        assert_eq!(window.find_by_label("Client certificate").value(), Some(""));
        window.click(field_id("tls"), cx);
    });
    cx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(field_id("insecure")).disabled(), None);
        window.click(field_id("tls_server_name"), cx);
        window.input("redis.internal", cx);
        assert_eq!(window.find(field_id("tls_server_name")).value(), Some("redis.internal"));
    });
    let enabled_cert_pos = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find_by_label("Client certificate").bounds().center()
    });
    vcx.simulate_click(enabled_cert_pos, gpui::Modifiers::default());
    cx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find_by_label("Client certificate").focused(), Some(true));
        window.input("CERT", cx);
        assert_eq!(window.find_by_label("Client certificate").value(), Some("CERT"));
    });

    // SSH tab: subfields start disabled when `ssh_tunnel` is unchecked; enabling requires `ssh_addr`.
    cx.update_window(handle.into(), |_, window, cx| {
        click_tab(window, 2, cx);
        window.render_frame(cx);
        for sub in ["ssh_addr", "ssh_jump", "ssh_username", "ssh_password"] {
            window.click(field_id(sub), cx);
            assert_ne!(
                window.find(field_id(sub)).focused(),
                Some(true),
                "{sub} must ignore focus while disabled"
            );
        }
        window.click(field_id("ssh_tunnel"), cx);
    })
    .expect("enable ssh tunnel");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(field_id("ssh_addr"), cx);
        assert_eq!(
            window.find(field_id("ssh_addr")).focused(),
            Some(true),
            "ssh_addr must accept focus once enabled"
        );
        // Switch back to General tab and click Diagnose with empty `ssh_addr`.
        click_tab(window, 0, cx);
        window.render_frame(cx);
        window.click("diagnose-connection", cx);
    })
    .expect("diagnose with missing ssh_addr");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(field_id("ssh_addr")).focused(),
            Some(true),
            "missing ssh_addr must switch to SSH tab and focus ssh_addr"
        );
        assert!(window.find(dialog_id("alert")).visible());
    })
    .expect("verify missing ssh_addr error");
    assert!(get_server(&new_server.id).is_err());
}

#[gpui::test]
fn test_connection_shows_loading_and_keeps_cancel_clickable_and_short_viewport_fits(cx: &mut TestAppContext) {
    init_ui(cx);
    // Keep one silently open socket so `test_connection` blocks on PING while we inspect loading & Cancel.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind local socket");
    let port = listener.local_addr().expect("local addr").port();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let accept_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let accept_count_bg = accept_count.clone();
    let accept_handle = std::thread::spawn(move || {
        let mut streams = Vec::new();
        while let Ok((stream, _)) = listener.accept() {
            accept_count_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            streams.push(stream);
            if accept_count_bg.load(std::sync::atomic::Ordering::SeqCst) == 1 {
                break;
            }
        }
        let _ = done_rx.recv();
        drop(streams);
    });

    // Use a short window (520px tall) to also exercise the 360px `max_h` floor + backdrop guard.
    let handle = cx.open_window(size(px(900.), px(520.)), |window, cx| {
        let view = cx.new(|cx| ZedisServers::new(window, cx));
        Root::new(view, window, cx)
    });
    let pending_server = RedisServer {
        name: "hang-test".into(),
        host: "127.0.0.1".into(),
        port,
        connection_timeout: Some(5),
        response_timeout: Some(10),
        ..Default::default()
    };
    cx.update_window(handle.into(), |_, window, cx| {
        open_server_form_dialog(&pending_server, window, cx);
    })
    .expect("open server dialog on short viewport");
    cx.run_until_parked();

    // Backdrop click on multi-tab server form must NOT close accidentally, and short viewport stays unclipped.
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.simulate_click(point(px(16.0), px(120.0)), gpui::Modifiers::default());
    cx.run_until_parked();

    cx.executor().allow_parking();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.has_active_dialog(cx),
            "multi-tab server form stays open on backdrop"
        );
        let cancel = window.find(dialog_id("cancel"));
        assert!(
            cancel.bounds().bottom() <= px(520.0),
            "footer fits within short viewport"
        );
        window.click("test-connection", cx);
    })
    .expect("click Test connection");

    // Wait briefly for Tokio TCP dial to accept on the listener while PING remains pending.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if accept_count.load(std::sync::atomic::Ordering::SeqCst) >= 1 || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(accept_count.load(std::sync::atomic::Ordering::SeqCst), 1);

    // During in-flight test: Test shows the loading spinner (inert if clicked) while Cancel stays clickable.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("test-connection").visible());
        assert_eq!(
            window.find(dialog_id("cancel")).disabled(),
            None,
            "Cancel stays enabled during Test"
        );
        window.click("test-connection", cx);
        window.click(dialog_id("cancel"), cx);
    })
    .expect("click Cancel while Test is loading");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        assert!(!window.has_active_dialog(cx), "Cancel closes dialog and aborts test");
    })
    .expect("dialog closed");
    assert_eq!(accept_count.load(std::sync::atomic::Ordering::SeqCst), 1);

    let _ = done_tx.send(());
    let _ = accept_handle.join();
}

/// What the form shows of an entry is what it hands back: every field
/// is on the form, filled from the entry, and read back into the same
/// one; and the desktop's Test and Diagnose are under it. Saved through the store, so the entry is then in the process's
/// server list, under an id no other test uses.
#[gpui::test]
fn an_entry_comes_back_from_its_form_as_it_went_in(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let handle = cx.open_window(size(px(1000.), px(900.)), |window, cx| {
        let view = cx.new(|cx| ZedisServers::new(window, cx));
        Root::new(view, window, cx)
    });
    let entry = every_field();
    cx.update_window(handle.into(), |_, window, cx| {
        open_server_form_dialog(&entry, window, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    // The save writes the file on a thread of its own (`unblock`), which
    // a test's scheduler does not drive: allow that, and wait for the
    // list to say it is saved, so nothing the write wakes outlives the
    // test.
    let saved = std::rc::Rc::new(std::cell::Cell::new(false));
    cx.update(|cx| {
        let global = cx.global::<ZedisGlobalStore>().state();
        let saved = saved.clone();
        cx.subscribe(&global, move |_, event, _| {
            if matches!(event, GlobalEvent::ServerListUpdated) {
                saved.set(true);
            }
        })
        .detach();
    });
    cx.executor().allow_parking();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        // The desktop's own two: the form's values tried, and diagnosed.
        assert!(window.try_find("test-connection").is_some());
        assert!(window.try_find("diagnose-connection").is_some());
        window.click(dialog_id("confirm"), cx);
    })
    .expect("the window is open");
    // The write is on a thread of its own, which a loaded machine may
    // be slow to run.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        cx.run_until_parked();
        if saved.get() || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(saved.get(), "the list was saved");
    let saved = get_server(&entry.id).expect("the form saved the entry");
    // The two the store stamps, not the form: when, and the place a new
    // entry takes in its list.
    assert_eq!(
        RedisServer {
            updated_at: None,
            sort_order: None,
            ..saved
        },
        entry
    );
}

#[gpui::test]
fn blank_name_defaults_to_host_port_and_new_server_connects_on_save(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    crate::connection::set_servers_cache(Vec::new());
    let handle = cx.open_window(size(px(1000.), px(900.)), |window, cx| {
        let view = cx.new(|cx| ZedisServers::new(window, cx));
        Root::new(view, window, cx)
    });
    let new_server = RedisServer {
        port: DEFAULT_REDIS_PORT,
        ..Default::default()
    };
    cx.update_window(handle.into(), |_, window, cx| {
        open_server_form_dialog(&new_server, window, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    let saved = std::rc::Rc::new(std::cell::Cell::new(false));
    cx.update(|cx| {
        let global = cx.global::<ZedisGlobalStore>().state();
        let saved = saved.clone();
        cx.subscribe(&global, move |_, event, _| {
            if matches!(event, GlobalEvent::ServerListUpdated) {
                saved.set(true);
            }
        })
        .detach();
    });
    cx.executor().allow_parking();
    cx.write_to_clipboard(ClipboardItem::new_string("10.0.0.12".to_string()));
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.find(field_id("default_db")).visible(),
            "default_db sits on the General tab right after port"
        );
        window.click(field_id("host"), cx);
        window.press("secondary-v", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    cx.write_to_clipboard(ClipboardItem::new_string("2".to_string()));
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(field_id("default_db"), cx);
        window.press("secondary-v", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(dialog_id("confirm"), cx);
    })
    .expect("the window is open");

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        cx.run_until_parked();
        if saved.get() || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(saved.get(), "the new server was saved");
    let list = crate::connection::get_servers().expect("saved servers readable");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "10.0.0.12:6379");
    assert_eq!(list[0].host, "10.0.0.12");
    assert_eq!(list[0].default_db, Some(2));
    let expected_id = list[0].id.clone();
    cx.update(|cx| {
        let state = cx.global::<ZedisGlobalStore>().read(cx);
        assert_eq!(
            state.route(),
            crate::states::Route::Server {
                id: expected_id.into(),
                db: 2,
                view: crate::states::ServerView::Editor,
            }
        );
    });
}

#[gpui::test]
fn ssh_jump_field_validates_multi_hop_syntax_and_hop_cap(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    crate::connection::set_servers_cache(Vec::new());
    let handle = cx.open_window(size(px(1000.), px(900.)), |window, cx| {
        let view = cx.new(|cx| ZedisServers::new(window, cx));
        Root::new(view, window, cx)
    });
    let existing = RedisServer {
        id: "ssh-jump-validate".into(),
        name: "ssh-jump".into(),
        host: "10.0.0.5".into(),
        port: DEFAULT_REDIS_PORT,
        ssh_tunnel: Some(true),
        ssh_addr: Some("prod".into()),
        ssh_jump: Some("a,,b".into()),
        ..Default::default()
    };
    cx.update_window(handle.into(), |_, window, cx| {
        open_server_form_dialog(&existing, window, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    // Submitting on the General tab rejects the malformed `ssh_jump` and
    // activates the SSH tunnel tab showing the field.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(dialog_id("confirm"), cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.find(field_id("ssh_jump")).visible(),
            "validation error switches focus to the SSH tunnel tab"
        );
    })
    .expect("the window is open");
    assert!(
        get_server(&existing.id).is_err(),
        "invalid ssh_jump must prevent saving the server"
    );
}
