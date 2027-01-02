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

use super::rows::{ResolvedServerRow, expanded_server_button, rail_monogram_button};
use super::*;
use crate::states::{ServerView, update_session_and_save};
use crate::test_support::init_ui;
use gpui::{AnyWindowHandle, Entity, Fill, Hsla, Modifiers, MouseButton, Pixels, TestAppContext, point, px, size};
use gpui_kit::component::{Root, Theme, ThemeMode};
use gpui_kit::test::{TestEventExt, TestWindowExt};
use std::cell::RefCell;
use std::rc::Rc;

type Sent = Rc<RefCell<Vec<crate::helpers::SidebarServerAction>>>;

/// The sidebar inside a view that captures every `SidebarServerAction` so
/// menu dispatch is verified without mutating real server configs.
struct SidebarHarness {
    sidebar: Entity<ZedisSidebar>,
    sent: Sent,
}

impl Render for SidebarHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let sent = self.sent.clone();
        div()
            .size_full()
            .capture_action(move |action: &crate::helpers::SidebarServerAction, _, cx| {
                sent.borrow_mut().push(action.clone());
                cx.stop_propagation();
            })
            .child(self.sidebar.clone())
    }
}

fn entry(id: &str, tag: &str, color: Option<&str>) -> SidebarServerEntry {
    SidebarServerEntry {
        id: id.into(),
        name: id.into(),
        endpoint: format!("{id}:6379").into(),
        tag: tag.into(),
        tag_color_key: color.map(str::to_string),
    }
}

fn sections() -> Vec<SidebarSection> {
    vec![
        SidebarSection {
            key: "prod".into(),
            group: Some("prod".into()),
            servers: vec![entry("a", "Prod", Some("red")), entry("b", "", None)],
        },
        SidebarSection {
            key: "__none__".into(),
            group: None,
            servers: vec![entry("c", "", None)],
        },
    ]
}

fn open_sidebar(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<ZedisSidebar>, Sent) {
    open_sidebar_with_size(cx, px(280.), px(640.))
}

fn open_sidebar_with_size(
    cx: &mut TestAppContext,
    width: Pixels,
    height: Pixels,
) -> (AnyWindowHandle, Entity<ZedisSidebar>, Sent) {
    let sent = Sent::default();
    let mut sidebar = None;
    let handle = cx.open_window(size(width, height), |window, cx| {
        let view = cx.new(|cx| ZedisSidebar::new(window, cx));
        sidebar = Some(view.clone());
        let harness = cx.new(|_| SidebarHarness {
            sidebar: view,
            sent: sent.clone(),
        });
        Root::new(harness, window, cx)
    });
    let sidebar = sidebar.expect("the window built the sidebar");
    sidebar.update(cx, |sidebar, cx| {
        sidebar.state.sections = sections();
        cx.notify();
    });
    (handle.into(), sidebar, sent)
}

fn menu_items(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    sent: &Sent,
    row: &'static str,
) -> Vec<Option<crate::helpers::SidebarServerAction>> {
    let mut items = Vec::new();
    for item in 0usize..30 {
        sent.borrow_mut().clear();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.right_click(row, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        let offered = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let offered = window.within("popup-menu").try_find(item).is_some();
                if offered {
                    window.within("popup-menu").click(item, cx);
                }
                offered
            })
            .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let empty = point(px(140.), px(600.));
            window.pointer_down(empty, MouseButton::Left, cx);
            window.pointer_up(empty, MouseButton::Left, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        if !offered {
            return items;
        }
        let sent = sent.borrow();
        assert!(sent.len() <= 1, "item {item} sent {sent:?}");
        items.push(sent.first().cloned());
    }
    panic!("{row}'s menu kept offering items");
}

fn assert_inset_for_focus_ring(window: &gpui::Window, id: &'static str, container: gpui::Bounds<Pixels>) {
    let bounds = window.find(id).bounds();
    let ring = px(3.);
    assert!(
        bounds.left() - container.left() >= ring,
        "{id} left edge clips focus ring: {bounds:?} vs {container:?}"
    );
    assert!(
        container.right() - bounds.right() >= ring,
        "{id} right edge clips focus ring: {bounds:?} vs {container:?}"
    );
    assert!(
        bounds.top() - container.top() >= ring,
        "{id} top edge clips focus ring: {bounds:?} vs {container:?}"
    );
    assert!(
        container.bottom() - bounds.bottom() >= ring,
        "{id} bottom edge clips focus ring: {bounds:?} vs {container:?}"
    );
}

#[gpui::test]
fn the_list_draws_home_its_rows_and_closes_a_group(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, sidebar, _) = open_sidebar(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("sidebar-rail-toggle").is_none());
        for id in [SIDEBAR_HOME_ITEM_ID, "sidebar-srv-a", "sidebar-srv-b", "sidebar-srv-c"] {
            assert!(window.try_find(id).is_some(), "{id}");
        }
        let first = window.find("sidebar-srv-a").bounds();
        let header = point(first.center().x, first.top() - px(12.));
        window.pointer_down(header, MouseButton::Left, cx);
        window.pointer_up(header, MouseButton::Left, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    sidebar.update(cx, |_, cx| cx.notify());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("sidebar-srv-a").is_none(), "a closed group's row");
        assert!(window.try_find("sidebar-srv-b").is_none(), "a closed group's row");
        assert!(window.try_find("sidebar-srv-c").is_some());
    })
    .expect("the window is open");

    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
            state.toggle_sidebar_collapsed();
            cx.notify();
        })
    });
    sidebar.update(cx, |_, cx| cx.notify());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("sidebar-rail-toggle").is_none());
        assert!(window.try_find(SIDEBAR_HOME_ITEM_ID).is_some());
        assert_eq!(window.find("sidebar-grp-h-prod").expanded(), Some(false));
        assert!(
            window.try_find("sidebar-srv-a").is_none(),
            "collapsed group stays hidden in rail"
        );
        assert!(
            window.try_find("sidebar-srv-b").is_none(),
            "collapsed group stays hidden in rail"
        );
        assert!(window.try_find("sidebar-srv-c").is_some(), "sidebar-srv-c in the rail");
    })
    .expect("the window is open");
}

#[gpui::test]
fn single_ungrouped_section_hides_header_and_shows_row(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, sidebar, _) = open_sidebar(cx);
    sidebar.update(cx, |sidebar, cx| {
        sidebar.state.sections = vec![SidebarSection {
            key: "__none__".into(),
            group: None,
            servers: vec![entry("solo", "", None)],
        }];
        cx.notify();
    });
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>().clone().update(cx, |state, _| {
            if !state.is_server_group_collapsed("__none__") {
                state.toggle_server_group_collapsed("__none__");
            }
        });
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("sidebar-grp-h-__none__").is_none());
        assert!(window.try_find("sidebar-srv-solo").is_some());
    })
    .expect("the window is open");
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>().clone().update(cx, |state, _| {
            if state.is_server_group_collapsed("__none__") {
                state.toggle_server_group_collapsed("__none__");
            }
        });
    });
}

#[gpui::test]
fn a_row_opens_its_connection_and_its_menu_follows_the_link(cx: &mut TestAppContext) {
    use crate::helpers::SidebarServerAction as A;
    init_ui(cx);
    let (handle, sidebar, sent) = open_sidebar(cx);
    let opened: Rc<RefCell<Vec<(String, bool)>>> = Rc::default();
    cx.update(|cx| {
        let global = cx.global::<ZedisGlobalStore>().state();
        let opened = opened.clone();
        cx.subscribe(&global, move |_, event, _| {
            if let GlobalEvent::ServerOpenInNewTab(id, _, duplicate) = event {
                opened.borrow_mut().push((id.to_string(), *duplicate));
            }
        })
        .detach();
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("sidebar-srv-b", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    cx.read(|cx| {
        let state = cx.global::<ZedisGlobalStore>().read(cx);
        assert_eq!(state.selected_server(), Some(&("b".to_string(), 0)));
        assert!(matches!(
            state.route(),
            Route::Server { id, db: 0, view: ServerView::Editor } if id.as_ref() == "b"
        ));
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let secondary = Modifiers::secondary_key(cx);
        let shift_secondary = Modifiers {
            shift: true,
            ..secondary
        };
        window.click_with_modifiers("sidebar-srv-c", secondary, cx);
        window.click_with_modifiers("sidebar-srv-c", shift_secondary, cx);
        window.click_with_modifiers(SIDEBAR_HOME_ITEM_ID, secondary, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert_eq!(
        *opened.borrow(),
        [
            ("c".to_string(), false),
            ("c".to_string(), true),
            (String::new(), false)
        ]
    );

    let id = |id: &str| SharedString::from(id);
    let menu = |link: Option<A>| {
        let mut items = vec![
            Some(A::Open(id("a"))),
            Some(A::OpenInNewTab(id("a"))),
            None,
            Some(A::Edit(id("a"))),
            Some(A::Clone(id("a"))),
            Some(A::Diagnose(id("a"))),
            Some(A::Export(id("a"))),
            None,
            None,
        ];
        items.extend(link.map(Some));
        items.push(Some(A::Delete(id("a"))));
        items
    };
    assert_eq!(menu_items(cx, handle, &sent, "sidebar-srv-a"), menu(None));
    for (health, link) in [
        (ConnectionHealth::Connected, A::Disconnect(id("a"))),
        (ConnectionHealth::Reconnecting, A::Disconnect(id("a"))),
        (ConnectionHealth::Offline, A::Reconnect(id("a"))),
    ] {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.set_health(HashMap::from([("a".to_string(), health)]), cx);
        });
        assert_eq!(menu_items(cx, handle, &sent, "sidebar-srv-a"), menu(Some(link)));
    }
}

#[gpui::test]
fn home_and_server_rows_reflect_selection_and_group_expanded_state(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, _, _) = open_sidebar(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(SIDEBAR_HOME_ITEM_ID).selected(), Some(true));
        assert_ne!(window.find("sidebar-srv-a").selected(), Some(true));
        assert_eq!(window.find("sidebar-grp-h-prod").expanded(), Some(true));
        window.click("sidebar-srv-a", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(SIDEBAR_HOME_ITEM_ID).selected(), Some(false));
        assert_eq!(window.find("sidebar-srv-a").selected(), Some(true));
        window.click("sidebar-grp-h-prod", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("sidebar-grp-h-prod").expanded(), Some(false));
        assert!(window.try_find("sidebar-srv-a").is_none());
    })
    .expect("the window is open");
}

#[gpui::test]
fn sidebar_controls_fit_focus_rings_unclipped_in_both_modes(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, _, _) = open_sidebar_with_size(cx, px(180.), px(640.));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let container = window.find(SIDEBAR_CONTAINER_ID).bounds();
        for id in [
            SIDEBAR_HOME_ITEM_ID,
            SIDEBAR_ADD_SERVER_ID,
            "sidebar-grp-h-prod",
            "sidebar-srv-a",
            "sidebar-srv-b",
            "sidebar-srv-c",
        ] {
            assert_inset_for_focus_ring(window, id, container);
        }
    })
    .expect("the window is open");

    let (rail_handle, rail_sidebar, _) = open_sidebar_with_size(cx, px(52.), px(640.));
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>().clone().update(cx, |state, cx| {
            state.toggle_sidebar_collapsed();
            cx.notify();
        });
    });
    rail_sidebar.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    cx.update_window(rail_handle, |_, window, cx| {
        window.render_frame(cx);
        let container = window.find(SIDEBAR_CONTAINER_ID).bounds();
        for id in [SIDEBAR_HOME_ITEM_ID, "sidebar-srv-a", "sidebar-srv-b", "sidebar-srv-c"] {
            assert_inset_for_focus_ring(window, id, container);
        }
    })
    .expect("the window is open");
}

#[gpui::test]
fn keyboard_activation_and_empty_state(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, sidebar, _) = open_sidebar(cx);

    // Empty list renders quiet empty hint only when expanded.
    sidebar.update(cx, |sidebar, cx| {
        sidebar.state.sections.clear();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(SIDEBAR_EMPTY_ID).visible());
        assert!(window.find(SIDEBAR_EMPTY_ADD_ID).visible());
    })
    .expect("the window is open");

    sidebar.update(cx, |sidebar, cx| {
        sidebar.state.sections = sections();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(SIDEBAR_EMPTY_ID).is_none());
        // Focus the first control inside `Root` so `Tab` traversal starts from the focus chain.
        window.click(SIDEBAR_HOME_ITEM_ID, cx);
        window.render_frame(cx);
        assert_eq!(window.find(SIDEBAR_HOME_ITEM_ID).focused(), Some(true));
    })
    .expect("the window is open");
    cx.run_until_parked();

    for _ in 0..8 {
        let hit = cx
            .update_window(handle, |_, window, cx| {
                window.press("tab", cx);
                window.find("sidebar-srv-b").focused() == Some(true)
            })
            .expect("the window is open");
        cx.run_until_parked();
        if hit {
            break;
        }
    }
    cx.update_window(handle, |_, window, cx| {
        assert_eq!(window.find("sidebar-srv-b").focused(), Some(true));
        window.press("enter", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    cx.read(|cx| {
        let state = cx.global::<ZedisGlobalStore>().read(cx);
        assert_eq!(state.selected_server(), Some(&("b".to_string(), 0)));
    });
}

#[derive(Clone, Debug, Default, PartialEq)]
struct CapturedRowBackgrounds {
    home_active: Option<Fill>,
    offline_expanded: Option<Fill>,
    offline_rail: Option<Fill>,
    connected_expanded: Option<Fill>,
    connected_rail: Option<Fill>,
    inactive_expanded: Option<Fill>,
    inactive_rail: Option<Fill>,
}

struct RowStyleProbe {
    captured: Rc<RefCell<CapturedRowBackgrounds>>,
}

impl Render for RowStyleProbe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = list_look(cx);
        let row_base = |id: &str, is_current: bool, shows_tools: bool, health_color: Option<Hsla>| ResolvedServerRow {
            item_id: id.into(),
            server_id: "a".into(),
            name: "Alpha".into(),
            tag: SharedString::default(),
            tooltip_text: "Alpha".into(),
            monogram: "A".into(),
            is_current,
            shows_tools,
            is_menu_open: false,
            tag_chip: None,
            tag_dot: None,
            health_color,
            look: &look,
        };

        let mut home_active = sidebar_focus_button("probe-home", "Home".into(), true, false, &look, window, cx);
        let mut offline_expanded = expanded_server_button(
            &row_base("probe-off-exp", true, false, Some(look.offline_color)),
            window,
            cx,
        );
        let mut offline_rail = rail_monogram_button(
            &row_base("probe-off-rail", true, false, Some(look.offline_color)),
            window,
            cx,
        );
        let mut connected_expanded = expanded_server_button(
            &row_base("probe-conn-exp", true, true, Some(look.connected_color)),
            window,
            cx,
        );
        let mut connected_rail = rail_monogram_button(
            &row_base("probe-conn-rail", true, true, Some(look.connected_color)),
            window,
            cx,
        );
        let mut inactive_expanded =
            expanded_server_button(&row_base("probe-inact-exp", false, false, None), window, cx);
        let mut inactive_rail = rail_monogram_button(&row_base("probe-inact-rail", false, false, None), window, cx);

        *self.captured.borrow_mut() = CapturedRowBackgrounds {
            home_active: home_active.style().background.clone(),
            offline_expanded: offline_expanded.style().background.clone(),
            offline_rail: offline_rail.style().background.clone(),
            connected_expanded: connected_expanded.style().background.clone(),
            connected_rail: connected_rail.style().background.clone(),
            inactive_expanded: inactive_expanded.style().background.clone(),
            inactive_rail: inactive_rail.style().background.clone(),
        };

        v_flex()
            .child(home_active)
            .child(offline_expanded)
            .child(offline_rail)
            .child(connected_expanded)
            .child(connected_rail)
            .child(inactive_expanded)
            .child(inactive_rail)
    }
}

#[gpui::test]
fn unified_selection_fill_moves_from_connection_row_when_tools_are_shown(cx: &mut TestAppContext) {
    init_ui(cx);
    let captured = Rc::new(RefCell::new(CapturedRowBackgrounds::default()));
    let probe_handle = cx.open_window(size(px(280.), px(640.)), {
        let captured = captured.clone();
        move |window, cx| {
            let probe = cx.new(|_| RowStyleProbe { captured });
            Root::new(probe, window, cx)
        }
    });

    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        cx.update(|cx| Theme::change(mode, None, cx));
        cx.update_window(probe_handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let look = list_look(cx);
            let active_fill: Fill = cx.theme().list_active.into();
            assert_eq!(look.list_active_bg, cx.theme().list_active);
            assert_eq!(look.list_active_fg, cx.theme().foreground);

            let rows = captured.borrow();
            assert_eq!(rows.home_active, Some(active_fill.clone()));
            assert_eq!(rows.offline_expanded, Some(active_fill.clone()));
            assert_eq!(rows.offline_rail, Some(active_fill));
            assert_eq!(
                rows.connected_expanded, None,
                "connected server with nested tools must not paint a competing selection fill in {mode:?}"
            );
            assert_eq!(rows.connected_rail, None);
            assert_eq!(rows.inactive_expanded, None);
            assert_eq!(rows.inactive_rail, None);
        })
        .expect("the probe window is open");
    }

    // End-to-end window state: selecting a server preserves aria_selected on the connection row
    // while showing nested tools when Connected.
    let (handle, sidebar, _) = open_sidebar(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("sidebar-srv-a", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("sidebar-srv-a").selected(), Some(true));
        assert!(window.try_find("sidebar-active-tools").is_none());
    })
    .expect("the window is open");

    sidebar.update(cx, |sidebar, cx| {
        sidebar.set_health(HashMap::from([("a".to_string(), ConnectionHealth::Connected)]), cx);
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("sidebar-srv-a").selected(), Some(true));
        assert!(window.try_find("sidebar-active-tools").is_some());
        assert_eq!(window.find("sidebar-tool-keys").selected(), Some(true));
    })
    .expect("the window is open");
}

#[gpui::test]
fn active_server_group_encloses_tools_and_separates_siblings_in_both_modes(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, sidebar, _) = open_sidebar_with_size(cx, px(180.), px(640.));

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("sidebar-srv-a", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(SIDEBAR_ACTIVE_GROUP_ID).is_none());
    })
    .expect("the window is open");

    sidebar.update(cx, |sidebar, cx| {
        sidebar.set_health(HashMap::from([("a".to_string(), ConnectionHealth::Connected)]), cx);
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let container = window.find(SIDEBAR_CONTAINER_ID).bounds();
        let group_bounds = window.find(SIDEBAR_ACTIVE_GROUP_ID).bounds();
        let header_bounds = window.find("sidebar-srv-a").bounds();
        let tools_bounds = window.find("sidebar-active-tools").bounds();
        let keys_bounds = window.find("sidebar-tool-keys").bounds();
        let term_bounds = window.find("sidebar-tool-terminal").bounds();
        let all_bounds = window.find("sidebar-tool-all").bounds();
        let sibling_bounds = window.find("sidebar-srv-b").bounds();

        assert!(group_bounds.left() <= header_bounds.left());
        assert!(group_bounds.right() >= header_bounds.right());
        assert!(group_bounds.top() <= header_bounds.top());
        assert!(group_bounds.bottom() >= header_bounds.bottom());

        assert!(group_bounds.left() <= tools_bounds.left());
        assert!(group_bounds.right() >= tools_bounds.right());
        assert!(group_bounds.top() <= tools_bounds.top());
        assert!(group_bounds.bottom() >= tools_bounds.bottom());

        assert!(sibling_bounds.top() > group_bounds.bottom());
        let inner_gap = term_bounds.top() - keys_bounds.bottom();
        let outer_gap = sibling_bounds.top() - all_bounds.bottom();
        assert!(
            outer_gap > inner_gap,
            "outer sibling separation ({outer_gap:?}) must exceed internal tool gap ({inner_gap:?})"
        );
        assert!(
            keys_bounds.left() > header_bounds.left(),
            "tool rows must indent right of parent server row ({keys_bounds:?} vs {header_bounds:?})"
        );

        for id in [
            "sidebar-srv-a",
            "sidebar-tool-keys",
            "sidebar-tool-all",
            "sidebar-srv-b",
        ] {
            assert_inset_for_focus_ring(window, id, container);
        }
    })
    .expect("the window is open");

    cx.update(|cx| {
        update_session_and_save(cx, "collapse_for_active_group_rail_test", |state, _| {
            if !state.sidebar_collapsed() {
                state.toggle_sidebar_collapsed();
            }
        });
    });
    let (rail_handle, rail_sidebar, _) = open_sidebar_with_size(cx, px(52.), px(640.));
    cx.update_window(rail_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("sidebar-srv-a", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    rail_sidebar.update(cx, |sidebar, cx| {
        sidebar.set_health(HashMap::from([("a".to_string(), ConnectionHealth::Connected)]), cx);
    });
    cx.run_until_parked();

    cx.update_window(rail_handle, |_, window, cx| {
        window.render_frame(cx);
        let container = window.find(SIDEBAR_CONTAINER_ID).bounds();
        let group_bounds = window.find(SIDEBAR_ACTIVE_GROUP_ID).bounds();
        let header_bounds = window.find("sidebar-srv-a").bounds();
        let tools_bounds = window.find("sidebar-active-tools").bounds();
        let keys_bounds = window.find("sidebar-tool-keys").bounds();
        let term_bounds = window.find("sidebar-tool-terminal").bounds();
        let sibling_bounds = window.find("sidebar-srv-b").bounds();

        assert!(group_bounds.left() <= header_bounds.left());
        assert!(group_bounds.right() >= header_bounds.right());
        assert!(group_bounds.top() <= header_bounds.top());
        assert!(group_bounds.bottom() >= header_bounds.bottom());

        assert!(group_bounds.left() <= tools_bounds.left());
        assert!(group_bounds.right() >= tools_bounds.right());
        assert!(group_bounds.top() <= tools_bounds.top());
        assert!(group_bounds.bottom() >= tools_bounds.bottom());

        assert!(sibling_bounds.top() > group_bounds.bottom());
        let header_to_tools_gap = keys_bounds.top() - header_bounds.bottom();
        let tool_to_tool_gap = term_bounds.top() - keys_bounds.bottom();
        assert!(
            header_to_tools_gap > tool_to_tool_gap,
            "rail inner separator gap ({header_to_tools_gap:?}) must exceed tool-to-tool gap ({tool_to_tool_gap:?})"
        );

        for id in [
            "sidebar-srv-a",
            "sidebar-tool-keys",
            "sidebar-tool-all",
            "sidebar-srv-b",
        ] {
            assert_inset_for_focus_ring(window, id, container);
        }
    })
    .expect("the window is open");
}

#[gpui::test]
fn route_changed_home_clears_active_server_and_allows_reconnecting(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, sidebar, _) = open_sidebar(cx);

    // Connect server "a" first so it is active in the sidebar.
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.connect_server("a".to_string(), 0, cx));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("sidebar-srv-a").selected(), Some(true));
        assert_eq!(window.find(SIDEBAR_HOME_ITEM_ID).selected(), Some(false));
    })
    .expect("window open");

    // Navigate directly via `go_to(Route::Home)` (emits RouteChanged(Home)
    // without ServerSelected("", 0)). Sidebar must clear its cached server_id,
    // highlight Home, and allow clicking server "a" to reconnect.
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.go_to(Route::Home, cx));
    });
    cx.run_until_parked();
    sidebar.read_with(cx, |sidebar, _| {
        assert!(sidebar.state.server_id.is_empty());
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(SIDEBAR_HOME_ITEM_ID).selected(), Some(true));
        assert_eq!(window.find("sidebar-srv-a").selected(), Some(false));
        window.click("sidebar-srv-a", cx);
    })
    .expect("window open");
    cx.run_until_parked();

    cx.read(|cx| {
        let state = cx.global::<ZedisGlobalStore>().read(cx);
        assert_eq!(state.selected_server(), Some(&("a".to_string(), 0)));
        assert!(matches!(
            state.route(),
            Route::Server { id, db: 0, view: ServerView::Editor } if id.as_ref() == "a"
        ));
    });

    // Navigating to a non-server route (e.g. Settings/Protos) must still allow
    // clicking server "a" in the sidebar without short-circuiting.
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.go_to(Route::Settings, cx));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("sidebar-srv-a", cx);
    })
    .expect("window open");
    cx.run_until_parked();
    cx.read(|cx| {
        let state = cx.global::<ZedisGlobalStore>().read(cx);
        assert!(matches!(
            state.route(),
            Route::Server { id, db: 0, view: ServerView::Editor } if id.as_ref() == "a"
        ));
    });
}

#[gpui::test]
fn sidebar_add_buttons_emit_new_server_and_hide_when_read_only(cx: &mut TestAppContext) {
    use crate::states::{ServerFormRequest, pretend_account_read_only};

    init_ui(cx);
    let (handle, sidebar, _) = open_sidebar(cx);
    let requests: Rc<RefCell<Vec<ServerFormRequest>>> = Rc::default();
    cx.update(|cx| {
        let global = cx.global::<ZedisGlobalStore>().state();
        let requests = requests.clone();
        cx.subscribe(&global, move |_, event, _| {
            if let GlobalEvent::OpenServerForm(req) = event {
                requests.borrow_mut().push(req.clone());
            }
        })
        .detach();
    });

    // Click `+` beside ZEDIS while on an active server connection.
    cx.update(|cx| {
        cx.global::<ZedisGlobalStore>()
            .clone()
            .update(cx, |state, cx| state.connect_server("a".to_string(), 0, cx));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(SIDEBAR_ADD_SERVER_ID, cx);
    })
    .expect("window open");
    cx.run_until_parked();
    assert_eq!(requests.borrow().as_slice(), &[ServerFormRequest::New]);
    cx.read(|cx| {
        let state = cx.global::<ZedisGlobalStore>().read(cx);
        assert_eq!(state.selected_server(), Some(&("a".to_string(), 0)));
    });

    // Empty server list offers an actionable `Add connection…` CTA that emits OpenServerForm::New.
    requests.borrow_mut().clear();
    sidebar.update(cx, |sidebar, cx| {
        sidebar.state.sections.clear();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(SIDEBAR_EMPTY_ADD_ID, cx);
    })
    .expect("window open");
    cx.run_until_parked();
    assert_eq!(requests.borrow().as_slice(), &[ServerFormRequest::New]);

    // Read-only accounts hide both `+` in home_band and empty-list CTA.
    pretend_account_read_only(true);
    sidebar.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(SIDEBAR_ADD_SERVER_ID).is_none());
        assert!(window.try_find(SIDEBAR_EMPTY_ADD_ID).is_none());
    })
    .expect("window open");
    pretend_account_read_only(false);
}

#[gpui::test]
fn sidebar_filter_appears_at_eight_servers_and_filters_by_name_endpoint_group_or_tag(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, sidebar, _) = open_sidebar(cx);

    // Fewer than 8 servers: filter bar stays hidden.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(SIDEBAR_FILTER_ID).is_none());
    })
    .expect("window open");

    // 8+ servers: filter bar mounts cleanly inside container with focus-ring inset.
    let many_sections = vec![
        SidebarSection {
            key: "payments".into(),
            group: Some("payments".into()),
            servers: (1..=5)
                .map(|i| SidebarServerEntry {
                    id: format!("pay-{i}").into(),
                    name: format!("pay-node-{i}").into(),
                    endpoint: format!("10.0.1.{i}:6379").into(),
                    tag: if i == 1 { "Prod" } else { "" }.into(),
                    tag_color_key: (i == 1).then(|| "red".to_string()),
                })
                .collect(),
        },
        SidebarSection {
            key: "analytics".into(),
            group: Some("analytics".into()),
            servers: (1..=4)
                .map(|i| SidebarServerEntry {
                    id: format!("ana-{i}").into(),
                    name: format!("metrics-{i}").into(),
                    endpoint: format!("10.0.2.{i}:638{i}").into(),
                    tag: if i == 2 { "UAT" } else { "" }.into(),
                    tag_color_key: None,
                })
                .collect(),
        },
    ];
    sidebar.update(cx, |sidebar, cx| sidebar.set_sections_for_test(many_sections, cx));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(SIDEBAR_FILTER_ID).visible());
        let container = window.find(SIDEBAR_CONTAINER_ID).bounds();
        assert_inset_for_focus_ring(window, SIDEBAR_FILTER_ID, container);
    })
    .expect("filter visible");

    let filter = sidebar.read_with(cx, |s, _| s.filter_state.clone());
    // Match by endpoint port (`6382` -> `ana-2`) and hide non-matching sections/rows.
    cx.update_window(handle, |_, window, cx| {
        filter.update(cx, |state, cx| state.set_value("10.0.2.2:6382", window, cx));
        window.render_frame(cx);
        assert!(window.try_find("sidebar-srv-ana-2").is_some());
        assert!(window.try_find("sidebar-srv-pay-1").is_none());
        assert!(window.try_find("sidebar-grp-h-payments").is_none());
    })
    .expect("filter by endpoint");

    // Match by tag (`Prod` -> `pay-1`) and group (`analytics` -> `ana-*`).
    cx.update_window(handle, |_, window, cx| {
        filter.update(cx, |state, cx| state.set_value("prod", window, cx));
        window.render_frame(cx);
        assert!(window.try_find("sidebar-srv-pay-1").is_some());
        assert!(window.try_find("sidebar-srv-pay-2").is_none());
        assert!(window.try_find("sidebar-srv-ana-1").is_none());

        filter.update(cx, |state, cx| state.set_value("analytics", window, cx));
        window.render_frame(cx);
        assert!(window.try_find("sidebar-srv-ana-1").is_some());
        assert!(window.try_find("sidebar-srv-pay-1").is_none());
    })
    .expect("filter by tag and group");
}

#[gpui::test]
fn collapsed_rail_keeps_collapsed_groups_hidden_behind_clickable_toggle_indicator(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| {
        update_session_and_save(cx, "collapse_rail_and_prod_group", |state, _| {
            if !state.is_server_group_collapsed("prod") {
                state.toggle_server_group_collapsed("prod");
            }
            if !state.sidebar_collapsed() {
                state.toggle_sidebar_collapsed();
            }
        });
    });
    cx.run_until_parked();

    let (handle, _, _) = open_sidebar_with_size(cx, px(52.), px(640.));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let container = window.find(SIDEBAR_CONTAINER_ID).bounds();
        // Collapsed group "prod" stays collapsed behind `sidebar-grp-h-prod`, hiding a & b.
        let toggle = window.find("sidebar-grp-h-prod");
        assert_eq!(toggle.expanded(), Some(false));
        assert_eq!(toggle.label(), Some("prod (2)"));
        assert!(window.try_find("sidebar-srv-a").is_none());
        assert!(window.try_find("sidebar-srv-b").is_none());
        // Ungrouped visible section still shows its rail monogram.
        assert!(window.try_find("sidebar-srv-c").is_some());
        assert_inset_for_focus_ring(window, "sidebar-grp-h-prod", container);

        // Clicking the collapsed group indicator expands it in the 52px rail.
        window.click("sidebar-grp-h-prod", cx);
    })
    .expect("collapsed group rendered in rail");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("sidebar-srv-a").is_some());
        assert!(window.try_find("sidebar-srv-b").is_some());
    })
    .expect("group expanded in rail");
}
