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
use crate::connection::{DifferingKey, RedisServer, set_servers_cache};
use crate::helpers::DEFAULT_UI_FONT_SIZE;
use crate::test_support::{hold_the_server_list, init_ui};
use crate::views::key_export::open_key_copy_dialog;
use gpui::{AnyWindowHandle, TestAppContext};
use gpui_kit::component::Theme;
use gpui_kit::test::TestWindowExt;

#[test]
fn a_copy_fixes_missing_and_differing_keys_but_not_unchecked_ones() {
    let differing = |key: &str, difference| DifferingKey {
        key: key.to_string(),
        key_type: "string".to_string(),
        difference,
    };
    let report = CompareReport {
        only_source: vec![("a".to_string(), "string".to_string())],
        only_target: vec![("z".to_string(), "string".to_string())],
        differing: vec![
            differing("b", KeyDifference::Value),
            differing("c", KeyDifference::Unchecked),
            differing(
                "d",
                KeyDifference::Type {
                    source: "hash".to_string(),
                    target: "set".to_string(),
                },
            ),
        ],
        ..Default::default()
    };
    assert_eq!(keys_to_copy(&report).collect::<Vec<_>>(), ["a", "b", "d"]);
}

#[gpui::test]
fn a_finished_report_offers_copy_to_target_for_missing_and_differing_keys(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
    let _list = hold_the_server_list();
    let prev = get_servers().unwrap_or_default();
    let server = |id: &str| RedisServer {
        id: id.into(),
        name: id.into(),
        host: "127.0.0.1".into(),
        port: 6379,
        ..Default::default()
    };
    set_servers_cache(vec![server("cmp-a"), server("cmp-b")]);

    let mut view = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
            let compare = cx.new(|cx| ZedisCompareWindow::new("cmp-a".into(), "cmp-a".into(), 0, window, cx));
            view = Some(compare.clone());
            Root::new(compare, window, cx)
        })
        .into();
    cx.run_until_parked();
    let view = view.expect("compare view built");

    view.update(cx, |compare, cx| {
        compare.finish(
            Ok(CompareReport {
                only_source: vec![("user:1".to_string(), "string".to_string())],
                differing: vec![DifferingKey {
                    key: "user:2".to_string(),
                    key_type: "string".to_string(),
                    difference: KeyDifference::Value,
                }],
                ..Default::default()
            }),
            cx,
        );
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let (db_id, prefix_id, limit_id, kw_id) = {
            let state = view.read(cx);
            (
                ("input", state.target_db_input.entity_id()),
                ("input", state.prefix_input.entity_id()),
                ("input", state.limit_input.entity_id()),
                ("input", state.keyword_input.entity_id()),
            )
        };
        let run_bounds = window.find("compare-run").bounds();
        assert_eq!(run_bounds.size.height, px(28.));
        for id in [db_id, prefix_id, limit_id] {
            let b = window.find(id).bounds();
            assert_eq!(b.size.height, px(28.));
            assert!((b.center().y - run_bounds.center().y).abs() < px(1.0));
        }
        let kw_bounds = window.find(kw_id).bounds();
        assert_eq!(kw_bounds.size.height, px(28.));
        for ix in 0..3usize {
            let tab_bounds = window.find(("compare-tab", ix)).bounds();
            assert_eq!(tab_bounds.size.height, px(28.));
            assert!((tab_bounds.center().y - kw_bounds.center().y).abs() < px(1.0));
        }
        assert_eq!(window.find("compare-copy-to-target").disabled(), None);
        assert_eq!(
            window.find("compare-copy-to-target").label(),
            Some(format!("{} (2)", i18n_compare(cx, "copy_to_target")).as_str())
        );
    })
    .expect("window is open");

    view.update(cx, |compare, cx| {
        compare.finish(Ok(CompareReport::default()), cx);
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("compare-copy-to-target").disabled(), Some(true));
    })
    .expect("window is open");

    set_servers_cache(prev);
}

#[gpui::test]
fn a_finished_report_switches_from_an_empty_tab_to_the_first_non_empty_tab(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let prev = get_servers().unwrap_or_default();
    let server = |id: &str| RedisServer {
        id: id.into(),
        name: id.into(),
        host: "127.0.0.1".into(),
        port: 6379,
        ..Default::default()
    };
    set_servers_cache(vec![server("cmp-a"), server("cmp-b")]);

    let mut view = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
            let compare = cx.new(|cx| ZedisCompareWindow::new("cmp-a".into(), "cmp-a".into(), 0, window, cx));
            view = Some(compare.clone());
            Root::new(compare, window, cx)
        })
        .into();
    cx.run_until_parked();
    let view = view.expect("compare view built");

    // Starts on OnlySource, which has 0 rows in this report while Differing has 1.
    view.update(cx, |compare, cx| {
        assert_eq!(compare.tab, ResultTab::OnlySource);
        compare.finish(
            Ok(CompareReport {
                differing: vec![DifferingKey {
                    key: "user:42".to_string(),
                    key_type: "string".to_string(),
                    difference: KeyDifference::Value,
                }],
                ..Default::default()
            }),
            cx,
        );
    });
    cx.run_until_parked();

    view.read_with(cx, |compare, cx| {
        assert_eq!(compare.tab, ResultTab::Differing);
        let rows = compare.tables[compare.tab.index()].read(cx).delegate().visible_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0].as_ref(), "user:42");
    });

    // When only OnlyTarget has rows and current tab (Differing) is empty, switches to OnlyTarget.
    view.update(cx, |compare, cx| {
        compare.finish(
            Ok(CompareReport {
                only_target: vec![("target:only".to_string(), "hash".to_string())],
                ..Default::default()
            }),
            cx,
        );
    });
    cx.run_until_parked();

    view.read_with(cx, |compare, cx| {
        assert_eq!(compare.tab, ResultTab::OnlyTarget);
        let rows = compare.tables[compare.tab.index()].read(cx).delegate().visible_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0].as_ref(), "target:only");
    });

    let _ = handle;
    set_servers_cache(prev);
}

#[gpui::test]
fn browser_dialog_compare_closes_before_opening_copy_without_stacking(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let prev = get_servers().unwrap_or_default();
    let server = |id: &str| RedisServer {
        id: id.into(),
        name: id.into(),
        host: "127.0.0.1".into(),
        port: 6379,
        ..Default::default()
    };
    set_servers_cache(vec![server("cmp-a"), server("cmp-b")]);

    struct Host;
    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    let handle: AnyWindowHandle = cx
        .open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
            let host = cx.new(|_| Host);
            Root::new(host, window, cx)
        })
        .into();
    cx.run_until_parked();

    let mut compare_view: Option<Entity<ZedisCompareWindow>> = None;
    cx.update_window(handle, |_, window, cx| {
        let view = cx.new(|cx| ZedisCompareWindow::new("cmp-a".into(), "cmp-a".into(), 0, window, cx));
        view.update(cx, |compare, cx| {
            compare.finish(
                Ok(CompareReport {
                    only_source: vec![("user:1".to_string(), "string".to_string())],
                    ..Default::default()
                }),
                cx,
            );
        });
        compare_view = Some(view.clone());
        ZedisDialog::new(i18n_compare(cx, "title"))
            .w(px(WINDOW_WIDTH))
            .child(move || div().w_full().h(px(480.)).child(view.clone()).into_any_element())
            .open(window, cx);
    })
    .expect("open compare dialog");
    cx.run_until_parked();

    let compare_view = compare_view.expect("compare view");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert!(window.try_find("compare-copy-to-target").is_some());

        // Simulate the wasm hand-off: close the active Compare dialog first, then open Copy.
        window.close_dialog(cx);
        let (source_id, source_name, source_db, target_id, target_db, keys) = compare_view.read_with(cx, |v, cx| {
            (
                v.source_id.clone(),
                v.source_name.clone(),
                v.source_db,
                v.target_server_id.clone().expect("target"),
                v.target_db(cx),
                v.keys_for_target(),
            )
        });
        open_key_copy_dialog(
            source_id,
            source_name,
            source_db,
            keys,
            CopyPreset {
                target_id,
                target_db,
                conflict: ConflictMode::Overwrite,
            },
            window,
            cx,
        );
    })
    .expect("handoff to copy dialog");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert!(window.try_find("compare-copy-to-target").is_none());
        assert!(window.try_find("key-export-start-copy").is_some());
    })
    .expect("verify unstacked copy dialog");

    set_servers_cache(prev);
}

#[gpui::test]
fn toolbar_inputs_scale_with_enlarged_rem_size(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
    let _list = hold_the_server_list();
    let prev = get_servers().unwrap_or_default();
    let server = |id: &str| RedisServer {
        id: id.into(),
        name: id.into(),
        host: "127.0.0.1".into(),
        port: 6379,
        ..Default::default()
    };
    set_servers_cache(vec![server("cmp-a"), server("cmp-b")]);

    let mut view = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
            let compare = cx.new(|cx| ZedisCompareWindow::new("cmp-a".into(), "cmp-a".into(), 0, window, cx));
            view = Some(compare.clone());
            Root::new(compare, window, cx)
        })
        .into();
    cx.run_until_parked();
    let view = view.expect("compare view built");

    let widths_14 = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let state = view.read(cx);
            let ids = [
                ("input", state.target_db_input.entity_id()),
                ("input", state.prefix_input.entity_id()),
                ("input", state.limit_input.entity_id()),
                ("input", state.keyword_input.entity_id()),
            ];
            ids.map(|id| window.find(id).bounds().size.width)
        })
        .expect("window is open");

    assert_eq!(widths_14[0], px(5. * DEFAULT_UI_FONT_SIZE));
    assert_eq!(widths_14[1], px(16.25 * DEFAULT_UI_FONT_SIZE));
    assert_eq!(widths_14[2], px(6.25 * DEFAULT_UI_FONT_SIZE));
    assert_eq!(widths_14[3], px(13.75 * DEFAULT_UI_FONT_SIZE));

    cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(20.)));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let state = view.read(cx);
        let ids = [
            ("input", state.target_db_input.entity_id()),
            ("input", state.prefix_input.entity_id()),
            ("input", state.limit_input.entity_id()),
            ("input", state.keyword_input.entity_id()),
        ];
        let widths_20 = ids.map(|id| window.find(id).bounds().size.width);
        assert_eq!(widths_20[0], px(5. * 20.));
        assert_eq!(widths_20[1], px(16.25 * 20.));
        assert_eq!(widths_20[2], px(6.25 * 20.));
        assert_eq!(widths_20[3], px(13.75 * 20.));
        for (w14, w20) in widths_14.into_iter().zip(widths_20) {
            assert!(w20 > w14, "input width should grow ({w14:?} -> {w20:?})");
        }
    })
    .expect("window is open");

    set_servers_cache(prev);
}

#[gpui::test]
fn enter_in_compare_form_inputs_runs_compare_and_keeps_dialog_open(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let prev = get_servers().unwrap_or_default();
    let server = |id: &str| RedisServer {
        id: id.into(),
        name: id.into(),
        host: "127.0.0.1".into(),
        port: 6379,
        ..Default::default()
    };
    // Only cmp-a exists so target defaults to cmp-a / db 0 (target_is_source),
    // making `run()` fail synchronously with `same_target` without network I/O.
    set_servers_cache(vec![server("cmp-a")]);

    struct Host;
    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    let handle: AnyWindowHandle = cx
        .open_window(size(px(1080.), px(760.)), |window, cx| {
            let host = cx.new(|_| Host);
            Root::new(host, window, cx)
        })
        .into();
    cx.run_until_parked();

    let view = cx
        .update_window(handle, |_, window, cx| {
            open_compare_dialog("cmp-a".into(), "cmp-a".into(), 0, window, cx)
        })
        .expect("open compare dialog")
        .expect("compare view");
    cx.run_until_parked();

    for input_picker in [
        (|v: &ZedisCompareWindow| v.prefix_input.clone()) as fn(&ZedisCompareWindow) -> Entity<InputState>,
        |v: &ZedisCompareWindow| v.target_db_input.clone(),
        |v: &ZedisCompareWindow| v.limit_input.clone(),
    ] {
        view.update(cx, |compare, cx| {
            compare.state = RunState::Idle;
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let input = input_picker(view.read(cx));
            input.update(cx, |state, cx| state.focus(window, cx));
            window.press("enter", cx);
        })
        .expect("press enter in input");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.has_active_dialog(cx),
                "Enter inside Compare dialog input must not close modal"
            );
            assert!(
                matches!(view.read(cx).state, RunState::Failed(_)),
                "PressEnter must trigger compare run()"
            );
        })
        .expect("verify compare ran");
    }

    set_servers_cache(prev);
}

#[gpui::test]
fn escape_clears_filter_inputs_without_closing(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let prev = get_servers().unwrap_or_default();
    let server = |id: &str| RedisServer {
        id: id.into(),
        name: id.into(),
        host: "127.0.0.1".into(),
        port: 6379,
        ..Default::default()
    };
    set_servers_cache(vec![server("cmp-a"), server("cmp-b")]);

    let mut view = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
            let compare = cx.new(|cx| ZedisCompareWindow::new("cmp-a".into(), "cmp-a".into(), 0, window, cx));
            view = Some(compare.clone());
            Root::new(compare, window, cx)
        })
        .into();
    cx.run_until_parked();
    let view = view.expect("compare view");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let kw = view.read(cx).keyword_input.clone();
        kw.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_value("user:", window, cx);
        });
        window.press("escape", cx);
    })
    .expect("escape in keyword filter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).keyword_input.read(cx).value(), "");
    })
    .expect("window stays open after clearing keyword filter");

    cx.update_window(handle, |_, window, cx| {
        let prefix = view.read(cx).prefix_input.clone();
        prefix.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_value("sess:", window, cx);
        });
        window.press("escape", cx);
    })
    .expect("escape in prefix input");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).prefix_input.read(cx).value(), "");
        // Second Escape on cleared input closes idle window.
        window.press("escape", cx);
    })
    .expect("second escape closes idle window");
    cx.run_until_parked();
    assert!(cx.update_window(handle, |_, _, _| ()).is_err());

    set_servers_cache(prev);
}

#[gpui::test]
fn escape_while_running_prompts_before_closing(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let prev = get_servers().unwrap_or_default();
    let server = |id: &str| RedisServer {
        id: id.into(),
        name: id.into(),
        host: "127.0.0.1".into(),
        port: 6379,
        ..Default::default()
    };
    set_servers_cache(vec![server("cmp-a"), server("cmp-b")]);

    let mut view = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
            let compare = cx.new(|cx| ZedisCompareWindow::new("cmp-a".into(), "cmp-a".into(), 0, window, cx));
            view = Some(compare.clone());
            Root::new(compare, window, cx)
        })
        .into();
    cx.run_until_parked();
    let view = view.expect("compare view");

    let cancel_flag = Arc::new(AtomicBool::new(false));
    view.update(cx, |compare, cx| {
        compare.cancel = cancel_flag.clone();
        compare.state = RunState::Running;
        cx.notify();
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("escape", cx);
    })
    .expect("escape while running");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx), "Escape while running must confirm");
        assert!(!cancel_flag.load(Ordering::Acquire));
        window.press("enter", cx);
    })
    .expect("cancel close confirm via Return");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert!(view.read(cx).is_running());
        assert!(!cancel_flag.load(Ordering::Acquire));
        window.press("escape", cx);
    })
    .expect("escape while running again");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        window.click("zedis-dialog-ok", cx);
    })
    .expect("confirm stop and close");
    cx.run_until_parked();
    assert!(
        cancel_flag.load(Ordering::Acquire),
        "confirm cancels running comparison"
    );
    assert!(
        cx.update_window(handle, |_, _, _| ()).is_err(),
        "confirming closes Compare window"
    );

    set_servers_cache(prev);
}

#[gpui::test]
fn dialog_hosted_compare_escape_clears_filter_and_guards_running_job(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let prev = get_servers().unwrap_or_default();
    let server = |id: &str| RedisServer {
        id: id.into(),
        name: id.into(),
        host: "127.0.0.1".into(),
        port: 6379,
        ..Default::default()
    };
    set_servers_cache(vec![server("cmp-a"), server("cmp-b")]);

    struct Host;
    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    let handle: AnyWindowHandle = cx
        .open_window(size(px(1080.), px(760.)), |window, cx| {
            let host = cx.new(|_| Host);
            Root::new(host, window, cx)
        })
        .into();
    cx.run_until_parked();

    let view = cx
        .update_window(handle, |_, window, cx| {
            open_compare_dialog("cmp-a".into(), "cmp-a".into(), 0, window, cx)
        })
        .expect("open compare dialog")
        .expect("compare view");
    cx.run_until_parked();

    // Clearing filter via Escape keeps dialog open.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let kw = view.read(cx).keyword_input.clone();
        kw.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_value("foo", window, cx);
        });
        window.press("escape", cx);
    })
    .expect("escape in keyword filter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert_eq!(view.read(cx).keyword_input.read(cx).value(), "");
    })
    .expect("dialog remains open");

    // While running, Escape opens confirmation alert over Compare dialog instead of closing it.
    let cancel_flag = Arc::new(AtomicBool::new(false));
    view.update(cx, |compare, cx| {
        compare.cancel = cancel_flag.clone();
        compare.state = RunState::Running;
        cx.notify();
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("escape", cx);
    })
    .expect("escape while running");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert!(window.try_find("zedis-dialog-ok").is_some());
        // Escape closes only the confirmation alert; Compare dialog stays active and running.
        window.press("escape", cx);
    })
    .expect("dismiss confirm alert");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert!(window.try_find("zedis-dialog-ok").is_none());
        assert!(view.read(cx).is_running());
        assert!(!cancel_flag.load(Ordering::Acquire));

        // Escape again + Stop and close cancels comparison and closes both dialogs.
        window.press("escape", cx);
    })
    .expect("re-open confirm alert");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("zedis-dialog-ok", cx);
    })
    .expect("confirm stop and close");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(cancel_flag.load(Ordering::Acquire));
        assert!(!window.has_active_dialog(cx));
    })
    .expect("both dialogs closed");

    set_servers_cache(prev);
}
