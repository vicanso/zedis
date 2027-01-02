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

//! `KeyTreeAction` (the tree's dispatched action enum) and the root
//! `Render` impl, which wires every action to its handler; what an
//! action does to keys is `key_actions`'s. Split out of `key_tree.rs`.

use super::key_actions::{
    clear_favorites, clear_recent_keys, delete_key, delete_picks, edit_key_tag, export_folder, export_key,
    export_picks, persist_folder, persist_picks, picked_keys, set_ttl_folder, set_ttl_key, set_ttl_picks, tag_picks,
    toggle_favorite,
};
use super::*;
use crate::states::{ModuleTypeId, update_app_state_and_save_quiet};
use gpui::{KeyDownEvent, Role};
use gpui_kit::TestSupportExt;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Action)]
pub(super) enum KeyTreeAction {
    Search(SharedString),
    Clear,
    DeleteMultipleKeys,
    DeleteKey(SharedString),
    DeleteFolder(SharedString),
    /// Batch TTL on the multi-selection / a folder prefix. `SetTtl*` open a
    /// TTL-input dialog (`EXPIRE`); `Persist*` confirm then `PERSIST`.
    SetTtlMultipleKeys,
    PersistMultipleKeys,
    SetTtlFolder(SharedString),
    PersistFolder(SharedString),
    /// One key's TTL, from its row menu (#226): `SetTtlKey` asks for it,
    /// `PersistKey` takes it away at once.
    SetTtlKey(SharedString),
    PersistKey(SharedString),
    RefreshFolder(SharedString),
    CollapseAllKeys,
    ToggleMultiSelectMode,
    /// Select all leaf keys currently rendered in the tree.
    SelectAllVisibleKeys,
    /// Drop the multi-selection without touching the mode — the ✕ on the
    /// count chip in the key bar.
    ClearSelection,
    AutoRefresh(u32),
    SelectFavoriteKey(SharedString),
    ClearFavorites,
    /// Open a key from the per-connection MRU list (same path as favorites).
    SelectRecentKey(SharedString),
    ClearRecentKeys,
    ExportSelectedKeys,
    ExportFolder(SharedString),
    ExportKey(SharedString),
    /// Manual full refresh: re-scan with the current keyword/mode.
    RefreshAll,
    /// Open the key tag & note dialog for the given key (carried in
    /// the variant payload because the right-click site dispatches
    /// against the row's key, not the currently-selected one in the
    /// editor — they can differ when the user right-clicks a row
    /// other than the active selection).
    EditKeyTag(SharedString),
    /// Set (or clear) the tag colour filter applied to the visible
    /// tree. Empty string means "clear" — distinct from any TagColor
    /// variant so the dispatch arm has a single match path. The
    /// payload is a `SharedString` not a `TagColor` because gpui
    /// actions need `JsonSchema` and the colour enum sits in the
    /// `db` layer, so we keep the wire format string-based.
    SetTagFilter(SharedString),
    /// Local TTL-range filter (`TtlFilter::as_str` wire id). `"all"` /
    /// empty clears it. Applied only on the already-loaded TTL cache.
    SetTtlFilter(SharedString),
    /// Sibling order (`KeySort::as_str` wire id).
    SetSort(SharedString),
    /// One row per key with its full name, instead of folders.
    ToggleFlatView,
    /// Read the keyword box as a regex. Turning it on drops the server-side
    /// `MATCH` and the query mode with it: the scan lists every name and
    /// keeps the ones the pattern matches.
    ToggleRegexMode,
    /// Multi-select: open the batch tag colour dialog for the current
    /// selection (tag only — notes on each key are preserved).
    BatchTagSelectedKeys,
    /// Copy the full key name to the clipboard.
    CopyKeyName(SharedString),
    /// Copy a `zedis://open?...` deep link for the key to the clipboard.
    CopyKeyLink(SharedString),
    /// Copy the folder prefix (with trailing separator) to the clipboard.
    CopyFolderPrefix(SharedString),
    /// Open Keyspace Notifications filtered to this folder's prefix.
    WatchFolderPrefix(SharedString),
    /// Select the key and open the editor's rename dialog.
    RenameKey(SharedString),
    /// Add / remove the key from the local favorites list.
    ToggleFavoriteKey(SharedString),
    /// Open the arbitrary glob-pattern bulk operations dialog.
    PatternBulkOps,
}

impl Render for ZedisKeyTree {
    /// Main render method - displays search bar and tree structure
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.placeholders.follow(window, cx);
        if let Some(scroll_to_index) = self.state.scroll_to_index.take() {
            let strategy = if scroll_to_index.row == 0 {
                ScrollStrategy::Top
            } else {
                ScrollStrategy::Center
            };
            self.key_tree_list_state.update(cx, |state, cx| {
                state.scroll_to_item(scroll_to_index, strategy, window, cx);
            });
        }
        if let Some(target) = self.state.pending_selected_index.take() {
            self.key_tree_list_state.update(cx, |state, cx| {
                state.set_selected_index(target, window, cx);
            });
        }
        if let Some(true) = self.should_enter_add_key_mode.take() {
            self.handle_add_key(window, cx);
        }
        v_flex()
            .id("key-tree-container")
            .role(Role::Region)
            .key_context("KeyTree")
            .test_support()
            .track_focus(&self.focus_handle)
            .h_full()
            .w_full()
            .child(self.render_keyword_input(window, cx))
            .child(self.render_tree(window, cx))
            .on_key_down(cx.listener(on_tree_key_down))
            .on_action(cx.listener(on_query_mode))
            .on_action(cx.listener(on_type_filter))
            .on_action(cx.listener(on_tree_action))
            .on_action(cx.listener(on_tree_nav_action))
            .on_action(cx.listener(on_editor_action))
    }
}

/// A query mode picked: saved for the server, and the scan's from now on.
fn on_query_mode(this: &mut ZedisKeyTree, e: &QueryMode, _window: &mut Window, cx: &mut Context<ZedisKeyTree>) {
    let new_mode = *e;

    let server_id = this.server_state.read(cx).server_id();
    if let Ok(mut option) = get_session_option(server_id) {
        option.query_mode = Some(new_mode.to_string());
        save_session_option(server_id, option, cx);
    }

    // Step 1: Update server state with new query mode
    this.server_state.update(cx, |state, cx| {
        state.set_query_mode(new_mode, cx);
    });

    // Step 2: Re-run if a query is already entered.
    if !this.keyword_state.read(cx).value().trim().is_empty() {
        if this.is_live_filter_active(cx) {
            this.update_key_tree(true, cx);
        } else {
            this.handle_filter(true, cx);
        }
    }
    cx.notify();
}

/// A type picked in the filter menu: the server state's filter.
fn on_type_filter(this: &mut ZedisKeyTree, e: &KeyTypeFilter, _window: &mut Window, cx: &mut Context<ZedisKeyTree>) {
    let filter = match e {
        KeyTypeFilter::All => None,
        KeyTypeFilter::String => Some(KeyType::String),
        KeyTypeFilter::List => Some(KeyType::List),
        KeyTypeFilter::Set => Some(KeyType::Set),
        KeyTypeFilter::Zset => Some(KeyType::Zset),
        KeyTypeFilter::Hash => Some(KeyType::Hash),
        KeyTypeFilter::Stream => Some(KeyType::Stream),
        KeyTypeFilter::Array => Some(KeyType::Array),
        KeyTypeFilter::Json => Some(KeyType::Json),
        KeyTypeFilter::TimeSeries => Some(KeyType::TimeSeries),
        KeyTypeFilter::Vectorset => Some(KeyType::Vectorset),
        // Representative kind — `matches_filter` treats any
        // probabilistic filter as matching every sketch kind.
        KeyTypeFilter::Probabilistic => Some(KeyType::Probabilistic(ProbKind::Bloom)),
        KeyTypeFilter::Module(raw) => Some(KeyType::Module(ModuleTypeId::from_raw(*raw))),
    };
    this.server_state
        .update(cx, |state, cx| state.set_type_filter(filter, cx));
}

/// Every action of the tree's menus, keys and bar. What changes how the
/// tree is read is here; what does something to keys is `key_actions`'s.
fn on_tree_action(this: &mut ZedisKeyTree, e: &KeyTreeAction, window: &mut Window, cx: &mut Context<ZedisKeyTree>) {
    match e {
        KeyTreeAction::AutoRefresh(interval) => {
            this.state.refresh_interval_sec = *interval;
            this.start_auto_refresh(cx);
            let server_id = this.server_state.read(cx).server_id();
            if let Ok(mut option) = get_session_option(server_id) {
                option.refresh_interval_sec = Some(*interval);
                save_session_option(server_id, option, cx);
            }
        }
        KeyTreeAction::RefreshAll => {
            this.handle_filter(false, cx);
        }
        KeyTreeAction::CollapseAllKeys => {
            if !this.server_state.read(cx).can(Capability::CollapseTree) {
                return;
            }
            this.server_state.update(cx, |state, cx| {
                state.collapse_all_keys(cx);
            });
        }
        KeyTreeAction::SelectAllVisibleKeys => {
            this.key_tree_list_state.update(cx, |state, cx| {
                state.delegate_mut().select_all_visible();
                cx.notify();
            });
            cx.notify();
        }
        KeyTreeAction::ClearSelection => {
            this.key_tree_list_state.update(cx, |state, cx| {
                let delegate = state.delegate_mut();
                if delegate.selected_items.is_empty() {
                    delegate.enabled_multiple_selection = false;
                } else {
                    delegate.clear_selection();
                }
                cx.notify();
            });
            cx.notify();
        }
        KeyTreeAction::ToggleMultiSelectMode => {
            this.key_tree_list_state.update(cx, |state, cx| {
                state.delegate_mut().toggle_multiple_selection(cx);
            });
        }
        KeyTreeAction::Search(keyword) => {
            this.keyword_state.update(cx, |state, cx| {
                state.set_value(keyword, window, cx);
            });
            this.handle_filter(true, cx);
        }
        KeyTreeAction::Clear => {
            this.handle_clear_history(cx);
        }
        KeyTreeAction::SetTagFilter(color_name) => {
            let new_filter = if color_name.is_empty() {
                None
            } else {
                TagColor::from_name(color_name.as_ref())
            };
            this.set_tag_filter(new_filter, cx);
        }
        KeyTreeAction::SetTtlFilter(id) => {
            let new_filter = if id.is_empty() {
                TtlFilter::All
            } else {
                TtlFilter::from_name(id.as_ref())
            };
            this.set_ttl_filter(new_filter, cx);
        }
        KeyTreeAction::SetSort(id) => {
            let new_sort = KeySort::from_name(id.as_ref());
            if this.state.sort != new_sort {
                this.state.sort = new_sort;
                this.update_key_tree(true, cx);
            }
        }
        KeyTreeAction::ToggleFlatView => {
            let flat = !this.state.flat_view;
            this.state.flat_view = flat;
            if flat {
                this.set_selected_folder(None, cx);
            }
            update_app_state_and_save_quiet(cx, "save_key_tree_flat_view", move |state, _| {
                state.set_key_tree_flat_view(flat);
            });
            this.update_key_tree(true, cx);
        }
        KeyTreeAction::ToggleRegexMode => {
            let on = !this.server_state.read(cx).regex_keyword();
            this.set_regex_mode(on, cx);
        }
        other => on_tree_target_action(this, other, window, cx),
    }
}

fn on_tree_target_action(
    this: &mut ZedisKeyTree,
    e: &KeyTreeAction,
    window: &mut Window,
    cx: &mut Context<ZedisKeyTree>,
) {
    match e {
        KeyTreeAction::EditKeyTag(key) => edit_key_tag(this, key, window, cx),
        KeyTreeAction::BatchTagSelectedKeys => tag_picks(this, window, cx),
        KeyTreeAction::SelectFavoriteKey(key) | KeyTreeAction::SelectRecentKey(key) => {
            this.select_item(key.clone(), false, false, false, window, cx);
        }
        KeyTreeAction::CopyKeyName(key) => {
            cx.write_to_clipboard(ClipboardItem::new_string(key.to_string()));
            window.push_notification(Notification::info(i18n_common(cx, "copied_to_clipboard")), cx);
        }
        KeyTreeAction::CopyKeyLink(key) => {
            let (server, db) = {
                let state = this.server_state.read(cx);
                let server_id = state.server_id();
                let name = get_server(server_id)
                    .map(|s| s.name)
                    .unwrap_or_else(|_| server_id.to_string());
                (name, state.db())
            };
            let uri = DeepLink {
                server,
                db: Some(db),
                key: Some(key.to_string()),
                view: None,
            }
            .to_zedis_uri();
            cx.write_to_clipboard(ClipboardItem::new_string(uri));
            window.push_notification(Notification::info(i18n_common(cx, "copied_key_link")), cx);
        }
        KeyTreeAction::CopyFolderPrefix(id) => {
            let prefix = this.server_state.read(cx).folder_prefix(id.as_str());
            cx.write_to_clipboard(ClipboardItem::new_string(prefix));
            window.push_notification(Notification::info(i18n_common(cx, "copied_to_clipboard")), cx);
        }
        KeyTreeAction::WatchFolderPrefix(id) => {
            let prefix: SharedString = this.server_state.read(cx).folder_prefix(id.as_str()).into();
            this.server_state.update(cx, |state, _cx| {
                state.set_pending_keyspace_prefix(prefix);
            });
            cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                store.update(cx, |state, cx| {
                    state.go_to_view(ServerView::KeyspaceNotifications, cx);
                });
            });
        }
        KeyTreeAction::RenameKey(key) => {
            let key = key.clone();
            let key_for_unlock = key.clone();
            if this.prompt_unlock_if_locked(window, cx, move |this, window, cx| {
                on_tree_target_action(this, &KeyTreeAction::RenameKey(key_for_unlock.clone()), window, cx);
            }) {
                return;
            }
            let different_key = this.server_state.read(cx).key().as_ref() != Some(&key);
            if different_key && this.has_unsaved_edits(cx) {
                let tree = cx.entity().downgrade();
                confirm_discard_unsaved_edits(window, cx, move |_window, cx| {
                    let Some(tree) = tree.upgrade() else {
                        return;
                    };
                    tree.update(cx, |this, cx| {
                        this.server_state.update(cx, |state, cx| {
                            state.select_key(key, cx);
                            state.emit_editor_action(EditorAction::Rename, cx);
                        });
                    });
                });
            } else {
                this.server_state.update(cx, |state, cx| {
                    state.select_key(key, cx);
                    state.emit_editor_action(EditorAction::Rename, cx);
                });
            }
        }
        KeyTreeAction::ToggleFavoriteKey(key) => toggle_favorite(this, key, cx),
        KeyTreeAction::ClearFavorites => clear_favorites(this, cx),
        KeyTreeAction::ClearRecentKeys => clear_recent_keys(this, cx),
        KeyTreeAction::DeleteMultipleKeys => delete_picks(this, window, cx),
        KeyTreeAction::DeleteKey(id) => delete_key(this, id, window, cx),
        KeyTreeAction::RefreshFolder(id) => {
            let id = id.clone();
            this.server_state.update(cx, |state, cx| {
                state.refresh_folder(id, cx);
            });
        }
        KeyTreeAction::DeleteFolder(id) => {
            let id = id.clone();
            let id_for_unlock = id.clone();
            if this.prompt_unlock_if_locked(window, cx, move |this, window, cx| {
                on_tree_target_action(this, &KeyTreeAction::DeleteFolder(id_for_unlock.clone()), window, cx);
            }) {
                return;
            }
            if !this.server_state.read(cx).can(Capability::DeleteFolder) {
                return;
            }
            folder_delete::open_folder_delete_dialog(this, id, window, cx);
        }
        KeyTreeAction::PersistMultipleKeys => persist_picks(this, window, cx),
        KeyTreeAction::PersistFolder(id) => persist_folder(this, id, window, cx),
        KeyTreeAction::SetTtlMultipleKeys => set_ttl_picks(this, window, cx),
        KeyTreeAction::SetTtlFolder(id) => set_ttl_folder(this, id, window, cx),
        KeyTreeAction::SetTtlKey(id) => set_ttl_key(this, id, window, cx),
        KeyTreeAction::PersistKey(id) => {
            let id = id.clone();
            let id_for_unlock = id.clone();
            if this.prompt_unlock_if_locked(window, cx, move |this, window, cx| {
                on_tree_target_action(this, &KeyTreeAction::PersistKey(id_for_unlock.clone()), window, cx);
            }) {
                return;
            }
            let keys = vec![id];
            this.server_state
                .update(cx, |state, cx| state.batch_set_ttl_keys(keys, None, None, cx));
        }
        KeyTreeAction::ExportSelectedKeys => export_picks(this, window, cx),
        KeyTreeAction::ExportFolder(folder) => export_folder(this, folder, window, cx),
        KeyTreeAction::ExportKey(id) => export_key(this, id, window, cx),
        KeyTreeAction::PatternBulkOps => {
            if this.prompt_unlock_if_locked(window, cx, |this, window, cx| {
                pattern_ops::open_pattern_ops_dialog(this, window, cx);
            }) {
                return;
            }
            pattern_ops::open_pattern_ops_dialog(this, window, cx);
        }
        _ => {}
    }
}

impl ZedisKeyTree {
    /// If writes are blocked solely by an active entry-level `SafeMode` lock,
    /// ask the user to unlock writes first and run `after_unlock` once the
    /// confirm dialog closes.
    pub(super) fn prompt_unlock_if_locked(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        after_unlock: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> bool {
        if !self.server_state.read(cx).is_write_locked() {
            return false;
        }
        let tree = cx.entity().downgrade();
        confirm_unlock_writes(self.server_state.clone(), None, None, window, cx, move |window, cx| {
            if let Some(tree) = tree.upgrade() {
                tree.update(cx, |this, cx| after_unlock(this, window, cx));
            }
        });
        true
    }
}

/// Deletes the active multi-select picks, selected folder, or open leaf key when writable.
fn delete_selected_tree_target(this: &mut ZedisKeyTree, window: &mut Window, cx: &mut Context<ZedisKeyTree>) {
    let (multi, selected_folder, selected_leaf) = {
        let state = this.key_tree_list_state.read(cx);
        let delegate = state.delegate();
        let selected_leaf = state
            .selected_index()
            .and_then(|ix| delegate.items.get(ix.row))
            .filter(|item| !item.is_folder && item.load_more.is_none())
            .map(|item| item.id.clone());
        (
            !delegate.selected_items.is_empty(),
            delegate.selected_folder.clone(),
            selected_leaf,
        )
    };
    let (is_write_locked, can_delete_keys, can_delete_folder, can_delete_key, open_key) = {
        let server = this.server_state.read(cx);
        (
            server.is_write_locked(),
            server.can(Capability::DeleteKeys),
            server.can(Capability::DeleteFolder),
            server.can(Capability::DeleteKey),
            server.key(),
        )
    };
    if multi {
        if can_delete_keys || is_write_locked {
            delete_picks(this, window, cx);
        }
    } else if let Some(folder) = selected_folder {
        if is_write_locked {
            this.prompt_unlock_if_locked(window, cx, move |this, window, cx| {
                on_tree_target_action(this, &KeyTreeAction::DeleteFolder(folder.clone()), window, cx);
            });
        } else if can_delete_folder {
            folder_delete::open_folder_delete_dialog(this, folder, window, cx);
        }
    } else if let Some(key) = open_key.or(selected_leaf)
        && (can_delete_key || is_write_locked)
    {
        delete_key(this, &key, window, cx);
    }
}

fn step_tree_selection(this: &mut ZedisKeyTree, up: bool, window: &mut Window, cx: &mut Context<ZedisKeyTree>) {
    let next_ix = this.key_tree_list_state.update(cx, |state, cx| {
        let items = &state.delegate().items;
        if items.is_empty() {
            return None;
        }
        let current = state.selected_index().map(|ix| ix.row).or_else(|| {
            let server_state = this.server_state.read(cx);
            if let Some(folder) = &state.delegate().selected_folder {
                items.iter().position(|item| item.is_folder && &item.id == folder)
            } else if let Some(key) = server_state.key() {
                items.iter().position(|item| !item.is_folder && item.id == key)
            } else {
                None
            }
        });
        let next_row = match (up, current) {
            (false, None) => 0,
            (true, None) => items.len() - 1,
            (false, Some(row)) => (row + 1) % items.len(),
            (true, Some(row)) => {
                if row == 0 {
                    items.len() - 1
                } else {
                    row - 1
                }
            }
        };
        let ix = IndexPath::new(next_row);
        state.focus_handle(cx).focus(window, cx);
        state.set_selected_index(Some(ix), window, cx);
        state.scroll_to_item(ix, ScrollStrategy::Top, window, cx);
        cx.notify();
        Some(ix)
    });
    if let Some(ix) = next_ix {
        this.select_item_by_index(&ix, false, window, cx);
        cx.notify();
    }
    cx.stop_propagation();
}

fn confirm_tree_selection(this: &mut ZedisKeyTree, window: &mut Window, cx: &mut Context<ZedisKeyTree>) {
    let target = this.key_tree_list_state.read_with(cx, |state, cx| {
        if let Some(ix) = state.selected_index() {
            return Some(ix);
        }
        let items = &state.delegate().items;
        if let Some(folder) = &state.delegate().selected_folder {
            items
                .iter()
                .position(|item| item.is_folder && &item.id == folder)
                .map(IndexPath::new)
        } else if let Some(key) = this.server_state.read(cx).key() {
            items
                .iter()
                .position(|item| !item.is_folder && item.id == key)
                .map(IndexPath::new)
        } else {
            None
        }
    });
    if let Some(ix) = target {
        this.select_item_by_index(&ix, true, window, cx);
        cx.stop_propagation();
    } else {
        cx.propagate();
    }
}

/// Scoped `KeyTree` navigation, pick, delete, and escape handlers.
fn on_tree_nav_action(
    this: &mut ZedisKeyTree,
    event: &KeyTreeNavAction,
    window: &mut Window,
    cx: &mut Context<ZedisKeyTree>,
) {
    if window.has_active_dialog(cx) {
        cx.propagate();
        return;
    }
    let list_focus = this.key_tree_list_state.focus_handle(cx);
    let tree_focused = list_focus.is_focused(window) || this.focus_handle.is_focused(window);
    match event {
        KeyTreeNavAction::Up | KeyTreeNavAction::Down => {
            if !tree_focused {
                cx.propagate();
                return;
            }
            step_tree_selection(this, matches!(event, KeyTreeNavAction::Up), window, cx);
        }
        KeyTreeNavAction::Confirm => {
            if !tree_focused {
                cx.propagate();
                return;
            }
            confirm_tree_selection(this, window, cx);
        }
        KeyTreeNavAction::TogglePick => {
            if !tree_focused {
                cx.propagate();
                return;
            }
            let toggled = this.key_tree_list_state.update(cx, |state, cx| {
                let Some(ix) = state.selected_index() else {
                    return false;
                };
                let delegate = state.delegate_mut();
                let Some(item) = delegate.items.get(ix.row) else {
                    return false;
                };
                if item.is_folder || item.load_more.is_some() {
                    return false;
                }
                let id = item.id.clone();
                let picked = !delegate.selected_items.contains(&id);
                delegate.set_pick(id, picked, ix.row);
                cx.notify();
                true
            });
            if toggled {
                cx.notify();
                cx.stop_propagation();
            } else {
                cx.propagate();
            }
        }
        KeyTreeNavAction::Delete => {
            if !tree_focused {
                cx.propagate();
                return;
            }
            delete_selected_tree_target(this, window, cx);
            cx.stop_propagation();
        }
        KeyTreeNavAction::Escape => {
            let had_multi = this.key_tree_list_state.read(cx).delegate().is_multi_selecting();
            if had_multi {
                this.exit_or_clear_multi_select(cx);
            }
            if had_multi
                || this.keyword_state.focus_handle(cx).is_focused(window)
                || this.focus_handle.is_focused(window)
            {
                list_focus.focus(window, cx);
                cx.stop_propagation();
            } else if list_focus.is_focused(window) {
                cx.stop_propagation();
            } else {
                cx.propagate();
            }
        }
    }
}

/// The editor's ⌘F and ⌘⌫, where the tree has the focus; the rest go on.
fn on_editor_action(
    this: &mut ZedisKeyTree,
    event: &EditorAction,
    window: &mut Window,
    cx: &mut Context<ZedisKeyTree>,
) {
    match event {
        EditorAction::Search => {
            this.keyword_state.focus_handle(cx).focus(window, cx);
        }
        EditorAction::Delete => {
            // `cmd-backspace` (or custom `delete_key`) while the tree is
            // focused deletes the current selection: multi-select picks first,
            // then a selected folder, else the open key in the editor.
            delete_selected_tree_target(this, window, cx);
        }
        EditorAction::DeleteWithoutConfirm => {
            let (server_id, open_key, can_delete_key, can_delete_keys, can_delete_folder) = {
                let state = this.server_state.read(cx);
                (
                    state.server_id().to_string(),
                    state.key(),
                    state.can(Capability::DeleteKey),
                    state.can(Capability::DeleteKeys),
                    state.can(Capability::DeleteFolder),
                )
            };
            let high_risk = get_server(&server_id).is_ok_and(|server| server.is_high_risk_tag());
            let selected_folder = this.key_tree_list_state.read(cx).delegate().selected_folder.clone();
            let keys = picked_keys(this, cx);
            if !keys.is_empty() {
                if high_risk {
                    window.dispatch_action(Box::new(KeyTreeAction::DeleteMultipleKeys), cx);
                } else if can_delete_keys {
                    this.server_state.update(cx, |state, cx| {
                        state.unlink_keys(keys, cx);
                    });
                }
            } else if let Some(folder) = selected_folder {
                // Folder deletion scans the whole keyspace and never enters the
                // recycle bin, so `delete_key = "...!"` still opens the
                // count-and-confirm dialog.
                if can_delete_folder {
                    window.dispatch_action(Box::new(KeyTreeAction::DeleteFolder(folder)), cx);
                }
            } else if let Some(key) = open_key {
                if high_risk {
                    window.dispatch_action(Box::new(KeyTreeAction::DeleteKey(key)), cx);
                } else if can_delete_key {
                    this.server_state.update(cx, |state, cx| {
                        state.delete_key(key, cx);
                    });
                }
            }
        }
        _ => {
            cx.propagate();
        }
    }
}

/// Keyboard navigation & multi-select flow across the filter input and tree:
/// - `Down` in the search input jumps focus into the first row
/// - `Right` / `Left` expand/collapse folders (or jump back to parent folder)
/// - `Space` toggles check on the focused leaf while multi-selecting
/// - `Cmd/Ctrl+A` selects all visible leaf keys
/// - `Escape` clears/exits multi-select mode
fn on_tree_key_down(
    this: &mut ZedisKeyTree,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<ZedisKeyTree>,
) {
    if window.has_active_dialog(cx) {
        return;
    }
    let key = event.keystroke.key.as_str();
    let mods = event.keystroke.modifiers;
    let no_mods = !mods.shift && !mods.control && !mods.alt && !mods.platform && !mods.function;

    if this.keyword_state.focus_handle(cx).is_focused(window) {
        if key == "down" && no_mods {
            let has_items = !this.key_tree_list_state.read(cx).delegate().items.is_empty();
            if has_items {
                let list_focus = this.key_tree_list_state.focus_handle(cx);
                list_focus.focus(window, cx);
                let first = IndexPath::new(0);
                this.key_tree_list_state.update(cx, |state, cx| {
                    state.set_selected_index(Some(first), window, cx);
                    state.scroll_to_item(first, ScrollStrategy::Top, window, cx);
                    cx.notify();
                });
                this.select_item_by_index(&first, false, window, cx);
                cx.stop_propagation();
            }
        }
        return;
    }

    if key == "escape" && no_mods && this.key_tree_list_state.read(cx).delegate().is_multi_selecting() {
        this.exit_or_clear_multi_select(cx);
        cx.stop_propagation();
        return;
    }

    if key.eq_ignore_ascii_case("a") && mods.secondary(cx) && !mods.shift && !mods.alt {
        if !this.key_tree_list_state.read(cx).delegate().items.is_empty() {
            this.key_tree_list_state.update(cx, |state, cx| {
                state.delegate_mut().select_all_visible();
                cx.notify();
            });
            cx.notify();
            cx.stop_propagation();
        }
        return;
    }

    if key == "space" && no_mods {
        let handled = this.key_tree_list_state.update(cx, |state, cx| {
            let Some(ix) = state.selected_index() else {
                return false;
            };
            let delegate = state.delegate_mut();
            if !delegate.is_multi_selecting() {
                return false;
            }
            let Some(item) = delegate.items.get(ix.row) else {
                return false;
            };
            if item.is_folder || item.load_more.is_some() {
                return false;
            }
            let id = item.id.clone();
            let picked = !delegate.selected_items.contains(&id);
            delegate.set_pick(id, picked, ix.row);
            cx.notify();
            true
        });
        if handled {
            cx.notify();
            cx.stop_propagation();
        }
        return;
    }

    if !no_mods || !matches!(key, "right" | "left") {
        return;
    }
    handle_tree_horizontal_arrow(this, key == "right", window, cx);
}

fn handle_tree_horizontal_arrow(
    this: &mut ZedisKeyTree,
    right: bool,
    window: &mut Window,
    cx: &mut Context<ZedisKeyTree>,
) {
    let target = this.key_tree_list_state.read_with(cx, |state, _| {
        let ix = state.selected_index()?;
        let items = &state.delegate().items;
        let item = items.get(ix.row)?;
        let next_is_child = items.get(ix.row + 1).is_some_and(|next| next.depth > item.depth);
        Some((
            ix.row,
            item.id.clone(),
            item.is_folder,
            item.expanded,
            item.parent_ix,
            next_is_child,
        ))
    });
    let Some((row, id, is_folder, expanded, parent_ix, next_is_child)) = target else {
        return;
    };

    if right {
        if is_folder && !expanded {
            this.select_item(id, true, true, false, window, cx);
            cx.stop_propagation();
        } else if is_folder && expanded && next_is_child {
            let next_ix = IndexPath::new(row + 1);
            this.key_tree_list_state.update(cx, |state, cx| {
                state.set_selected_index(Some(next_ix), window, cx);
                state.scroll_to_item(next_ix, ScrollStrategy::Center, window, cx);
                cx.notify();
            });
            this.select_item_by_index(&next_ix, false, window, cx);
            cx.stop_propagation();
        }
    } else if is_folder && expanded {
        this.select_item(id, true, true, true, window, cx);
        cx.stop_propagation();
    } else if let Some(parent_row) = parent_ix {
        let parent_ix = IndexPath::new(parent_row);
        this.key_tree_list_state.update(cx, |state, cx| {
            let delegate = state.delegate_mut();
            if !delegate.is_multi_selecting() {
                delegate.selected_folder = delegate.items.get(parent_row).map(|item| item.id.clone());
            }
            state.set_selected_index(Some(parent_ix), window, cx);
            state.scroll_to_item(parent_ix, ScrollStrategy::Center, window, cx);
            cx.notify();
        });
        cx.notify();
        cx.stop_propagation();
    }
}

#[cfg(test)]
mod tests;
