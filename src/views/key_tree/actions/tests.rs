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
use crate::helpers::new_hot_keys;
use crate::states::ServerEvent;
use crate::test_support::init_ui;
use gpui::{AnyWindowHandle, Keystroke, Role, TestAppContext, point, size};
use gpui_kit::component::{Root, list::ListEvent};
use gpui_kit::test::{TestQueryExt, TestWindowExt};

/// A tree on `server`, which the scratch configuration does not know —
/// or on none, where what the tree saves per server (the query mode,
/// the refresh) stays in memory: saving it is a file written on a thread
/// of its own, which a test's scheduler does not drive.
fn open_tree(
    cx: &mut TestAppContext,
    server: Option<&str>,
) -> (AnyWindowHandle, Entity<ZedisKeyTree>, Entity<ZedisServerState>) {
    let server_state = cx.new(|_| ZedisServerState::default());
    if let Some(server) = server {
        server_state.update(cx, |state, cx| state.select(server.to_string().into(), 0, cx));
    }
    cx.run_until_parked();
    let mut tree = None;
    let handle = cx.open_window(size(px(900.), px(720.)), |window, cx| {
        let view = cx.new(|cx| ZedisKeyTree::new(server_state.clone(), window, cx));
        tree = Some(view.clone());
        Root::new(view, window, cx)
    });
    cx.run_until_parked();
    (handle.into(), tree.expect("the window built the tree"), server_state)
}

/// Send `action` the way the tree's menus and keys do: from inside it.
fn send(cx: &mut TestAppContext, handle: AnyWindowHandle, tree: &Entity<ZedisKeyTree>, action: impl Action) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let focus = tree.read(cx).focus_handle.clone();
        focus.focus(window, cx);
        window.dispatch_action(Box::new(action), cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
}

/// The dialog `action` opens, as far as its controls tell — closed again.
fn dialog_of(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    tree: &Entity<ZedisKeyTree>,
    action: impl Action,
) -> &'static str {
    // The keyword box is one text field; a dialog that asks for a TTL
    // adds its own.
    let fields = |window: &Window| window.find_all_by_role(Role::TextInput).len();
    let before = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            fields(window)
        })
        .expect("the window is open");
    send(cx, handle, tree, action);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let kind = if !window.has_active_dialog(cx) {
            "none"
        } else if window.try_find("ktd-swatch-none").is_some() {
            "tag"
        } else if window.try_find("bktd-swatch-none").is_some() {
            "tags of the picks"
        } else if fields(window) > before {
            "ttl"
        } else if window.try_find("zedis-dialog-ok").is_some() {
            "confirm"
        } else {
            "alert"
        };
        window.close_all_dialogs(cx);
        kind
    })
    .expect("the window is open")
}

fn tree_state<T>(cx: &mut TestAppContext, tree: &Entity<ZedisKeyTree>, read: impl FnOnce(&KeyTreeState) -> T) -> T {
    tree.read_with(cx, |tree, _| read(&tree.state))
}

fn pick(cx: &mut TestAppContext, tree: &Entity<ZedisKeyTree>, keys: &[&str]) {
    tree.update(cx, |tree, cx| {
        tree.key_tree_list_state.update(cx, |list, _| {
            let delegate = list.delegate_mut();
            delegate.clear_selection();
            for (row, key) in keys.iter().enumerate() {
                delegate.set_pick((*key).into(), true, row);
            }
        });
    });
}

/// What each of the tree's own actions does to the tree and its server
/// state, the action wiring's filters, switches and selection.
#[gpui::test]
fn the_trees_actions_set_what_they_name(cx: &mut TestAppContext) {
    use KeyTreeAction as A;
    init_ui(cx);
    let (handle, tree, server_state) = open_tree(cx, None);

    send(cx, handle, &tree, QueryMode::Prefix);
    assert_eq!(server_state.read_with(cx, |s, _| s.query_mode()), QueryMode::Prefix);

    send(cx, handle, &tree, KeyTypeFilter::Hash);
    assert_eq!(server_state.read_with(cx, |s, _| s.type_filter()), Some(KeyType::Hash));
    send(cx, handle, &tree, KeyTypeFilter::Array);
    assert_eq!(server_state.read_with(cx, |s, _| s.type_filter()), Some(KeyType::Array));
    send(cx, handle, &tree, KeyTypeFilter::Probabilistic);
    assert_eq!(
        server_state.read_with(cx, |s, _| s.type_filter()),
        Some(KeyType::Probabilistic(ProbKind::Bloom))
    );
    send(cx, handle, &tree, KeyTypeFilter::All);
    assert_eq!(server_state.read_with(cx, |s, _| s.type_filter()), None);

    send(cx, handle, &tree, A::AutoRefresh(5));
    assert_eq!(tree_state(cx, &tree, |s| s.refresh_interval_sec), 5);
    send(cx, handle, &tree, A::AutoRefresh(0));

    send(cx, handle, &tree, A::SetTagFilter("red".into()));
    assert_eq!(tree_state(cx, &tree, |s| s.selected_tag_filter), Some(TagColor::Red));
    send(cx, handle, &tree, A::SetTagFilter("".into()));
    assert_eq!(tree_state(cx, &tree, |s| s.selected_tag_filter), None);

    send(cx, handle, &tree, A::SetTtlFilter(TtlFilter::Lt1h.as_str().into()));
    assert_eq!(tree_state(cx, &tree, |s| s.selected_ttl_filter), TtlFilter::Lt1h);
    send(cx, handle, &tree, A::SetTtlFilter("".into()));
    assert_eq!(tree_state(cx, &tree, |s| s.selected_ttl_filter), TtlFilter::All);

    let other_sort = KeySort::ALL
        .into_iter()
        .find(|sort| *sort != tree_state(cx, &tree, |s| s.sort))
        .expect("more than one order");
    send(cx, handle, &tree, A::SetSort(other_sort.as_str().into()));
    assert_eq!(tree_state(cx, &tree, |s| s.sort), other_sort);

    send(cx, handle, &tree, A::ToggleFlatView);
    assert!(tree_state(cx, &tree, |s| s.flat_view));
    send(cx, handle, &tree, A::ToggleRegexMode);
    assert!(server_state.read_with(cx, |s, _| s.regex_keyword()));

    send(cx, handle, &tree, A::Search("user:".into()));
    assert_eq!(
        tree.read_with(cx, |tree, cx| tree.keyword_state.read(cx).value()),
        "user:"
    );

    let multi = |cx: &mut TestAppContext| {
        tree.read_with(cx, |tree, cx| {
            let delegate = tree.key_tree_list_state.read(cx).delegate();
            (delegate.enabled_multiple_selection, delegate.selected_items.len())
        })
    };
    send(cx, handle, &tree, A::ToggleMultiSelectMode);
    assert_eq!(multi(cx), (true, 0));
    pick(cx, &tree, &["a", "b"]);
    send(cx, handle, &tree, A::ClearSelection);
    assert_eq!(multi(cx), (true, 0), "the picks go, the mode stays");

    send(cx, handle, &tree, A::SelectFavoriteKey("fav".into()));
    assert_eq!(server_state.read_with(cx, |s, _| s.key()), Some("fav".into()));
    send(cx, handle, &tree, A::RenameKey("renamed".into()));
    assert_eq!(server_state.read_with(cx, |s, _| s.key()), Some("renamed".into()));

    send(cx, handle, &tree, A::CopyKeyName("k".into()));
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("k".to_string())
    );
    send(cx, handle, &tree, A::CopyFolderPrefix("user".into()));
    let prefix = server_state.read_with(cx, |s, _| s.folder_prefix("user"));
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()), Some(prefix));

    send(cx, handle, &tree, A::WatchFolderPrefix("orders".into()));
    assert_eq!(
        server_state.update(cx, |s, _| s.take_pending_keyspace_prefix()),
        Some("orders:".into())
    );
}

/// The actions that ask before they act open their question — the
/// picks' only when there are picks — and Remove TTL on one key acts at
/// once; ⌘⌫ asks for the picks or the open key, ⌘F goes to the keyword.
#[gpui::test]
fn the_trees_actions_ask_what_they_have_to(cx: &mut TestAppContext) {
    use KeyTreeAction as A;
    init_ui(cx);
    let (handle, tree, server_state) = open_tree(cx, Some("scratch"));

    assert_eq!(dialog_of(cx, handle, &tree, A::SetTtlMultipleKeys), "none", "no picks");
    assert_eq!(dialog_of(cx, handle, &tree, A::PersistMultipleKeys), "none", "no picks");
    assert_eq!(
        dialog_of(cx, handle, &tree, A::BatchTagSelectedKeys),
        "none",
        "no picks"
    );

    pick(cx, &tree, &["a", "b"]);
    assert_eq!(dialog_of(cx, handle, &tree, A::DeleteMultipleKeys), "confirm");
    assert_eq!(dialog_of(cx, handle, &tree, A::PersistMultipleKeys), "alert");
    assert_eq!(dialog_of(cx, handle, &tree, A::SetTtlMultipleKeys), "ttl");
    assert_eq!(
        dialog_of(cx, handle, &tree, A::BatchTagSelectedKeys),
        "tags of the picks"
    );
    assert_eq!(
        dialog_of(cx, handle, &tree, EditorAction::Delete),
        "confirm",
        "⌘⌫ on picks"
    );
    assert_eq!(
        dialog_of(cx, handle, &tree, EditorAction::DeleteWithoutConfirm),
        "none",
        "skip-prompt delete on picks opens no dialog on non-PROD servers"
    );

    assert_eq!(dialog_of(cx, handle, &tree, A::DeleteKey("k".into())), "confirm");
    assert_eq!(dialog_of(cx, handle, &tree, A::SetTtlKey("k".into())), "ttl");
    assert_eq!(dialog_of(cx, handle, &tree, A::PersistKey("k".into())), "none");
    assert_eq!(dialog_of(cx, handle, &tree, A::EditKeyTag("k".into())), "tag");
    assert_eq!(dialog_of(cx, handle, &tree, A::PersistFolder("user".into())), "alert");
    assert_eq!(
        dialog_of(cx, handle, &tree, A::DeleteFolder("user".into())),
        "confirm",
        "a folder's delete is the destructive shape, as one key's is"
    );
    assert_eq!(dialog_of(cx, handle, &tree, A::SetTtlFolder("user".into())), "ttl");

    pick(cx, &tree, &[]);
    server_state.update(cx, |state, cx| state.select_key("open".into(), cx));
    cx.run_until_parked();
    assert_eq!(
        dialog_of(cx, handle, &tree, EditorAction::Delete),
        "confirm",
        "⌘⌫ on the open key"
    );
    assert_eq!(
        dialog_of(cx, handle, &tree, EditorAction::DeleteWithoutConfirm),
        "none",
        "skip-prompt delete on the open key opens no dialog on non-PROD servers"
    );

    send(cx, handle, &tree, EditorAction::Search);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let keyword = tree.read(cx).keyword_state.read(cx).focus_handle(cx);
        assert!(keyword.is_focused(window), "⌘F is the keyword box");
    })
    .expect("the window is open");
}

/// On a database larger than a single page, the initial scan stops with
/// `KeyScanPaged` (not `KeyScanFinished`): the tree still records
/// `last_scan` so `⌘R` / `RefreshAll` keeps the expanded folders instead
/// of treating the refresh as a brand-new query (#148).
#[gpui::test]
fn a_paged_scan_round_settles_so_refresh_keeps_the_expanded_folders(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, tree, server_state) = open_tree(cx, None);

    server_state.update(cx, |_, cx| {
        cx.emit(ServerEvent::KeyScanPaged);
        cx.emit(ServerEvent::KeyTreeUpdated);
    });
    cx.run_until_parked();
    assert_eq!(
        tree_state(cx, &tree, |s| s.last_scan.clone()),
        Some(KeyQuerySpec::default())
    );

    tree.update(cx, |tree, _| {
        tree.state.expanded_items.insert("user".into());
    });
    send(cx, handle, &tree, KeyTreeAction::RefreshAll);
    assert!(
        tree_state(cx, &tree, |s| s.expanded_items.contains("user")),
        "refresh after a paged scan preserves expanded folders"
    );
}

/// Selecting a key programmatically (e.g. via a `zedis://open` deep link)
/// when its parent folders are already expanded clears the list widget's
/// previous row selection and moves the range anchor to the new key so
/// two rows do not appear highlighted simultaneously (#262).
#[gpui::test]
fn selecting_a_key_via_deep_link_clears_previous_row_highlight(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, tree, server_state) = open_tree(cx, None);

    let item = |id: &str| KeyTreeItem {
        id: id.into(),
        label: id.into(),
        key_type: KeyType::String,
        depth: 1,
        ..Default::default()
    };

    // Pre-expand folder `zedis` and populate two sibling keys so jumping
    // to the second key requires no folder expansion (`inserted_count == 0`).
    tree.update(cx, |tree, cx| {
        tree.state.expanded_items.insert("zedis".into());
        tree.key_tree_list_state.update(cx, |list, _| {
            list.delegate_mut().items = vec![item("zedis:key_a"), item("zedis:key_b")];
        });
    });

    // Simulate clicking row 0 (`zedis:key_a`) in the list.
    cx.update_window(handle, |_, window, cx| {
        tree.update(cx, |tree, cx| {
            tree.key_tree_list_state.update(cx, |list, cx| {
                list.set_selected_index(Some(IndexPath::new(0)), window, cx);
            });
            tree.select_item_by_index(&IndexPath::new(0), false, window, cx);
        });
        window.render_frame(cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    // Suppose the list still holds a selected_index on row 0 (or pick on key_a)
    // when a deep link opens `zedis:key_b`.
    cx.update_window(handle, |_, window, cx| {
        tree.update(cx, |tree, cx| {
            tree.key_tree_list_state.update(cx, |list, cx| {
                list.set_selected_index(Some(IndexPath::new(0)), window, cx);
                list.delegate_mut().set_pick("zedis:key_a".into(), true, 0);
            });
        });
        window.render_frame(cx);
    })
    .expect("the window is open");

    server_state.update(cx, |state, cx| {
        state.select_key("zedis:key_b".into(), cx);
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    assert_eq!(server_state.read_with(cx, |s, _| s.key()), Some("zedis:key_b".into()));
    tree.read_with(cx, |tree, cx| {
        let list = tree.key_tree_list_state.read(cx);
        assert_eq!(list.selected_index(), None, "list highlight on key_a was cleared");
        assert!(
            list.delegate().selected_items.is_empty(),
            "stale pick on key_a was cleared"
        );
        assert_eq!(
            list.delegate().range_anchor,
            Some(1),
            "range anchor moved to key_b's row"
        );
    });
}

/// Clicking a visible leaf key in the tree must not force `ScrollStrategy::Center`
/// and jump the viewport, while external jumps (deep link / palette / search) still
/// scroll the target row into view.
#[gpui::test]
fn selecting_a_visible_key_in_tree_keeps_scroll_position(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, tree, server_state) = open_tree(cx, None);

    let items: Vec<KeyTreeItem> = (0..40)
        .map(|i| KeyTreeItem {
            id: format!("zedis:key_{i:02}").into(),
            label: format!("key_{i:02}").into(),
            key_type: KeyType::String,
            depth: 1,
            ..Default::default()
        })
        .collect();

    tree.update(cx, |tree, cx| {
        tree.state.expanded_items.insert("zedis".into());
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

    let y_before = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            tree.read(cx)
                .key_tree_list_state
                .read(cx)
                .scroll_handle()
                .base_handle()
                .offset()
                .y
        })
        .expect("the window is open");
    assert!(y_before < px(0.), "list scrolled down before click: {y_before:?}");

    // Select visible row 20 from inside the tree (near the top half of the viewport).
    cx.update_window(handle, |_, window, cx| {
        tree.update(cx, |tree, cx| {
            tree.select_item_by_index(&IndexPath::new(20), true, window, cx);
        });
        window.render_frame(cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    let y_after = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            tree.read(cx)
                .key_tree_list_state
                .read(cx)
                .scroll_handle()
                .base_handle()
                .offset()
                .y
        })
        .expect("the window is open");
    assert_eq!(server_state.read_with(cx, |s, _| s.key()), Some("zedis:key_20".into()));
    assert!(
        tree_state(cx, &tree, |s| s.scroll_to_index.is_none()),
        "tree click queues no scroll jump"
    );
    assert!(
        (y_after - y_before).abs() <= px(0.5),
        "viewport jumped on visible tree click: before={y_before:?}, after={y_after:?}"
    );

    // External selection (search / palette / deep link) still scrolls to the key.
    server_state.update(cx, |state, cx| {
        state.select_key("zedis:key_02".into(), cx);
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    let y_external = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            tree.read(cx)
                .key_tree_list_state
                .read(cx)
                .scroll_handle()
                .base_handle()
                .offset()
                .y
        })
        .expect("the window is open");
    assert!(
        (y_external - y_before).abs() > px(10.),
        "external jump should scroll target into view: before={y_before:?}, external={y_external:?}"
    );
}

/// Flat list preference is saved in `ZedisAppState` so reopening the tree
/// or switching servers preserves the chosen mode.
#[gpui::test]
fn flat_view_preference_persists_across_new_trees_and_server_switches(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, tree, server_state) = open_tree(cx, None);
    assert!(!tree_state(cx, &tree, |s| s.flat_view));

    send(cx, handle, &tree, KeyTreeAction::ToggleFlatView);
    assert!(tree_state(cx, &tree, |s| s.flat_view));
    assert!(cx.update(|cx| cx.global::<ZedisGlobalStore>().read(cx).key_tree_flat_view()));

    server_state.update(cx, |state, cx| state.select("srv-b".into(), 0, cx));
    cx.run_until_parked();
    assert!(
        tree_state(cx, &tree, |s| s.flat_view),
        "switching servers keeps flat view enabled"
    );

    let (reopened_handle, reopened, _) = open_tree(cx, None);
    assert!(
        tree_state(cx, &reopened, |s| s.flat_view),
        "a newly opened tree reads the persisted flat view"
    );

    send(cx, reopened_handle, &reopened, KeyTreeAction::ToggleFlatView);
    assert!(!cx.update(|cx| cx.global::<ZedisGlobalStore>().read(cx).key_tree_flat_view()));

    let (_, third, _) = open_tree(cx, None);
    assert!(
        !tree_state(cx, &third, |s| s.flat_view),
        "toggling back off persists tree mode"
    );
}

#[gpui::test]
fn delete_shortcut_on_selected_folder_always_confirms_and_navigation_stays_collapsed(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, tree, server_state) = open_tree(cx, Some("scratch"));

    // Seed keys under folder `"user"` plus a top-level leaf `"other"`, and
    // open `"other"` in the editor.
    server_state.update(cx, |state, cx| {
        state.seed_keys_for_test(&[("user:a", "string"), ("user:b", "string"), ("other", "string")], cx);
        state.select_key("other".into(), cx);
    });
    cx.run_until_parked();
    tree.read_with(cx, |tree, cx| {
        let items = &tree.key_tree_list_state.read(cx).delegate().items;
        assert!(items[0].is_folder && items[0].id == "user");
        assert!(!tree.state.expanded_items.contains("user"));
    });

    // Arrow navigation (`ListEvent::Select`) onto the collapsed folder selects
    // it without auto-expanding.
    tree.update(cx, |tree, cx| {
        tree.key_tree_list_state
            .update(cx, |_, cx| cx.emit(ListEvent::Select(IndexPath::new(0))));
    });
    cx.run_until_parked();
    tree.read_with(cx, |tree, cx| {
        let list = tree.key_tree_list_state.read(cx);
        assert_eq!(list.delegate().selected_folder.as_deref(), Some("user"));
        assert!(!tree.state.expanded_items.contains("user"));
    });

    // Both `Delete` and `DeleteWithoutConfirm` open the folder confirmation
    // dialog (the open leaf `"other"` would skip confirmation on non-PROD).
    assert_eq!(dialog_of(cx, handle, &tree, EditorAction::Delete), "confirm");
    assert_eq!(
        dialog_of(cx, handle, &tree, EditorAction::DeleteWithoutConfirm),
        "confirm",
        "folder deletion never skips confirmation even with `!`"
    );

    // Confirming (`ListEvent::Confirm` via click or Enter) expands the folder
    // while keeping it selected across the async rebuild.
    tree.update(cx, |tree, cx| {
        tree.key_tree_list_state
            .update(cx, |_, cx| cx.emit(ListEvent::Confirm(IndexPath::new(0))));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();
    tree.read_with(cx, |tree, cx| {
        let list = tree.key_tree_list_state.read(cx);
        assert!(tree.state.expanded_items.contains("user"));
        assert_eq!(list.delegate().selected_folder.as_deref(), Some("user"));
        assert_eq!(list.selected_index(), Some(IndexPath::new(0)));
    });

    // Multi-select picks clear `selected_folder` and take priority.
    pick(cx, &tree, &["other"]);
    tree.read_with(cx, |tree, cx| {
        assert_eq!(tree.key_tree_list_state.read(cx).delegate().selected_folder, None);
    });
    assert_eq!(
        dialog_of(cx, handle, &tree, EditorAction::DeleteWithoutConfirm),
        "none",
        "multi-select picks remain the delete target"
    );
    pick(cx, &tree, &[]);

    // Read-only servers refuse folder deletion from both shortcut and action.
    tree.update(cx, |tree, cx| {
        tree.key_tree_list_state
            .update(cx, |_, cx| cx.emit(ListEvent::Select(IndexPath::new(0))));
    });
    cx.run_until_parked();
    server_state.update(cx, |state, cx| state.toggle_readonly(cx));
    cx.run_until_parked();
    assert_eq!(dialog_of(cx, handle, &tree, EditorAction::Delete), "none");
    assert_eq!(
        dialog_of(cx, handle, &tree, KeyTreeAction::DeleteFolder("user".into())),
        "none"
    );
    server_state.update(cx, |state, cx| state.toggle_readonly(cx));
    cx.run_until_parked();

    // Selecting a leaf key clears `selected_folder`.
    let other_row = tree.read_with(cx, |tree, cx| {
        tree.key_tree_list_state
            .read(cx)
            .delegate()
            .items
            .iter()
            .position(|item| !item.is_folder && item.id == "other")
            .expect("other row exists")
    });
    tree.update(cx, |tree, cx| {
        tree.key_tree_list_state
            .update(cx, |_, cx| cx.emit(ListEvent::Select(IndexPath::new(other_row))));
    });
    cx.run_until_parked();
    tree.read_with(cx, |tree, cx| {
        assert_eq!(tree.key_tree_list_state.read(cx).delegate().selected_folder, None);
    });

    // Toggling Flat View clears `selected_folder`; toggling back restores the folder.
    tree.update(cx, |tree, cx| {
        tree.key_tree_list_state
            .update(cx, |_, cx| cx.emit(ListEvent::Select(IndexPath::new(0))));
    });
    cx.run_until_parked();
    send(cx, handle, &tree, KeyTreeAction::ToggleFlatView);
    tree.read_with(cx, |tree, cx| {
        assert_eq!(tree.key_tree_list_state.read(cx).delegate().selected_folder, None);
    });
    send(cx, handle, &tree, KeyTreeAction::ToggleFlatView);

    // Moving focus out of the key tree clears `selected_folder` and list selection.
    struct FocusOutHarness {
        tree: Entity<ZedisKeyTree>,
        outside: FocusHandle,
    }
    impl Render for FocusOutHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            h_flex()
                .size_full()
                .child(div().flex_1().h_full().child(self.tree.clone()))
                .child(
                    div()
                        .id("outside-editor")
                        .w(px(100.))
                        .h_full()
                        .track_focus(&self.outside),
                )
        }
    }
    let mut tree2 = None;
    let mut outside = None;
    let focus_window = cx.open_window(size(px(900.), px(720.)), |window, cx| {
        let built_tree = cx.new(|cx| ZedisKeyTree::new(server_state.clone(), window, cx));
        let sibling_focus = cx.focus_handle();
        tree2 = Some(built_tree.clone());
        outside = Some(sibling_focus.clone());
        let harness = cx.new(|_| FocusOutHarness {
            tree: built_tree,
            outside: sibling_focus,
        });
        Root::new(harness, window, cx)
    });
    let focus_window: AnyWindowHandle = focus_window.into();
    let tree2 = tree2.expect("harness built tree");
    let outside = outside.expect("harness built sibling focus");
    cx.run_until_parked();
    cx.update_window(focus_window, |_, window, _| {
        window.activate_window();
    })
    .expect("the window is open");
    cx.run_until_parked();

    tree2.update(cx, |tree, cx| {
        tree.key_tree_list_state
            .update(cx, |_, cx| cx.emit(ListEvent::Select(IndexPath::new(0))));
    });
    cx.run_until_parked();
    cx.update_window(focus_window, |_, window, cx| {
        assert!(window.is_window_active());
        tree2.read(cx).focus_handle.clone().focus(window, cx);
        window.render_frame(cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    tree2.read_with(cx, |tree, cx| {
        assert_eq!(
            tree.key_tree_list_state.read(cx).delegate().selected_folder.as_deref(),
            Some("user")
        );
    });

    cx.update_window(focus_window, |_, window, cx| {
        outside.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    tree2.read_with(cx, |tree, cx| {
        let list = tree.key_tree_list_state.read(cx);
        assert_eq!(list.delegate().selected_folder, None);
        assert_eq!(list.selected_index(), None);
    });
}

#[gpui::test]
fn keyboard_navigation_and_multi_select_shortcuts(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, tree, server_state) = open_tree(cx, Some("scratch"));
    server_state.update(cx, |state, cx| {
        state.seed_keys_for_test(&[("user:a", "string"), ("user:b", "string"), ("other", "string")], cx);
    });
    cx.run_until_parked();

    // Down from the focused keyword box moves focus to row 0 (collapsed `"user"` folder).
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        tree.update(cx, |tree, cx| tree.focus_search(window, cx));
        window.render_frame(cx);
        window.press("down", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    tree.read_with(cx, |tree, cx| {
        let list = tree.key_tree_list_state.read(cx);
        assert_eq!(list.selected_index(), Some(IndexPath::new(0)));
        assert_eq!(list.delegate().selected_folder.as_deref(), Some("user"));
    });

    // Right expands the folder, Left collapses it again.
    cx.update_window(handle, |_, window, cx| {
        window.press("right", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert!(tree_state(cx, &tree, |s| s.expanded_items.contains("user")));

    cx.update_window(handle, |_, window, cx| {
        window.press("left", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert!(!tree_state(cx, &tree, |s| s.expanded_items.contains("user")));

    // Focus leaf row `"other"`, turn on multi-select, toggle with Space twice,
    // select all visible with Cmd/Ctrl+A, then exit on Escape.
    cx.update_window(handle, |_, window, cx| {
        window.press("right", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        tree.update(cx, |tree, cx| {
            let leaf_row = tree
                .key_tree_list_state
                .read(cx)
                .delegate()
                .items
                .iter()
                .position(|item| item.id == "other")
                .expect("leaf exists");
            tree.key_tree_list_state.update(cx, |list, cx| {
                list.focus_handle(cx).focus(window, cx);
                list.set_selected_index(Some(IndexPath::new(leaf_row)), window, cx);
            });
        });
        window.render_frame(cx);
    })
    .expect("the window is open");
    send(cx, handle, &tree, KeyTreeAction::ToggleMultiSelectMode);

    cx.update_window(handle, |_, window, cx| {
        let list_focus = tree.read(cx).key_tree_list_state.focus_handle(cx);
        list_focus.focus(window, cx);
        window.render_frame(cx);
        window.press("space", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    tree.read_with(cx, |tree, cx| {
        assert!(
            tree.key_tree_list_state
                .read(cx)
                .delegate()
                .selected_items
                .contains("other")
        );
    });

    cx.update_window(handle, |_, window, cx| {
        window.press("space", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    tree.read_with(cx, |tree, cx| {
        assert!(
            !tree
                .key_tree_list_state
                .read(cx)
                .delegate()
                .selected_items
                .contains("other")
        );
    });

    cx.update_window(handle, |_, window, cx| {
        #[cfg(target_os = "macos")]
        let combo = "cmd-a";
        #[cfg(not(target_os = "macos"))]
        let combo = "ctrl-a";
        window.press(combo, cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    tree.read_with(cx, |tree, cx| {
        assert_eq!(tree.key_tree_list_state.read(cx).delegate().selected_items.len(), 3);
    });

    cx.update_window(handle, |_, window, cx| {
        window.press("escape", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    tree.read_with(cx, |tree, cx| {
        let delegate = tree.key_tree_list_state.read(cx).delegate();
        assert!(!delegate.is_multi_selecting());
        assert!(delegate.selected_items.is_empty());
    });
}

#[gpui::test]
fn row_density_change_updates_key_tree_layout_and_scroll(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, _tree, server_state) = open_tree(cx, Some("scratch"));
    let names: Vec<String> = (0..40).map(|idx| format!("row:{idx:02}")).collect();
    let keys: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "string")).collect();
    server_state.update(cx, |state, cx| {
        state.seed_keys_for_test(&keys, cx);
    });
    cx.run_until_parked();

    let item_pitch = |cx: &mut TestAppContext| -> f32 {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let row0 = window.find(IndexPath::new(0)).bounds();
            let row1 = window.find(IndexPath::new(1)).bounds();
            row1.top().as_f32() - row0.top().as_f32()
        })
        .expect("window is open")
    };

    let comfortable_h = item_pitch(cx);
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, cx| state.apply_row_density(RowDensity::Compact, cx));
    });
    cx.run_until_parked();
    let compact_h = item_pitch(cx);
    assert!(
        compact_h < comfortable_h,
        "compact row pitch ({compact_h}) should shrink below comfortable ({comfortable_h})"
    );

    // Toggle back to Comfortable via GlobalEvent::RowDensityChanged and confirm it restores.
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, cx| state.apply_row_density(RowDensity::Comfortable, cx));
    });
    cx.run_until_parked();
    assert_eq!(item_pitch(cx), comfortable_h);
}

#[gpui::test]
fn key_tree_key_context_bindings_and_filter_input_isolation(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update(|cx| cx.bind_keys(new_hot_keys(cx)));
    let (handle, tree, server_state) = open_tree(cx, Some("scratch"));
    let mut seed_names = vec!["folder:a".to_string(), "folder:b".to_string(), "leaf".to_string()];
    seed_names.extend((0..40).map(|idx| format!("z_{idx:02}")));
    let seed_rows: Vec<(&str, &str)> = seed_names.iter().map(|name| (name.as_str(), "string")).collect();
    server_state.update(cx, |state, cx| {
        state.seed_keys_for_test(&seed_rows, cx);
    });
    cx.run_until_parked();

    // Filter Input focused: typing Space and Backspace goes strictly to the filter Input,
    // without triggering KeyTree pick/delete actions.
    cx.update_window(handle, |_, window, cx| {
        let kw_focus = tree.read(cx).keyword_state.focus_handle(cx);
        kw_focus.focus(window, cx);
        window.render_frame(cx);
        window.input("a", cx);
        window.press("space", cx);
        window.input("b", cx);
        window.press("backspace", cx);
    })
    .expect("filter input receives typing keys");
    cx.run_until_parked();
    tree.read_with(cx, |tree, cx| {
        assert_eq!(tree.keyword_state.read(cx).value(), "a ");
        assert!(tree.key_tree_list_state.read(cx).delegate().selected_items.is_empty());
    });

    // Clear filter text and restore tree items locally.
    cx.update_window(handle, |_, window, cx| {
        tree.update(cx, |tree, cx| {
            tree.keyword_state
                .update(cx, |input, cx| input.set_value("", window, cx));
            tree.update_key_tree(false, cx);
        });
        window.render_frame(cx);
    })
    .expect("filter cleared");
    cx.run_until_parked();

    fn key(spec: &'static str) -> Keystroke {
        Keystroke::parse(spec).expect("valid keystroke")
    }

    // Focus tree container: Down -> navigates row, Enter -> expands & collapses folder,
    // Down -> leaf, Space -> toggles multi-select pick (even before toolbar toggle),
    // Escape -> clears picks & preserves non-zero scroll offset + list focus,
    // Delete & cmd-backspace -> open delete confirm when writable, no-op when readonly.
    cx.update_window(handle, |_, window, cx| {
        let tree_focus = tree.read(cx).focus_handle.clone();
        tree_focus.focus(window, cx);
        window.render_frame(cx);
        window.dispatch_keystroke(key("down"), cx);
    })
    .expect("down selects first row");
    cx.run_until_parked();
    tree.read_with(cx, |tree, cx| {
        assert_eq!(
            tree.key_tree_list_state.read(cx).selected_index(),
            Some(IndexPath::new(0))
        );
    });

    // Enter toggles folder expand/collapse cleanly.
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_keystroke(key("enter"), cx);
    })
    .expect("enter expands folder");
    cx.run_until_parked();
    assert!(tree_state(cx, &tree, |s| s.expanded_items.contains("folder")));
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_keystroke(key("enter"), cx);
    })
    .expect("enter collapses folder");
    cx.run_until_parked();
    assert!(!tree_state(cx, &tree, |s| s.expanded_items.contains("folder")));

    // Up/Down moves onto leaf `"leaf"` (index 1 when folder collapsed) and Enter opens it.
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_keystroke(key("down"), cx);
        window.render_frame(cx);
        window.dispatch_keystroke(key("enter"), cx);
        window.render_frame(cx);
        window.dispatch_keystroke(key("up"), cx);
        window.render_frame(cx);
        window.dispatch_keystroke(key("down"), cx);
        window.render_frame(cx);
        window.dispatch_keystroke(key("space"), cx);
    })
    .expect("navigate and space picks leaf key");
    cx.run_until_parked();
    assert_eq!(server_state.read_with(cx, |s, _| s.key()), Some("leaf".into()));
    tree.read_with(cx, |tree, cx| {
        assert!(
            tree.key_tree_list_state
                .read(cx)
                .delegate()
                .selected_items
                .contains("leaf")
        );
    });

    // Escape clears multi-select and leaves list focused without jumping scroll offset.
    let preserved_offset = point(px(0.), px(-24.));
    cx.update_window(handle, |_, window, cx| {
        tree.read(cx)
            .key_tree_list_state
            .read(cx)
            .scroll_handle()
            .base_handle()
            .set_offset(preserved_offset);
        window.render_frame(cx);
        window.dispatch_keystroke(key("escape"), cx);
    })
    .expect("escape clears picks");
    cx.run_until_parked();
    tree.read_with(cx, |tree, cx| {
        let list = tree.key_tree_list_state.read(cx);
        assert!(list.delegate().selected_items.is_empty());
        assert_eq!(list.scroll_handle().base_handle().offset(), preserved_offset);
    });

    // Delete & cmd-backspace open confirm on writable tree, and Escape from empty filter restores list focus.
    let secondary_delete = if cfg!(target_os = "macos") {
        "cmd-backspace"
    } else {
        "ctrl-backspace"
    };
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_keystroke(key("delete"), cx);
        window.render_frame(cx);
        assert!(
            window.has_active_dialog(cx),
            "delete key should open confirm on writable tree"
        );
        window.close_all_dialogs(cx);

        window.dispatch_keystroke(key(secondary_delete), cx);
        window.render_frame(cx);
        assert!(
            window.has_active_dialog(cx),
            "cmd-backspace should open confirm on writable tree"
        );
        window.close_all_dialogs(cx);

        let keyword_focus = tree.read(cx).keyword_state.focus_handle(cx);
        keyword_focus.focus(window, cx);
        window.render_frame(cx);
        window.dispatch_keystroke(key("escape"), cx);
        assert!(
            tree.read(cx).key_tree_list_state.focus_handle(cx).is_focused(window),
            "escape from empty filter should restore focus to the tree list"
        );
    })
    .expect("delete and focus restoration");

    // Readonly server ignores delete key.
    server_state.update(cx, |state, cx| state.toggle_readonly(cx));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        let list_focus = tree.read(cx).key_tree_list_state.focus_handle(cx);
        list_focus.focus(window, cx);
        window.render_frame(cx);
        window.dispatch_keystroke(key("delete"), cx);
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx), "readonly tree must not delete");
    })
    .expect("readonly delete guard");
}

#[gpui::test]
fn dirty_key_switch_prompts_before_replacing_key(cx: &mut TestAppContext) {
    use std::cell::Cell;
    use std::rc::Rc;

    init_ui(cx);
    let (handle, tree, server_state) = open_tree(cx, Some("scratch"));
    let dirty = Rc::new(Cell::new(false));
    let dirty_flag = dirty.clone();
    tree.update(cx, |tree, cx| {
        tree.set_unsaved_checker(Some(Rc::new(move |_| dirty_flag.get())), cx);
    });
    server_state.update(cx, |state, cx| {
        state.seed_keys_for_test(&[("key_a", "string"), ("key_b", "string")], cx);
    });
    cx.run_until_parked();

    // Clean click switches immediately with no dialog.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        tree.update(cx, |tree, cx| {
            tree.select_item_by_index(&IndexPath::new(0), true, window, cx);
        });
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
    })
    .expect("clean key select");
    cx.run_until_parked();
    assert_eq!(server_state.read_with(cx, |s, _| s.key()), Some("key_a".into()));

    // Dirty switch opens confirmation; Cancel leaves current key intact.
    dirty.set(true);
    cx.update_window(handle, |_, window, cx| {
        tree.update(cx, |tree, cx| {
            tree.select_item_by_index(&IndexPath::new(1), true, window, cx);
        });
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx), "dirty key switch must confirm");
        window.click("zedis-dialog-cancel", cx);
    })
    .expect("cancel dirty key switch");
    cx.run_until_parked();
    assert_eq!(server_state.read_with(cx, |s, _| s.key()), Some("key_a".into()));

    // Confirm Discard switches to key_b.
    cx.update_window(handle, |_, window, cx| {
        tree.update(cx, |tree, cx| {
            tree.select_item_by_index(&IndexPath::new(1), true, window, cx);
        });
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        window.click("zedis-dialog-ok", cx);
    })
    .expect("confirm dirty key switch");
    cx.run_until_parked();
    assert_eq!(server_state.read_with(cx, |s, _| s.key()), Some("key_b".into()));
}
