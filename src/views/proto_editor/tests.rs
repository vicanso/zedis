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
use crate::connection::{RedisServer, set_servers_cache};
use crate::helpers::new_hot_keys;
use crate::test_support::{hold_the_server_list, init_ui};
use gpui::{AppContext, TestAppContext, size};
use gpui_kit::component::Root;
use gpui_kit::test::TestWindowExt;

#[gpui::test]
fn route_mode_back_button_and_escape_return_to_table_and_exit_without_stranding(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let _list = hold_the_server_list();
    set_servers_cache(vec![RedisServer {
        id: "proto-srv".into(),
        name: "Proto Cache".into(),
        host: "127.0.0.1".into(),
        port: 46399,
        ..Default::default()
    }]);

    let server_state = cx.new(|_| ZedisServerState::default());
    let mut editor = None;
    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view = cx.new(|cx| ZedisProtoEditor::new(server_state.clone(), window, cx));
        editor = Some(view.clone());
        Root::new(view, window, cx)
    });
    let editor = editor.expect("proto editor built");
    cx.run_until_parked();

    // Table view shows header <- Back in Route mode and enters Edit on Add.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(PROTO_EDITOR_BACK_ID).is_some());
        assert!(window.try_find(PROTO_EDITOR_CLOSE_ID).is_none());
        window.click("add-proto-bottom-btn", cx);
    })
    .expect("window open");
    cx.run_until_parked();

    // Header <- Back inside Edit returns to Table.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        editor.update(cx, |view, cx| {
            assert!(matches!(view.view_mode, ViewMode::Edit));
            view.name_state
                .update(cx, |input, cx| input.set_value("user-proto", window, cx));
        });
        window.click(PROTO_EDITOR_BACK_ID, cx);
    })
    .expect("window open");
    cx.run_until_parked();
    editor.read_with(cx, |view, cx| {
        assert!(matches!(view.view_mode, ViewMode::Table));
        assert_eq!(view.name_state.read(cx).value(), "user-proto");
    });

    // Escape from Edit mode returns to Table without erasing the typed name.
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("add-proto-bottom-btn", cx);
    })
    .expect("window open");
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        editor.update(cx, |view, cx| {
            view.name_state
                .update(cx, |input, cx| input.set_value("kept-on-esc", window, cx));
        });
        window.press("escape", cx);
    })
    .expect("window open");
    cx.run_until_parked();
    editor.read_with(cx, |view, cx| {
        assert!(matches!(view.view_mode, ViewMode::Table));
        assert_eq!(view.name_state.read(cx).value(), "kept-on-esc");
    });

    // Table <- Back goes to Route::Home when no server is selected.
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.go_to(Route::Protos, cx));
    });
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(PROTO_EDITOR_BACK_ID, cx);
    })
    .expect("window open");
    cx.run_until_parked();
    cx.read(|cx| {
        assert_eq!(cx.global::<ZedisGlobalStore>().read(cx).route(), Route::Home);
    });

    // Table <- Back goes to ServerView::Editor when a valid server is selected.
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
            state.connect_server("proto-srv".into(), 0, cx);
            state.go_to(Route::Protos, cx);
        });
    });
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(PROTO_EDITOR_BACK_ID, cx);
    })
    .expect("window open");
    cx.run_until_parked();
    cx.read(|cx| {
        assert_eq!(
            cx.global::<ZedisGlobalStore>().read(cx).route(),
            Route::Server {
                id: "proto-srv".into(),
                db: 0,
                view: ServerView::Editor,
            }
        );
    });
}

#[cfg(not(target_family = "wasm"))]
#[gpui::test]
fn standalone_window_has_close_and_escape_from_edit_returns_to_table_first(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let _list = hold_the_server_list();
    set_servers_cache(Vec::new());

    let server_state = cx.new(|_| ZedisServerState::default());
    let main_window = cx.open_window(size(px(800.), px(600.)), |window, cx| {
        let view = cx.new(|cx| ZedisProtoEditor::new(server_state.clone(), window, cx));
        Root::new(view, window, cx)
    });
    cx.run_until_parked();
    let before_windows = cx.windows().len();

    cx.update_window(main_window.into(), |_, window, cx| {
        open_protos(server_state, window, cx);
    })
    .expect("main window open");
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), before_windows + 1);

    let secondary = *cx.windows().last().expect("secondary proto window");
    cx.update_window(secondary, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(PROTO_EDITOR_CLOSE_ID).is_some());
        assert!(window.try_find(PROTO_EDITOR_BACK_ID).is_none());
        window.click("add-proto-bottom-btn", cx);
    })
    .expect("secondary window open");
    cx.run_until_parked();

    cx.update_window(secondary, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(PROTO_EDITOR_BACK_ID).is_some());
        window.press("escape", cx);
    })
    .expect("secondary window open");
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), before_windows + 1, "first Escape exits Edit only");

    cx.update_window(secondary, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(PROTO_EDITOR_BACK_ID).is_none());
        window.press("escape", cx);
    })
    .expect("secondary window open");
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), before_windows, "second Escape closes window");
}

#[gpui::test]
fn dialog_hosted_mode_omits_duplicate_chrome_and_escapes_edit_before_closing(cx: &mut TestAppContext) {
    use gpui::{Context, IntoElement, Render, Window, div};
    use gpui_kit::base::test_support::texts;

    struct BlankHost;
    impl Render for BlankHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let _list = hold_the_server_list();
    set_servers_cache(Vec::new());

    let server_state = cx.new(|_| ZedisServerState::default());
    let main_window = cx.open_window(size(px(1000.), px(720.)), |window, cx| {
        let view = cx.new(|_| BlankHost);
        Root::new(view, window, cx)
    });
    cx.run_until_parked();

    let handle: gpui::AnyWindowHandle = main_window.into();
    cx.update_window(handle, |_, window, cx| {
        open_protos_dialog(server_state, window, cx);
    })
    .expect("main window open");
    cx.run_until_parked();

    let title_text = cx.read(|cx| i18n_proto_editor(cx, "title").to_string());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert!(window.try_find(PROTO_EDITOR_CLOSE_ID).is_none());
        assert!(window.try_find(PROTO_EDITOR_BACK_ID).is_none());
        // Host dialog already renders the title + close button; inner panel_header must not repeat them.
        let rendered = texts(window);
        assert!(
            !rendered.iter().any(|t| t.text() == title_text),
            "dialog-hosted editor must not render a duplicate inner title, got {rendered:?}"
        );
        window.click("add-proto-bottom-btn", cx);
    })
    .expect("dialog window open");
    cx.run_until_parked();

    // Edit mode adds only the <- Back bar inside the dialog (still no duplicate Close/title).
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        assert!(window.try_find(PROTO_EDITOR_BACK_ID).is_some());
        assert!(window.try_find(PROTO_EDITOR_CLOSE_ID).is_none());
        let rendered = texts(window);
        assert!(
            !rendered.iter().any(|t| t.text() == title_text),
            "dialog-hosted editor must not render a duplicate inner title in Edit mode, got {rendered:?}"
        );
        window.press("escape", cx);
    })
    .expect("dialog window open");
    cx.run_until_parked();

    // First Escape returns Edit -> Table without closing the dialog.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx), "first Escape must exit Edit only");
        assert!(window.try_find(PROTO_EDITOR_BACK_ID).is_none());
        window.press("escape", cx);
    })
    .expect("dialog window open");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx), "second Escape must close dialog");
    })
    .expect("dialog window open");
}
