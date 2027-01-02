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

use super::tabs::WORKSPACE_NEW_TAB_ID;
use super::*;
use crate::connection::{RedisServer, get_servers, set_servers_cache};
#[cfg(not(target_family = "wasm"))]
use crate::dialogs::{WHATS_NEW_DIALOG_NOTES_ID, WHATS_NEW_NOTIFICATION_ACTION_ID};
use crate::helpers::{
    DEFAULT_UI_FONT_SIZE, MemuAction, NavAction, ToggleSidebar, WorkspaceTabAction, ZoomAction, new_hot_keys,
};
use crate::states::{
    GlobalEvent, LocaleAction, Route, ServerToolsAction, ServerView, SettingsAction, ThemeAction, ZedisAppState,
    ZedisGlobalStore, get_active_alerts_snapshot,
};
use crate::test_support::{hold_the_server_list, init_ui};
use crate::window_setup::place_notifications;
use gpui::{Action, AnyWindowHandle, AppContext, Entity, Pixels, SharedString, TestAppContext, px, size};
use gpui_kit::component::{ActiveTheme, Root, ThemeMode, WindowExt};
use gpui_kit::test::TestWindowExt;

pub(super) fn open_root_with_size(
    cx: &mut TestAppContext,
    width: Pixels,
    height: Pixels,
) -> (AnyWindowHandle, Entity<Zedis>) {
    cx.update(place_notifications);
    let mut root = None;
    let handle = cx.open_window(size(width, height), |window, cx| {
        let view = cx.new(|cx| Zedis::new(window, cx));
        root = Some(view.clone());
        Root::new(view, window, cx)
    });
    cx.run_until_parked();
    (handle.into(), root.expect("the window built the root"))
}

pub(super) fn open_root(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Zedis>) {
    open_root_with_size(cx, px(1280.), px(800.))
}

/// Send `action` from inside the active page, as a key or a menu does.
fn send(cx: &mut TestAppContext, handle: AnyWindowHandle, root: &Entity<Zedis>, action: impl Action) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let focus = root.read(cx).active_content().read(cx).focus_handle();
        focus.focus(window, cx);
        window.dispatch_action(Box::new(action), cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
}

pub(super) fn stored<T>(cx: &mut TestAppContext, read: impl FnOnce(&ZedisAppState) -> T) -> T {
    cx.read(|cx| read(cx.global::<ZedisGlobalStore>().read(cx)))
}

/// The strip as the root holds it: each tab's connection, and which tab
/// is active.
fn strip(cx: &mut TestAppContext, root: &Entity<Zedis>) -> (Vec<(String, usize)>, usize) {
    root.read_with(cx, |root, _| {
        (
            root.tabs.iter().map(|tab| (tab.server_id.clone(), tab.db)).collect(),
            root.active_tab,
        )
    })
}

/// Ask for a tab on each of `ids`, as the sidebar's Open in New Tab
/// does; `force` is ⌘⇧-click, which opens one even where there is one.
fn open_in_new_tabs(cx: &mut TestAppContext, handle: AnyWindowHandle, ids: &[&str], force: bool) {
    for id in ids {
        let id = SharedString::from(id.to_string());
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .state()
                .update(cx, |_, cx| cx.emit(GlobalEvent::ServerOpenInNewTab(id, 0, force)));
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();
    }
}

fn owned(tabs: &[(&str, usize)]) -> Vec<(String, usize)> {
    tabs.iter().map(|(id, db)| (id.to_string(), *db)).collect()
}

fn dialog_open(cx: &mut TestAppContext, handle: AnyWindowHandle) -> bool {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.has_active_dialog(cx)
    })
    .expect("the window is open")
}

/// The settings the root's actions change, and where its routes go: the
/// language, the zoom, the theme, the Protos and Scripts pages, a
/// server tool's view and Pub/Sub back on the editor.
#[gpui::test]
fn the_roots_actions_change_what_they_name(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, root) = open_root(cx);

    send(cx, handle, &root, LocaleAction::De);
    assert_eq!(stored(cx, |s| s.locale().to_string()), "de");
    send(cx, handle, &root, ZoomAction::In);
    assert_eq!(stored(cx, |s| s.font_rem_px()), Some(DEFAULT_UI_FONT_SIZE + 1.));
    send(cx, handle, &root, ZoomAction::Reset);
    // The default size is stored as no size at all.
    assert_eq!(
        stored(cx, |s| s.font_rem_px().unwrap_or(DEFAULT_UI_FONT_SIZE)),
        DEFAULT_UI_FONT_SIZE
    );
    send(cx, handle, &root, ThemeAction::Dark);
    assert_eq!(stored(cx, |s| s.theme()), Some(ThemeMode::Dark));
    assert!(cx.read(|cx| cx.theme().is_dark()));

    #[cfg(not(target_family = "wasm"))]
    {
        let before_windows = cx.windows().len();
        send(cx, handle, &root, SettingsAction::Protos);
        assert_eq!(stored(cx, |s| s.route()), Route::Home);
        assert_eq!(cx.windows().len(), before_windows + 1);
        let proto_win = *cx.windows().last().expect("proto secondary window");
        cx.update_window(proto_win, |_, window, cx| window.press("escape", cx))
            .expect("proto window open");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), before_windows);

        send(cx, handle, &root, SettingsAction::Scripts);
        assert_eq!(stored(cx, |s| s.route()), Route::Home);
        assert_eq!(cx.windows().len(), before_windows + 1);
        let script_win = *cx.windows().last().expect("script secondary window");
        cx.update_window(script_win, |_, window, cx| window.press("escape", cx))
            .expect("script window open");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), before_windows);
    }

    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.connect_server("scratch".into(), 0, cx));
    });
    cx.run_until_parked();
    send(cx, handle, &root, ServerToolsAction::Monitor);
    assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Monitor));
    send(cx, handle, &root, ServerToolsAction::Persistence);
    assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Persistence));
    send(cx, handle, &root, ServerToolsAction::Pubsub);
    assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Pubsub));
    send(cx, handle, &root, NavAction::Back);
    assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Editor));
}

/// A tab asked for is built on the next frame; ⌘1 goes to the first,
/// a tab's Close takes it away, and ⌘W closes the active tab while
/// there is another.
#[gpui::test]
fn the_roots_tabs_follow_their_actions(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, root) = open_root(cx);
    let tabs = |cx: &mut TestAppContext| root.read_with(cx, |root, _| (root.tabs.len(), root.active_tab));
    assert_eq!(tabs(cx), (1, 0));

    for _ in 0..2 {
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .state()
                .update(cx, |_, cx| cx.emit(GlobalEvent::ServerOpenInNewTab("".into(), 0, true)));
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();
    }
    assert_eq!(tabs(cx), (3, 2));

    send(cx, handle, &root, WorkspaceTabAction::Select(0));
    assert_eq!(tabs(cx), (3, 0));
    send(cx, handle, &root, TabAction::Close(2));
    assert_eq!(tabs(cx).0, 2);
    send(cx, handle, &root, MemuAction::Close);
    assert_eq!(tabs(cx).0, 1);
    send(cx, handle, &root, MemuAction::Close);
    assert_eq!(tabs(cx).0, 1, "the last tab is the app's to close");
}

/// A drag moves a tab and the active one with it; Open in New Tab finds
/// the tab already open on that connection rather than opening a second;
/// the tab menu's Close Right and Close Others leave what they name —
/// and each change is written down for the next launch.
#[gpui::test]
fn the_tab_strip_moves_finds_and_closes_its_tabs(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, root) = open_root(cx);
    open_in_new_tabs(cx, handle, &["a", "b", "c"], true);
    assert_eq!(strip(cx, &root), (owned(&[("", 0), ("a", 0), ("b", 0), ("c", 0)]), 3));

    root.update(cx, |root, cx| root.move_tab(3, 0, cx));
    cx.run_until_parked();
    assert_eq!(strip(cx, &root), (owned(&[("c", 0), ("", 0), ("a", 0), ("b", 0)]), 0));
    assert_eq!(stored(cx, |s| s.open_tabs().to_vec()), strip(cx, &root).0);

    open_in_new_tabs(cx, handle, &["a"], false);
    assert_eq!(strip(cx, &root), (owned(&[("c", 0), ("", 0), ("a", 0), ("b", 0)]), 2));

    send(cx, handle, &root, TabAction::CloseRight(1));
    assert_eq!(strip(cx, &root), (owned(&[("c", 0), ("", 0)]), 1));
    send(cx, handle, &root, TabAction::CloseOthers(0));
    assert_eq!(strip(cx, &root), (owned(&[("c", 0)]), 0));
    assert_eq!(stored(cx, |s| s.open_tabs().to_vec()), owned(&[("c", 0)]));
}

/// A selection made in a tab is that tab's connection from then on. Past
/// the limit, Open in New Tab opens in the tab that is active and says
/// why there is no new one.
#[gpui::test]
fn a_tab_follows_its_selection_and_one_past_the_limit_opens_in_place(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, root) = open_root(cx);
    // Home tabs: no connection, so nothing else has anything to say.
    let home = vec![""; MAX_TABS - 1];
    open_in_new_tabs(cx, handle, &home, true);
    assert_eq!(strip(cx, &root).0.len(), MAX_TABS);

    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .state()
            .update(cx, |_, cx| cx.emit(GlobalEvent::ServerSelected("picked".into(), 2)));
    });
    cx.run_until_parked();
    let (tabs, active) = strip(cx, &root);
    assert_eq!(tabs[active], ("picked".to_string(), 2));
    assert_eq!(stored(cx, |s| s.open_tabs().to_vec()), tabs);

    let shown = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.notifications(cx).len()
        })
        .expect("the window is open")
    };
    let before = shown(cx);
    open_in_new_tabs(cx, handle, &[""], true);
    assert_eq!(shown(cx), before + 1, "the limit is said");
    let (tabs, active) = strip(cx, &root);
    assert_eq!(tabs.len(), MAX_TABS, "no ninth tab");
    assert_eq!(tabs[active], (String::new(), 0), "the active tab took it");
}

/// The tabs a session ended with come back, each on its database: one on
/// a connection that is gone is left out, and the remembered selection's
/// tab is the active one.
#[gpui::test]
fn a_session_s_tabs_come_back_and_the_remembered_one_is_active(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    let entry = |id: &str| RedisServer {
        id: id.to_string(),
        name: id.to_string(),
        ..Default::default()
    };
    set_servers_cache(vec![entry("tab-a"), entry("tab-b")]);
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
            state.set_open_tabs(owned(&[("", 0), ("tab-a", 1), ("gone", 0), ("tab-b", 2)]));
            state.connect_server("tab-b".into(), 2, cx);
        });
    });
    cx.run_until_parked();
    let (_handle, root) = open_root(cx);
    let restored = strip(cx, &root);
    set_servers_cache(before);
    assert_eq!(restored, (owned(&[("", 0), ("tab-a", 1), ("tab-b", 2)]), 2));
}

/// First frame stays dialog-free (welcome modal removed); Esc closes an
/// active dialog without leaving the route, and server tools open cleanly.
#[gpui::test]
fn the_root_opens_its_dialogs(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, root) = open_root(cx);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();
    assert!(!dialog_open(cx, handle), "no welcome modal on empty launch");

    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.connect_server("scratch".into(), 0, cx));
    });
    cx.run_until_parked();
    send(cx, handle, &root, ServerToolsAction::Capabilities);
    assert!(dialog_open(cx, handle), "Capabilities dialog opens");
    let route = stored(cx, |s| s.route());
    send(cx, handle, &root, NavAction::Back);
    assert!(!dialog_open(cx, handle), "Esc closes it");
    assert_eq!(stored(cx, |s| s.route()), route, "and goes nowhere");

    send(cx, handle, &root, ServerToolsAction::Trash);
    assert!(dialog_open(cx, handle), "Trash dialog opens");
    cx.update_window(handle, |_, window, cx| window.close_all_dialogs(cx))
        .expect("the window is open");
    cx.run_until_parked();
}

#[cfg(not(target_family = "wasm"))]
#[gpui::test]
fn whats_new_notification_opens_changelog_dialog(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, root) = open_root(cx);
    root.update(cx, |root, cx| {
        root.desktop.pending_whats_new = Some("0.19.0".to_string());
        cx.notify();
    });
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.notifications(cx).is_empty(), "post-update toast is shown");
        assert!(window.find(WHATS_NEW_NOTIFICATION_ACTION_ID).visible());
        window.click(WHATS_NEW_NOTIFICATION_ACTION_ID, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert!(dialog_open(cx, handle), "clicking action opens changelog dialog");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(WHATS_NEW_DIALOG_NOTES_ID).visible());
    })
    .expect("the window is open");
}

/// The workspace tab strip is hidden with a single tab; with two or more,
/// its trailing New Tab button aligns horizontally with the sidebar's
/// Home band, clicking it opens another Home tab, and reaching `MAX_TABS`
/// disables it instead of growing past the limit.
#[gpui::test]
fn the_workspace_tab_strip_aligns_with_sidebar_and_creates_tabs_until_limit(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, root) = open_root(cx);

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(WORKSPACE_NEW_TAB_ID).is_none(),
            "tab strip stays hidden when only one tab is open"
        );
    })
    .expect("the window is open");

    open_in_new_tabs(cx, handle, &[""], true);
    assert_eq!(strip(cx, &root), (owned(&[("", 0), ("", 0)]), 1));

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let new_btn = window.find(WORKSPACE_NEW_TAB_ID);
        let home_btn = window.find("sidebar-home-item");
        assert!(new_btn.visible());
        assert_ne!(new_btn.disabled(), Some(true));
        let new_center_y = new_btn.bounds().center().y;
        let home_center_y = home_btn.bounds().center().y;
        assert!(
            (new_center_y - home_center_y).abs() <= px(1.0),
            "tab strip new-tab button ({new_center_y:?}) should align with sidebar home ({home_center_y:?})"
        );
        window.click(WORKSPACE_NEW_TAB_ID, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();

    assert_eq!(strip(cx, &root), (owned(&[("", 0), ("", 0), ("", 0)]), 2));

    let remaining = vec![""; MAX_TABS - 3];
    open_in_new_tabs(cx, handle, &remaining, true);
    assert_eq!(strip(cx, &root).0.len(), MAX_TABS);

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let new_btn = window.find(WORKSPACE_NEW_TAB_ID);
        assert_eq!(new_btn.disabled(), Some(true));
        window.click(WORKSPACE_NEW_TAB_ID, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();

    assert_eq!(
        strip(cx, &root).0.len(),
        MAX_TABS,
        "disabled new-tab button must not exceed MAX_TABS"
    );
}

#[gpui::test]
fn deferred_web_session_restore_reconciles_multi_tab_and_empty_server_list(cx: &mut TestAppContext) {
    use crate::states::{UserPreferences, WorkspaceSession};

    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    let entry = |id: &str| RedisServer {
        id: id.to_string(),
        name: id.to_string(),
        ..Default::default()
    };

    // Case 1: Empty server cache at startup + deferred restore keeps remembered session
    // intact during Home boot, then restores valid tabs & active route on initial fetch.
    set_servers_cache(Vec::new());
    let mut session = WorkspaceSession::default();
    session.set_route_and_selection_for_test(
        "config",
        Some(("srv-b".to_string(), 2)),
        owned(&[("srv-a", 0), ("gone", 0), ("srv-b", 2)]),
    );
    let deferred_state = cx.new(|_| ZedisAppState::from_parts(UserPreferences::default(), session, false));
    cx.update(|cx| {
        cx.set_global(ZedisGlobalStore::new(deferred_state.clone()));
        deferred_state.update(cx, |state, cx| state.activate_deferred_boot(cx));
    });
    assert!(stored(cx, |s| s.has_pending_server_restore()));
    assert_eq!(stored(cx, |s| s.route()), Route::Home);

    let (handle, root) = open_root(cx);
    assert_eq!(strip(cx, &root), (owned(&[("", 0)]), 0));

    set_servers_cache(vec![entry("srv-a"), entry("srv-b")]);
    cx.update(|cx| {
        deferred_state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();

    assert!(!stored(cx, |s| s.has_pending_server_restore()));
    assert_eq!(strip(cx, &root), (owned(&[("srv-a", 0), ("srv-b", 2)]), 1));
    assert_eq!(
        stored(cx, |s| s.route()),
        Route::Server {
            id: "srv-b".into(),
            db: 2,
            view: ServerView::Config,
        }
    );

    // Case 2: Initial server list arrives empty `[]` — must still clear pending state and settle on Home.
    set_servers_cache(Vec::new());
    let mut empty_session = WorkspaceSession::default();
    empty_session.set_route_and_selection_for_test(
        "metrics",
        Some(("srv-missing".to_string(), 0)),
        owned(&[("srv-missing", 0)]),
    );
    let empty_state = cx.new(|_| ZedisAppState::from_parts(UserPreferences::default(), empty_session, false));
    cx.update(|cx| {
        cx.set_global(ZedisGlobalStore::new(empty_state.clone()));
        empty_state.update(cx, |state, cx| state.activate_deferred_boot(cx));
    });
    let (handle2, root2) = open_root(cx);
    cx.update(|cx| {
        empty_state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx));
    });
    cx.run_until_parked();
    cx.update_window(handle2, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();

    assert!(!stored(cx, |s| s.has_pending_server_restore()));
    assert_eq!(strip(cx, &root2), (owned(&[("", 0)]), 0));
    assert_eq!(stored(cx, |s| s.route()), Route::Home);

    set_servers_cache(before);
}

#[gpui::test]
fn deferred_restore_keeps_open_tabs_when_navigating_to_protos_or_home_before_servers_load(cx: &mut TestAppContext) {
    use crate::states::{UserPreferences, WorkspaceSession};

    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    let entry = |id: &str| RedisServer {
        id: id.to_string(),
        name: id.to_string(),
        ..Default::default()
    };

    // Case A: Navigate to Route::Protos before /v1/servers resolves.
    set_servers_cache(Vec::new());
    let mut session = WorkspaceSession::default();
    session.set_route_and_selection_for_test(
        "config",
        Some(("srv-b".to_string(), 2)),
        owned(&[("srv-a", 0), ("srv-b", 2)]),
    );
    let state = cx.new(|_| ZedisAppState::from_parts(UserPreferences::default(), session, false));
    cx.update(|cx| {
        cx.set_global(ZedisGlobalStore::new(state.clone()));
        state.update(cx, |state, cx| state.activate_deferred_boot(cx));
    });
    let (handle, root) = open_root(cx);

    cx.update(|cx| state.update(cx, |state, cx| state.go_to(Route::Protos, cx)));
    cx.run_until_parked();
    assert!(stored(cx, |s| s.has_pending_server_restore()));
    assert_eq!(stored(cx, |s| s.route()), Route::Protos);

    set_servers_cache(vec![entry("srv-a"), entry("srv-b")]);
    cx.update(|cx| state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx)));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();

    assert!(!stored(cx, |s| s.has_pending_server_restore()));
    assert_eq!(stored(cx, |s| s.route()), Route::Protos);
    assert_eq!(strip(cx, &root), (owned(&[("srv-a", 0), ("srv-b", 2)]), 1));

    // Case B: Explicitly navigate to Route::Home while already on the boot Home route.
    set_servers_cache(Vec::new());
    let mut home_session = WorkspaceSession::default();
    home_session.set_route_and_selection_for_test(
        "config",
        Some(("srv-b".to_string(), 2)),
        owned(&[("srv-a", 0), ("srv-b", 2)]),
    );
    let home_state = cx.new(|_| ZedisAppState::from_parts(UserPreferences::default(), home_session, false));
    cx.update(|cx| {
        cx.set_global(ZedisGlobalStore::new(home_state.clone()));
        home_state.update(cx, |state, cx| state.activate_deferred_boot(cx));
    });
    let (handle_home, root_home) = open_root(cx);

    cx.update(|cx| home_state.update(cx, |state, cx| state.go_to(Route::Home, cx)));
    cx.run_until_parked();
    assert!(stored(cx, |s| s.has_pending_server_restore()));

    set_servers_cache(vec![entry("srv-a"), entry("srv-b")]);
    cx.update(|cx| home_state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx)));
    cx.run_until_parked();
    cx.update_window(handle_home, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();

    assert_eq!(stored(cx, |s| s.route()), Route::Home);
    assert_eq!(stored(cx, |s| s.selected_server().cloned()), None);
    assert_eq!(
        stored(cx, |s| s.open_tabs().to_vec()),
        owned(&[("srv-a", 0), ("srv-b", 2)])
    );
    assert_eq!(strip(cx, &root_home).0, owned(&[("srv-a", 0), ("srv-b", 2)]));

    // Case C: Protos -> clear_selected_server (sidebar Home) still restores open_tabs.
    set_servers_cache(Vec::new());
    let mut clear_session = WorkspaceSession::default();
    clear_session.set_route_and_selection_for_test(
        "config",
        Some(("srv-b".to_string(), 2)),
        owned(&[("srv-a", 0), ("srv-b", 2)]),
    );
    let clear_state = cx.new(|_| ZedisAppState::from_parts(UserPreferences::default(), clear_session, false));
    cx.update(|cx| {
        cx.set_global(ZedisGlobalStore::new(clear_state.clone()));
        clear_state.update(cx, |state, cx| state.activate_deferred_boot(cx));
    });
    let (handle_clear, root_clear) = open_root(cx);
    cx.update(|cx| {
        clear_state.update(cx, |state, cx| {
            state.go_to(Route::Protos, cx);
            state.clear_selected_server(cx);
        });
    });
    cx.run_until_parked();
    set_servers_cache(vec![entry("srv-a"), entry("srv-b")]);
    cx.update(|cx| clear_state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx)));
    cx.run_until_parked();
    cx.update_window(handle_clear, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();

    assert_eq!(stored(cx, |s| s.route()), Route::Home);
    assert_eq!(strip(cx, &root_clear).0, owned(&[("srv-a", 0), ("srv-b", 2)]));

    set_servers_cache(before);
}

#[gpui::test]
fn deferred_restore_preserves_active_tab_across_inplace_startup_deep_link(cx: &mut TestAppContext) {
    use crate::helpers::DeepLink;
    use crate::states::{UserPreferences, WorkspaceSession};

    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    let entry = |id: &str| RedisServer {
        id: id.to_string(),
        name: id.to_string(),
        ..Default::default()
    };

    set_servers_cache(Vec::new());
    let mut session = WorkspaceSession::default();
    session.set_route_and_selection_for_test(
        "config",
        Some(("srv-b".to_string(), 2)),
        owned(&[("srv-a", 0), ("srv-b", 2)]),
    );
    let state = cx.new(|_| ZedisAppState::from_parts(UserPreferences::default(), session, false));
    cx.update(|cx| {
        cx.set_global(ZedisGlobalStore::new(state.clone()));
        state.update(cx, |state, cx| state.activate_deferred_boot(cx));
    });
    let (handle, root) = open_root(cx);

    // Initial server list loads, followed immediately (before prepare_frame) by an
    // in-place startup deep link to `srv-c` Metrics view.
    set_servers_cache(vec![entry("srv-a"), entry("srv-b"), entry("srv-c")]);
    cx.update(|cx| state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx)));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_deep_link(
                DeepLink {
                    server: "srv-c".to_string(),
                    db: Some(1),
                    key: Some("k1".to_string()),
                    view: Some("metrics".to_string()),
                },
                cx,
            );
        });
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();

    // Tab 0 ("srv-a") stays intact; the restored active tab (index 1, previously "srv-b")
    // handles the in-place deep link to ("srv-c", 1).
    assert_eq!(strip(cx, &root), (owned(&[("srv-a", 0), ("srv-c", 1)]), 1));
    assert_eq!(
        stored(cx, |s| s.route()),
        Route::Server {
            id: "srv-c".into(),
            db: 1,
            view: ServerView::Metrics,
        }
    );
    assert_eq!(
        stored(cx, |s| s.open_tabs().to_vec()),
        owned(&[("srv-a", 0), ("srv-c", 1)])
    );
    root.read_with(cx, |root, cx| {
        assert_ne!(
            root.tabs[0].content.read(cx).server_state().read(cx).server_id(),
            "srv-c"
        );
    });

    set_servers_cache(before);
}

#[gpui::test]
fn deferred_restore_enforces_max_tabs_when_pending_new_tab_coincides_with_restore(cx: &mut TestAppContext) {
    use crate::helpers::DeepLink;
    use crate::states::{UserPreferences, WorkspaceSession};

    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    let entry = |id: &str| RedisServer {
        id: id.to_string(),
        name: id.to_string(),
        ..Default::default()
    };

    let saved_tabs = owned(&[
        ("s1", 0),
        ("s2", 0),
        ("s3", 0),
        ("s4", 0),
        ("s5", 0),
        ("s6", 0),
        ("s7", 0),
        ("s8", 0),
    ]);
    let mut servers: Vec<RedisServer> = (1..=9).map(|i| entry(&format!("s{i}"))).collect();
    set_servers_cache(Vec::new());
    let mut session = WorkspaceSession::default();
    session.set_route_and_selection_for_test("editor", Some(("s2".to_string(), 0)), saved_tabs);
    let state = cx.new(|_| ZedisAppState::from_parts(UserPreferences::default(), session, false));
    cx.update(|cx| {
        cx.set_global(ZedisGlobalStore::new(state.clone()));
        state.update(cx, |state, cx| state.activate_deferred_boot(cx));
    });
    let (handle, root) = open_root(cx);

    set_servers_cache(std::mem::take(&mut servers));
    cx.update(|cx| state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx)));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_deep_link(
                DeepLink {
                    server: "s9".to_string(),
                    db: Some(0),
                    key: None,
                    view: Some("editor".to_string()),
                },
                cx,
            );
        });
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();

    let (tabs, active) = strip(cx, &root);
    assert_eq!(tabs.len(), tabs::MAX_TABS);
    assert_eq!(active, 1);
    assert_eq!(
        tabs,
        owned(&[
            ("s1", 0),
            ("s9", 0),
            ("s3", 0),
            ("s4", 0),
            ("s5", 0),
            ("s6", 0),
            ("s7", 0),
            ("s8", 0)
        ])
    );
    assert_eq!(
        stored(cx, |s| s.route()),
        Route::Server {
            id: "s9".into(),
            db: 0,
            view: ServerView::Editor,
        }
    );

    set_servers_cache(before);
}

#[gpui::test]
fn opening_server_metrics_focuses_alerting_tab_and_db_preserving_tabs_and_alerts(cx: &mut TestAppContext) {
    use crate::connection::save_servers;
    use crate::db::get_alert_rules_manager;
    use crate::states::MetricsTab;
    use crate::test_support::hold_the_alert_snapshot;
    use zedis_core::alerts::{AlertComparator, AlertMetric, AlertRule, AlertSample};

    init_ui(cx);
    let _list = hold_the_server_list();
    let _alerts = hold_the_alert_snapshot();
    get_active_alerts_snapshot().clear();
    let before = get_servers().unwrap_or_default();

    let servers = vec![
        RedisServer {
            id: "alert-srv".to_string(),
            name: "Alerting".to_string(),
            ..Default::default()
        },
        RedisServer {
            id: "other-srv".to_string(),
            name: "Other".to_string(),
            ..Default::default()
        },
        RedisServer {
            id: "unopened-srv".to_string(),
            name: "Unopened".to_string(),
            default_db: Some(4),
            ..Default::default()
        },
    ];
    smol::block_on(save_servers(servers)).expect("save servers");

    get_alert_rules_manager()
        .save_rules(
            "alert-srv",
            true,
            vec![AlertRule {
                metric: AlertMetric::LinkOffline,
                enabled: true,
                comparator: AlertComparator::Above,
                threshold: 0.0,
                sustained_secs: 0,
                cooldown_secs: 60,
            }],
            None,
        )
        .expect("save alert rules");

    let (handle, root) = open_root(cx);
    // Tab 0: ("alert-srv", 0) with no alerts
    // Tab 1: ("alert-srv", 3) with Failed status and LinkOffline alert
    // Tab 2 (active foreground): ("other-srv", 1)
    open_in_new_tabs(cx, handle, &["alert-srv", "other-srv"], true);
    cx.update(|cx| {
        root.update(cx, |root, cx| {
            root.tabs[0]
                .content
                .read(cx)
                .server_state()
                .update(cx, |state, _| state.bind_failed_server_for_test("alert-srv", 0));
            root.tabs[0].server_id = "alert-srv".to_string();
            root.tabs[0].db = 0;

            let alerting_state = root.tabs[1].content.read(cx).server_state();
            alerting_state.update(cx, |state, cx| {
                state.bind_failed_server_for_test("alert-srv", 3);
                state.evaluate_alert_sample_for_test(
                    AlertSample {
                        timestamp_ms: 10_000,
                        link_offline: true,
                        ..Default::default()
                    },
                    cx,
                );
                assert_eq!(state.active_alerts().len(), 1);
            });
            root.tabs[1].server_id = "alert-srv".to_string();
            root.tabs[1].db = 3;

            root.tabs[2]
                .content
                .read(cx)
                .server_state()
                .update(cx, |state, _| state.bind_failed_server_for_test("other-srv", 1));
            root.tabs[2].server_id = "other-srv".to_string();
            root.tabs[2].db = 1;
            root.active_tab = 2;
            root.sync_active_alerts(cx);
        });
        cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
            state.set_pending_metrics_tab(Some(MetricsTab::RawInfo));
            state.focus_open_server_metrics("other-srv".into(), 1, cx);
        });
    });
    cx.run_until_parked();

    // Trigger the tray alert jump for `alert-srv`.
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.open_server_metrics("alert-srv".to_string(), cx));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();

    // Preferred the alerting `db == 3` tab (index 1), preserved both sibling tabs
    // (`("alert-srv", 0)` and `("other-srv", 1)`), switched to Metrics Overview,
    // and kept `active_alerts` + snapshot intact without resetting `Failed` state.
    assert_eq!(
        strip(cx, &root),
        (owned(&[("alert-srv", 0), ("alert-srv", 3), ("other-srv", 1)]), 1)
    );
    assert_eq!(
        stored(cx, |s| s.selected_server().cloned()),
        Some(("alert-srv".to_string(), 3))
    );
    assert_eq!(
        stored(cx, |s| s.route()),
        Route::Server {
            id: "alert-srv".into(),
            db: 3,
            view: ServerView::Metrics,
        }
    );
    assert_eq!(
        stored(cx, |s| s.pending_metrics_tab()),
        None,
        "consumed by ZedisMetrics"
    );
    root.read_with(cx, |root, cx| {
        let tab1_state = root.tabs[1].content.read(cx).server_state().read(cx);
        assert_eq!(tab1_state.db(), 3);
        assert_eq!(tab1_state.active_alerts().len(), 1);
        assert_eq!(tab1_state.active_alerts()[0].metric, AlertMetric::LinkOffline);
        let tab2_state = root.tabs[2].content.read(cx).server_state().read(cx);
        assert_eq!(tab2_state.server_id(), "other-srv");
        assert_eq!(tab2_state.db(), 1);
    });
    assert_eq!(get_active_alerts_snapshot().count_for("alert-srv"), 1);

    // Fallback when no open tab matches `unopened-srv`: uses `open_db_for` (db=4)
    // and opens a new tab instead of overwriting the active `alert-srv` tab.
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
            state.open_server_metrics("unopened-srv".to_string(), cx);
        });
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();

    assert_eq!(
        strip(cx, &root),
        (
            owned(&[
                ("alert-srv", 0),
                ("alert-srv", 3),
                ("other-srv", 1),
                ("unopened-srv", 4)
            ]),
            3
        )
    );
    assert_eq!(
        stored(cx, |s| s.route()),
        Route::Server {
            id: "unopened-srv".into(),
            db: 4,
            view: ServerView::Metrics,
        }
    );
    root.read_with(cx, |root, cx| {
        let tab1_state = root.tabs[1].content.read(cx).server_state().read(cx);
        assert_eq!(tab1_state.active_alerts().len(), 1);
    });

    get_active_alerts_snapshot().clear();
    smol::block_on(save_servers(before)).expect("restore servers");
}

#[gpui::test]
fn server_form_actions_open_modal_without_leaving_server_route_or_dropping_editor_suite(cx: &mut TestAppContext) {
    use gpui::ElementId;
    use std::sync::Arc;

    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    // Connect while cache is empty so `select()` fails locally without spawning `async-io` I/O,
    // then populate the cache + emit `ServerListUpdated` for sidebar and edit/clone forms.
    set_servers_cache(Vec::new());

    let (handle, root) = open_root(cx);
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.connect_server("srv-form-test".into(), 0, cx));
    });
    cx.run_until_parked();
    cx.update(|cx| {
        root.update(cx, |root, cx| {
            root.active_content()
                .read(cx)
                .server_state()
                .update(cx, |state, _| state.bind_failed_server_for_test("srv-form-test", 0));
        });
    });
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("window open");
    cx.run_until_parked();

    // Visit a survives_navigation tool panel (`Config`) while cache is still empty so no `async-io`
    // socket dial starts, then return to `Editor` so both `editor_suite` and a kept `tool_views`
    // slot exist on the active tab.
    send(cx, handle, &root, ServerToolsAction::Config);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("window open");
    send(cx, handle, &root, ServerToolsAction::Config);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("window open");

    set_servers_cache(vec![RedisServer {
        id: "srv-form-test".to_string(),
        name: "Form Cache".to_string(),
        host: "127.0.0.1".to_string(),
        port: 46399,
        ..Default::default()
    }]);
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |_, cx| cx.emit(GlobalEvent::ServerListUpdated));
    });
    cx.run_until_parked();

    let expected_route = Route::Server {
        id: "srv-form-test".into(),
        db: 0,
        view: ServerView::Editor,
    };
    assert_eq!(stored(cx, |s| s.route()), expected_route);
    let suite_ids = root.read_with(cx, |root, cx| {
        let content = root.active_content().read(cx);
        assert!(content.has_kept_tool_view(ServerView::Config));
        let ids = content.editor_suite_entity_ids();
        assert!(ids.0.is_some() && ids.1.is_some(), "editor_suite must be built");
        ids
    });

    let field_host = ElementId::NamedChild(Arc::new("dialog-form".into()), "field-host".into());

    // 1) Right-click Edit… in the sidebar opens the form modal over Route::Server.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click("sidebar-srv-srv-form-test", cx);
    })
    .expect("window open");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // ServerMenu order: Open (0), OpenInNewTab (1), separator (2), Edit (3)
        window.within("popup-menu").click(3, cx);
    })
    .expect("window open");
    cx.run_until_parked();

    assert!(dialog_open(cx, handle), "Edit… must open modal dialog");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(field_host.clone()).value(), Some("127.0.0.1"));
    })
    .expect("window open");
    assert_eq!(stored(cx, |s| s.route()), expected_route);
    root.read_with(cx, |root, cx| {
        let content = root.active_content().read(cx);
        assert_eq!(content.editor_suite_entity_ids(), suite_ids);
        assert!(content.has_kept_tool_view(ServerView::Config));
    });

    send(cx, handle, &root, NavAction::Back);
    assert!(!dialog_open(cx, handle));

    // 2) `new_server` (File -> New Connection) opens modal without dropping editor_suite.
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.new_server(cx));
    });
    cx.run_until_parked();
    assert!(dialog_open(cx, handle), "new_server must open modal dialog");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(field_host.clone()).value(), Some(""));
    })
    .expect("window open");
    assert_eq!(stored(cx, |s| s.route()), expected_route);
    root.read_with(cx, |root, cx| {
        let content = root.active_content().read(cx);
        assert_eq!(content.editor_suite_entity_ids(), suite_ids);
        assert!(content.has_kept_tool_view(ServerView::Config));
    });

    send(cx, handle, &root, NavAction::Back);
    assert!(!dialog_open(cx, handle));

    // 3) `clone_server` opens modal without dropping editor_suite.
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.clone_server("srv-form-test", cx));
    });
    cx.run_until_parked();
    assert!(dialog_open(cx, handle), "clone_server must open modal dialog");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(field_host).value(), Some("127.0.0.1"));
    })
    .expect("window open");
    assert_eq!(stored(cx, |s| s.route()), expected_route);
    root.read_with(cx, |root, cx| {
        assert_eq!(root.active_content().read(cx).editor_suite_entity_ids(), suite_ids);
    });

    send(cx, handle, &root, NavAction::Back);
    assert!(!dialog_open(cx, handle));
    set_servers_cache(before);
}

#[gpui::test]
fn protos_and_scripts_are_non_destructive_and_escape_never_strands(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    set_servers_cache(Vec::new());

    let (handle, root) = open_root(cx);

    // 1) Route::Protos & Route::Scripts when selected_server is None:
    // NavAction::Back (Escape) falls back to Route::Home instead of stranding.
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.go_to(Route::Protos, cx));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("window open");
    assert_eq!(stored(cx, |s| s.route()), Route::Protos);
    send(cx, handle, &root, NavAction::Back);
    assert_eq!(stored(cx, |s| s.route()), Route::Home);

    #[cfg(not(target_family = "wasm"))]
    {
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .clone()
                .update(cx, |state, cx| state.go_to(Route::Scripts, cx));
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("window open");
        assert_eq!(stored(cx, |s| s.route()), Route::Scripts);
        send(cx, handle, &root, NavAction::Back);
        assert_eq!(stored(cx, |s| s.route()), Route::Home);
    }

    // 2) From an active Route::Server, both SettingsAction::Protos / Scripts
    // (secondary windows) AND Route::Protos / Scripts preserve editor_suite.
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.connect_server("srv-nav-test".into(), 0, cx));
    });
    cx.run_until_parked();
    set_servers_cache(vec![RedisServer {
        id: "srv-nav-test".to_string(),
        name: "Nav Cache".to_string(),
        host: "127.0.0.1".to_string(),
        port: 46399,
        ..Default::default()
    }]);
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |_, cx| cx.emit(GlobalEvent::ServerListUpdated));
        root.update(cx, |root, cx| {
            root.active_content()
                .read(cx)
                .server_state()
                .update(cx, |state, _| state.bind_failed_server_for_test("srv-nav-test", 0));
        });
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("window open");
    cx.run_until_parked();

    let server_route = Route::Server {
        id: "srv-nav-test".into(),
        db: 0,
        view: ServerView::Editor,
    };
    let suite_ids = root.read_with(cx, |root, cx| {
        let ids = root.active_content().read(cx).editor_suite_entity_ids();
        assert!(ids.0.is_some() && ids.1.is_some());
        ids
    });

    #[cfg(not(target_family = "wasm"))]
    {
        let before_windows = cx.windows().len();
        send(cx, handle, &root, SettingsAction::Protos);
        assert_eq!(stored(cx, |s| s.route()), server_route);
        assert_eq!(cx.windows().len(), before_windows + 1);
        root.read_with(cx, |root, cx| {
            assert_eq!(root.active_content().read(cx).editor_suite_entity_ids(), suite_ids);
        });
        let proto_win = *cx.windows().last().expect("proto secondary window");
        cx.update_window(proto_win, |_, window, cx| window.press("escape", cx))
            .expect("proto window open");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), before_windows);

        send(cx, handle, &root, SettingsAction::Scripts);
        assert_eq!(stored(cx, |s| s.route()), server_route);
        assert_eq!(cx.windows().len(), before_windows + 1);
        root.read_with(cx, |root, cx| {
            assert_eq!(root.active_content().read(cx).editor_suite_entity_ids(), suite_ids);
        });
        let script_win = *cx.windows().last().expect("script secondary window");
        cx.update_window(script_win, |_, window, cx| window.press("escape", cx))
            .expect("script window open");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), before_windows);
    }

    // Direct Route::Protos -> NavAction::Back preserves editor_suite too.
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.go_to(Route::Protos, cx));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("window open");
    root.read_with(cx, |root, cx| {
        assert_eq!(root.active_content().read(cx).editor_suite_entity_ids(), suite_ids);
    });
    send(cx, handle, &root, NavAction::Back);
    assert_eq!(stored(cx, |s| s.route()), server_route);
    root.read_with(cx, |root, cx| {
        assert_eq!(root.active_content().read(cx).editor_suite_entity_ids(), suite_ids);
    });

    set_servers_cache(before);
}

#[gpui::test]
fn dirty_workspace_tab_shows_indicator_and_guards_tab_close(cx: &mut TestAppContext) {
    use crate::states::{DataFormat, KeyType, RedisBytesValue, RedisValue, RedisValueData};
    use std::sync::Arc;

    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    set_servers_cache(Vec::new());

    let (handle, root) = open_root(cx);
    open_in_new_tabs(cx, handle, &["srv-dirty", "srv-clean"], true);
    assert_eq!(root.read_with(cx, |r, _| r.tabs.len()), 3);

    // Closing a clean tab is instant with zero dialog.
    let clean_tab_id = root.read_with(cx, |r, _| r.tabs[2].content.entity_id().as_u64() as usize);
    cx.update_window(handle, |_, window, cx| {
        window.click(("content-tab-close", clean_tab_id), cx);
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
    })
    .expect("close clean tab");
    cx.run_until_parked();
    assert_eq!(root.read_with(cx, |r, _| r.tabs.len()), 2);

    // Activate tab 0 (Home/srv-dirty), open server editor route with a value, and mark dirty.
    cx.update_window(handle, |_, window, cx| {
        root.update(cx, |r, cx| {
            r.activate_tab(0, Some(window), cx);
            r.project_active_tab(cx);
        });
    })
    .expect("activate tab 0");
    cx.run_until_parked();

    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.connect_server("srv-dirty".into(), 0, cx));
    });
    cx.run_until_parked();

    cx.update(|cx| {
        root.read(cx)
            .active_content()
            .read(cx)
            .server_state()
            .update(cx, |s, cx| {
                s.select_key("k:tab".into(), cx);
            });
    });
    cx.run_until_parked();
    cx.update(|cx| {
        use crate::states::ServerEvent;
        root.read(cx)
            .active_content()
            .read(cx)
            .server_state()
            .update(cx, |s, cx| {
                s.show_value_for_test(RedisValue {
                    key_type: KeyType::String,
                    data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                        format: DataFormat::Text,
                        bytes: "tab-origin".into(),
                        text: Some("tab-origin".into()),
                        ..Default::default()
                    }))),
                    ..Default::default()
                });
                cx.emit(ServerEvent::ValueLoaded);
            });
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
    })
    .expect("render editor in tab 0");

    let tab0_id = root.read_with(cx, |r, cx| {
        let content = r.tabs[0].content.clone();
        let editor = content
            .read(cx)
            .value_editor_for_test()
            .expect("value editor initialized");
        let bytes_editor = editor
            .read(cx)
            .bytes_editor_for_test()
            .expect("bytes editor initialized");
        (content.entity_id().as_u64() as usize, bytes_editor)
    });

    cx.update_window(handle, |_, window, cx| {
        let editor_state = tab0_id.1.read(cx).editor_state_for_test();
        editor_state.update(cx, |state, cx| state.focus(window, cx));
        window.render_frame(cx);
        window.input("-dirty", cx);
    })
    .expect("modify tab 0 bytes editor");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(root.read(cx).tabs[0].content.read(cx).has_unsaved_edits(cx));
        assert!(window.find(("content-tab-dirty", tab0_id.0)).visible());

        // Clicking tab close button prompts; Cancel preserves tab 0 and its edits.
        window.click(("content-tab-close", tab0_id.0), cx);
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx), "dirty tab close must confirm");
        window.click("zedis-dialog-cancel", cx);
    })
    .expect("cancel dirty tab close");
    cx.run_until_parked();
    assert_eq!(root.read_with(cx, |r, _| r.tabs.len()), 2);

    // Cmd+W (MemuAction::Close) on dirty active tab prompts; OK closes tab.
    send(cx, handle, &root, MemuAction::Close);
    assert!(dialog_open(cx, handle));
    cx.update_window(handle, |_, window, cx| {
        window.click("zedis-dialog-ok", cx);
    })
    .expect("confirm close dirty tab");
    cx.run_until_parked();
    assert_eq!(root.read_with(cx, |r, _| r.tabs.len()), 1);

    set_servers_cache(before);
}

#[gpui::test]
fn status_bar_db_switcher_works_across_server_views_and_guards_unsaved_edits(cx: &mut TestAppContext) {
    use crate::states::{DataFormat, KeyType, RedisBytesValue, RedisValue, RedisValueData, ServerEvent};
    use crate::views::{KEY_TREE_DB_MENU_ID, STATUS_BAR_DB_SELECT_ID, TestDbOverride};
    use std::collections::HashMap;
    use std::sync::Arc;

    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    set_servers_cache(Vec::new());

    let (handle, root) = open_root(cx);
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.connect_server("srv-bar-db".into(), 0, cx));
    });
    cx.run_until_parked();
    cx.update(|cx| {
        root.update(cx, |root, cx| {
            root.active_content()
                .read(cx)
                .server_state()
                .update(cx, |state, _| state.bind_failed_server_for_test("srv-bar-db", 0));
        });
    });

    let seed_status_db = |cx: &mut TestAppContext, db: usize| {
        cx.update_window(handle, |_, window, cx| {
            let status_bar = root.read(cx).active_content().read(cx).status_bar();
            status_bar.update(cx, |bar, cx| {
                bar.seed_db_for_test(
                    TestDbOverride {
                        server_id: "srv-bar-db".into(),
                        db,
                        databases: 4,
                        databases_known: true,
                        is_cluster: false,
                        keyspace: HashMap::new(),
                    },
                    window,
                    cx,
                );
            });
            window.render_frame(cx);
        })
        .expect("window open");
        cx.run_until_parked();
    };

    // 1) Switch DB from Metrics view (non-Editor) via the status bar DB popover.
    send(cx, handle, &root, ServerToolsAction::Metrics);
    assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Metrics));
    seed_status_db(cx, 0);
    cx.update_window(handle, |_, window, cx| {
        window.click(STATUS_BAR_DB_SELECT_ID, cx);
        window.render_frame(cx);
        assert!(window.find(KEY_TREE_DB_MENU_ID).visible());
        window.click(("zedis-db-option", 2usize), cx);
    })
    .expect("switch db from metrics");
    cx.run_until_parked();
    assert_eq!(
        stored(cx, |s| s.route()),
        Route::Server {
            id: "srv-bar-db".into(),
            db: 2,
            view: ServerView::Metrics,
        }
    );

    // 2) Dirty the value editor, switch to Pub/Sub (keeping editor_suite), then switch DB
    //    via the status bar -> dirty guard prompts before leaving DB 2.
    send(cx, handle, &root, NavAction::Back);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render editor");
    cx.update(|cx| {
        root.read(cx)
            .active_content()
            .read(cx)
            .server_state()
            .update(cx, |s, cx| {
                s.select_key("k:bar-db".into(), cx);
            });
    });
    cx.run_until_parked();
    cx.update(|cx| {
        root.read(cx)
            .active_content()
            .read(cx)
            .server_state()
            .update(cx, |s, cx| {
                s.show_value_for_test(RedisValue {
                    key_type: KeyType::String,
                    data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                        format: DataFormat::Text,
                        bytes: "origin".into(),
                        text: Some("origin".into()),
                        ..Default::default()
                    }))),
                    ..Default::default()
                });
                cx.emit(ServerEvent::ValueLoaded);
            });
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        let bytes_editor = root
            .read(cx)
            .active_content()
            .read(cx)
            .value_editor_for_test()
            .expect("editor initialized")
            .read(cx)
            .bytes_editor_for_test()
            .expect("bytes editor initialized");
        let editor_state = bytes_editor.read(cx).editor_state_for_test();
        editor_state.update(cx, |state, cx| state.focus(window, cx));
        window.render_frame(cx);
        window.input("-edited", cx);
    })
    .expect("edit bytes editor");
    cx.run_until_parked();
    assert!(root.read_with(cx, |r, cx| r.active_content().read(cx).has_unsaved_edits(cx)));

    send(cx, handle, &root, ServerToolsAction::Pubsub);
    assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Pubsub));
    assert!(root.read_with(cx, |r, cx| r.active_content().read(cx).has_unsaved_edits(cx)));
    seed_status_db(cx, 2);

    cx.update_window(handle, |_, window, cx| {
        window.click(STATUS_BAR_DB_SELECT_ID, cx);
        window.render_frame(cx);
        assert!(window.find(KEY_TREE_DB_MENU_ID).visible());
        window.click(("zedis-db-option", 3usize), cx);
        window.render_frame(cx);
        assert!(
            window.has_active_dialog(cx),
            "dirty edit must guard status bar DB switch"
        );
        window.click("zedis-dialog-cancel", cx);
    })
    .expect("cancel dirty switch from pubsub");
    cx.run_until_parked();
    assert_eq!(
        stored(cx, |s| s.selected_server().cloned()),
        Some(("srv-bar-db".into(), 2))
    );

    cx.update_window(handle, |_, window, cx| {
        window.click(STATUS_BAR_DB_SELECT_ID, cx);
        window.render_frame(cx);
        window.click(("zedis-db-option", 3usize), cx);
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        window.click("zedis-dialog-ok", cx);
    })
    .expect("confirm dirty switch from pubsub");
    cx.run_until_parked();
    assert_eq!(
        stored(cx, |s| s.route()),
        Route::Server {
            id: "srv-bar-db".into(),
            db: 3,
            view: ServerView::Pubsub,
        }
    );

    set_servers_cache(before);
}

#[gpui::test]
fn terminal_activation_from_tool_panels_and_maximize_close_controls(cx: &mut TestAppContext) {
    use crate::helpers::EditorAction;
    use crate::views::{TERM_CLOSE_BTN_ID, TERM_MAXIMIZE_BTN_ID};

    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    set_servers_cache(Vec::new());

    let (handle, root) = open_root(cx);
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.connect_server("srv-term-ux".into(), 0, cx));
    });
    cx.run_until_parked();
    cx.update(|cx| {
        root.update(cx, |root, cx| {
            root.active_content()
                .read(cx)
                .server_state()
                .update(cx, |state, _| state.bind_failed_server_for_test("srv-term-ux", 0));
        });
    });

    // 1) Navigate to Metrics, verify status bar Terminal button starts unselected,
    //    clicking it switches to Editor with Terminal open and selected.
    send(cx, handle, &root, ServerToolsAction::Metrics);
    assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Metrics));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("zedis-status-bar-server-terminal").selected(), Some(false));
        window.click("zedis-status-bar-server-terminal", cx);
    })
    .expect("click status bar terminal from metrics");
    cx.run_until_parked();

    let server_state = root.read_with(cx, |r, cx| r.active_content().read(cx).server_state());
    assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Editor));
    assert!(server_state.read_with(cx, |s, _| s.is_terminal()));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("zedis-status-bar-server-terminal").selected(), Some(true));
        assert!(window.find("key-tree-more-dropdown").visible());
        assert!(window.find(TERM_MAXIMIZE_BTN_ID).visible());
        assert_eq!(window.find(TERM_MAXIMIZE_BTN_ID).selected(), Some(false));
        assert!(window.find(TERM_CLOSE_BTN_ID).visible());
    })
    .expect("terminal open in editor");

    // 2) Maximize hides Key Tree and expands Terminal; Restore brings Key Tree back.
    cx.update_window(handle, |_, window, cx| {
        window.click(TERM_MAXIMIZE_BTN_ID, cx);
    })
    .expect("click maximize");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(TERM_MAXIMIZE_BTN_ID).selected(), Some(true));
        assert!(window.try_find("key-tree-more-dropdown").is_none());
        window.click(TERM_MAXIMIZE_BTN_ID, cx);
    })
    .expect("click restore");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(TERM_MAXIMIZE_BTN_ID).selected(), Some(false));
        assert!(window.find("key-tree-more-dropdown").visible());
    })
    .expect("key tree restored");

    // 3) Maximize, switch away to Metrics (button unselected while off Editor), then Cmd+J
    //    returns to Editor with Terminal open and Key Tree restored (un-maximized).
    cx.update_window(handle, |_, window, cx| {
        window.click(TERM_MAXIMIZE_BTN_ID, cx);
    })
    .expect("maximize again");
    cx.run_until_parked();
    send(cx, handle, &root, ServerToolsAction::Metrics);
    assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Metrics));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("zedis-status-bar-server-terminal").selected(), Some(false));
    })
    .expect("terminal button unselected on metrics");

    send(cx, handle, &root, EditorAction::Cmd);
    assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Editor));
    assert!(server_state.read_with(cx, |s, _| s.is_terminal()));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("key-tree-more-dropdown").visible());
        assert_eq!(window.find(TERM_MAXIMIZE_BTN_ID).selected(), Some(false));
        assert_eq!(window.find("zedis-status-bar-server-terminal").selected(), Some(true));
    })
    .expect("Cmd+J returns to Editor with terminal open and key tree un-maximized");

    // 4) Close button returns to Value Editor; NavAction::Back also closes Terminal when open.
    cx.update_window(handle, |_, window, cx| {
        window.click(TERM_CLOSE_BTN_ID, cx);
    })
    .expect("click terminal close");
    cx.run_until_parked();
    assert!(!server_state.read_with(cx, |s, _| s.is_terminal()));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("zedis-status-bar-server-terminal").selected(), Some(false));
    })
    .expect("terminal closed by button");

    // Re-open with Cmd+J from Metrics while terminal was closed, then close with NavAction::Back.
    send(cx, handle, &root, ServerToolsAction::Metrics);
    send(cx, handle, &root, EditorAction::Cmd);
    assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Editor));
    assert!(server_state.read_with(cx, |s, _| s.is_terminal()));
    send(cx, handle, &root, NavAction::Back);
    assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Editor));
    assert!(!server_state.read_with(cx, |s, _| s.is_terminal()));

    set_servers_cache(before);
}

#[gpui::test]
fn monitor_and_keyspace_survive_hops_auto_pause_and_jump_across_dbs(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    set_servers_cache(Vec::new());

    let (handle, root) = open_root_with_size(cx, px(1440.), px(800.));
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.connect_server("srv-obs-jump".into(), 0, cx));
    });
    cx.run_until_parked();
    cx.update(|cx| {
        root.update(cx, |root, cx| {
            root.active_content()
                .read(cx)
                .server_state()
                .update(cx, |state, _| state.bind_failed_server_for_test("srv-obs-jump", 0));
        });
    });

    // 1) Visit Monitor on db 0, populate rows (including db 3 key with space) + active stream/sample.
    send(cx, handle, &root, ServerToolsAction::Monitor);
    assert_eq!(stored(cx, |s| s.route().server_view()), Some(ServerView::Monitor));
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render monitor view");
    let monitor = root
        .read_with(cx, |r, cx| r.active_content().read(cx).monitor_for_test())
        .expect("monitor view mounted");
    let monitor_id = monitor.entity_id();
    monitor.update(cx, |m, cx| {
        m.seed_live_session_for_test(
            &[
                r#"1700000001.000 [0 10.0.0.1:5000] "ping" "hello""#,
                r#"1700000002.000 [3 10.0.0.1:5000] "get" "user profile:9""#,
            ],
            Some(("10.0.0.1:5000", "GET", "user profile:9")),
            cx,
        );
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("text-td-action-0-5-0").is_some());
        assert!(window.try_find("text-td-action-1-5-0").is_none());
        window.within(("row", 0usize)).hover(("table-cell", 5usize), cx);
        window.click("text-td-action-0-5-0", cx);
    })
    .expect("click open key on monitor db 3 row");
    cx.run_until_parked();

    let server_state = root.read_with(cx, |r, cx| r.active_content().read(cx).server_state());
    assert_eq!(
        stored(cx, |s| s.route()),
        Route::Server {
            id: "srv-obs-jump".into(),
            db: 3,
            view: ServerView::Editor,
        }
    );
    assert_eq!(server_state.read_with(cx, |s, _| s.db()), 3);
    assert_eq!(
        server_state.read_with(cx, |s, _| s.key().map(|k| k.to_string())),
        Some("user profile:9".into())
    );
    assert!(root.read_with(cx, |r, cx| {
        r.active_content().read(cx).has_kept_tool_view(ServerView::Monitor)
    }));
    monitor.read_with(cx, |m, _| {
        assert!(!m.is_monitoring_for_test(), "leaving Monitor must auto-stop live feed");
        assert!(!m.has_live_tasks_for_test());
        assert_eq!(m.captured_row_count_for_test(), 2);
        assert_eq!(m.sample_total_for_test(), Some(1));
    });

    // Return to Monitor: retained instance still holds rows and finished sample summary.
    send(cx, handle, &root, ServerToolsAction::Monitor);
    let monitor_revisited = root
        .read_with(cx, |r, cx| r.active_content().read(cx).monitor_for_test())
        .expect("retained monitor");
    assert_eq!(monitor_revisited.entity_id(), monitor_id);
    monitor_revisited.read_with(cx, |m, _| {
        assert_eq!(m.captured_row_count_for_test(), 2);
        assert_eq!(m.sample_total_for_test(), Some(1));
    });

    // 2) Visit Keyspace Notifications on db 3, open a key belonging to db 1, and hop back.
    send(cx, handle, &root, ServerToolsAction::KeyspaceNotifications);
    assert_eq!(
        stored(cx, |s| s.route().server_view()),
        Some(ServerView::KeyspaceNotifications)
    );
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render ksn view");
    let ksn = root
        .read_with(cx, |r, cx| {
            r.active_content().read(cx).keyspace_notifications_for_test()
        })
        .expect("ksn view mounted");
    let ksn_id = ksn.entity_id();
    ksn.update(cx, |k, cx| {
        k.seed_live_subscription_for_test(cx);
        k.ingest_test_notification(1, "session:42", "set", cx);
        assert!(k.is_subscribed_for_test());
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(("ks-open-key", 0usize), cx);
    })
    .expect("click open key on ksn db 1 row");
    cx.run_until_parked();

    assert_eq!(
        stored(cx, |s| s.route()),
        Route::Server {
            id: "srv-obs-jump".into(),
            db: 1,
            view: ServerView::Editor,
        }
    );
    assert_eq!(server_state.read_with(cx, |s, _| s.db()), 1);
    assert_eq!(
        server_state.read_with(cx, |s, _| s.key().map(|k| k.to_string())),
        Some("session:42".into())
    );
    assert!(root.read_with(cx, |r, cx| {
        r.active_content()
            .read(cx)
            .has_kept_tool_view(ServerView::KeyspaceNotifications)
    }));
    ksn.read_with(cx, |k, _| {
        assert!(!k.is_subscribed_for_test(), "leaving KSN must auto-stop subscription");
        assert_eq!(k.captured_counts_for_test(), (1, 1));
    });

    send(cx, handle, &root, ServerToolsAction::KeyspaceNotifications);
    let ksn_revisited = root
        .read_with(cx, |r, cx| {
            r.active_content().read(cx).keyspace_notifications_for_test()
        })
        .expect("retained ksn");
    assert_eq!(ksn_revisited.entity_id(), ksn_id);
    ksn_revisited.read_with(cx, |k, _| {
        assert_eq!(k.captured_counts_for_test(), (1, 1));
    });

    // 3) Closing a tab immediately stops active Monitor/KSN streams, and going Home drops retained panels.
    open_in_new_tabs(cx, handle, &["srv-obs-jump"], true);
    send(cx, handle, &root, ServerToolsAction::Monitor);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render tab 2 monitor");
    let tab2_monitor = root
        .read_with(cx, |r, cx| r.active_content().read(cx).monitor_for_test())
        .expect("tab 2 monitor mounted");
    tab2_monitor.update(cx, |m, cx| {
        m.seed_live_session_for_test(&[r#"1700000001.000 [0 10.0.0.1:5000] "get" "tab:k""#], None, cx);
        assert!(m.is_monitoring_for_test());
    });
    root.update(cx, |r, cx| r.close_tab(1, cx));
    cx.run_until_parked();
    tab2_monitor.read_with(cx, |m, _| {
        assert!(!m.is_monitoring_for_test(), "closing tab must stop active Monitor");
        assert!(!m.has_live_tasks_for_test());
    });

    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.clear_selected_server(cx));
    });
    cx.run_until_parked();
    assert!(!root.read_with(cx, |r, cx| {
        r.active_content().read(cx).has_kept_tool_view(ServerView::Monitor)
    }));
    assert!(!root.read_with(cx, |r, cx| {
        r.active_content()
            .read(cx)
            .has_kept_tool_view(ServerView::KeyspaceNotifications)
    }));

    set_servers_cache(before);
}

#[gpui::test]
fn item_13_multi_tab_and_add_connection_discoverability(cx: &mut TestAppContext) {
    use crate::helpers::shortcut_reference;
    use crate::states::i18n_shortcuts;
    use crate::views::SIDEBAR_ADD_SERVER_ID;
    use gpui::{Modifiers, VisualTestContext};

    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    set_servers_cache(vec![
        RedisServer {
            id: "srv-it13-a".into(),
            name: "alpha-srv".into(),
            host: "127.0.0.1".into(),
            port: 46379,
            tls: Some(true),
            tls_server_name: Some("invalid host".into()),
            ..Default::default()
        },
        RedisServer {
            id: "srv-it13-b".into(),
            name: "beta-srv".into(),
            host: "127.0.0.1".into(),
            port: 46380,
            tls: Some(true),
            tls_server_name: Some("invalid host".into()),
            ..Default::default()
        },
    ]);

    let (handle, root) = open_root(cx);
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.connect_server("srv-it13-a".into(), 0, cx));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("window open");
    let expected_route = Route::Server {
        id: "srv-it13-a".into(),
        db: 0,
        view: ServerView::Editor,
    };
    let suite_ids = root.read_with(cx, |r, cx| r.active_content().read(cx).editor_suite_entity_ids());

    // 1) Sidebar `+` button opens connection form modal without leaving Route::Server or dropping editor_suite.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(SIDEBAR_ADD_SERVER_ID, cx);
    })
    .expect("click sidebar add button");
    cx.run_until_parked();
    assert!(dialog_open(cx, handle), "sidebar + must open connection dialog");
    assert_eq!(stored(cx, |s| s.route()), expected_route);
    assert_eq!(
        root.read_with(cx, |r, cx| r.active_content().read(cx).editor_suite_entity_ids()),
        suite_ids
    );
    send(cx, handle, &root, NavAction::Back);
    assert!(!dialog_open(cx, handle));

    // 2) `WorkspaceTabAction::New` opens a fresh Home tab, and `⌘/` lists `new_tab`.
    send(cx, handle, &root, WorkspaceTabAction::New);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render tab 2");
    assert_eq!(strip(cx, &root), (owned(&[("srv-it13-a", 0), ("", 0)]), 1));

    let has_new_tab_shortcut = shortcut_reference()
        .into_iter()
        .any(|g| g.items.iter().any(|(_, desc)| *desc == "new_tab"));
    assert!(has_new_tab_shortcut);
    root.update(cx, Zedis::toggle_shortcuts);
    cx.run_until_parked();
    let mut vcx = VisualTestContext::from_window(handle, cx);
    vcx.simulate_accessibility_activation();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let new_tab_label = i18n_shortcuts(cx, "new_tab").to_string();
        assert!(
            window
                .debug_a11y_tree_json()
                .expect("a11y tree")
                .contains(&new_tab_label)
        );
    });
    root.update(cx, Zedis::toggle_shortcuts);
    cx.run_until_parked();

    // 3) ⌘K "New tab" creates tab 3, and ⌘+Enter on `beta-srv` opens tab 4.
    root.update(cx, Zedis::toggle_command_palette);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.input("new tab", cx);
        window.render_frame(cx);
    })
    .expect("type New tab in ⌘K");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.press("enter", cx);
    })
    .expect("press enter in ⌘K");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render tab 3");
    assert_eq!(strip(cx, &root), (owned(&[("srv-it13-a", 0), ("", 0), ("", 0)]), 2));

    root.update(cx, Zedis::toggle_command_palette);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.input("beta-srv", cx);
        window.render_frame(cx);
    })
    .expect("type beta-srv in ⌘K");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.press("secondary-enter", cx);
    })
    .expect("secondary-enter server in ⌘K");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render tab 4");
    assert_eq!(
        strip(cx, &root),
        (owned(&[("srv-it13-a", 0), ("", 0), ("", 0), ("srv-it13-b", 0)]), 3)
    );

    // 4) On Home tab: ⌘-click reveals existing server tab; right-click opens context menu -> Open in new tab.
    send(cx, handle, &root, WorkspaceTabAction::Select(1));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let secondary = Modifiers::secondary_key(cx);
        window.click_with_modifiers("servers-card-srv-it13-a", secondary, cx);
    })
    .expect("secondary-click Home card");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("revealed tab 0");
    assert_eq!(
        strip(cx, &root),
        (owned(&[("srv-it13-a", 0), ("", 0), ("", 0), ("srv-it13-b", 0)]), 0)
    );

    send(cx, handle, &root, WorkspaceTabAction::Select(1));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click("servers-card-srv-it13-b", cx);
    })
    .expect("right-click Home card");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // Item 1 in context menu is "Open in new tab".
        window.within("popup-menu").click(1usize, cx);
    })
    .expect("click Open in new tab in context menu");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("render tab 5");
    assert_eq!(
        strip(cx, &root),
        (
            owned(&[
                ("srv-it13-a", 0),
                ("", 0),
                ("", 0),
                ("srv-it13-b", 0),
                ("srv-it13-b", 0)
            ]),
            4
        )
    );

    set_servers_cache(before);
}

#[gpui::test]
fn toggle_sidebar_action_and_hotkey_toggle_collapsed_state(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let (handle, root) = open_root(cx);

    assert!(!stored(cx, |s| s.sidebar_collapsed()));

    // Pressing secondary-b (⌘B / Ctrl+B) toggles sidebar collapsed state.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let focus = root.read(cx).active_content().read(cx).focus_handle();
        focus.focus(window, cx);
        window.press("secondary-b", cx);
    })
    .expect("press secondary-b");
    cx.run_until_parked();
    assert!(stored(cx, |s| s.sidebar_collapsed()));

    // Dispatching ToggleSidebar directly restores expanded sidebar.
    send(cx, handle, &root, ToggleSidebar);
    assert!(!stored(cx, |s| s.sidebar_collapsed()));
}

#[gpui::test]
fn disabling_restore_session_on_startup_opens_only_home_tab_across_boot_modes(cx: &mut TestAppContext) {
    use crate::states::{UserPreferences, WorkspaceSession};

    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    let entry = |id: &str| RedisServer {
        id: id.to_string(),
        name: id.to_string(),
        ..Default::default()
    };
    set_servers_cache(vec![entry("srv-314-a"), entry("srv-314-b")]);

    let make_prefs =
        || -> UserPreferences { toml::from_str("restore_session_on_startup = false").expect("valid prefs toml") };
    let make_session = || {
        let mut session = WorkspaceSession::default();
        session.set_route_and_selection_for_test(
            "config",
            Some(("srv-314-b".to_string(), 2)),
            owned(&[("srv-314-a", 0), ("srv-314-b", 2)]),
        );
        session
    };

    // Case 1: Desktop-like boot (`servers_ready = true`).
    let desktop_state = cx.new(|_| ZedisAppState::from_parts(make_prefs(), make_session(), true));
    cx.update(|cx| {
        cx.set_global(ZedisGlobalStore::new(desktop_state.clone()));
    });
    let (_handle1, root1) = open_root(cx);
    assert_eq!(strip(cx, &root1), (owned(&[("", 0)]), 0));
    assert_eq!(stored(cx, |s| s.route()), Route::Home);
    assert_eq!(stored(cx, |s| s.selected_server().cloned()), None);

    // Case 2: Web-like deferred boot (`servers_ready = false` -> `on_initial_server_list_loaded`).
    let web_state = cx.new(|_| ZedisAppState::from_parts(make_prefs(), make_session(), false));
    cx.update(|cx| {
        cx.set_global(ZedisGlobalStore::new(web_state.clone()));
        web_state.update(cx, |state, cx| state.activate_deferred_boot(cx));
    });
    let (handle2, root2) = open_root(cx);
    cx.update(|cx| {
        web_state.update(cx, |state, cx| state.on_initial_server_list_loaded(cx));
    });
    cx.run_until_parked();
    cx.update_window(handle2, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();

    assert!(!stored(cx, |s| s.has_pending_server_restore()));
    assert_eq!(strip(cx, &root2), (owned(&[("", 0)]), 0));
    assert_eq!(stored(cx, |s| s.route()), Route::Home);
    assert_eq!(stored(cx, |s| s.selected_server().cloned()), None);

    set_servers_cache(before);
}
