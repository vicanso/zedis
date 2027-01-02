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
use crate::helpers::{fuzzy_score_prepared, prepare_fuzzy_query};
use crate::states::{
    LoadedKeys, MetricsTab, RedisKeySpaceStats, Route, ServerToolsAction, ServerView, ZedisGlobalStore,
};
use crate::test_support::init_ui;
use gpui::{AppContext, TestAppContext, px, size};
use gpui_kit::component::Root;
use gpui_kit::test::TestWindowExt;
use std::collections::HashMap;

/// A row runs on a click — down and up on the row — not on the press:
/// pressing and dragging off cancels, a drag from the panel out to the
/// backdrop does not close it, and only a whole click on the backdrop does.
#[gpui::test]
fn rows_and_backdrop_commit_on_click_not_on_mouse_down(cx: &mut TestAppContext) {
    use gpui::{ElementId, MouseButton, point};
    use gpui_kit::test::TestEventExt;

    init_ui(cx);
    let server_state = cx.new(|_| ZedisServerState::default());
    let mut palette = None;
    let handle: gpui::AnyWindowHandle = cx
        .open_window(size(px(600.), px(400.)), |window, cx| {
            let page_focus = cx.focus_handle();
            let view = cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus, window, cx));
            palette = Some(view.clone());
            Root::new(view, window, cx)
        })
        .into();
    let palette = palette.expect("the window built the palette");
    let row: ElementId = ("zedis-palette-row", 0_usize).into();
    let open = |cx: &mut TestAppContext| {
        palette.update(cx, |palette, cx| {
            if !palette.is_open() {
                palette.toggle(cx);
            }
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("the window is open");
        cx.run_until_parked();
        // A benign command to run: it only changes the route.
        cx.update_window(handle, |_, window, cx| {
            let query = palette.read(cx).query.clone();
            query.update(cx, |state, cx| state.set_value("settings", window, cx));
            window.render_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
    };
    let is_open = |cx: &mut TestAppContext| palette.read_with(cx, |palette, _| palette.is_open());
    let backdrop = point(px(6.), px(390.));

    // Pressed but not released: nothing runs.
    open(cx);
    let row_center = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let center = window.find(row.clone()).bounds().center();
            window.pointer_move(center, None, cx);
            window.pointer_down(center, MouseButton::Left, cx);
            center
        })
        .expect("the window is open");
    cx.run_until_parked();
    assert!(is_open(cx), "a press alone must not run the row");

    // Dragged off the row (still inside the panel) and released: cancelled.
    cx.update_window(handle, |_, window, cx| {
        let off = point(row_center.x, row_center.y - px(36.));
        window.pointer_move(off, Some(MouseButton::Left), cx);
        window.pointer_up(off, MouseButton::Left, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert!(is_open(cx), "releasing off the row must not run it");

    // Pressed in the panel, released on the backdrop: not a backdrop click.
    cx.update_window(handle, |_, window, cx| {
        window.pointer_move(row_center, None, cx);
        window.pointer_down(row_center, MouseButton::Left, cx);
        window.pointer_move(backdrop, Some(MouseButton::Left), cx);
        window.pointer_up(backdrop, MouseButton::Left, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert!(is_open(cx), "a drag out of the panel must not close it");

    // A whole click on the row runs it, and running closes the palette.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(row.clone(), cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert!(!is_open(cx), "a click runs the row");

    // A press on the backdrop alone keeps it open; the release closes it.
    open(cx);
    cx.update_window(handle, |_, window, cx| {
        window.pointer_move(backdrop, None, cx);
        window.pointer_down(backdrop, MouseButton::Left, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert!(is_open(cx), "a press on the backdrop alone must not close it");
    cx.update_window(handle, |_, window, cx| {
        window.pointer_up(backdrop, MouseButton::Left, cx)
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert!(!is_open(cx), "a whole click on the backdrop closes it");
}

/// The Tools menu's dialogs are commands too, and the recycle bin is
/// found by the names the issue looked for it by — "trash" and
/// "deleted" as well as its own (#221).
#[gpui::test]
fn the_recycle_bin_is_a_command_found_as_trash(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, cx| {
            state.go_to(
                Route::Server {
                    id: "server-1".into(),
                    db: 0,
                    view: ServerView::Editor,
                },
                cx,
            )
        });
    });
    let server_state = cx.new(|_| ZedisServerState::default());
    let mut palette = None;
    cx.open_window(size(px(600.), px(400.)), |window, cx| {
        let page_focus = cx.focus_handle();
        let view = cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus, window, cx));
        palette = Some(view.clone());
        Root::new(view, window, cx)
    });
    let palette = palette.expect("the window built the palette");

    palette.update(cx, |palette, cx| {
        let finds_the_bin = |query: &str| {
            let items = palette.build_items(Scope::General, query, cx);
            ZedisCommandPalette::ranked(&items, query)
                .first()
                .is_some_and(|&ix| matches!(items[ix].command, PaletteCommand::Tool(ServerToolsAction::Trash)))
        };
        for query in ["recycle", "trash", "deleted"] {
            assert!(finds_the_bin(query), "{query}");
        }
        // The other dialogs are listed with it.
        let items = palette.build_items(Scope::Commands, "", cx);
        for action in [
            ServerToolsAction::ImportKeys,
            ServerToolsAction::ExportKeys,
            ServerToolsAction::CompareKeys,
            ServerToolsAction::Capabilities,
            ServerToolsAction::TroubleshootingReport,
        ] {
            assert!(
                items
                    .iter()
                    .any(|item| matches!(item.command, PaletteCommand::Tool(listed) if listed == action)),
                "{action:?}"
            );
        }
        // Command stats & Raw INFO jump straight to their Metrics sub-tab.
        for tab in [MetricsTab::CommandStats, MetricsTab::RawInfo] {
            assert!(
                items
                    .iter()
                    .any(|item| matches!(item.command, PaletteCommand::MetricsTab(listed) if listed == tab)),
                "{tab:?}"
            );
        }
    });
}

/// The title-bar menu's application items are commands too: About is
/// found by "about" and by "version", the word someone checking which
/// build is running would type, and the chores are listed beside it
/// (#240).
#[gpui::test]
fn about_is_a_command_found_as_version(cx: &mut TestAppContext) {
    init_ui(cx);
    let server_state = cx.new(|_| ZedisServerState::default());
    let mut palette = None;
    cx.open_window(size(px(600.), px(400.)), |window, cx| {
        let page_focus = cx.focus_handle();
        let view = cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus, window, cx));
        palette = Some(view.clone());
        Root::new(view, window, cx)
    });
    let palette = palette.expect("the window built the palette");

    palette.update(cx, |palette, cx| {
        for query in ["about", "version"] {
            let items = palette.build_items(Scope::General, query, cx);
            let first = ZedisCommandPalette::ranked(&items, query).first().copied();
            assert!(
                first.is_some_and(|ix| matches!(items[ix].command, PaletteCommand::AppChore(AppChore::About))),
                "{query}"
            );
        }
        let items = palette.build_items(Scope::Commands, "", cx);
        for chore in [AppChore::OpenLogs, AppChore::ExportDiagnostics] {
            assert!(
                items
                    .iter()
                    .any(|item| matches!(item.command, PaletteCommand::AppChore(listed) if listed == chore)),
                "{chore:?}"
            );
        }
    });
}

/// The palette lives as long as the window, so its search field is
/// worded again when the language changes after it was built — it kept
/// the English it was built in (#222).
#[gpui::test]
fn the_search_placeholder_follows_a_language_change(cx: &mut TestAppContext) {
    init_ui(cx);
    let set_locale = |locale: &str, cx: &mut TestAppContext| {
        let locale = locale.to_string();
        cx.update(|cx| {
            let store = cx.global::<ZedisGlobalStore>().clone();
            store.update(cx, |state, _| state.set_locale(locale));
        });
    };
    set_locale("en", cx);
    let server_state = cx.new(|_| ZedisServerState::default());
    let mut palette = None;
    let handle = cx.open_window(size(px(600.), px(400.)), |window, cx| {
        let page_focus = cx.focus_handle();
        let view = cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus, window, cx));
        palette = Some(view.clone());
        Root::new(view, window, cx)
    });
    let palette = palette.expect("the window built the palette");
    let placeholder = |cx: &mut TestAppContext| {
        palette.read_with(cx, |palette, cx| {
            palette.query.read(cx).presentation().placeholder().to_string()
        })
    };
    assert_eq!(placeholder(cx), "Search servers and keys");

    set_locale("zh", cx);
    // Opened as `toggle` opens it, without the favorites it reads from
    // the local database.
    palette.update(cx, |palette, cx| {
        palette.open = true;
        cx.notify();
    });
    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    assert_eq!(placeholder(cx), "搜索服务器与键");
}

#[test]
fn top_matching_keys_matches_full_sort_and_bounds_cap() {
    use crate::states::KeyType;

    let mut keys = LoadedKeys::new();
    for i in 0..250usize {
        let k = if i % 2 == 0 {
            format!("user:{i:03}:profile")
        } else {
            format!("cache:user:{i:03}")
        };
        keys.insert(SharedString::from(k), KeyType::Hash);
    }
    let query = "user";
    let prepared = prepare_fuzzy_query(query);
    let mut full: Vec<(i32, &SharedString, &'static str)> = keys
        .iter()
        .filter_map(|(k, t)| fuzzy_score_prepared(&prepared, k).map(|s| (s, k, t.as_str())))
        .collect();
    full.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    full.truncate(KEY_RESULT_CAP);

    let top = top_matching_keys(&keys, query);
    assert_eq!(top.len(), KEY_RESULT_CAP);
    assert_eq!(top, full);
}

#[gpui::test]
fn database_switch_commands_reflect_known_fallback_and_cluster(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt;

    struct DbPaletteHost(gpui::Entity<ZedisCommandPalette>);
    impl gpui::Render for DbPaletteHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.clone()
        }
    }

    init_ui(cx);
    let mut palette_entity: Option<gpui::Entity<ZedisCommandPalette>> = None;
    let handle = cx.open_window(gpui::size(px(960.), px(600.)), |window, cx| {
        let server_state = cx.new(|_| ZedisServerState::new());
        let page_focus = cx.focus_handle();
        let palette = cx.new(|cx| ZedisCommandPalette::new(server_state, page_focus, window, cx));
        palette_entity = Some(palette.clone());
        let view = cx.new(|_| DbPaletteHost(palette));
        Root::new(view, window, cx)
    });
    let palette = palette_entity.expect("palette created");

    cx.update(|cx| {
        // Known 4-DB server exposes Switch to database 0..3 + Switch database….
        let mut items = Vec::new();
        push_database_commands(
            &mut items,
            &DbCommandSource {
                databases: 4,
                databases_known: true,
                is_cluster: false,
                current_db: 0,
                keyspace: None,
            },
            "en",
            cx,
        );
        let labels: Vec<String> = items.iter().map(|i| i.label.to_string()).collect();
        assert_eq!(
            labels,
            vec![
                "Switch to database 0",
                "Switch to database 1",
                "Switch to database 2",
                "Switch to database 3",
                "Switch database…",
            ]
        );

        // Fallback (CONFIG blocked, empty keyspace) still exposes db 0 + Switch database….
        let mut items = Vec::new();
        push_database_commands(
            &mut items,
            &DbCommandSource {
                databases: 1,
                databases_known: false,
                is_cluster: false,
                current_db: 0,
                keyspace: None,
            },
            "en",
            cx,
        );
        let labels: Vec<String> = items.iter().map(|i| i.label.to_string()).collect();
        assert_eq!(labels, vec!["Switch to database 0", "Switch database…"]);

        // Fallback with INFO keyspace db0 & db7 includes both + Switch database….
        let mut items = Vec::new();
        let ks = HashMap::from([
            (
                "db0".into(),
                RedisKeySpaceStats {
                    keys: 5,
                    ..Default::default()
                },
            ),
            (
                "db7".into(),
                RedisKeySpaceStats {
                    keys: 2,
                    ..Default::default()
                },
            ),
        ]);
        push_database_commands(
            &mut items,
            &DbCommandSource {
                databases: 16,
                databases_known: false,
                is_cluster: false,
                current_db: 0,
                keyspace: Some(&ks),
            },
            "en",
            cx,
        );
        let labels: Vec<String> = items.iter().map(|i| i.label.to_string()).collect();
        assert_eq!(
            labels,
            vec!["Switch to database 0", "Switch to database 7", "Switch database…"]
        );

        // Single-DB cluster exposes nothing.
        let mut items = Vec::new();
        push_database_commands(
            &mut items,
            &DbCommandSource {
                databases: 1,
                databases_known: true,
                is_cluster: true,
                current_db: 0,
                keyspace: None,
            },
            "en",
            cx,
        );
        assert!(items.is_empty());
    });

    // Executing "Switch database…" opens the Switch database dialog.
    cx.update_window(handle.into(), |_, window, cx| {
        palette.update(cx, |this, cx| {
            this.execute(&PaletteCommand::OpenSwitchDatabaseDialog, false, false, window, cx);
        });
        assert!(window.has_active_dialog(cx));
    })
    .expect("window open");
}

#[gpui::test]
fn empty_general_query_shows_sectioned_defaults(cx: &mut TestAppContext) {
    use crate::connection::{RedisServer, get_servers, set_servers_cache};
    use crate::test_support::hold_the_server_list;

    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    set_servers_cache(vec![RedisServer {
        id: "srv-default-1".into(),
        name: "local-dev".into(),
        host: "127.0.0.1".into(),
        port: 6379,
        ..Default::default()
    }]);

    let server_state = cx.new(|_| ZedisServerState::default());
    let mut palette = None;
    let handle = cx.open_window(size(px(640.), px(480.)), |window, cx| {
        let page_focus = cx.focus_handle();
        let view = cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus, window, cx));
        palette = Some(view.clone());
        Root::new(view, window, cx)
    });
    let palette = palette.expect("palette built");

    // On Home (not in server context): Connections + Quick actions, no server routes.
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, cx| state.clear_selected_server(cx));
    });
    palette.update(cx, |palette, cx| {
        let items = palette.build_items(Scope::General, "", cx);
        assert!(
            items.iter().any(
                |it| it.section == Some(PaletteSection::Servers) && matches!(it.command, PaletteCommand::Server(_))
            )
        );
        assert!(items.iter().any(|it| {
            it.section == Some(PaletteSection::QuickActions) && matches!(it.command, PaletteCommand::OpenSettings)
        }));
        assert!(
            !items
                .iter()
                .any(|it| matches!(it.command, PaletteCommand::Route(Route::Server { .. })))
        );
    });

    // In server context: Recent keys + Quick actions (excluding active Editor) + Connections.
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, cx| state.connect_server("srv-default-1".into(), 0, cx));
    });
    palette.update(cx, |palette, cx| {
        palette.recent_keys = vec!["session:42".into(), "user:7".into()];
        let items = palette.build_items(Scope::General, "", cx);
        assert_eq!(
            items
                .iter()
                .filter(|it| it.section == Some(PaletteSection::RecentKeys))
                .map(|it| it.label.as_ref())
                .collect::<Vec<_>>(),
            vec!["session:42", "user:7"]
        );
        assert!(items.iter().any(|it| {
            it.section == Some(PaletteSection::QuickActions)
                && matches!(
                    it.command,
                    PaletteCommand::Route(Route::Server {
                        view: ServerView::Metrics,
                        ..
                    })
                )
        }));
        assert!(!items.iter().any(|it| {
            matches!(
                it.command,
                PaletteCommand::Route(Route::Server {
                    view: ServerView::Editor,
                    ..
                })
            )
        }));
        assert!(items.iter().any(|it| {
            it.section == Some(PaletteSection::QuickActions)
                && matches!(
                    it.command,
                    PaletteCommand::Route(Route::Server {
                        view: ServerView::Pubsub,
                        ..
                    })
                )
        }));
        assert!(
            items.iter().any(
                |it| it.section == Some(PaletteSection::Servers) && matches!(it.command, PaletteCommand::Server(_))
            )
        );
        palette.open = true;
        palette.items_signature = None;
        cx.notify();
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("zedis-palette-section", 0usize)).is_some());
    })
    .expect("window open");

    set_servers_cache(before);
}

#[gpui::test]
fn command_palette_enforces_catalog_gates_for_missing_denied_floors_and_readonly(cx: &mut TestAppContext) {
    use crate::connection::{CommandStatus, ServerCommand, ServerFeatures};

    init_ui(cx);
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, cx| {
            state.go_to(
                Route::Server {
                    id: "server-1".into(),
                    db: 0,
                    view: ServerView::Editor,
                },
                cx,
            )
        });
    });
    let server_state = cx.new(|_| ZedisServerState::default());
    let mut palette = None;
    cx.open_window(size(px(640.), px(480.)), |window, cx| {
        let page_focus = cx.focus_handle();
        let view = cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus, window, cx));
        palette = Some(view.clone());
        Root::new(view, window, cx)
    });
    let palette = palette.expect("palette built");

    server_state.update(cx, |state, cx| {
        let mut features = ServerFeatures::default();
        features.set(ServerCommand::SlowlogGet, CommandStatus::Missing);
        features.set(ServerCommand::ClientList, CommandStatus::Denied);
        // Redis 7.4 without TimeSeries module: Hotkeys & TimeSeriesExplorer must hide pre-probe.
        state.set_facts_for_test("7.4.0", false, false, features, cx);
    });
    cx.run_until_parked();

    palette.update(cx, |palette, cx| {
        let items = palette.build_items(Scope::Commands, "", cx);
        let has_view = |target: ServerView| {
            items
                .iter()
                .any(|it| matches!(it.command, PaletteCommand::Route(Route::Server { view, .. }) if view == target))
        };
        assert!(!has_view(ServerView::Slowlog), "missing command must hide route in ⌘K");
        assert!(!has_view(ServerView::Hotkeys), "pre-8.6 server must hide Hotkeys in ⌘K");
        assert!(
            !has_view(ServerView::TimeSeriesExplorer),
            "server without TimeSeries module must hide TimeSeriesExplorer in ⌘K"
        );
        let clients_item = items
            .iter()
            .find(|it| {
                matches!(
                    it.command,
                    PaletteCommand::Route(Route::Server {
                        view: ServerView::Clients,
                        ..
                    })
                )
            })
            .expect("denied route remains listed with hint");
        assert!(!clients_item.hint.is_empty());
        assert!(
            items
                .iter()
                .any(|it| matches!(it.command, PaletteCommand::Tool(ServerToolsAction::ImportKeys))),
            "writable connection lists ImportKeys in ⌘K"
        );
    });

    server_state.update(cx, |state, cx| state.toggle_readonly(cx));
    cx.run_until_parked();

    palette.update(cx, |palette, cx| {
        let items = palette.build_items(Scope::Commands, "", cx);
        assert!(
            !items
                .iter()
                .any(|it| matches!(it.command, PaletteCommand::Tool(ServerToolsAction::ImportKeys))),
            "readonly connection omits ImportKeys from ⌘K"
        );
    });
}

#[gpui::test]
fn new_tab_command_and_secondary_enter_open_tabs(cx: &mut TestAppContext) {
    use crate::connection::{RedisServer, get_servers, set_servers_cache};
    use crate::states::GlobalEvent;
    use crate::test_support::hold_the_server_list;
    use std::cell::RefCell;
    use std::rc::Rc;

    init_ui(cx);
    let _list = hold_the_server_list();
    let before = get_servers().unwrap_or_default();
    set_servers_cache(vec![RedisServer {
        id: "srv-cmd-tab".into(),
        name: "alpha-tab".into(),
        host: "127.0.0.1".into(),
        port: 6379,
        ..Default::default()
    }]);

    let opened: Rc<RefCell<Vec<(String, usize, bool)>>> = Rc::default();
    cx.update(|cx| {
        let global = cx.global::<ZedisGlobalStore>().state();
        let opened = opened.clone();
        cx.subscribe(&global, move |_, event, _| {
            if let GlobalEvent::ServerOpenInNewTab(id, db, dup) = event {
                opened.borrow_mut().push((id.to_string(), *db, *dup));
            }
        })
        .detach();
    });

    let server_state = cx.new(|_| ZedisServerState::default());
    let mut palette = None;
    let handle = cx.open_window(size(px(640.), px(480.)), |window, cx| {
        let page_focus = cx.focus_handle();
        let view = cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus, window, cx));
        palette = Some(view.clone());
        Root::new(view, window, cx)
    });
    let handle: gpui::AnyWindowHandle = handle.into();
    let palette = palette.expect("palette built");

    // 1) "New tab" appears in both Commands scope and empty Quick actions, and running it emits ServerOpenInNewTab("", 0, true).
    palette.update(cx, |palette, cx| {
        assert!(
            palette
                .build_items(Scope::Commands, "", cx)
                .iter()
                .any(|it| matches!(it.command, PaletteCommand::NewTab))
        );
        assert!(
            palette
                .build_items(Scope::General, "", cx)
                .iter()
                .any(|it| matches!(it.command, PaletteCommand::NewTab))
        );
        palette.toggle(cx);
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let query = palette.read(cx).query.clone();
        query.update(cx, |state, cx| state.set_value("new tab", window, cx));
        window.render_frame(cx);
        window.press("enter", cx);
    })
    .expect("execute new tab");
    cx.run_until_parked();
    assert_eq!(*opened.borrow(), vec![(String::new(), 0, true)]);
    assert!(!palette.read_with(cx, |p, _| p.is_open()));

    // 2) `secondary-enter` on a server row emits reveal_or_open_server_tab (duplicate = false).
    opened.borrow_mut().clear();
    palette.update(cx, |palette, cx| palette.toggle(cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let query = palette.read(cx).query.clone();
        query.update(cx, |state, cx| state.set_value("alpha-tab", window, cx));
        window.render_frame(cx);
        window.press("secondary-enter", cx);
    })
    .expect("secondary-enter server row");
    cx.run_until_parked();
    assert_eq!(*opened.borrow(), vec![("srv-cmd-tab".to_string(), 0, false)]);
    assert!(!palette.read_with(cx, |p, _| p.is_open()));

    set_servers_cache(before);
}

#[gpui::test]
fn commands_include_terminal_sidebar_connection_search_settings_and_render_shortcut_hints(cx: &mut TestAppContext) {
    use super::items::PaletteCommand;
    use crate::helpers::{has_script_decoders, hot_key_label};
    use gpui_kit::base::test_support::texts;

    init_ui(cx);
    let server_state = cx.new(|_| ZedisServerState::default());
    let mut palette = None;
    let handle: gpui::AnyWindowHandle = cx
        .open_window(size(px(720.), px(520.)), |window, cx| {
            let page_focus = cx.focus_handle();
            let view = cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus, window, cx));
            palette = Some(view.clone());
            Root::new(view, window, cx)
        })
        .into();
    let palette = palette.expect("palette built");

    // On Home (no active server): global commands exist, server-only ones stay hidden.
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, cx| state.clear_selected_server(cx));
    });
    palette.update(cx, |palette, cx| {
        let items = palette.build_items(Scope::Commands, "", cx);
        assert!(
            items
                .iter()
                .any(|it| matches!(it.command, PaletteCommand::ToggleSidebar))
        );
        assert!(items.iter().any(|it| matches!(it.command, PaletteCommand::MultiSearch)));
        assert!(
            items
                .iter()
                .any(|it| matches!(it.command, PaletteCommand::NewConnection))
        );
        assert!(items.iter().any(|it| matches!(it.command, PaletteCommand::OpenProtos)));
        assert_eq!(
            items.iter().any(|it| matches!(it.command, PaletteCommand::OpenScripts)),
            has_script_decoders()
        );
        assert!(
            !items
                .iter()
                .any(|it| matches!(it.command, PaletteCommand::ToggleTerminal))
        );
        assert!(
            !items
                .iter()
                .any(|it| matches!(it.command, PaletteCommand::EditConnection))
        );
    });

    // On an active server route: connection commands & trailing shortcut hints render for matching queries.
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, cx| {
            state.go_to(
                Route::Server {
                    id: "srv-cmd-cov".into(),
                    db: 0,
                    view: ServerView::Editor,
                },
                cx,
            );
        });
    });
    palette.update(cx, |palette, cx| palette.toggle(cx));
    cx.run_until_parked();

    let expected_terminal_kbd = hot_key_label("terminal").expect("terminal hotkey label");
    let expected_sidebar_kbd = hot_key_label("toggle_sidebar").expect("toggle_sidebar hotkey label");

    cx.update_window(handle, |_, window, cx| {
        let query = palette.read(cx).query.clone();
        query.update(cx, |state, cx| state.set_value("terminal", window, cx));
        window.render_frame(cx);
        let rendered: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
        let terminal_label = i18n_command_palette(cx, "cmd_toggle_terminal").to_string();
        assert!(rendered.iter().any(|t| t == &terminal_label), "{rendered:?}");
        assert!(rendered.iter().any(|t| t == &expected_terminal_kbd), "{rendered:?}");
    })
    .expect("render terminal query");

    // Toggle terminal from Editor route flips terminal pane open.
    assert!(!server_state.read_with(cx, |s, _| s.is_terminal()));
    cx.update_window(handle, |_, window, cx| {
        window.press("enter", cx);
    })
    .expect("run Toggle terminal");
    cx.run_until_parked();
    assert!(server_state.read_with(cx, |s, _| s.is_terminal()));

    // Query "sidebar" shows Toggle sidebar + trailing ⌘B / Ctrl+B hint, and running it collapses sidebar.
    palette.update(cx, |palette, cx| palette.toggle(cx));
    cx.run_until_parked();
    assert!(!cx.read(|cx| cx.global::<ZedisGlobalStore>().read(cx).sidebar_collapsed()));
    cx.update_window(handle, |_, window, cx| {
        let query = palette.read(cx).query.clone();
        query.update(cx, |state, cx| state.set_value("sidebar", window, cx));
        window.render_frame(cx);
        let rendered: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
        let sidebar_label = i18n_command_palette(cx, "cmd_toggle_sidebar").to_string();
        assert!(rendered.iter().any(|t| t == &sidebar_label), "{rendered:?}");
        assert!(rendered.iter().any(|t| t == &expected_sidebar_kbd), "{rendered:?}");
        window.press("enter", cx);
    })
    .expect("run Toggle sidebar");
    cx.run_until_parked();
    assert!(cx.read(|cx| cx.global::<ZedisGlobalStore>().read(cx).sidebar_collapsed()));
}

#[gpui::test]
fn command_palette_write_access_follows_lock_unlock_readonly_and_strict_readonly(cx: &mut TestAppContext) {
    use super::items::{PaletteCommand, WriteAccessCommand};
    use crate::connection::{AccessMode, RedisServer, ScriptedRespCarrier, register_test_server};
    use gpui_kit::component::WindowExt;

    init_ui(cx);
    let normal_server = RedisServer {
        name: "palette-write-normal".into(),
        host: "127.0.0.1".into(),
        port: 6379,
        write_lock: None,
        ..Default::default()
    };
    let normal_guard = register_test_server(normal_server, ScriptedRespCarrier::standalone("7.2.4"));
    let normal_id = normal_guard.server_id().to_string();

    let locked_server = RedisServer {
        name: "palette-write-access".into(),
        host: "127.0.0.1".into(),
        port: 6379,
        write_lock: Some(true),
        ..Default::default()
    };
    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    let guard = register_test_server(locked_server, carrier);
    let locked_id = guard.server_id().to_string();

    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, cx| {
            state.go_to(
                Route::Server {
                    id: normal_id.clone().into(),
                    db: 0,
                    view: ServerView::Editor,
                },
                cx,
            );
        });
    });
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select(normal_id.into(), 0, cx));

    let mut palette = None;
    let handle: gpui::AnyWindowHandle = cx
        .open_window(size(px(640.), px(480.)), |window, cx| {
            let page_focus = cx.focus_handle();
            let view = cx.new(|cx| ZedisCommandPalette::new(server_state.clone(), page_focus, window, cx));
            palette = Some(view.clone());
            Root::new(view, window, cx)
        })
        .into();
    let palette = palette.expect("palette built");

    let write_access_cmds = |cx: &mut TestAppContext| {
        palette.update(cx, |palette, cx| {
            palette
                .build_items(Scope::Commands, "", cx)
                .into_iter()
                .filter_map(|it| match it.command {
                    PaletteCommand::WriteAccess(cmd) => Some(cmd),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };

    // 1) Normal ReadWrite starts writable -> EnableReadOnly, execute flips to DisableReadOnly.
    assert_eq!(write_access_cmds(cx), vec![WriteAccessCommand::EnableReadOnly]);
    cx.update_window(handle, |_, window, cx| {
        palette.update(cx, |this, cx| {
            this.execute(
                &PaletteCommand::WriteAccess(WriteAccessCommand::EnableReadOnly),
                false,
                false,
                window,
                cx,
            );
        });
    })
    .expect("toggle readonly on");
    assert!(server_state.read_with(cx, |s, _| s.readonly()));
    assert_eq!(write_access_cmds(cx), vec![WriteAccessCommand::DisableReadOnly]);

    // 2) Write-locked server in SafeMode -> UnlockWrites, executing opens confirmation dialog.
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, cx| {
            state.go_to(
                Route::Server {
                    id: locked_id.clone().into(),
                    db: 0,
                    view: ServerView::Editor,
                },
                cx,
            );
        });
    });
    server_state.update(cx, |state, cx| {
        state.select(locked_id.into(), 0, cx);
        state.set_access_mode_for_test(AccessMode::SafeMode);
    });
    assert_eq!(write_access_cmds(cx), vec![WriteAccessCommand::UnlockWrites]);
    cx.update_window(handle, |_, window, cx| {
        palette.update(cx, |this, cx| {
            this.execute(
                &PaletteCommand::WriteAccess(WriteAccessCommand::UnlockWrites),
                false,
                false,
                window,
                cx,
            );
        });
        assert!(window.has_active_dialog(cx));
        window.close_dialog(cx);
    })
    .expect("open unlock writes confirm");

    // 3) Temporarily unlocked -> LockWrites, executing locks writes back.
    server_state.update(cx, |state, cx| state.unlock_writes(cx));
    assert_eq!(write_access_cmds(cx), vec![WriteAccessCommand::LockWrites]);
    cx.update_window(handle, |_, window, cx| {
        palette.update(cx, |this, cx| {
            this.execute(
                &PaletteCommand::WriteAccess(WriteAccessCommand::LockWrites),
                false,
                false,
                window,
                cx,
            );
        });
    })
    .expect("lock writes back");
    assert!(server_state.read_with(cx, |s, _| s.is_write_locked()));

    // 4) StrictReadOnly hides WriteAccess command entirely.
    server_state.update(cx, |state, _| {
        state.set_access_mode_for_test(AccessMode::StrictReadOnly)
    });
    assert!(write_access_cmds(cx).is_empty());
}
