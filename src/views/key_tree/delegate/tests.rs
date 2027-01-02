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
use crate::test_support::init_ui;
use gpui::{AnyWindowHandle, TestAppContext, point, size};
use gpui_kit::component::Root;
use gpui_kit::test::{TestEventExt, TestWindowExt};

fn leaf(id: &str) -> KeyTreeItem {
    KeyTreeItem {
        id: id.into(),
        label: id.into(),
        ..Default::default()
    }
}

fn folder(id: &str) -> KeyTreeItem {
    KeyTreeItem {
        id: id.into(),
        label: id.into(),
        is_folder: true,
        ..Default::default()
    }
}

fn load_more() -> KeyTreeItem {
    KeyTreeItem {
        id: "more".into(),
        load_more: Some(LoadMoreTarget::Folder("user".into())),
        ..Default::default()
    }
}

/// `user/ user:1 user:2 <more> order/ order:1` — the flattened shape a
/// range has to walk.
fn rows() -> Vec<KeyTreeItem> {
    vec![
        folder("user"),
        leaf("user:1"),
        leaf("user:2"),
        load_more(),
        folder("order"),
        leaf("order:1"),
    ]
}

#[test]
fn a_rebuild_keeps_the_picks_that_still_have_a_row() {
    let mut picks: AHashSet<SharedString> = ["user:1", "order:1", "gone", "user"]
        .into_iter()
        .map(SharedString::from)
        .collect();
    retain_picks_with_rows(&mut picks, &rows());
    let mut kept: Vec<&str> = picks.iter().map(|id| id.as_ref()).collect();
    kept.sort_unstable();
    // A deleted key and a folder id are not picks a row can carry.
    assert_eq!(kept, vec!["order:1", "user:1"]);
}

#[test]
fn a_range_spans_folders_but_selects_only_keys() {
    let items = rows();
    // Every visible row from `user:1` to `order:1`, which crosses a
    // folder header and the "Load more" row.
    assert_eq!(
        keys_between(&items, 1, 5),
        vec![
            SharedString::from("user:1"),
            SharedString::from("user:2"),
            SharedString::from("order:1")
        ]
    );
    // Dragging upward is the same range.
    assert_eq!(keys_between(&items, 5, 1), keys_between(&items, 1, 5));
    // One row, and a stale index from a rebuilt tree.
    assert_eq!(keys_between(&items, 2, 2), vec![SharedString::from("user:2")]);
    assert_eq!(keys_between(&items, 99, 99), vec![SharedString::from("order:1")]);
    assert!(keys_between(&[], 0, 3).is_empty());
}

#[test]
fn a_second_shift_click_can_shrink_the_range() {
    let items = rows();
    let mut base = AHashSet::new();
    // A key picked before the anchor: it must survive both clicks.
    base.insert(SharedString::from("kept"));

    let wide = range_selection(&base, &items, 1, 5);
    assert!(wide.contains(&SharedString::from("order:1")));
    assert_eq!(wide.len(), 4, "kept + three keys: {wide:?}");

    // Same anchor, a nearer row: the far key is gone, the earlier pick
    // is not.
    let narrow = range_selection(&base, &items, 1, 2);
    assert!(!narrow.contains(&SharedString::from("order:1")));
    assert!(narrow.contains(&SharedString::from("kept")));
    assert!(narrow.contains(&SharedString::from("user:2")));
    assert_eq!(narrow.len(), 3);
}

/// Draws the list alone: the rows and their controls are the
/// delegate's, the tree around it is not needed to click them.
struct RowsHarness {
    list: Entity<ListState<KeyTreeDelegate>>,
}

impl Render for RowsHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex().size_full().child(List::new(&self.list))
    }
}

fn picks(list: &Entity<ListState<KeyTreeDelegate>>, cx: &mut TestAppContext) -> Vec<String> {
    list.read_with(cx, |state, _| {
        let mut picks: Vec<String> = state.delegate().selected_items.iter().map(|k| k.to_string()).collect();
        picks.sort();
        picks
    })
}

/// A row's checkbox picks its key, and only that: in multi-select mode
/// the row-hover delete was drawn over it, so ticking a key opened its
/// delete confirmation (#196); and with picks made by modifier clicks
/// and the mode off, the checkbox was a picture whose click opened the
/// key. The clicks are real pointer events, hit-tested.
#[gpui::test]
fn a_row_checkbox_picks_its_key(cx: &mut TestAppContext) {
    init_ui(cx);
    let server_state = cx.new(|_| ZedisServerState::default());
    let mut list = None;
    let handle = cx.open_window(size(px(400.), px(300.)), |window, cx| {
        let delegate = KeyTreeDelegate {
            items: vec![leaf("a"), leaf("b")],
            enabled_multiple_selection: true,
            selected_items: AHashSet::new(),
            range_anchor: None,
            range_base: AHashSet::new(),
            readonly: false,
            server_state: server_state.clone(),
            menu_row: Default::default(),
            selected_folder: None,
            highlighted_row: None,
        };
        let state = cx.new(|cx| ListState::new(delegate, window, cx));
        list = Some(state.clone());
        let view = cx.new(|_| RowsHarness { list: state });
        Root::new(view, window, cx)
    });
    let list = list.expect("the window built the list");

    // In the mode: once picks it — the row's own click, which also
    // toggles there, would have put it back — and again unpicks it.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click((ROW_CHECKBOX_ID, 0usize), cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert_eq!(picks(&list, cx), ["a"]);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find((ROW_CHECKBOX_ID, 0usize)).checked(), Some(true));
        window.click((ROW_CHECKBOX_ID, 0usize), cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert!(picks(&list, cx).is_empty());

    // Mode off, a pick made by a modifier click: the column is still
    // drawn, and its checkbox adds to the picks.
    list.update(cx, |state, cx| {
        let delegate = state.delegate_mut();
        delegate.enabled_multiple_selection = false;
        delegate.set_pick("b".into(), true, 1);
        cx.notify();
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click((ROW_CHECKBOX_ID, 0usize), cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert_eq!(picks(&list, cx), ["a", "b"]);
}

type Dispatched = Rc<RefCell<Vec<KeyTreeAction>>>;

/// `items` drawn alone, and every `KeyTreeAction` dispatched from then
/// on, in order — what the tree's own handlers would have been asked.
fn open_rows(
    cx: &mut TestAppContext,
    items: Vec<KeyTreeItem>,
    readonly: bool,
) -> (AnyWindowHandle, Entity<ListState<KeyTreeDelegate>>, Dispatched) {
    let dispatched = Dispatched::default();
    cx.update(|cx| {
        let dispatched = dispatched.clone();
        cx.on_action(move |action: &KeyTreeAction, _| dispatched.borrow_mut().push(action.clone()));
    });
    let server_state = cx.new(|_| ZedisServerState::default());
    let mut list = None;
    let handle = cx.open_window(size(px(480.), px(640.)), |window, cx| {
        let delegate = KeyTreeDelegate {
            items,
            enabled_multiple_selection: false,
            selected_items: AHashSet::new(),
            range_anchor: None,
            range_base: AHashSet::new(),
            readonly,
            server_state,
            menu_row: Default::default(),
            selected_folder: None,
            highlighted_row: None,
        };
        let state = cx.new(|cx| ListState::new(delegate, window, cx));
        list = Some(state.clone());
        let view = cx.new(|_| RowsHarness { list: state });
        Root::new(view, window, cx)
    });
    (handle.into(), list.expect("the window built the list"), dispatched)
}

/// What the right-click menu of `row` offers, as the actions its items
/// send, top to bottom: each item clicked in a menu opened afresh.
fn menu_actions(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    row: usize,
    dispatched: &Dispatched,
) -> Vec<KeyTreeAction> {
    dispatched.borrow_mut().clear();
    for item in 0usize..20 {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.right_click(IndexPath::new(row), cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        let offered = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let offered = window.within("popup-menu").try_find(item).is_some();
                if offered {
                    window.within("popup-menu").click(item, cx);
                } else {
                    window.press("escape", cx);
                }
                offered
            })
            .expect("the window is open");
        cx.run_until_parked();
        if !offered {
            return dispatched.borrow().clone();
        }
        assert_eq!(
            dispatched.borrow().len(),
            item + 1,
            "item {item} of row {row}'s menu sent one action"
        );
    }
    panic!("row {row}'s menu kept offering items");
}

fn pick(list: &Entity<ListState<KeyTreeDelegate>>, ids: &[&str], cx: &mut TestAppContext) {
    list.update(cx, |state, cx| {
        let delegate = state.delegate_mut();
        delegate.clear_selection();
        for (row, id) in ids.iter().enumerate() {
            delegate.set_pick((*id).into(), true, row);
        }
        cx.notify();
    });
}

/// What a row's right-click menu offers, by the actions its items send:
/// a key, a key that never expires, a folder, two keys picked and one,
/// and the same rows on a read-only connection.
#[gpui::test]
fn a_rows_menu_offers_what_the_row_and_the_access_allow(cx: &mut TestAppContext) {
    use KeyTreeAction as A;
    init_ui(cx);
    let rows = || {
        vec![
            leaf("a"),
            KeyTreeItem {
                ttl_secs: Some(-1),
                ..leaf("p")
            },
            folder("f"),
            leaf("b"),
        ]
    };
    let id = |id: &str| SharedString::from(id);

    let (handle, list, dispatched) = open_rows(cx, rows(), false);
    assert_eq!(
        menu_actions(cx, handle, 0, &dispatched),
        [
            A::DeleteKey(id("a")),
            A::SetTtlKey(id("a")),
            A::PersistKey(id("a")),
            A::ExportKey(id("a")),
            A::EditKeyTag(id("a")),
            A::CopyKeyName(id("a")),
            A::CopyKeyLink(id("a")),
            A::RenameKey(id("a")),
            A::ToggleFavoriteKey(id("a")),
        ]
    );
    // A key known not to expire has no TTL to remove.
    assert!(!menu_actions(cx, handle, 1, &dispatched).contains(&A::PersistKey(id("p"))));
    assert_eq!(
        menu_actions(cx, handle, 2, &dispatched),
        [
            A::RefreshFolder(id("f")),
            A::WatchFolderPrefix(id("f")),
            A::DeleteFolder(id("f")),
            A::SetTtlFolder(id("f")),
            A::PersistFolder(id("f")),
            A::ExportFolder(id("f")),
            A::CopyFolderPrefix(id("f")),
        ]
    );
    pick(&list, &["a", "b"], cx);
    assert_eq!(
        menu_actions(cx, handle, 0, &dispatched),
        [
            A::DeleteMultipleKeys,
            A::SetTtlMultipleKeys,
            A::PersistMultipleKeys,
            A::ExportSelectedKeys,
            A::BatchTagSelectedKeys,
        ]
    );
    // One pick behaves as a single-key menu (keeps Export, Tag, Copy, Rename, and Favorite).
    pick(&list, &["a"], cx);
    assert_eq!(
        menu_actions(cx, handle, 0, &dispatched),
        [
            A::DeleteKey(id("a")),
            A::SetTtlKey(id("a")),
            A::PersistKey(id("a")),
            A::ExportKey(id("a")),
            A::EditKeyTag(id("a")),
            A::CopyKeyName(id("a")),
            A::CopyKeyLink(id("a")),
            A::RenameKey(id("a")),
            A::ToggleFavoriteKey(id("a")),
        ]
    );
    // A row outside the picks has its own menu.
    assert_eq!(menu_actions(cx, handle, 3, &dispatched)[0], A::DeleteKey(id("b")));

    let (handle, _, dispatched) = open_rows(cx, rows(), true);
    assert_eq!(
        menu_actions(cx, handle, 0, &dispatched),
        [
            A::ExportKey(id("a")),
            A::EditKeyTag(id("a")),
            A::CopyKeyName(id("a")),
            A::CopyKeyLink(id("a")),
            A::ToggleFavoriteKey(id("a")),
        ]
    );
    assert_eq!(
        menu_actions(cx, handle, 2, &dispatched),
        [
            A::RefreshFolder(id("f")),
            A::WatchFolderPrefix(id("f")),
            A::ExportFolder(id("f")),
            A::CopyFolderPrefix(id("f")),
        ]
    );
}

/// The inline delete: a writable key row's, shown while the row is
/// hovered — or, on a row with a TTL, while the TTL is — and sending
/// the menu's `DeleteKey`. Never a folder's, never on a read-only
/// connection, never beside the selection checkbox (#196).
#[gpui::test]
fn a_key_row_offers_its_delete_on_hover(cx: &mut TestAppContext) {
    init_ui(cx);
    let rows = || {
        vec![
            leaf("a"),
            KeyTreeItem {
                ttl_secs: Some(30),
                ..leaf("t")
            },
            folder("f"),
        ]
    };
    let (handle, list, dispatched) = open_rows(cx, rows(), false);
    // The TTL column is a setting the server state resolves on select;
    // an unknown server takes the global one, which is on.
    let server_state = list.read_with(cx, |state, _| state.delegate().server_state.clone());
    server_state.update(cx, |state, cx| state.select("scratch".into(), 0, cx));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("ktree-del", 2usize)).is_none(), "a folder's");
        window.hover(IndexPath::new(2), cx);
        assert!(!window.find(("ktree-del", 0usize)).visible(), "another row hovered");
        window.hover(IndexPath::new(0), cx);
        assert!(window.find(("ktree-del", 0usize)).visible(), "the row hovered");
        // The TTL row keeps its TTL while the row is hovered and gives
        // the place to the delete only while the TTL is.
        window.hover(IndexPath::new(1), cx);
        assert!(!window.find(("ktree-del", 1usize)).visible(), "the TTL row hovered");
        // The delete is hidden there, so the pointer goes to its place
        // by hand: what is hovered is the TTL under it.
        let slot = window.find(("ktree-del", 1usize)).bounds().center();
        window.pointer_move(slot, None, cx);
        assert!(window.find(("ktree-del", 1usize)).visible(), "the TTL hovered");
        window.click(("ktree-del", 1usize), cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert_eq!(*dispatched.borrow(), [KeyTreeAction::DeleteKey("t".into())]);

    pick(&list, &["a"], cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("ktree-del", 0usize)).is_none(), "beside the checkbox");
    })
    .expect("the window is open");

    let (handle, _, _) = open_rows(cx, rows(), true);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("ktree-del", 0usize)).is_none(), "read-only");
    })
    .expect("the window is open");
}

/// The no-TTL delete stays visible on the open key and on the list cursor,
/// with the pointer elsewhere. A TTL row still reveals its delete only on
/// the chip, and the other rows stay quiet.
#[gpui::test]
fn a_selected_key_row_shows_its_delete_without_hover(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, list, _) = open_rows(
        cx,
        vec![
            leaf("a"),
            leaf("b"),
            KeyTreeItem {
                ttl_secs: Some(30),
                ..leaf("t")
            },
        ],
        false,
    );
    let server_state = list.read_with(cx, |state, _| state.delegate().server_state.clone());
    server_state.update(cx, |state, cx| state.select("scratch".into(), 0, cx));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // A fresh window's pointer sits on the first row, which is a hover.
        window.pointer_move(point(px(8.), px(620.)), None, cx);
        assert!(!window.find(("ktree-del", 0usize)).visible(), "at rest");
        assert!(!window.find(("ktree-del", 1usize)).visible(), "at rest");
        list.update(cx, |state, cx| {
            state.set_selected_index(Some(IndexPath::new(1)), window, cx);
        });
        window.render_frame(cx);
        assert!(!window.find(("ktree-del", 0usize)).visible(), "another row");
        assert!(window.find(("ktree-del", 1usize)).visible(), "the list cursor");
        assert!(
            !window.find(("ktree-del", 2usize)).visible(),
            "a TTL row stays on its chip"
        );
    })
    .expect("the window is open");

    server_state.update(cx, |state, cx| state.select_key("a".into(), cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(("ktree-del", 0usize)).visible(), "the open key");
        assert!(window.find(("ktree-del", 1usize)).visible(), "the list cursor");
    })
    .expect("the window is open");
}

#[test]
fn middle_truncate_label_preserves_suffix_and_utf8_boundaries() {
    assert_eq!(middle_truncate_label("short:key", 42), "short:key");
    let long_ascii = "very_long_segment_name_for_middle_truncation_check_20261212_suffix";
    let truncated = middle_truncate_label(long_ascii, 22);
    assert!(truncated.contains('…'), "{truncated}");
    assert!(truncated.ends_with("suffix"), "{truncated}");
    assert!(display_width(truncated.as_ref()) <= 22, "{truncated}");

    let long_cjk = "用户会话缓存:生产环境:第一分区:订单详情数据记录:结尾标识_9981_最终版本";
    let cjk_out = middle_truncate_label(long_cjk, 20);
    assert!(cjk_out.contains('…'), "{cjk_out}");
    assert!(cjk_out.ends_with("最终版本"), "{cjk_out}");
    assert!(display_width(cjk_out.as_ref()) <= 20, "{cjk_out}");
}

#[test]
fn leaf_label_col_budget_scales_with_pane_and_rem() {
    let wide = leaf_label_col_budget(LeafLabelLayout {
        pane_width_px: 500.0,
        rem_px: 14.0,
        depth: 1,
        has_type_badge: true,
        has_checkbox: false,
        has_ttl: false,
        compact: false,
    });
    let default_16 = leaf_label_col_budget(LeafLabelLayout {
        pane_width_px: 330.0,
        rem_px: 16.0,
        depth: 1,
        has_type_badge: true,
        has_checkbox: false,
        has_ttl: false,
        compact: false,
    });
    let narrow_18_ttl = leaf_label_col_budget(LeafLabelLayout {
        pane_width_px: 330.0,
        rem_px: 18.0,
        depth: 2,
        has_type_badge: true,
        has_checkbox: true,
        has_ttl: true,
        compact: false,
    });
    assert!(wide > default_16, "wide={wide} default_16={default_16}");
    assert!(
        default_16 > narrow_18_ttl,
        "default_16={default_16} narrow_18_ttl={narrow_18_ttl}"
    );
    assert!(narrow_18_ttl >= MIDDLE_TRUNCATE_MIN_COLS);

    // At 20px enlarged UI font with proportional 471px default key-tree width,
    // 16-18 char key labels stay un-truncated even with type badge or depth 2.
    let rem20_uniform = leaf_label_col_budget(LeafLabelLayout {
        pane_width_px: 471.0,
        rem_px: 20.0,
        depth: 2,
        has_type_badge: false,
        has_checkbox: false,
        has_ttl: false,
        compact: false,
    });
    let rem20_badged = leaf_label_col_budget(LeafLabelLayout {
        pane_width_px: 471.0,
        rem_px: 20.0,
        depth: 2,
        has_type_badge: true,
        has_checkbox: false,
        has_ttl: false,
        compact: false,
    });
    let rem20_compact = leaf_label_col_budget(LeafLabelLayout {
        pane_width_px: 471.0,
        rem_px: 20.0,
        depth: 2,
        has_type_badge: false,
        has_checkbox: false,
        has_ttl: false,
        compact: true,
    });
    assert!(rem20_uniform >= 24, "rem20_uniform={rem20_uniform}");
    assert!(rem20_badged >= 20, "rem20_badged={rem20_badged}");
    assert!(rem20_compact > rem20_uniform, "rem20_compact={rem20_compact}");
}

#[gpui::test]
fn incomplete_folder_count_shows_plus_and_tooltip_until_complete(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support::texts;

    init_ui(cx);
    let incomplete = KeyTreeItem {
        children_count: 40,
        is_incomplete_folder: true,
        ..folder("cart")
    };
    let complete = KeyTreeItem {
        children_count: 12,
        is_incomplete_folder: false,
        ..folder("sessions")
    };
    let items = vec![incomplete, complete];

    cx.update(|cx| {
        assert_eq!(
            incomplete_folder_count_tooltip(&items[0], "40", false, cx).as_deref(),
            Some("At least 40 keys loaded — folder scan incomplete")
        );
        assert_eq!(incomplete_folder_count_tooltip(&items[0], "40", true, cx), None);
        assert_eq!(incomplete_folder_count_tooltip(&items[1], "12", false, cx), None);
        assert_eq!(
            t!("key_tree.incomplete_folder_count_tooltip", count = "40", locale = "zh").as_ref(),
            "已加载至少 40 个键 — 文件夹尚未扫描完成"
        );
    });

    let (handle, list, _) = open_rows(cx, items, false);
    let tooltip_quads = |window: &Window, cx: &App| -> usize {
        let border = cx.theme().border;
        window
            .painted_quads()
            .into_iter()
            .filter(|quad| quad.border_color == border && quad.border_widths.top.0 > 0.0)
            .count()
    };

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let visible_texts: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
        assert!(visible_texts.iter().any(|t| t == "40"), "{visible_texts:?}");
        assert!(visible_texts.iter().any(|t| t == "12"), "{visible_texts:?}");
        assert!(!visible_texts.iter().any(|t| t == "40+"), "{visible_texts:?}");
        assert!(!visible_texts.iter().any(|t| t == "12+"), "{visible_texts:?}");
        assert_eq!(tooltip_quads(window, cx), 0);

        window.hover((FOLDER_COUNT_ID, 0usize), cx);
    })
    .expect("the window is open");

    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            tooltip_quads(window, cx) > 0,
            "hovering incomplete folder count must paint its tooltip"
        );
        window.hover((FOLDER_COUNT_ID, 1usize), cx);
    })
    .expect("the window is open");

    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            tooltip_quads(window, cx),
            0,
            "complete folder count must not paint a partial-scan tooltip"
        );
    })
    .expect("the window is open");

    // While the row's context menu is open (`menu_row`), the tooltip is withheld.
    list.update(cx, |state, cx| {
        state.delegate().menu_row.replace(Some("cart".into()));
        cx.notify();
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.hover((FOLDER_COUNT_ID, 0usize), cx);
    })
    .expect("the window is open");
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            tooltip_quads(window, cx),
            0,
            "open context menu must withhold incomplete folder count tooltip"
        );
    })
    .expect("the window is open");
    list.update(cx, |state, cx| {
        state.delegate().menu_row.borrow_mut().take();
        cx.notify();
    });
    cx.run_until_parked();

    // Once the folder scan completes, `+` disappears and no partial tooltip renders.
    list.update(cx, |state, cx| {
        state.delegate_mut().items[0].is_incomplete_folder = false;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let visible_texts: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
        assert!(visible_texts.iter().any(|t| t == "40"), "{visible_texts:?}");
        assert!(!visible_texts.iter().any(|t| t == "40+"), "{visible_texts:?}");
        window.hover((FOLDER_COUNT_ID, 0usize), cx);
    })
    .expect("the window is open");

    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            tooltip_quads(window, cx),
            0,
            "completed folder must not show the incomplete-scan tooltip"
        );
    })
    .expect("the window is open");
}

#[gpui::test]
fn leaf_rows_keep_fixed_type_badge_lane_alignment(cx: &mut TestAppContext) {
    use gpui::Role;

    init_ui(cx);
    let items = vec![
        KeyTreeItem {
            key_type: KeyType::String,
            ..leaf("k:str")
        },
        KeyTreeItem {
            key_type: KeyType::Stream,
            ..leaf("k:strm")
        },
        KeyTreeItem {
            key_type: KeyType::TimeSeries,
            ..leaf("k:ts")
        },
        KeyTreeItem {
            key_type: KeyType::Zset,
            ..leaf("k:zset")
        },
    ];
    let (handle, _, _) = open_rows(cx, items, false);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let expected_x = window.within(("ktree-label", 0usize)).find_all_by_role(Role::Label)[0]
            .bounds()
            .origin
            .x;
        for row in 1usize..4 {
            let row_x = window.within(("ktree-label", row)).find_all_by_role(Role::Label)[0]
                .bounds()
                .origin
                .x;
            assert_eq!(row_x, expected_x, "row {row} label misaligned with fixed type lane");
        }
        for code in ["STR", "STRM", "TS", "ZSET"] {
            let badge = window.find(SharedString::from(format!("key-type-badge-{code}")));
            assert_eq!(badge.role(), Some(Role::Label));
            assert_eq!(badge.value(), Some(code));
        }
    })
    .expect("the window is open");
}

#[gpui::test]
fn homogeneous_expanded_folder_hoists_type_badge_and_aligns_leaves(cx: &mut TestAppContext) {
    use gpui::Role;

    init_ui(cx);
    let mut items = vec![
        KeyTreeItem {
            expanded: true,
            children_count: 3,
            ..folder("cart:items")
        },
        KeyTreeItem {
            depth: 1,
            key_type: KeyType::Hash,
            ..leaf("cart:items:a")
        },
        KeyTreeItem {
            depth: 1,
            key_type: KeyType::Hash,
            ..leaf("cart:items:b")
        },
        KeyTreeItem {
            depth: 1,
            key_type: KeyType::Hash,
            ..leaf("cart:items:c")
        },
        KeyTreeItem {
            expanded: true,
            children_count: 2,
            ..folder("mixed")
        },
        KeyTreeItem {
            depth: 1,
            key_type: KeyType::Hash,
            ..leaf("mixed:h")
        },
        KeyTreeItem {
            depth: 1,
            key_type: KeyType::String,
            ..leaf("mixed:s")
        },
    ];
    fill_parent_indices(&mut items);
    stamp_uniform_folder_types(&mut items);

    let (handle, _, _) = open_rows(cx, items, false);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // Homogeneous folder hoists HASH onto row 0 and omits it on rows 1..=3.
        let folder_badge = window.within(IndexPath::new(0)).find("key-type-badge-HASH");
        assert_eq!(folder_badge.value(), Some("HASH"));
        for row in 1usize..=3 {
            assert!(
                window
                    .within(IndexPath::new(row))
                    .try_find("key-type-badge-HASH")
                    .is_none(),
                "leaf row {row} under homogeneous folder must omit redundant type badge"
            );
        }

        let leaf1_x = window.within(("ktree-label", 1usize)).find_all_by_role(Role::Label)[0]
            .bounds()
            .origin
            .x;
        for row in 2usize..=3 {
            let row_x = window.within(("ktree-label", row)).find_all_by_role(Role::Label)[0]
                .bounds()
                .origin
                .x;
            assert_eq!(row_x, leaf1_x, "homogeneous leaf {row} must share alignment spine");
        }

        // Mixed folder row 4 keeps no hoisted badge; leaves 5 and 6 keep their own badges.
        assert!(
            window
                .within(IndexPath::new(4))
                .try_find("key-type-badge-HASH")
                .is_none()
        );
        assert!(
            window
                .within(IndexPath::new(4))
                .try_find("key-type-badge-STR")
                .is_none()
        );
        assert_eq!(
            window.within(IndexPath::new(5)).find("key-type-badge-HASH").value(),
            Some("HASH")
        );
        assert_eq!(
            window.within(IndexPath::new(6)).find("key-type-badge-STR").value(),
            Some("STR")
        );
    })
    .expect("the window is open");
}

#[gpui::test]
fn rows_render_cleanly_without_alternating_stripe_fills(cx: &mut TestAppContext) {
    use gpui_kit::component::{Theme, ThemeMode};

    init_ui(cx);
    let items = vec![folder("ns"), leaf("ns:0"), leaf("ns:1"), leaf("ns:2"), leaf("ns:3")];
    let (handle, list, _) = open_rows(cx, items, false);
    let row_fill_backgrounds = |window: &Window| -> Vec<Vec<gpui::Background>> {
        let scale = window.scale_factor();
        let quads = window.painted_quads();
        (0usize..5)
            .map(|row| {
                let row_bounds = window.find(IndexPath::new(row)).bounds().scale(scale);
                quads
                    .iter()
                    .filter(|quad| {
                        quad.bounds.origin.y >= row_bounds.origin.y
                            && quad.bounds.bottom() <= row_bounds.bottom()
                            && quad.bounds.size.width > px(100.).scale(scale)
                    })
                    .map(|quad| quad.background)
                    .collect()
            })
            .collect()
    };

    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        cx.update(|cx| Theme::change(mode, None, cx));
        cx.update_window(handle, |_, window, cx| {
            // Move pointer off row 0 so default (0, 0) hover doesn't mask resting rows.
            window.pointer_move(gpui::point(px(10.), px(280.)), None, cx);
            window.render_frame(cx);
            let fills = row_fill_backgrounds(window);
            assert!(
                fills.iter().all(Vec::is_empty),
                "resting tree rows must have no alternating stripe fills in {mode:?}: {fills:?}"
            );
        })
        .expect("the window is open");

        // Active folder selection uses sidebar.blend(list_active) only on the selected row.
        list.update(cx, |state, cx| {
            state.delegate_mut().selected_folder = Some("ns".into());
            cx.notify();
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let expected_active: gpui::Background = cx.theme().sidebar.blend(cx.theme().list_active).into();
            let fills = row_fill_backgrounds(window);
            assert!(
                fills[0].contains(&expected_active),
                "selected folder fill in {mode:?}: {:?}",
                fills[0]
            );
            assert!(fills[1..].iter().all(Vec::is_empty), "unselected rows remain unstriped");
        })
        .expect("the window is open");

        // Multi-select check uses primary alpha tint on checked rows only; hover uses list_hover.
        list.update(cx, |state, cx| {
            let delegate = state.delegate_mut();
            delegate.selected_folder = None;
            delegate.set_pick("ns:2".into(), true, 3);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let checked_bg: gpui::Background = cx
                .theme()
                .primary
                .alpha(if cx.theme().is_dark() { 0.14 } else { 0.09 })
                .into();
            let fills = row_fill_backgrounds(window);
            assert!(
                fills[3].contains(&checked_bg),
                "checked row fill in {mode:?}: {:?}",
                fills[3]
            );
            assert!(fills[1].is_empty() && fills[2].is_empty() && fills[4].is_empty());

            window.hover(IndexPath::new(2), cx);
            let hover_bg: gpui::Background = cx.theme().sidebar.blend(cx.theme().list_hover).into();
            let hovered_fills = row_fill_backgrounds(window);
            assert!(
                hovered_fills[2].contains(&hover_bg),
                "hovered row fill in {mode:?}: {:?}",
                hovered_fills[2]
            );
            assert!(hovered_fills[1].is_empty() && hovered_fills[4].is_empty());
        })
        .expect("the window is open");

        list.update(cx, |state, cx| {
            state.delegate_mut().clear_selection();
            cx.notify();
        });
        cx.run_until_parked();
    }
}

#[gpui::test]
fn compact_density_shrinks_item_and_load_more_heights_uniformly(cx: &mut TestAppContext) {
    init_ui(cx);
    let items = vec![
        KeyTreeItem {
            expanded: true,
            children_count: 12,
            ..folder("ns")
        },
        KeyTreeItem {
            depth: 1,
            key_type: KeyType::String,
            ..leaf("ns:1")
        },
        KeyTreeItem {
            id: "ns:more".into(),
            label: "Load more…".into(),
            depth: 1,
            children_count: 12,
            load_more: Some(LoadMoreTarget::Folder("ns".into())),
            ..Default::default()
        },
    ];
    let (handle, _, _) = open_rows(cx, items, false);
    let measure_heights = |cx: &mut TestAppContext| -> (f32, f32, f32, f32) {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let folder_bounds = window.find(IndexPath::new(0)).bounds();
            let item_bounds = window.find(IndexPath::new(1)).bounds();
            let load_more_bounds = window.find(IndexPath::new(2)).bounds();
            let pitch = item_bounds.top().as_f32() - folder_bounds.top().as_f32();
            (
                item_bounds.size.height.as_f32(),
                folder_bounds.size.height.as_f32(),
                load_more_bounds.size.height.as_f32(),
                pitch,
            )
        })
        .expect("window is open")
    };

    let (comf_item, comf_folder, _, comf_pitch) = measure_heights(cx);
    assert_eq!(comf_item, comf_folder, "comfortable folder and leaf rows align");

    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, cx| state.apply_row_density(RowDensity::Compact, cx));
    });
    cx.run_until_parked();
    let (comp_item, comp_folder, comp_load_more, comp_pitch) = measure_heights(cx);
    assert!(
        comp_item < comf_item && comp_pitch < comf_pitch,
        "compact row height ({comp_item}, pitch={comp_pitch}) must be smaller than comfortable ({comf_item}, pitch={comf_pitch})"
    );
    assert!(
        (comp_item - comp_folder).abs() < 0.01 && (comp_item - comp_load_more).abs() < 0.01,
        "compact rows must share uniform height for List/sticky_ancestors: leaf={comp_item}, folder={comp_folder}, load_more={comp_load_more}"
    );
}

#[gpui::test]
fn write_locked_row_menu_keeps_write_actions_unlike_strict_readonly(cx: &mut TestAppContext) {
    use crate::connection::{AccessMode, RedisServer, ScriptedRespCarrier, register_test_server};
    use crate::states::ServerEvent;
    use KeyTreeAction as A;

    init_ui(cx);
    let server = RedisServer {
        name: "prod-row-menu".into(),
        host: "127.0.0.1".into(),
        port: 6379,
        write_lock: Some(true),
        ..Default::default()
    };
    let guard = register_test_server(server, ScriptedRespCarrier::standalone("7.2.4"));
    let server_id = guard.server_id().to_string();

    let (handle, list, dispatched) = open_rows(cx, vec![leaf("a")], true);
    let server_state = list.read_with(cx, |state, _| state.delegate().server_state.clone());
    server_state.update(cx, |state, cx| {
        state.select(server_id.into(), 0, cx);
        state.set_access_mode_for_test(AccessMode::SafeMode);
        cx.emit(ServerEvent::ServerInfoUpdated);
    });
    cx.run_until_parked();

    let locked_actions = menu_actions(cx, handle, 0, &dispatched);
    let id = SharedString::from("a");
    assert!(locked_actions.contains(&A::DeleteKey(id.clone())), "{locked_actions:?}");
    assert!(locked_actions.contains(&A::SetTtlKey(id.clone())), "{locked_actions:?}");
    assert!(locked_actions.contains(&A::RenameKey(id.clone())), "{locked_actions:?}");

    server_state.update(cx, |state, cx| {
        state.set_access_mode_for_test(AccessMode::StrictReadOnly);
        cx.emit(ServerEvent::ServerInfoUpdated);
    });
    cx.run_until_parked();
    let strict_actions = menu_actions(cx, handle, 0, &dispatched);
    assert!(!strict_actions.contains(&A::DeleteKey(id.clone())));
    assert!(!strict_actions.contains(&A::SetTtlKey(id.clone())));
    assert!(!strict_actions.contains(&A::RenameKey(id)));
}
