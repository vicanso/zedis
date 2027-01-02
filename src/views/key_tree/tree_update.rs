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

//! Background tree-rebuild pipeline for [`ZedisKeyTree`].

use super::build::{
    KeySort, KeyTreeBuildInput, append_load_more_rows, append_top_level_load_more, build_key_tree_source,
    fill_parent_indices, new_key_tree_items, stamp_incomplete_folders, stamp_uniform_folder_types,
};
use super::delegate::KeyTreeDelegate;
use super::{KeyTreeItem, ZedisKeyTree};
use crate::db::{KeyMetadata, TagColor, get_key_metadata_manager};
use crate::helpers::{TtlFilter, group_thousands};
use crate::states::{
    FolderScanSnapshot, KeyType, KeywordMatch, LoadedKeyTtls, LoadedKeys, QueryMode, ZedisGlobalStore, i18n_key_tree,
};
use ahash::AHashSet;
use gpui::{AppContext, AsyncApp, Context, SharedString, WeakEntity};
use gpui_kit::component::IndexPath;
use gpui_kit::component::list::ListState;
use rust_i18n::t;
use std::collections::HashMap;
use std::sync::Arc;
use tracing::warn;
use web_time::Instant;

struct TreeBuildSnapshot {
    keys_snapshot: LoadedKeys,
    key_ttls_snapshot: LoadedKeyTtls,
    readonly: bool,
    folder_scan: FolderScanSnapshot,
    scan_completed: bool,
    query_mode: QueryMode,
    top_level_scanning: bool,
    load_more_label: SharedString,
    top_load_more_label: SharedString,
    type_filter_snapshot: Option<KeyType>,
    tag_filter_snapshot: Option<TagColor>,
    ttl_filter_snapshot: TtlFilter,
    separator: String,
    max_key_tree_depth: usize,
    preserve_expand: bool,
    expanded_items: AHashSet<SharedString>,
    suppressed: AHashSet<SharedString>,
    keyword: KeywordMatch,
    sort: KeySort,
    flat: bool,
    metadata_snapshot: Arc<HashMap<String, KeyMetadata>>,
}

fn build_tree_items_snapshot(snap: TreeBuildSnapshot) -> (Vec<KeyTreeItem>, Option<usize>) {
    let start = Instant::now();
    let keys_input = build_key_tree_source(
        &snap.keys_snapshot,
        snap.type_filter_snapshot,
        snap.tag_filter_snapshot,
        snap.ttl_filter_snapshot,
        &snap.key_ttls_snapshot,
        &snap.metadata_snapshot,
    );
    let loaded = snap.keys_snapshot.len();
    let (mut items, listed) = new_key_tree_items(KeyTreeBuildInput {
        keys: keys_input,
        keyword: snap.keyword,
        sort: snap.sort,
        flat: snap.flat,
        expanded_items: snap.expanded_items,
        suppressed: snap.suppressed,
        separator: &snap.separator,
        max_key_tree_depth: snap.max_key_tree_depth,
        key_ttls: &snap.key_ttls_snapshot,
        metadata: &snap.metadata_snapshot,
    });
    // Stamp the inline-spinner flag on folders whose lazy scan is still running.
    if snap.folder_scan.has_scanning() {
        for item in items.iter_mut() {
            if item.is_folder && snap.folder_scan.is_folder_scanning(item.id.as_ref()) {
                item.is_scanning = true;
            }
        }
    }
    stamp_incomplete_folders(&mut items, &snap.folder_scan);
    let mut items = append_load_more_rows(items, &snap.folder_scan, &snap.load_more_label);
    if !snap.scan_completed
        && !snap.top_level_scanning
        && !items.is_empty()
        && snap.query_mode != QueryMode::Exact
        && snap.tag_filter_snapshot.is_none()
    {
        append_top_level_load_more(&mut items, snap.top_load_more_label);
    }
    fill_parent_indices(&mut items);
    stamp_uniform_folder_types(&mut items);
    tracing::debug!("Key tree build time: {:?}", start.elapsed());
    (items, (listed != loaded).then_some(listed))
}

fn apply_rebuilt_tree_items(
    view_handle: WeakEntity<ZedisKeyTree>,
    list_handle: WeakEntity<ListState<KeyTreeDelegate>>,
    result: Vec<KeyTreeItem>,
    listed: Option<usize>,
    preserve_expand: bool,
    readonly: bool,
    cx: &mut AsyncApp,
) {
    let mut scroll_row = None;
    let _ = view_handle.update(cx, |view: &mut ZedisKeyTree, cx| {
        view.server_state
            .update(cx, |state, cx| state.set_listed_keys(listed, cx));
        // Scroll a jumped-to key into view now that the rebuilt rows exist.
        if let Some(key) = view.state.pending_scroll_key.take()
            && let Some(index) = result.iter().position(|item| item.id == key)
        {
            scroll_row = Some(index);
            view.state.scroll_to_index = Some(IndexPath::new(index));
        }
        if result.is_empty() && !preserve_expand {
            view.reset_expand(cx);
        }
        cx.notify();
    });
    let folder_row = list_handle
        .update(cx, |this, cx| {
            let delegate = this.delegate_mut();
            delegate.items = result;
            delegate.retain_selection();
            if let Some(row) = scroll_row {
                delegate.range_anchor = Some(row);
            }
            delegate.readonly = readonly;
            let folder_row = delegate.selected_folder.as_ref().and_then(|folder| {
                delegate
                    .items
                    .iter()
                    .position(|item| item.is_folder && &item.id == folder)
            });
            cx.notify();
            folder_row
        })
        .ok()
        .flatten();
    let _ = view_handle.update(cx, |view: &mut ZedisKeyTree, cx| {
        view.state.pending_selected_index = Some(folder_row.map(IndexPath::new));
        cx.notify();
    });
}

impl ZedisKeyTree {
    fn prepare_tree_build_snapshot(&mut self, force_update: bool, cx: &mut Context<Self>) -> Option<TreeBuildSnapshot> {
        let load_more_label = i18n_key_tree(cx, "load_more");
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let server_state = self.server_state.read(cx);
        let key_tree_id = server_state.key_tree_id();

        tracing::debug!(
            key_tree_server_id = server_state.server_id(),
            key_tree_id,
            "Server state updated"
        );

        if !force_update && self.state.key_tree_id == key_tree_id {
            return None;
        }
        self.state.key_tree_id = key_tree_id.to_string().into();

        let keys_snapshot = server_state.keys().clone();
        let key_ttls_snapshot = server_state.key_ttls().clone();
        let readonly = server_state.readonly();
        let query = server_state.query_spec().clone();
        let folder_scan = server_state.folder_scan_snapshot();
        let scan_completed = server_state.scan_completed();
        let query_mode = query.effective_mode();
        let total_dbsize = server_state.dbsize();
        let top_level_scanning = server_state.scanning();
        let loaded = keys_snapshot.len();
        let top_load_more_label: SharedString = if let Some(total) = total_dbsize
            && total as usize >= loaded
            && total > 0
        {
            t!(
                "key_tree.load_more_keys",
                loaded = group_thousands(loaded as u64),
                total = group_thousands(total),
                locale = locale
            )
            .to_string()
            .into()
        } else {
            t!(
                "key_tree.load_more_keys_unknown_total",
                loaded = group_thousands(loaded as u64),
                locale = locale
            )
            .to_string()
            .into()
        };
        let type_filter_snapshot = server_state.type_filter();
        let separator = server_state.key_separator().to_string();
        let max_key_tree_depth = server_state.max_key_tree_depth();
        let ttl_enabled = server_state.show_key_tree_ttl();
        let preserve_expand = self.state.preserve_expand_on_scan;
        if !top_level_scanning {
            self.state.preserve_expand_on_scan = false;
        }

        let metadata_snapshot = {
            let sid: &str = self.state.server_id.as_ref();
            if sid.is_empty() {
                Arc::new(HashMap::new())
            } else {
                get_key_metadata_manager().records(sid).unwrap_or_else(|e| {
                    warn!(error = %e, "key tags / notes unavailable");
                    Arc::new(HashMap::new())
                })
            }
        };
        let ttl_filter_snapshot = if ttl_enabled {
            self.state.selected_ttl_filter
        } else {
            TtlFilter::All
        };

        let live_keyword = if self.is_live_filter_active(cx) {
            let draft = self.keyword_state.read(cx).value();
            if draft.is_empty() {
                query.keyword_match()
            } else {
                query.with_keyword(draft).keyword_match()
            }
        } else {
            query.keyword_match()
        };

        Some(TreeBuildSnapshot {
            keys_snapshot,
            key_ttls_snapshot,
            readonly,
            folder_scan,
            scan_completed,
            query_mode,
            top_level_scanning,
            load_more_label,
            top_load_more_label,
            type_filter_snapshot,
            tag_filter_snapshot: self.state.selected_tag_filter,
            ttl_filter_snapshot,
            separator,
            max_key_tree_depth,
            preserve_expand,
            expanded_items: self.state.expanded_items.clone(),
            suppressed: self.state.suppressed_auto_expand.clone(),
            keyword: live_keyword,
            sort: self.state.sort,
            flat: self.state.flat_view,
            metadata_snapshot,
        })
    }

    /// Rebuilds the tree only if the tree ID has changed (indicating new keys loaded).
    /// Preserves expanded folder state across rebuilds.
    pub(super) fn update_key_tree(&mut self, force_update: bool, cx: &mut Context<Self>) {
        let Some(snapshot) = self.prepare_tree_build_snapshot(force_update, cx) else {
            return;
        };
        let preserve_expand = snapshot.preserve_expand;
        let readonly = snapshot.readonly;
        let view_handle = cx.entity().downgrade();
        let build = self.key_tree_list_state.update(cx, move |_state, cx| {
            cx.spawn(async move |handle, cx| {
                let (result, listed) = cx
                    .background_spawn(async move { build_tree_items_snapshot(snapshot) })
                    .await;
                apply_rebuilt_tree_items(view_handle, handle, result, listed, preserve_expand, readonly, cx);
            })
        });
        // Replacing the previous build cancels it: see `build_task`.
        self.build_task = Some(build);
    }
}
