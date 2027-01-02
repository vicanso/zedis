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
use crate::states::{KeyTypeFilter, QueryMode};
use crate::test_support::init_ui;
use gpui::{AnyWindowHandle, MouseButton, TestAppContext, VisualTestContext, point, size};
use gpui_kit::component::Root;
use gpui_kit::test::{TestEventExt, TestWindowExt};
use std::collections::HashMap;

type Sent = Rc<RefCell<Vec<String>>>;

/// The tree inside a view that takes the actions its bar's menus send
/// on their way down and keeps them: what an item sends is known, and
/// nothing it would do is done.
struct TreeHarness {
    tree: Entity<ZedisKeyTree>,
    sent: Sent,
}

impl Render for TreeHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (tree_actions, modes, types) = (self.sent.clone(), self.sent.clone(), self.sent.clone());
        div()
            .size_full()
            .capture_action(move |action: &KeyTreeAction, _, cx| {
                tree_actions.borrow_mut().push(format!("{action:?}"));
                cx.stop_propagation();
            })
            .capture_action(move |action: &QueryMode, _, cx| {
                modes.borrow_mut().push(format!("{action:?}"));
                cx.stop_propagation();
            })
            .capture_action(move |action: &KeyTypeFilter, _, cx| {
                types.borrow_mut().push(format!("{action:?}"));
                cx.stop_propagation();
            })
            .child(self.tree.clone())
    }
}

/// A tree on a server the scratch configuration does not know. Selecting
/// it resolves the TTL column from the settings, where it is on.
fn open_tree(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<ZedisKeyTree>, Entity<ZedisServerState>, Sent) {
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select("scratch-render".into(), 0, cx));
    cx.run_until_parked();
    let sent = Sent::default();
    let mut tree = None;
    let handle = cx.open_window(size(px(900.), px(720.)), |window, cx| {
        let view = cx.new(|cx| ZedisKeyTree::new(server_state.clone(), window, cx));
        tree = Some(view.clone());
        let harness = cx.new(|_| TreeHarness {
            tree: view,
            sent: sent.clone(),
        });
        Root::new(harness, window, cx)
    });
    cx.run_until_parked();
    (
        handle.into(),
        tree.expect("the window built the tree"),
        server_state,
        sent,
    )
}

fn close_menus(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let empty = point(px(6.), px(714.));
        window.pointer_down(empty, MouseButton::Left, cx);
        window.pointer_up(empty, MouseButton::Left, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
}

/// Open the menu `open` shows, hover its item `item` and say whether a
/// submenu opened; `None` when the menu has no such item.
fn hover_item(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    open: &impl Fn(&mut Window, &mut App),
    item: usize,
) -> Option<bool> {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        open(window, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    let offered = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let offered = window.within("popup-menu").try_find(item).is_some();
            if offered {
                window.within("popup-menu").hover(item, cx);
            }
            offered
        })
        .expect("the window is open");
    cx.run_until_parked();
    offered.then(|| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.try_find("submenu").is_some()
        })
        .expect("the window is open")
    })
}

fn last_sent(sent: &Sent, item: usize) -> String {
    let sent = sent.borrow();
    assert!(sent.len() <= 1, "item {item} sent {sent:?}");
    sent.first().cloned().unwrap_or_else(|| "-".to_string())
}

/// What the menu `open` shows offers, top to bottom: each item clicked
/// in a menu opened afresh — `-` for one that sends nothing, a separator
/// or a label — and a submenu's items, read the same way, in brackets.
fn menu_items(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    sent: &Sent,
    open: impl Fn(&mut Window, &mut App),
) -> Vec<String> {
    let mut items = Vec::new();
    for item in 0usize..30 {
        sent.borrow_mut().clear();
        let Some(submenu) = hover_item(cx, handle, &open, item) else {
            close_menus(cx, handle);
            return items;
        };
        if !submenu {
            cx.update_window(handle, |_, window, cx| {
                window.within("popup-menu").click(item, cx);
            })
            .expect("the window is open");
            cx.run_until_parked();
            close_menus(cx, handle);
            items.push(last_sent(sent, item));
            continue;
        }
        close_menus(cx, handle);
        let mut subitems = Vec::new();
        for subitem in 0usize..30 {
            sent.borrow_mut().clear();
            hover_item(cx, handle, &open, item);
            let offered = cx
                .update_window(handle, |_, window, cx| {
                    let mut submenu = window.within("submenu");
                    let mut nested = submenu.within("popup-menu");
                    let offered = nested.try_find(subitem).is_some();
                    if offered {
                        nested.click(subitem, cx);
                    }
                    offered
                })
                .expect("the window is open");
            cx.run_until_parked();
            close_menus(cx, handle);
            if !offered {
                break;
            }
            subitems.push(last_sent(sent, subitem));
        }
        items.push(format!("[{}]", subitems.join(", ")));
    }
    panic!("the menu kept offering items");
}

fn filter_menu(window: &mut Window, cx: &mut App) {
    window.click("key-tree-query-mode-btn", cx);
}

fn more_menu(window: &mut Window, cx: &mut App) {
    window.click("key-tree-more-dropdown", cx);
}

/// The bar's controls, and both of its menus item by item: the search
/// menu's lists and filters (the TTL ones only with the TTL column),
/// and the "…" menu.
#[gpui::test]
fn the_bar_offers_its_controls_and_both_menus(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, _, _, sent) = open_tree(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for id in [
            "key-tree-query-mode-btn",
            "key-tree-search-btn",
            "key-tree-add-btn",
            "key-tree-more-dropdown",
        ] {
            assert!(window.try_find(id).is_some(), "{id}");
        }
        assert_eq!(window.find("key-tree-add-btn").disabled(), None);
        assert!(window.try_find("key-tree-clear-selection").is_none());
    })
    .expect("the window is open");

    let sorts: Vec<String> = KeySort::ALL
        .iter()
        .map(|sort| format!("SetSort({:?})", sort.as_str()))
        .collect();
    let tags: Vec<String> = std::iter::once("SetTagFilter(\"\")".to_string())
        .chain(TagColor::ALL.iter().map(|c| format!("SetTagFilter({:?})", c.as_str())))
        .collect();
    let ttls = [
        TtlFilter::All,
        TtlFilter::NoTtl,
        TtlFilter::Expiring,
        TtlFilter::Lt1h,
        TtlFilter::Lt1d,
        TtlFilter::Lt7d,
        TtlFilter::Gte7d,
    ]
    .map(|filter| format!("SetTtlFilter({:?})", filter.as_str()));
    assert_eq!(
        menu_items(cx, handle, &sent, filter_menu),
        [
            "[-]".to_string(),
            "[-]".to_string(),
            "[-]".to_string(),
            "[All, Prefix, Exact]".to_string(),
            "[All, String, Hash, List, Set, Zset, Stream, Array, Json, TimeSeries, Vectorset, Probabilistic]"
                .to_string(),
            format!("[{}]", tags.join(", ")),
            format!("[{}]", ttls.join(", ")),
            format!("[{}]", sorts.join(", ")),
        ]
    );
    assert_eq!(
        menu_items(cx, handle, &sent, more_menu),
        [
            "RefreshAll",
            "CollapseAllKeys",
            "ToggleMultiSelectMode",
            "PatternBulkOps",
            "[AutoRefresh(0), AutoRefresh(1), AutoRefresh(5), AutoRefresh(10), AutoRefresh(30), AutoRefresh(60), AutoRefresh(120)]",
            "-",
            "ToggleFlatView",
            "ToggleRegexMode",
        ]
    );
}

/// Each filter is a chip under the bar, and a click on the chip takes
/// that filter off; with a regex keyword the query modes are shown and
/// cannot be picked.
#[gpui::test]
fn a_filter_is_a_chip_that_takes_it_off(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, tree, server_state, sent) = open_tree(cx);
    // The regex switch is the server state's: the tree reads it back on
    // every rebuild, which the type filter starts.
    server_state.update(cx, |state, cx| {
        state.set_regex_keyword(true, cx);
        state.set_type_filter(Some(KeyType::Hash), cx);
    });
    tree.update(cx, |tree, cx| {
        tree.state.selected_ttl_filter = TtlFilter::Lt1h;
        tree.state.selected_tag_filter = Some(TagColor::Red);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for id in ["key-tree-filter-type", "key-tree-filter-ttl", "key-tree-filter-tag"] {
            assert!(window.try_find(id).is_some(), "{id}");
            window.click(id, cx);
        }
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert_eq!(server_state.read_with(cx, |state, _| state.type_filter()), None);
    tree.read_with(cx, |tree, _| {
        assert_eq!(tree.state.selected_ttl_filter, TtlFilter::All);
        assert_eq!(tree.state.selected_tag_filter, None);
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for id in ["key-tree-filter-type", "key-tree-filter-ttl", "key-tree-filter-tag"] {
            assert!(window.try_find(id).is_none(), "{id} is off");
        }
        assert!(window.try_find("key-tree-filter-regex").is_some());
    })
    .expect("the window is open");
    assert_eq!(menu_items(cx, handle, &sent, filter_menu)[3], "[-, -, -]");

    // Regex and sort chips clear cleanly, and Clear All removes multiple active filters at once.
    tree.update(cx, |tree, cx| {
        tree.state.sort = KeySort::NameDesc;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("key-tree-filter-sort").is_some());
        assert!(window.try_find("key-tree-filter-clear-all").is_some());
        window.click("key-tree-filter-clear-all", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    server_state.read_with(cx, |state, _| {
        assert!(!state.regex_keyword());
    });
    tree.read_with(cx, |tree, _| {
        assert_eq!(tree.state.sort, KeySort::NameAsc);
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("key-tree-filter-regex").is_none());
        assert!(window.try_find("key-tree-filter-sort").is_none());
        assert!(window.try_find("key-tree-filter-clear-all").is_none());
    })
    .expect("the window is open");
}

#[gpui::test]
fn multi_select_bar_renders_contextual_actions_when_selected(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, tree, _, sent) = open_tree(cx);
    tree.update(cx, |tree, cx| {
        tree.key_tree_list_state.update(cx, |list, _| {
            list.delegate_mut().set_pick("a".into(), true, 0);
        });
        cx.notify();
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for id in [
            "key-tree-multi-select-bar",
            "key-tree-select-all",
            "key-tree-batch-delete",
            "key-tree-batch-ttl",
            "key-tree-batch-tag",
            "key-tree-batch-export",
            "key-tree-clear-selection",
        ] {
            assert!(window.try_find(id).is_some(), "{id}");
        }
        window.click("key-tree-select-all", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert_eq!(*sent.borrow(), ["SelectAllVisibleKeys"]);
}

/// A read-only connection cannot add a key; picked keys bring the chip
/// that drops them; and another server empties the keyword.
#[gpui::test]
fn the_bar_follows_access_picks_and_the_server(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, tree, server_state, sent) = open_tree(cx);
    server_state.update(cx, |state, cx| state.toggle_readonly(cx));
    tree.update(cx, |tree, cx| {
        tree.key_tree_list_state.update(cx, |list, _| {
            list.delegate_mut().set_pick("a".into(), true, 0);
        });
        cx.notify();
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("key-tree-add-btn").disabled(), Some(true));
        window.click("key-tree-clear-selection", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert_eq!(*sent.borrow(), ["ClearSelection"]);

    cx.update_window(handle, |_, window, cx| {
        tree.update(cx, |tree, cx| {
            tree.keyword_state
                .update(cx, |state, cx| state.set_value("user:", window, cx))
        });
    })
    .expect("the window is open");
    server_state.update(cx, |state, cx| state.select("another".into(), 0, cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    assert_eq!(tree.read_with(cx, |tree, cx| tree.keyword_state.read(cx).value()), "");
}

#[gpui::test]
fn top_bar_controls_align_at_medium_height_without_overflow_at_min_width(cx: &mut TestAppContext) {
    use super::super::db_select::{KEY_TREE_DB_SELECT_ID, TestDbOverride};
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use gpui_kit::component::Theme;

    init_ui(cx);
    cx.update(|cx| {
        Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE));
    });
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select("scratch-min-width".into(), 0, cx));
    cx.run_until_parked();

    let mut tree_slot = None;
    let handle = cx.open_window(size(px(330.), px(600.)), |window, cx| {
        let view = cx.new(|cx| ZedisKeyTree::new(server_state.clone(), window, cx));
        tree_slot = Some(view.clone());
        Root::new(view, window, cx)
    });
    let tree = tree_slot.expect("the window built the tree");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        let db_select = tree.read(cx).db_select.clone();
        db_select.update(cx, |db, cx| {
            db.seed_for_test(
                TestDbOverride {
                    server_id: "scratch-min-width".into(),
                    db: 0,
                    databases: 16,
                    databases_known: true,
                    is_cluster: false,
                    keyspace: HashMap::new(),
                },
                window,
                cx,
            );
        });
        window.render_frame(cx);

        let db = window.find(KEY_TREE_DB_SELECT_ID).bounds();
        let kw_id = ("input", tree.read(cx).keyword_state.entity_id());
        let kw = window.find(kw_id).bounds();
        let qm = window.find("key-tree-query-mode-btn").bounds();
        let search = window.find("key-tree-search-btn").bounds();
        let add = window.find("key-tree-add-btn").bounds();
        let more = window.find("key-tree-more-dropdown").bounds();

        assert_eq!(
            tree.read(cx)
                .keyword_state
                .read(cx)
                .presentation()
                .placeholder()
                .as_ref(),
            i18n_common(cx, "keyword_placeholder").as_ref()
        );
        let expected_search_tooltip = with_hot_key("search", &i18n_common(cx, "search"));
        assert_eq!(
            window.find("key-tree-search-btn").label(),
            Some(expected_search_tooltip.as_str())
        );

        for (name, b, expected_h) in [
            ("db_select", db, 28.0_f32),
            ("keyword_input", kw, 28.0_f32),
            ("query_mode", qm, 21.0_f32),
            ("search_btn", search, 21.0_f32),
            ("add_btn", add, 28.0_f32),
            ("more_dropdown", more, 28.0_f32),
        ] {
            let h = b.size.height.as_f32();
            assert!(
                (h - expected_h).abs() < 1.0,
                "{name} height expected ~{expected_h}px, got {h}px ({b:?})"
            );
            assert!(
                (b.center().y - add.center().y).abs() < px(1.0),
                "{name} center y {:?} should align with add_btn {:?}",
                b.center().y,
                add.center().y
            );
        }

        assert!(db.right() <= qm.left(), "db={db:?} qm={qm:?}");
        assert!(qm.right() <= search.left(), "qm={qm:?} search={search:?}");
        assert!(search.right() <= add.left(), "search={search:?} add={add:?}");
        assert!(add.right() <= more.left(), "add={add:?} more={more:?}");
        assert!(more.right() <= px(330.), "more={more:?} overflows 330px");
    })
    .expect("window open at 14px rem");

    // Enlarged UI font (20px rem) at the same 330px min width: controls scale and never clip/overflow.
    cx.update(|cx| {
        Theme::update(cx, |theme| theme.font_size = px(20.));
    });
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let db = window.find(KEY_TREE_DB_SELECT_ID).bounds();
        let qm = window.find("key-tree-query-mode-btn").bounds();
        let search = window.find("key-tree-search-btn").bounds();
        let add = window.find("key-tree-add-btn").bounds();
        let more = window.find("key-tree-more-dropdown").bounds();

        assert!(
            (add.size.height.as_f32() - 40.0).abs() < 1.5,
            "add_btn should scale to ~40px at 20px rem, got {:?}",
            add.size
        );
        assert!(
            (more.size.height.as_f32() - 40.0).abs() < 1.5,
            "more_dropdown should scale to ~40px at 20px rem, got {:?}",
            more.size
        );
        assert!(db.right() <= qm.left(), "20px rem: db={db:?} qm={qm:?}");
        assert!(qm.right() <= search.left(), "20px rem: qm={qm:?} search={search:?}");
        assert!(search.right() <= add.left(), "20px rem: search={search:?} add={add:?}");
        assert!(add.right() <= more.left(), "20px rem: add={add:?} more={more:?}");
        assert!(more.right() <= px(330.), "20px rem: more={more:?} overflows 330px");
    })
    .expect("window open at 20px rem");
}

#[test]
fn scan_progress_percent_bounds_values_until_complete() {
    assert_eq!(scan_progress_percent(10, None), None);
    assert_eq!(scan_progress_percent(10, Some(0)), None);
    assert_eq!(scan_progress_percent(0, Some(100)), Some(0));
    assert_eq!(scan_progress_percent(1, Some(10_000)), Some(1));
    assert_eq!(scan_progress_percent(10_011, Some(100_032)), Some(10));
    assert_eq!(scan_progress_percent(100_000, Some(100_032)), Some(99));
    assert_eq!(scan_progress_percent(150, Some(100)), Some(99));
}

#[gpui::test]
fn partial_scan_shows_progress_strip_and_hides_when_complete(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, _tree, server_state, _) = open_tree(cx);

    // No keys yet: progress strip stays hidden.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("key-tree-scan-progress").is_none());
    })
    .expect("window open");

    // Seed partial keys with dbsize = 100 while scan_completed = false.
    server_state.update(cx, |state, cx| {
        state.seed_keys_for_test(&[("user:1", "string"), ("user:2", "string"), ("user:3", "hash")], cx);
        state.set_scan_progress_for_test(Some(100), false, cx);
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("key-tree-scan-progress").is_some());
        assert!(window.try_find("key-tree-scan-load-more").is_some());
    })
    .expect("window open");

    // Mark scan complete: progress strip disappears.
    server_state.update(cx, |state, cx| {
        state.set_scan_progress_for_test(Some(100), true, cx);
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("key-tree-scan-progress").is_none());
    })
    .expect("window open");
}

#[gpui::test]
fn key_tree_filter_input_keeps_usable_width_at_narrow_window_and_20px_font(cx: &mut TestAppContext) {
    use super::super::db_select::TestDbOverride;
    use crate::helpers::effective_key_tree_width;
    use gpui::Pixels;
    use gpui_kit::component::Theme;

    init_ui(cx);
    cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(14.)));
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select("scratch-filter-width".into(), 0, cx));
    cx.run_until_parked();

    // 960x600 window (collapsed sidebar 52px -> content 908px) at 14px rem.
    let (width_14, _, _) = effective_key_tree_width(Pixels::ZERO, px(14.), px(908.));
    let mut tree_slot = None;
    let window_handle = cx.open_window(size(width_14, px(600.)), |window, cx| {
        let view = cx.new(|cx| ZedisKeyTree::new(server_state.clone(), window, cx));
        tree_slot = Some(view.clone());
        Root::new(view, window, cx)
    });
    let handle: AnyWindowHandle = window_handle.into();
    let tree = tree_slot.expect("tree built");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        let db_select = tree.read(cx).db_select.clone();
        db_select.update(cx, |db, cx| {
            db.seed_for_test(
                TestDbOverride {
                    server_id: "scratch-filter-width".into(),
                    db: 0,
                    databases: 16,
                    databases_known: true,
                    is_cluster: false,
                    keyspace: HashMap::new(),
                },
                window,
                cx,
            );
        });
        window.render_frame(cx);
        let kw = window.find(("input", tree.read(cx).keyword_state.entity_id())).bounds();
        let qm = window.find("key-tree-query-mode-btn").bounds();
        let search = window.find("key-tree-search-btn").bounds();
        let more = window.find("key-tree-more-dropdown").bounds();
        let text_span = search.left() - qm.right();
        assert!(kw.size.width >= px(140.), "14px narrow filter input too tight: {kw:?}");
        assert!(
            text_span >= px(90.),
            "14px narrow filter text slot too tight: {text_span:?}"
        );
        assert!(more.right() <= width_14, "more overflows {width_14:?}: {more:?}");
    })
    .expect("14px narrow frame");

    // 20px enlarged UI font at 960x600 (collapsed sidebar 74px -> content 886px).
    let (width_20, _, _) = effective_key_tree_width(Pixels::ZERO, px(20.), px(886.));
    cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(20.)));
    cx.simulate_window_resize(handle, size(width_20, px(600.)));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let kw = window.find(("input", tree.read(cx).keyword_state.entity_id())).bounds();
        let qm = window.find("key-tree-query-mode-btn").bounds();
        let search = window.find("key-tree-search-btn").bounds();
        let more = window.find("key-tree-more-dropdown").bounds();
        let text_span = search.left() - qm.right();
        assert!(
            kw.size.width >= px(200.),
            "20px filter input too tight at {width_20:?}: {kw:?}"
        );
        assert!(
            text_span >= px(130.),
            "20px filter text slot too tight at {width_20:?}: {text_span:?}"
        );
        assert!(more.right() <= width_20, "more overflows {width_20:?}: {more:?}");
    })
    .expect("20px narrow frame");
}

#[gpui::test]
fn deep_sticky_breadcrumb_exposes_unique_a11y_nodes(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, tree, _server_state, _sent) = open_tree(cx);

    let mut items = vec![
        KeyTreeItem {
            id: "app".into(),
            label: "app".into(),
            is_folder: true,
            expanded: true,
            depth: 0,
            parent_ix: None,
            ..Default::default()
        },
        KeyTreeItem {
            id: "app:user".into(),
            label: "user".into(),
            is_folder: true,
            expanded: true,
            depth: 1,
            parent_ix: Some(0),
            ..Default::default()
        },
        KeyTreeItem {
            id: "app:user:profile".into(),
            label: "profile".into(),
            is_folder: true,
            expanded: true,
            depth: 2,
            parent_ix: Some(1),
            ..Default::default()
        },
    ];
    items.extend((0..60).map(|i| KeyTreeItem {
        id: format!("app:user:profile:k{i:02}").into(),
        label: format!("k{i:02}").into(),
        key_type: KeyType::String,
        depth: 3,
        parent_ix: Some(2),
        ..Default::default()
    }));

    tree.update(cx, |tree, cx| {
        tree.state.expanded_items.insert("app".into());
        tree.state.expanded_items.insert("app:user".into());
        tree.state.expanded_items.insert("app:user:profile".into());
        tree.key_tree_list_state.update(cx, |list, _| {
            list.delegate_mut().items = items;
        });
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        tree.update(cx, |tree, cx| {
            tree.key_tree_list_state.update(cx, |list, cx| {
                list.scroll_to_item(IndexPath::new(25), ScrollStrategy::Center, window, cx);
            });
        });
        window.render_frame(cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    let mut vcx = VisualTestContext::from_window(handle, cx);
    vcx.simulate_accessibility_activation();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find(("ktree-sticky-seg", 0usize)).visible());
        assert!(window.find(("ktree-sticky-seg", 1usize)).visible());
        assert!(window.find(("ktree-sticky-seg", 2usize)).visible());
        let a11y = window.debug_a11y_tree_json().expect("a11y tree");
        assert!(
            a11y.contains("profile"),
            "expected deep sticky segment in a11y tree: {a11y}"
        );
    });
}

#[gpui::test]
fn filtered_empty_partial_scan_exposes_load_more_and_advances_past_page_15(cx: &mut TestAppContext) {
    use crate::connection::{RedisServer, ScriptedRespCarrier, register_test_server, resp_array, resp_bulk};
    use std::net::TcpListener;

    init_ui(cx);
    cx.executor().allow_parking();

    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("bind ephemeral port")
        .port();
    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["DBSIZE"], b":500\r\n".to_vec());
    carrier.on_command(&["SCAN"], resp_array(&[&resp_bulk(b"0"), &resp_array(&[])]));
    carrier.on_command(&["TYPE", "user:16"], b"+string\r\n".to_vec());

    let guard = register_test_server(
        RedisServer {
            port,
            ..Default::default()
        },
        carrier.clone(),
    );
    let server_id: SharedString = guard.server_id().to_string().into();
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select(server_id, 0, cx));

    let wait_until = |cx: &mut TestAppContext, mut predicate: Box<dyn FnMut(&mut TestAppContext) -> bool>| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if predicate(cx) || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(predicate(cx), "timed out waiting for server state condition");
    };

    let server_for_wait = server_state.clone();
    wait_until(
        cx,
        Box::new(move |cx| {
            server_for_wait.read_with(cx, |state, _| {
                state.link_problem().is_none() && !state.scanning() && state.scan_completed() && state.features().probed
            })
        }),
    );

    let mut tree_slot = None;
    let window_handle = cx.open_window(size(px(330.), px(600.)), |window, cx| {
        let view = cx.new(|cx| ZedisKeyTree::new(server_state.clone(), window, cx));
        tree_slot = Some(view.clone());
        Root::new(view, window, cx)
    });
    let handle: AnyWindowHandle = window_handle.into();
    let tree = tree_slot.expect("tree built");
    cx.run_until_parked();

    let scan_count = |c: &ScriptedRespCarrier| {
        c.recorded_commands()
            .into_iter()
            .filter(|args| args.first().map(String::as_str) == Some("SCAN"))
            .count()
    };
    let scans_before = scan_count(&carrier);
    for cursor in 1..=15 {
        let next = cursor.to_string();
        carrier.enqueue_reply(&["SCAN"], resp_array(&[&resp_bulk(next.as_bytes()), &resp_array(&[])]));
    }

    cx.update_window(handle, |_, window, cx| {
        server_state.update(cx, |state, cx| {
            state.set_query_mode(QueryMode::Prefix, cx);
        });
        tree.update(cx, |tree, cx| {
            tree.keyword_state
                .update(cx, |input, cx| input.set_value("user:", window, cx));
            tree.handle_filter(true, cx);
        });
    })
    .expect("window open");

    let carrier_wait = carrier.clone();
    let state_wait = server_state.clone();
    wait_until(
        cx,
        Box::new(move |cx| {
            scan_count(&carrier_wait) == scans_before + 15 && state_wait.read_with(cx, |s, _| !s.scanning())
        }),
    );
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(server_state.read(cx).keys().is_empty());
        assert!(!server_state.read(cx).scan_completed());
        assert!(window.try_find("key-tree-scan-progress").is_some());
        assert_eq!(window.find("key-tree-scan-load-more").disabled(), None);
        assert!(window.try_find("key-tree-empty-load-more").is_some());
        assert!(window.try_find("key-tree-empty-clear-filters").is_some());
        assert!(window.find("key-tree-empty-load-more").bounds().right() <= px(330.));
        assert!(window.find("key-tree-empty-clear-filters").bounds().right() <= px(330.));
    })
    .expect("empty partial scan renders Load more");

    // Verify dark theme and enlarged 20px UI font stay within the 330px pane.
    cx.update(|cx| {
        use gpui_kit::component::{Theme, ThemeMode};
        Theme::change(ThemeMode::Dark, None, cx);
        Theme::update(cx, |theme| theme.font_size = px(20.));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("key-tree-scan-progress").visible());
        assert!(window.find("key-tree-empty-load-more").bounds().right() <= px(330.));
        assert!(window.find("key-tree-empty-clear-filters").bounds().right() <= px(330.));
    })
    .expect("dark 20px empty partial scan fits");

    // Enqueue page 16 returning a matching key and click empty-state "Load more".
    carrier.enqueue_reply(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"user:16")])]),
    );
    cx.update_window(handle, |_, window, cx| {
        window.click("key-tree-empty-load-more", cx);
    })
    .expect("click empty load more");

    let carrier_wait2 = carrier.clone();
    let state_wait2 = server_state.clone();
    wait_until(
        cx,
        Box::new(move |cx| {
            scan_count(&carrier_wait2) == scans_before + 16
                && state_wait2.read_with(cx, |s, _| !s.scanning() && s.scan_completed())
        }),
    );
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(server_state.read(cx).keys().get("user:16"), Some(&KeyType::String));
        assert!(window.try_find("key-tree-empty-load-more").is_none());
        assert!(window.try_find("key-tree-scan-progress").is_none());
        let items = &tree.read(cx).key_tree_list_state.read(cx).delegate().items;
        assert!(items.iter().any(|item| item.id.as_ref() == "user:16"), "{items:?}");
    })
    .expect("page 16 match appears");

    let scan_cmds: Vec<Vec<String>> = carrier
        .recorded_commands()
        .into_iter()
        .filter(|args| args.first().map(String::as_str) == Some("SCAN"))
        .skip(scans_before)
        .collect();
    assert_eq!(scan_cmds.len(), 16);
    assert_eq!(scan_cmds[15].get(1).map(String::as_str), Some("15"));
}

#[gpui::test]
fn write_locked_key_tree_keeps_add_and_batch_triggers_clickable_unlike_strict_readonly(cx: &mut TestAppContext) {
    use crate::connection::{AccessMode, RedisServer, ScriptedRespCarrier, register_test_server};
    use crate::states::ServerEvent;
    use gpui::AppContext;

    init_ui(cx);
    let server = RedisServer {
        name: "prod-key-tree".into(),
        host: "127.0.0.1".into(),
        port: 6379,
        write_lock: Some(true),
        ..Default::default()
    };
    let guard = register_test_server(server, ScriptedRespCarrier::standalone("7.2.4"));
    let server_id = guard.server_id().to_string();

    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| {
        state.select(server_id.into(), 0, cx);
        state.set_access_mode_for_test(AccessMode::SafeMode);
        cx.emit(ServerEvent::ServerInfoUpdated);
    });
    cx.run_until_parked();

    let mut tree_slot = None;
    let handle = cx.open_window(size(px(420.), px(640.)), |window, cx| {
        let view = cx.new(|cx| ZedisKeyTree::new(server_state.clone(), window, cx));
        tree_slot = Some(view.clone());
        Root::new(view, window, cx)
    });
    let handle: AnyWindowHandle = handle.into();
    let tree = tree_slot.expect("tree built");
    cx.run_until_parked();

    // Multi-select picks keep batch delete & TTL buttons visible when write-locked.
    tree.update(cx, |tree, cx| {
        tree.key_tree_list_state.update(cx, |list, cx| {
            list.delegate_mut().set_pick("a".into(), true, 0);
            cx.notify();
        });
        cx.notify();
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("key-tree-add-btn").disabled(), None);
        assert!(window.try_find("key-tree-batch-delete").is_some());
        assert!(window.try_find("key-tree-batch-ttl").is_some());
        window.click("key-tree-add-btn", cx);
    })
    .expect("click add key while write-locked");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.has_active_dialog(cx),
            "clicking + on write-locked tree prompts unlock"
        );
        window.within("dialog").click("cancel", cx);
    })
    .expect("cancel add-key unlock confirm");
    cx.run_until_parked();

    // StrictReadOnly: add key disabled and batch delete/TTL hidden.
    server_state.update(cx, |state, cx| {
        state.set_access_mode_for_test(AccessMode::StrictReadOnly);
        cx.emit(ServerEvent::ServerInfoUpdated);
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("key-tree-add-btn").disabled(), Some(true));
        assert!(window.try_find("key-tree-batch-delete").is_none());
        assert!(window.try_find("key-tree-batch-ttl").is_none());
    })
    .expect("strict readonly tree");
}

#[gpui::test]
fn sparse_filtered_scan_advances_scanned_progress_and_shows_no_matches_yet(cx: &mut TestAppContext) {
    use crate::connection::{RedisServer, ScriptedRespCarrier, register_test_server, resp_array, resp_bulk};
    use gpui_kit::base::test_support::texts;
    use gpui_kit::component::{Theme, ThemeMode};
    use std::net::TcpListener;

    init_ui(cx);
    cx.executor().allow_parking();

    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("bind ephemeral port")
        .port();
    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["DBSIZE"], b":10000\r\n".to_vec());
    carrier.on_command(&["SCAN"], resp_array(&[&resp_bulk(b"0"), &resp_array(&[])]));

    let guard = register_test_server(
        RedisServer {
            port,
            ..Default::default()
        },
        carrier.clone(),
    );
    let server_id: SharedString = guard.server_id().to_string().into();
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select(server_id, 0, cx));

    let wait_until = |cx: &mut TestAppContext, mut predicate: Box<dyn FnMut(&mut TestAppContext) -> bool>| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if predicate(cx) || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(predicate(cx), "timed out waiting for server state condition");
    };

    let server_for_wait = server_state.clone();
    wait_until(
        cx,
        Box::new(move |cx| {
            server_for_wait.read_with(cx, |state, _| {
                state.link_problem().is_none() && !state.scanning() && state.scan_completed() && state.features().probed
            })
        }),
    );

    let mut tree_slot = None;
    let window_handle = cx.open_window(size(px(330.), px(600.)), |window, cx| {
        let view = cx.new(|cx| ZedisKeyTree::new(server_state.clone(), window, cx));
        tree_slot = Some(view.clone());
        Root::new(view, window, cx)
    });
    let handle: AnyWindowHandle = window_handle.into();
    let tree = tree_slot.expect("tree built");
    cx.run_until_parked();

    let scan_count = |c: &ScriptedRespCarrier| {
        c.recorded_commands()
            .into_iter()
            .filter(|args| args.first().map(String::as_str) == Some("SCAN"))
            .count()
    };
    let scans_before = scan_count(&carrier);
    for cursor in 1..=15 {
        let next = cursor.to_string();
        carrier.enqueue_reply(&["SCAN"], resp_array(&[&resp_bulk(next.as_bytes()), &resp_array(&[])]));
    }

    cx.update_window(handle, |_, window, cx| {
        server_state.update(cx, |state, cx| state.set_query_mode(QueryMode::Prefix, cx));
        tree.update(cx, |tree, cx| {
            tree.keyword_state
                .update(cx, |input, cx| input.set_value("sparse:", window, cx));
            tree.handle_filter(true, cx);
        });
    })
    .expect("start sparse prefix scan");

    let carrier_wait = carrier.clone();
    let state_wait = server_state.clone();
    wait_until(
        cx,
        Box::new(move |cx| {
            scan_count(&carrier_wait) == scans_before + 15 && state_wait.read_with(cx, |s, _| !s.scanning())
        }),
    );
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let state = server_state.read(cx);
        assert!(state.keys().is_empty());
        assert!(!state.scan_completed());
        let scanned = state.scanned_estimate();
        assert!(scanned > 0, "sparse empty scan pages must advance scanned_estimate");
        let pct = scan_progress_percent(scanned, Some(10_000)).expect("bounded percent");
        assert!(pct > 0, "sparse filtered scan must advance past 0%, got {pct}");

        let expected_progress = t!(
            "key_tree.filtered_scan_percent",
            matches = "0",
            percent = pct,
            locale = "en"
        )
        .to_string();
        let all_texts: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
        assert!(
            all_texts.iter().any(|text| text == &expected_progress),
            "expected filtered progress {expected_progress:?}, saw {all_texts:?}"
        );
        assert!(
            all_texts
                .iter()
                .any(|text| text == i18n_key_tree(cx, "no_matches_yet").as_ref()),
            "expected 'No matches yet' instead of 'No keys found': {all_texts:?}"
        );
        assert!(
            !all_texts
                .iter()
                .any(|text| text == i18n_key_tree(cx, "no_keys_found").as_ref()),
            "incomplete empty scan must not say 'No keys found': {all_texts:?}"
        );
        assert_eq!(
            window.find("key-tree-empty-load-more").label(),
            Some(i18n_key_tree(cx, "scan_more").as_ref())
        );
        assert!(window.find("key-tree-scan-progress-label").bounds().right() <= px(330.));
        assert!(window.find("key-tree-scan-load-more").bounds().right() <= px(330.));
    })
    .expect("sparse filtered scan shows progress and No matches yet");

    // Verify Dark + 20px enlarged font still fits inside 330px.
    cx.update(|cx| {
        Theme::change(ThemeMode::Dark, None, cx);
        Theme::update(cx, |theme| theme.font_size = px(20.));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("key-tree-scan-load-more").bounds().right() <= px(330.));
        assert!(window.find("key-tree-empty-load-more").bounds().right() <= px(330.));
    })
    .expect("dark 20px sparse progress fits");

    // Complete scan with cursor 0 and still 0 hits: switches to "No keys found".
    carrier.enqueue_reply(&["SCAN"], resp_array(&[&resp_bulk(b"0"), &resp_array(&[])]));
    cx.update_window(handle, |_, window, cx| {
        window.click("key-tree-empty-load-more", cx);
    })
    .expect("click Scan more to complete");

    let carrier_wait2 = carrier.clone();
    let state_wait2 = server_state.clone();
    wait_until(
        cx,
        Box::new(move |cx| {
            scan_count(&carrier_wait2) == scans_before + 16
                && state_wait2.read_with(cx, |s, _| !s.scanning() && s.scan_completed())
        }),
    );
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let all_texts: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
        assert!(
            all_texts
                .iter()
                .any(|text| text == i18n_key_tree(cx, "no_keys_found").as_ref()),
            "completed empty scan should show 'No keys found': {all_texts:?}"
        );
        assert!(window.try_find("key-tree-empty-load-more").is_none());
        assert!(window.try_find("key-tree-scan-progress").is_none());
    })
    .expect("completed empty scan says No keys found");
}

#[gpui::test]
fn client_only_filter_shows_loaded_keys_scope_hint_only_while_incomplete(cx: &mut TestAppContext) {
    use crate::connection::{RedisServer, ScriptedRespCarrier, register_test_server, resp_array, resp_bulk};
    use gpui_kit::base::test_support::texts;
    use std::net::TcpListener;

    init_ui(cx);
    cx.executor().allow_parking();

    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("bind ephemeral port")
        .port();
    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["DBSIZE"], b":100\r\n".to_vec());
    carrier.on_command(
        &["SCAN"],
        resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"k:1"), &resp_bulk(b"k:2")])]),
    );
    carrier.on_command(&["TYPE", "k:1"], b"+string\r\n".to_vec());
    carrier.on_command(&["TYPE", "k:2"], b"+ReJSON-RL\r\n".to_vec());

    let guard = register_test_server(
        RedisServer {
            port,
            ..Default::default()
        },
        carrier,
    );
    let server_id: SharedString = guard.server_id().to_string().into();
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select(server_id, 0, cx));

    let wait_ready = |cx: &mut TestAppContext| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            let ready = server_state.read_with(cx, |s, _| {
                s.link_problem().is_none() && !s.scanning() && s.features().probed && s.keys().len() == 2
            });
            if ready || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(server_state.read_with(cx, |s, _| !s.scanning() && s.keys().len() == 2));
    };
    wait_ready(cx);

    let mut tree_slot = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(420.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ZedisKeyTree::new(server_state.clone(), window, cx));
            tree_slot = Some(view.clone());
            Root::new(view, window, cx)
        })
        .into();
    let tree = tree_slot.expect("tree built");
    cx.run_until_parked();

    server_state.update(cx, |state, cx| {
        state.set_scan_progress_for_test(Some(100), false, cx);
        state.set_scanned_estimate_for_test(2, cx);
    });
    cx.run_until_parked();

    let expected = t!("key_tree.filtered_within_loaded", count = "2", locale = "en").to_string();

    // Non-SCAN-TYPE filter (`Json`) triggers the loaded-keys scope hint while incomplete.
    server_state.update(cx, |state, cx| state.set_type_filter(Some(KeyType::Json), cx));
    wait_ready(cx);
    server_state.update(cx, |state, cx| {
        state.set_scan_progress_for_test(Some(100), false, cx);
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("key-tree-client-filter-scope").is_some());
        let scope_texts: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
        assert!(
            scope_texts.iter().any(|text| text == &expected),
            "expected scope hint {expected:?}, got {scope_texts:?}"
        );
    })
    .expect("json type filter shows scope hint");

    // Server-capable SCAN TYPE (`String`) does not need the client-only scope hint.
    server_state.update(cx, |state, cx| state.set_type_filter(Some(KeyType::String), cx));
    wait_ready(cx);
    server_state.update(cx, |state, cx| {
        state.set_scan_progress_for_test(Some(100), false, cx);
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("key-tree-client-filter-scope").is_none());
    })
    .expect("SCAN TYPE filter hides client-only scope hint");

    // Client-side TTL filter shows the scope hint while incomplete and hides once completed.
    server_state.update(cx, |state, cx| state.set_type_filter(None, cx));
    wait_ready(cx);
    server_state.update(cx, |state, cx| {
        state.set_scan_progress_for_test(Some(100), false, cx);
    });
    cx.run_until_parked();
    tree.update(cx, |tree, cx| tree.set_ttl_filter(TtlFilter::Expiring, cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("key-tree-client-filter-scope").is_some());
    })
    .expect("TTL filter shows scope hint while incomplete");

    server_state.update(cx, |state, cx| state.set_scan_progress_for_test(Some(100), true, cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("key-tree-client-filter-scope").is_none());
    })
    .expect("completed scan hides client-only scope hint");
}

#[gpui::test]
fn completed_scan_live_filters_and_incomplete_scan_shows_enter_hint(cx: &mut TestAppContext) {
    use crate::connection::{RedisServer, ScriptedRespCarrier, register_test_server, resp_array, resp_bulk};
    use gpui_kit::base::test_support::texts;
    use std::net::TcpListener;

    init_ui(cx);
    cx.executor().allow_parking();

    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("bind ephemeral port")
        .port();
    let carrier = ScriptedRespCarrier::standalone("7.2.4");
    carrier.on_command(&["DBSIZE"], b":2\r\n".to_vec());
    carrier.on_command(
        &["SCAN"],
        resp_array(&[
            &resp_bulk(b"0"),
            &resp_array(&[&resp_bulk(b"user:1"), &resp_bulk(b"order:1")]),
        ]),
    );

    let guard = register_test_server(
        RedisServer {
            port,
            ..Default::default()
        },
        carrier.clone(),
    );
    let server_id: SharedString = guard.server_id().to_string().into();
    let server_state = cx.new(|_| ZedisServerState::default());
    server_state.update(cx, |state, cx| state.select(server_id, 0, cx));

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        let ready = server_state.read_with(cx, |s, _| {
            s.link_problem().is_none() && !s.scanning() && s.scan_completed() && s.keys().len() == 2
        });
        if ready || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(server_state.read_with(cx, |s, _| s.scan_completed() && s.keys().len() == 2));

    let mut tree_slot = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(420.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ZedisKeyTree::new(server_state.clone(), window, cx));
            tree_slot = Some(view.clone());
            Root::new(view, window, cx)
        })
        .into();
    let tree = tree_slot.expect("tree built");
    cx.run_until_parked();

    let scan_count = || {
        carrier
            .recorded_commands()
            .into_iter()
            .filter(|args| args.first().map(String::as_str) == Some("SCAN"))
            .count()
    };
    let scans_before = scan_count();

    type TreePred = Box<dyn FnMut(&ZedisKeyTree, &gpui::App) -> bool>;
    let wait_tree = |cx: &mut TestAppContext, mut pred: TreePred| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if tree.read_with(cx, |t, app| pred(t, app)) || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            tree.read_with(cx, |t, app| pred(t, app)),
            "timed out waiting for tree rebuild; items={:?}",
            tree.read_with(cx, |t, app| t
                .key_tree_list_state
                .read(app)
                .delegate()
                .items
                .iter()
                .map(|i| i.id.to_string())
                .collect::<Vec<_>>())
        );
    };

    let keyword_state = tree.read_with(cx, |t, _| t.keyword_state.clone());
    let type_text = |text: &str, window: &mut Window, cx: &mut gpui::App| {
        use gpui::Focusable;
        keyword_state.read(cx).focus_handle(cx).focus(window, cx);
        window.input(text, cx);
    };
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            keyword_state.read(cx).presentation().placeholder().as_ref(),
            i18n_key_tree(cx, "filter_keys_placeholder").as_ref()
        );
        type_text("user", window, cx);
    })
    .expect("type live filter on completed scan");
    wait_tree(
        cx,
        Box::new(|t, app| {
            let items = &t.key_tree_list_state.read(app).delegate().items;
            items.iter().any(|item| item.id.as_ref() == "user:1")
                && !items.iter().any(|item| item.id.as_ref() == "order:1")
        }),
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(scan_count(), scans_before, "live filter must not send SCAN commands");
        assert!(window.try_find("key-tree-unsubmitted-scan-hint").is_none());

        // Typing a non-matching filter offers Clear filters, which clears the live filter too.
        type_text("missing", window, cx);
    })
    .expect("live filter empty branch");
    wait_tree(
        cx,
        Box::new(|t, app| t.key_tree_list_state.read(app).delegate().items.is_empty()),
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("key-tree-empty-clear-filters").is_some());
        window.click("key-tree-empty-clear-filters", cx);
    })
    .expect("clear live filter from empty state");
    wait_tree(
        cx,
        Box::new(|t, app| {
            let items = &t.key_tree_list_state.read(app).delegate().items;
            items.iter().any(|item| item.id.as_ref() == "order") && items.iter().any(|item| item.id.as_ref() == "user")
        }),
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // Incomplete scan: placeholder switches to Search/SCAN and typing shows the Enter hint.
        server_state.update(cx, |state, cx| {
            state.set_scan_progress_for_test(Some(1000), false, cx);
        });
        window.render_frame(cx);
        assert_eq!(
            keyword_state.read(cx).presentation().placeholder().as_ref(),
            i18n_key_tree(cx, "search_scan_placeholder").as_ref()
        );
        type_text("ord", window, cx);
    })
    .expect("type draft on incomplete scan");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("key-tree-unsubmitted-scan-hint").is_some());
        let expected_scan_hint = t!("key_tree.press_enter_to_scan", keyword = "ord", locale = "en").to_string();
        assert!(texts(window).iter().any(|text| text.text() == expected_scan_hint));

        server_state.update(cx, |state, cx| state.set_query_mode(QueryMode::Exact, cx));
        window.render_frame(cx);
        let expected_lookup_hint = t!("key_tree.press_enter_to_lookup", keyword = "ord", locale = "en").to_string();
        assert!(texts(window).iter().any(|text| text.text() == expected_lookup_hint));
    })
    .expect("verify unsubmitted Enter hints for SCAN and Exact");
}
