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

use super::{
    EVENT_COLUMN, FULL_SUBKEYS_CELL, KEY_COLUMN, NotificationRow, NotificationSource, SUBKEYS_COLUMN, SourceFilter,
    ZedisKeyspaceNotifications, row_predicate,
};
use crate::helpers::DEFAULT_UI_FONT_SIZE;
use crate::states::ZedisServerState;
use crate::test_support::init_ui;
use ahash::AHashSet;
use gpui::{AppContext, SharedString, TestAppContext, px, size};
use gpui_kit::component::{Root, Theme};
use gpui_kit::test::TestWindowExt;

#[test]
fn row_predicate_anchors_prefix_and_filters_subkey_sources() {
    let predicate = row_predicate(&None, "orders:", Some("orders:"), &None, SourceFilter::KeyspaceOnly)
        .expect("prefix filter builds predicate");

    let match_row: Vec<SharedString> = vec![
        "12:00:00".into(),
        "0".into(),
        "orders:1".into(),
        "--".into(),
        "set".into(),
        "keyspace".into(),
        "".into(),
    ];
    let false_substring: Vec<SharedString> = vec![
        "12:00:00".into(),
        "0".into(),
        "my_orders:1".into(),
        "--".into(),
        "set".into(),
        "keyspace".into(),
        "".into(),
    ];
    let wrong_source: Vec<SharedString> = vec![
        "12:00:00".into(),
        "0".into(),
        "orders:1".into(),
        "--".into(),
        "set".into(),
        "keyevent".into(),
        "".into(),
    ];

    assert!(predicate(&match_row));
    assert!(!predicate(&false_substring));
    assert!(!predicate(&wrong_source));

    let subkey_only =
        row_predicate(&None, "", None, &None, SourceFilter::SubkeyOnly).expect("subkey source filter builds predicate");
    assert!(!subkey_only(&match_row));
    for src in ["subkeyspace", "subkeyevent", "subkeyspaceitem", "subkeyspaceevent"] {
        let row: Vec<SharedString> = vec![
            "12:00:00".into(),
            "0".into(),
            "h:1".into(),
            "f1".into(),
            "hset".into(),
            src.into(),
            "f1".into(),
        ];
        assert!(subkey_only(&row), "{src}");
    }

    let substring_only =
        row_predicate(&None, "orders:", None, &None, SourceFilter::All).expect("substring filter builds predicate");
    assert!(substring_only(&false_substring));
    assert_eq!(KEY_COLUMN, 2);
    assert_eq!(SUBKEYS_COLUMN, 3);
    assert_eq!(EVENT_COLUMN, 4);
    assert_eq!(FULL_SUBKEYS_CELL, 6);
}

#[gpui::test]
fn pending_prefix_from_key_tree_narrows_filters_on_open(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, _| {
        state.set_pending_keyspace_prefix("orders:".into());
    });

    let mut view = None;
    let handle = cx.open_window(size(px(960.), px(720.)), |window, cx| {
        let panel = cx.new(|cx| ZedisKeyspaceNotifications::new(server_state.clone(), window, cx));
        view = Some(panel.clone());
        Root::new(panel, window, cx)
    });
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let input_id = (
            "input",
            view.as_ref().expect("panel").read(cx).key_filter_input.entity_id(),
        );
        let input_bounds = window.find(input_id).bounds();
        assert_eq!(input_bounds.size.height, px(28.));
        for id in ["ksn-src-both", "ksn-src-ke", "ksn-src-ks", "ksn-src-subkey"] {
            let b = window.find(id).bounds();
            assert_eq!(b.size.height, px(28.), "{id}");
            assert!((b.center().y - input_bounds.center().y).abs() < px(1.0), "{id}");
        }
    })
    .expect("ksn window open");

    let panel = view.expect("the window built keyspace notifications");
    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.prefix_filter.as_ref().map(AsRef::as_ref), Some("orders:"));
        assert_eq!(panel.source_filter, SourceFilter::All);
        assert_eq!(panel.selected_dbs, Some(AHashSet::from_iter([0])));
        assert_eq!(panel.key_filter_input.read(cx).value(), "orders:");
        assert_eq!(panel.key_filter, "orders:");
    });
}

#[gpui::test]
fn subkey_rows_ingest_and_filter_in_ui(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
    let server_state = cx.new(|_| ZedisServerState::default());

    let mut view = None;
    let handle = cx.open_window(size(px(1000.), px(720.)), |window, cx| {
        let panel = cx.new(|cx| ZedisKeyspaceNotifications::new(server_state.clone(), window, cx));
        view = Some(panel.clone());
        Root::new(panel, window, cx)
    });
    cx.run_until_parked();

    let panel = view.expect("panel");
    panel.update(cx, |panel, cx| {
        panel.ingest_batch(
            vec![
                NotificationRow {
                    timestamp: "12:00:01".into(),
                    db: 0,
                    key: "user:1".into(),
                    subkeys: vec![],
                    event: "set".into(),
                    source: NotificationSource::Keyspace,
                },
                NotificationRow {
                    timestamp: "12:00:02".into(),
                    db: 0,
                    key: "h:sub".into(),
                    subkeys: vec!["f1".into(), "f2".into(), "f3".into(), "f4".into(), "f5".into()],
                    event: "hexpire".into(),
                    source: NotificationSource::Subkeyspace,
                },
            ],
            cx,
        );
    });
    cx.run_until_parked();

    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.total_count, 2);
        assert_eq!(panel.row_count, 2);
        let rows = panel.table_state.read(cx).delegate().visible_rows();
        assert_eq!(rows[0][SUBKEYS_COLUMN].as_ref(), "f1, f2 (+3)");
        assert_eq!(rows[0][FULL_SUBKEYS_CELL].as_ref(), "f1, f2, f3, f4, f5");
        assert_eq!(rows[1][SUBKEYS_COLUMN].as_ref(), "--");
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("ksn-src-subkey", cx);
    })
    .expect("press subkey filter");
    cx.run_until_parked();

    panel.read_with(cx, |panel, _cx| {
        assert_eq!(panel.source_filter, SourceFilter::SubkeyOnly);
        assert_eq!(panel.row_count, 1);
        assert_eq!(panel.total_count, 2);
    });
}

#[gpui::test]
fn key_cell_focus_button_has_a11y_label_and_keyboard_activation(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
    let server_state = cx.new(|_| ZedisServerState::default());

    let mut view = None;
    let handle = cx.open_window(size(px(1000.), px(720.)), |window, cx| {
        let panel = cx.new(|cx| ZedisKeyspaceNotifications::new(server_state.clone(), window, cx));
        view = Some(panel.clone());
        Root::new(panel, window, cx)
    });
    cx.run_until_parked();

    view.expect("panel").update(cx, |panel, cx| {
        panel.ingest_batch(
            vec![NotificationRow {
                timestamp: "12:00:01".into(),
                db: 0,
                key: "orders:42".into(),
                subkeys: vec![],
                event: "set".into(),
                source: NotificationSource::Keyspace,
            }],
            cx,
        );
    });
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let open_key = window.find(("ks-open-key", 0usize));
        assert!(open_key.visible());
        assert_eq!(open_key.label(), Some("orders:42"));
        assert!(
            window
                .find(("ks-open-timeline", 0usize))
                .label()
                .is_some_and(|l| !l.is_empty())
        );

        for _ in 0..96 {
            if window.find(("ks-open-key", 0usize)).focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find(("ks-open-key", 0usize)).focused(), Some(true));
        window.press("enter", cx);
        assert_eq!(server_state.read(cx).key().as_deref(), Some("orders:42"));
    })
    .expect("window is open");
}

#[gpui::test]
fn pause_on_leave_stops_subscription_while_preserving_rows_and_filters(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
    let server_state = cx.new(|_| ZedisServerState::default());

    let mut view = None;
    let handle = cx.open_window(size(px(1000.), px(720.)), |window, cx| {
        let panel = cx.new(|cx| ZedisKeyspaceNotifications::new(server_state.clone(), window, cx));
        view = Some(panel.clone());
        Root::new(panel, window, cx)
    });
    cx.run_until_parked();

    let panel = view.expect("panel");
    panel.update(cx, |panel, cx| {
        panel.seed_live_subscription_for_test(cx);
        panel.set_source_filter(SourceFilter::KeyspaceOnly, cx);
        panel.ingest_test_notification(3, "orders:99", "set", cx);
        assert!(panel.is_subscribed_for_test());
        panel.pause_on_leave(cx);
        assert!(!panel.is_subscribed_for_test());
        assert_eq!(panel.captured_counts_for_test(), (1, 1));
        assert_eq!(panel.source_filter, SourceFilter::KeyspaceOnly);
    });
    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
        .expect("window is open");
}
