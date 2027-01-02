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
use crate::connection::{get_servers, set_servers_cache};
use crate::helpers::{MemuAction, new_hot_keys};
use crate::root::Zedis;
use crate::states::{
    GlobalEvent, ServerToolsAction, ServerView, SidebarShortcut, ZedisGlobalStore, i18n_pubsub_editor,
    update_app_state_and_save,
};
use crate::test_support::{hold_the_server_list, init_ui};
use crate::window_setup::place_notifications;
use gpui::{Action, AnyWindowHandle, AppContext, Context, Entity, TestAppContext, px, size};
use gpui_kit::component::{Root, Theme, ThemeMode};
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use std::future::pending;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

impl ZedisPubsubEditor {
    fn push_test_message(
        &mut self,
        channel: impl Into<SharedString>,
        message: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.push_messages(
            vec![PubsubMessage {
                timestamp: "12:00:00".into(),
                channel: channel.into(),
                message: message.into(),
            }],
            cx,
        );
    }

    fn message_count_for_test(&self) -> usize {
        self.message_count
    }

    fn subscribe_input_for_test(&self) -> Entity<InputState> {
        self.subscribe_input_state.clone()
    }

    fn arm_dummy_subscription_for_test(&mut self, dropped: Arc<AtomicBool>, cx: &mut Context<Self>) {
        struct DropFlag(Arc<AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let guard = DropFlag(dropped);
        self.subscribed_at = Some(unix_ts());
        self.subscribe_task = Some(cx.spawn(async move |_, _| {
            let _guard = guard;
            pending::<()>().await;
        }));
        cx.notify();
    }

    fn is_subscribed_for_test(&self) -> bool {
        self.subscribe_task.is_some()
    }
}

const PUBSUB_PANEL_ID: &str = "pubsub-panel";
const PUBSUB_CLOSE_ID: &str = "pubsub-close";
const SIDEBAR_TOOL_KEYS_ID: &str = "sidebar-tool-keys";
const SIDEBAR_TOOL_PUBSUB_ID: &str = "sidebar-tool-pubsub";

fn open_connected_zero_key_root(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Zedis>) {
    cx.update(place_notifications);
    // Keep servers cache empty so `ZedisServerState::select` fails locally without
    // spawning any `async-io` socket dials; populate sidebar rows directly.
    set_servers_cache(Vec::new());

    let mut root = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(1200.), px(780.)), |window, cx| {
            let view = cx.new(|cx| Zedis::new(window, cx));
            root = Some(view.clone());
            Root::new(view, window, cx)
        })
        .into();
    let root = root.expect("root built");
    cx.run_until_parked();

    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.connect_server("srv-pubsub-a".into(), 0, cx));
    });
    cx.run_until_parked();

    cx.update(|cx| {
        root.update(cx, |root, cx| {
            root.sidebar_for_test().update(cx, |sidebar, cx| {
                sidebar.set_servers_for_test(&[("srv-pubsub-a", "PubSub Alpha"), ("srv-pubsub-b", "PubSub Beta")], cx);
            });
            root.active_content_for_test()
                .read(cx)
                .server_state()
                .update(cx, |state, cx| {
                    assert!(state.keys().is_empty(), "test DB starts with zero keys");
                    state.mark_connected_for_test("srv-pubsub-a", 0, cx);
                });
        });
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("window open");
    cx.run_until_parked();
    (handle, root)
}

fn dispatch_from_content(cx: &mut TestAppContext, handle: AnyWindowHandle, root: &Entity<Zedis>, action: impl Action) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let focus = root.read(cx).active_content_for_test().read(cx).focus_handle();
        focus.focus(window, cx);
        window.dispatch_action(Box::new(action), cx);
    })
    .expect("window open");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("window open");
}

fn current_server_view(cx: &TestAppContext, root: &Entity<Zedis>) -> Option<ServerView> {
    let _ = root;
    cx.read(|cx| cx.global::<ZedisGlobalStore>().read(cx).route().server_view())
}

#[gpui::test]
fn pubsub_opens_on_zero_key_db_highlights_sidebar_and_exits_via_header_keys_and_escape(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    let (handle, root) = open_connected_zero_key_root(cx);

    // Promote ServerView::Pubsub from ServerToolsAction::Pubsub on a 0-key DB.
    dispatch_from_content(cx, handle, &root, ServerToolsAction::Pubsub);
    assert_eq!(current_server_view(cx, &root), Some(ServerView::Pubsub));

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(PUBSUB_PANEL_ID).is_some(), "Pub/Sub panel renders");
        assert!(
            window.try_find(PUBSUB_CLOSE_ID).is_some(),
            "header Keys/Close button renders"
        );
        let pubsub_row = window.find(SIDEBAR_TOOL_PUBSUB_ID);
        assert_eq!(pubsub_row.selected(), Some(true), "sidebar highlights Pub/Sub row");
        assert_eq!(window.find(SIDEBAR_TOOL_KEYS_ID).selected(), Some(false));
        assert!(window.try_find_by_label(&i18n_pubsub_editor(cx, "title")).is_some());

        // 1) Header Keys / Close button exits back to ServerView::Editor on a 0-key DB.
        window.click(PUBSUB_CLOSE_ID, cx);
    })
    .expect("window open");
    cx.run_until_parked();
    assert_eq!(current_server_view(cx, &root), Some(ServerView::Editor));

    // 2) Pin Pub/Sub in the sidebar, reopen it via sidebar click, then return via sidebar Keys click.
    cx.update(|cx| {
        assert!(
            SidebarShortcut::ALL_PINNABLE.contains(&SidebarShortcut::Panel(ServerView::Pubsub)),
            "Pub/Sub must be in ALL_PINNABLE"
        );
        update_app_state_and_save(cx, "pin_pubsub_for_test", |state, _| {
            assert!(state.pin_sidebar_shortcut(SidebarShortcut::Panel(ServerView::Pubsub)));
        });
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(SIDEBAR_TOOL_KEYS_ID).selected(), Some(true));
        window.click(SIDEBAR_TOOL_PUBSUB_ID, cx);
    })
    .expect("window open");
    cx.run_until_parked();
    assert_eq!(current_server_view(cx, &root), Some(ServerView::Pubsub));

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(SIDEBAR_TOOL_PUBSUB_ID).selected(), Some(true));
        window.click(SIDEBAR_TOOL_KEYS_ID, cx);
    })
    .expect("window open");
    cx.run_until_parked();
    assert_eq!(current_server_view(cx, &root), Some(ServerView::Editor));

    // 3) Reopen Pub/Sub and verify Esc behavior: non-empty focused input clears first,
    // empty input / panel Esc routes via NavAction::Back back to Editor.
    dispatch_from_content(cx, handle, &root, ServerToolsAction::Pubsub);
    assert_eq!(current_server_view(cx, &root), Some(ServerView::Pubsub));

    let subscribe_input = root.read_with(cx, |root, cx| {
        root.active_content_for_test()
            .read(cx)
            .pubsub_editor_for_test()
            .expect("pubsub editor mounted")
            .read(cx)
            .subscribe_input_for_test()
    });
    cx.update_window(handle, |_, window, cx| {
        subscribe_input.update(cx, |input, cx| {
            input.set_value("news.*", window, cx);
            input.focus(window, cx);
        });
        window.render_frame(cx);
        window.press("escape", cx);
    })
    .expect("window open");
    cx.run_until_parked();
    assert_eq!(
        current_server_view(cx, &root),
        Some(ServerView::Pubsub),
        "first Escape must clear channel input rather than leaving Pub/Sub"
    );
    assert_eq!(subscribe_input.read_with(cx, |input, _| input.value().to_string()), "");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("escape", cx);
    })
    .expect("window open");
    cx.run_until_parked();
    assert_eq!(
        current_server_view(cx, &root),
        Some(ServerView::Editor),
        "Escape with empty input must trigger NavAction::Back to Editor"
    );
    set_servers_cache(before);
}

#[gpui::test]
fn pubsub_retains_captured_messages_across_hops_and_drops_on_disconnect_switch_and_tab_close(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    let (handle, root) = open_connected_zero_key_root(cx);

    dispatch_from_content(cx, handle, &root, ServerToolsAction::Pubsub);
    assert_eq!(current_server_view(cx, &root), Some(ServerView::Pubsub));

    let first_dropped = Arc::new(AtomicBool::new(false));
    let (pubsub_id, pubsub_weak) = root.update(cx, |root, cx| {
        let editor = root
            .active_content_for_test()
            .read(cx)
            .pubsub_editor_for_test()
            .expect("pubsub editor mounted");
        let entity_id = editor.entity_id();
        let weak = editor.downgrade();
        let flag = first_dropped.clone();
        editor.update(cx, |editor, cx| {
            editor.push_test_message("news.1", "hello", cx);
            editor.push_test_message("news.2", "world", cx);
            editor.arm_dummy_subscription_for_test(flag, cx);
        });
        (entity_id, weak)
    });

    // Hop Pub/Sub -> Editor -> LuaScripts -> Editor -> Pub/Sub: entity, messages, and subscription stay intact.
    dispatch_from_content(cx, handle, &root, ServerToolsAction::Pubsub);
    assert_eq!(current_server_view(cx, &root), Some(ServerView::Editor));
    dispatch_from_content(cx, handle, &root, ServerToolsAction::LuaScripts);
    assert_eq!(current_server_view(cx, &root), Some(ServerView::LuaScripts));
    dispatch_from_content(cx, handle, &root, ServerToolsAction::LuaScripts);
    assert_eq!(current_server_view(cx, &root), Some(ServerView::Editor));
    dispatch_from_content(cx, handle, &root, ServerToolsAction::Pubsub);
    assert_eq!(current_server_view(cx, &root), Some(ServerView::Pubsub));

    root.read_with(cx, |root, cx| {
        let editor = root
            .active_content_for_test()
            .read(cx)
            .pubsub_editor_for_test()
            .expect("retained pubsub editor");
        assert_eq!(editor.entity_id(), pubsub_id);
        assert_eq!(editor.read(cx).message_count_for_test(), 2);
        assert!(editor.read(cx).is_subscribed_for_test());
    });
    assert!(!first_dropped.load(Ordering::SeqCst));

    // Manual disconnect stops the active subscription cleanly.
    cx.update(|cx| {
        root.update(cx, |root, cx| {
            root.active_content_for_test()
                .read(cx)
                .server_state()
                .update(cx, |state, cx| state.disconnect(cx));
        });
    });
    cx.run_until_parked();
    assert!(
        first_dropped.load(Ordering::SeqCst),
        "manual disconnect must cancel active Pub/Sub subscription"
    );
    root.read_with(cx, |root, cx| {
        let editor = root
            .active_content_for_test()
            .read(cx)
            .pubsub_editor_for_test()
            .expect("editor still on screen");
        assert!(!editor.read(cx).is_subscribed_for_test());
    });

    // Server change drops the retained Pub/Sub view and its subscription completely.
    let second_dropped = Arc::new(AtomicBool::new(false));
    root.update(cx, |root, cx| {
        let content = root.active_content_for_test();
        content.read(cx).server_state().update(cx, |state, cx| {
            state.mark_connected_for_test("srv-pubsub-a", 0, cx);
        });
        let editor = content.read(cx).pubsub_editor_for_test().expect("editor present");
        let flag = second_dropped.clone();
        editor.update(cx, |editor, cx| editor.arm_dummy_subscription_for_test(flag, cx));
    });
    // Hop away so Pubsub is only in the retained cache, then switch to server B.
    dispatch_from_content(cx, handle, &root, ServerToolsAction::Pubsub);
    assert_eq!(current_server_view(cx, &root), Some(ServerView::Editor));
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.connect_server("srv-pubsub-b".into(), 0, cx));
    });
    cx.run_until_parked();
    cx.update(|cx| {
        root.update(cx, |root, cx| {
            root.active_content_for_test()
                .read(cx)
                .server_state()
                .update(cx, |state, cx| state.mark_connected_for_test("srv-pubsub-b", 0, cx));
        });
    });
    cx.run_until_parked();
    assert!(
        second_dropped.load(Ordering::SeqCst),
        "switching servers must drop retained Pub/Sub subscription"
    );
    assert!(
        pubsub_weak.upgrade().is_none(),
        "prior server's Pub/Sub entity must be dropped on server switch"
    );

    // Tab close cleanly drops retained Pub/Sub view and unsubscribes.
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>().state().update(cx, |_, cx| {
            cx.emit(GlobalEvent::ServerOpenInNewTab("srv-pubsub-a".into(), 0, true))
        });
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("window open");
    cx.run_until_parked();
    assert_eq!(root.read_with(cx, |root, _| root.tab_count_for_test()), 2);
    cx.update(|cx| {
        root.update(cx, |root, cx| {
            root.active_content_for_test()
                .read(cx)
                .server_state()
                .update(cx, |state, cx| state.mark_connected_for_test("srv-pubsub-a", 0, cx));
        });
    });
    cx.run_until_parked();
    dispatch_from_content(cx, handle, &root, ServerToolsAction::Pubsub);
    let tab_dropped = Arc::new(AtomicBool::new(false));
    let tab_weak = root.update(cx, |root, cx| {
        let editor = root
            .active_content_for_test()
            .read(cx)
            .pubsub_editor_for_test()
            .expect("tab pubsub mounted");
        let flag = tab_dropped.clone();
        editor.update(cx, |editor, cx| editor.arm_dummy_subscription_for_test(flag, cx));
        editor.downgrade()
    });
    cx.run_until_parked();
    dispatch_from_content(cx, handle, &root, MemuAction::Close);
    assert_eq!(root.read_with(cx, |root, _| root.tab_count_for_test()), 1);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("window open");
    cx.run_until_parked();
    assert!(
        tab_dropped.load(Ordering::SeqCst),
        "closing a tab must drop active Pub/Sub subscription (weak alive={})",
        tab_weak.upgrade().is_some()
    );
    assert!(tab_weak.upgrade().is_none());
    set_servers_cache(before);
}

#[gpui::test]
fn pubsub_header_fits_in_light_dark_and_enlarged_font(cx: &mut TestAppContext) {
    init_ui(cx);
    let server_state = cx.new(|_| ZedisServerState::new_for_test("srv-theme"));
    let handle: AnyWindowHandle = cx
        .open_window(size(px(760.), px(520.)), |window, cx| {
            let view = cx.new(|cx| ZedisPubsubEditor::new(server_state.clone(), window, cx));
            Root::new(view, window, cx)
        })
        .into();

    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        cx.update(|cx| Theme::change(mode, None, cx));
        cx.update_window(handle, |_, window, cx| {
            window.set_rem_size(px(18.));
            window.render_frame(cx);
            let panel = window.find(PUBSUB_PANEL_ID).bounds();
            let close_btn = window.find(PUBSUB_CLOSE_ID).bounds();
            assert!(
                close_btn.right() <= panel.right(),
                "header close button fits in {mode:?}"
            );
            assert!(close_btn.left() >= panel.left());
            window.set_rem_size(px(14.));
        })
        .expect("window open");
    }
}
