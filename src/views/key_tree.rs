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

use crate::connection::get_server;
use crate::views::placeholders::Placeholders;
use crate::views::{ExportSource, UnsavedChecker, confirm_discard_unsaved_edits, open_key_export};
use crate::{
    components::KeyTypeBadge,
    connection::{Capability, ServerCommand, account_is_read_only_on},
    constants::editor_key_bar_height,
    db::{
        KeyMetadata, TagColor, get_favorites_manager, get_recent_keys_manager, get_search_history_manager,
        recent_keys_scope,
    },
    helpers::{
        DeepLink, EditorAction, KeyTreeNavAction, TtlChipKind, TtlFilter, TtlJitter, folder_prefixes, format_ttl_chip,
        get_mono_font_family, group_thousands, humanize_keystroke, pacing, saves_files, single_child_expanded_set,
        split_key_segments, theme_color_for_tag, ttl_chip_kind, ttl_secs, ttl_secs_range, validate_long_string,
        with_hot_key,
    },
    states::{
        KeyQuerySpec, KeyType, KeyTypeFilter, LoadMoreTarget, LoadedKeyTtls, LoadedKeys, ModuleTypeId, ProbKind,
        QueryMode, RowDensity, ServerView, ZedisGlobalStore, ZedisServerState, dialog_button_props,
        escalate_dangerous_body, get_session_option, i18n_common, i18n_editor, i18n_features, i18n_key_tag,
        i18n_key_tree, i18n_kv_table, i18n_shortcuts, i18n_timeseries, i18n_vector_set, key_tree_no_scan_body,
        save_session_option,
    },
    views::{
        OnTagDialogDone, confirm_delete_key, confirm_unlock_writes, focus_button, open_batch_key_tag_dialog,
        open_batch_ttl_dialog, open_key_tag_dialog, open_ttl_dialog, render_ttl_jitter_section,
    },
};
use ahash::{AHashMap, AHashSet};
use gpui::{
    Action, Anchor, App, AppContext, ClipboardItem, Entity, FocusHandle, Focusable, FontWeight, Hsla, ScrollStrategy,
    SharedString, Subscription, Task, Window, div, prelude::*, px,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, IndexPath, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    menu::{ContextMenuExt, PopupMenuItem},
    notification::Notification,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::component::{
    list::{List, ListDelegate, ListItem, ListState},
    menu::DropdownMenu,
    tooltip::Tooltip,
};
use indexmap::IndexMap;
use rust_i18n::t;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, rc::Rc, time::Duration};
use tracing::info;
use web_time::Instant;
use zedis_ui::{
    ZedisDialog, ZedisFormAddFieldsMode, ZedisFormField, ZedisFormFieldType, ZedisFormOptions, ZedisSkeletonLoading,
    extra_pair_rows, extra_single_rows,
};

// Constants for tree layout and behavior
mod actions;
mod add_key;
mod bar_menus;
mod build;
pub(super) mod db_select;
mod delegate;
mod folder_delete;
mod key_actions;
mod pattern_ops;
mod render;
mod row_menu;
mod setup;
mod tree_update;

#[cfg(test)]
pub(crate) use db_select::{KEY_TREE_DB_MENU_ID, STATUS_BAR_DB_SELECT_ID, TestDbOverride};
pub(crate) use pattern_ops::{open_pattern_ops_dialog_for_ttl, open_pattern_ops_dialog_with_pattern};

use actions::KeyTreeAction;

use build::*;
use delegate::*;

const TREE_INDENT_BASE: f32 = 16.0; // Base indentation per level in pixels
const TREE_INDENT_OFFSET: f32 = 8.0; // Additional offset for all items
const EXPANDED_ITEMS_INITIAL_CAPACITY: usize = 10;
/// Width of the hover-only inline delete button slot, in pixels. The button is
/// absolutely positioned in this fixed slot at the row's right edge (out of
/// flow → no reserved width); the TTL chip hides on hover so they don't overlap.
const INLINE_DELETE_WIDTH: f32 = 28.0;
/// Fixed width of the leaf type-badge column, in rems. Holds the compact
/// type codes (`STR` / `STRM` / `ZSET`, max 4 chars) so the key names
/// line up in a column regardless of type and UI font size.
const TYPE_BADGE_COL_REMS: f32 = 2.5;

#[derive(Default)]
struct KeyTreeState {
    server_id: SharedString,
    /// Unique ID for the current key tree (changes when keys are reloaded)
    key_tree_id: SharedString,
    /// Set of expanded folder paths (persisted during tree rebuilds)
    expanded_items: AHashSet<SharedString>,
    /// Folders the user explicitly collapsed. The single-child
    /// auto-expand (`single_child_expanded_set`) skips these so a
    /// collapse sticks instead of being reopened on the next rebuild.
    /// Cleared for a folder when it's expanded again, and on
    /// collapse-all / a new scan.
    suppressed_auto_expand: AHashSet<SharedString>,
    /// Index path to scroll to when the tree is updated
    scroll_to_index: Option<IndexPath>,
    /// Key a jump (multi-database search, favourites, recent keys) asked to
    /// reveal. Resolved to a row index once the tree finishes rebuilding —
    /// at selection time the row does not exist yet.
    pending_scroll_key: Option<SharedString>,
    /// Key just selected from inside the key tree itself (`select_item`).
    /// Consumed in the `ServerEvent::KeySelected` handler so clicking or
    /// stepping onto a row that is already in view does not force a
    /// `ScrollStrategy::Center` jump.
    suppress_next_scroll_key: Option<SharedString>,
    /// Pending `ListState` selection update applied on the next render
    /// (requires `Window`): `Some(None)` clears transient selection, while
    /// `Some(Some(ix))` restores it onto the selected folder after a rebuild.
    pending_selected_index: Option<Option<IndexPath>>,
    /// Refresh interval in seconds
    refresh_interval_sec: u32,
    /// Query specification the displayed tree was last scanned for.
    /// Used to tell a refresh (same target) apart from a new query.
    last_scan: Option<KeyQuerySpec>,
    /// Set by `handle_filter` for the duration of a same-target
    /// refresh. Read (not consumed) by both collapse paths — the
    /// `KeyScanReset` guard and the empty-result branch in
    /// `update_key_tree` — and cleared on `KeyScanFinished`. Also what
    /// tells the state layer to keep the rows up while the re-scan runs
    /// (`ZedisServerState::begin_refresh_scan`).
    preserve_expand_on_scan: bool,
    /// Single-colour tag filter applied to the visible tree. `None`
    /// shows all rows; `Some(color)` keeps only leaves with that tag
    /// (folders stay so the path remains navigable even when the
    /// folder's own descendants are filtered out).
    selected_tag_filter: Option<TagColor>,
    /// Local TTL-range filter. [`TtlFilter::All`] means no TTL constraint.
    /// Combined with type + tag via AND on the already-loaded key set.
    selected_ttl_filter: TtlFilter,
    /// Sibling order inside the tree.
    sort: KeySort,
    /// Flat mode: one row per key, no folders.
    flat_view: bool,
    /// Last placeholder string applied to `keyword_state`.
    last_keyword_placeholder: SharedString,
}

#[derive(Default, Debug, Clone)]
struct KeyTreeItem {
    id: SharedString,
    label: SharedString,
    depth: usize,
    /// Index of the nearest ancestor folder row in the flattened items list
    /// (`None` for top-level rows). Filled by `fill_parent_indices` after the
    /// tree is built; powers the sticky-ancestor overlay's O(depth) walk.
    parent_ix: Option<usize>,
    key_type: KeyType,
    expanded: bool,
    children_count: usize,
    is_folder: bool,
    /// Remaining TTL in seconds for leaf items (`-1` = no expiry, `-2`
    /// = unknown/missing). `None` for folder nodes — folders don't have
    /// a meaningful aggregate TTL at the tree level.
    ttl_secs: Option<i64>,
    /// Client-side tag colour, pre-resolved from
    /// `KeyMetadataManager::records` at tree-build time so render_item
    /// stays O(1) per row. Leaves use their own tag; folders use the
    /// **mode** (most common) colour among tagged descendants in local
    /// metadata (see [`stamp_folder_tag_aggregates`]).
    tag: Option<TagColor>,
    /// Folder only: more than one distinct tag colour under this prefix.
    /// Leaves always `false`. Drives tooltip wording; left bar still
    /// shows the mode colour.
    tag_mixed: bool,
    /// Folder only: how many keys under it carry each tag colour, in
    /// `TagColor::ALL` order, for the tooltip — worded when it is drawn,
    /// in the language then chosen (the build runs off the UI thread and
    /// knows none). Empty on leaves / untagged folders.
    folder_tag_counts: TagCounts,
    /// Free-form note. Empty when there's no annotation. Rendered as a
    /// hover tooltip on the row label so it doesn't steal layout
    /// space from the type badge / TTL chip. Folders never carry notes.
    note: SharedString,
    /// True while this folder's lazy scan is still running, so
    /// `render_item` can show an inline spinner. Always false for leaves.
    is_scanning: bool,
    /// True when this folder's child count may be incomplete (root scan paused
    /// or folder lazy scan stopped at the page cap).
    is_incomplete_folder: bool,
    /// When set, this row is a synthetic "Load more" affordance targeting the
    /// root scan or a canonical incomplete folder ID. `None` for real rows.
    load_more: Option<LoadMoreTarget>,
    /// Folder only: when an expanded folder has at least two visible direct
    /// leaf children all sharing one known [`KeyType`], that type is hoisted
    /// onto the folder row and omitted on those direct leaf rows.
    uniform_leaf_type: Option<KeyType>,
    /// Leaf only: `true` when the parent folder carries [`uniform_leaf_type`]
    /// so the redundant per-row type label is suppressed.
    hide_type_badge: bool,
}

/// Key tree view component for browsing and filtering Redis keys
///
/// Displays Redis keys in a hierarchical tree structure with:
/// - Folder navigation for key namespaces (using colon separators)
/// - Key type indicators (String, List, etc.) with color-coded badges
/// - Multiple query modes (All, Prefix, Exact)
/// - Real-time filtering and search
/// - Expandable/collapsible folders
/// - Visual feedback for selected keys
pub struct ZedisKeyTree {
    focus_handle: FocusHandle,

    auto_refresh_task: Option<Task<()>>,

    /// Trailing-edge rebuild scheduled while scan pages are streaming in;
    /// dropping it cancels the pending rebuild.
    pending_tree_update: Option<Task<()>>,
    /// The tree build in flight. Every rebuild — a scan page, an expand, a
    /// sort, a filter — replaces it, and dropping a task is what keeps its
    /// result from being applied: builds run on the background pool and a
    /// big one can finish *after* a smaller one started later, which used
    /// to put the older tree (a folder collapsed again, the previous
    /// filter's rows) on top of the newer one.
    build_task: Option<Task<()>>,

    /// When the last `KeyTreeUpdated`-driven rebuild started — the
    /// leading-edge check in `schedule_key_tree_update`.
    last_tree_update_at: Option<Instant>,

    state: KeyTreeState,

    /// Reference to server state for Redis operations
    server_state: Entity<ZedisServerState>,

    /// Header database selector (and shared DB list logic)
    db_select: Entity<db_select::KeyTreeDbSelect>,
    unsaved_checker: Option<UnsavedChecker>,

    /// Delegate for the key tree list
    // key_tree_delegate: Entity<KeyTreeDelegate>,

    /// State for the key tree list
    key_tree_list_state: Entity<ListState<KeyTreeDelegate>>,

    /// Input field state for keyword filtering
    keyword_state: Entity<InputState>,
    /// Re-words the placeholders above after a language change (#198).
    placeholders: Placeholders,

    /// Whether to enter add key mode
    should_enter_add_key_mode: Option<bool>,

    /// Scroll offset seen by the last list-state notify, so the observer below
    /// only re-renders (→ sticky breadcrumb recompute) when the viewport
    /// actually moved — guarding against notify/render ping-pong.
    last_observed_scroll_y: f32,

    /// Event subscriptions for reactive updates
    _subscriptions: Vec<Subscription>,
}

impl ZedisKeyTree {
    /// Narrow the tree to the keys tagged `filter`, or back to all of them.
    /// Local: the tree is rebuilt from the keys already scanned and the
    /// stored tags, nothing is scanned again.
    pub(super) fn set_tag_filter(&mut self, filter: Option<TagColor>, cx: &mut Context<Self>) {
        if self.state.selected_tag_filter != filter {
            self.state.selected_tag_filter = filter;
            self.update_key_tree(true, cx);
        }
    }

    /// Narrow the tree to a TTL range, or back to any TTL. Local, like the
    /// tag filter.
    pub(super) fn set_ttl_filter(&mut self, filter: TtlFilter, cx: &mut Context<Self>) {
        if self.state.selected_ttl_filter != filter {
            self.state.selected_ttl_filter = filter;
            self.update_key_tree(true, cx);
        }
    }

    /// Toggle or explicitly set regex mode for keyword filtering.
    pub(super) fn set_regex_mode(&mut self, regex_mode: bool, cx: &mut Context<Self>) {
        let (current, is_empty) = {
            let s = self.server_state.read(cx);
            (s.regex_keyword(), s.keyword().is_empty())
        };
        if current == regex_mode {
            return;
        }
        self.server_state
            .update(cx, |state, cx| state.set_regex_keyword(regex_mode, cx));
        if is_empty {
            self.update_key_tree(true, cx);
        } else {
            self.handle_filter(true, cx);
        }
        cx.notify();
    }

    /// Clear all local and server-side filters (type, TTL, tag, regex, and sort).
    pub(super) fn clear_all_filters(&mut self, cx: &mut Context<Self>) {
        self.state.selected_tag_filter = None;
        self.state.selected_ttl_filter = TtlFilter::All;
        self.state.sort = KeySort::NameAsc;
        let (had_type, had_regex, keyword) = {
            let spec = self.server_state.read(cx).query_spec();
            (spec.type_filter().is_some(), spec.regex_mode(), spec.keyword())
        };
        if had_regex || had_type {
            self.state.preserve_expand_on_scan = false;
            self.server_state.update(cx, |state, cx| {
                if had_regex {
                    state.set_regex_keyword(false, cx);
                }
                if had_type {
                    state.set_type_filter(None, cx);
                } else if !keyword.is_empty() {
                    state.handle_filter(keyword.clone(), false, cx);
                }
            });
            if had_regex && !had_type && keyword.is_empty() {
                self.update_key_tree(true, cx);
            }
        } else {
            self.update_key_tree(true, cx);
        }
        cx.notify();
    }

    /// Drop any multi-selection picks and exit multi-select mode.
    pub(super) fn exit_or_clear_multi_select(&mut self, cx: &mut Context<Self>) {
        let changed = self.key_tree_list_state.update(cx, |state, cx| {
            let delegate = state.delegate_mut();
            if !delegate.enabled_multiple_selection && delegate.selected_items.is_empty() {
                return false;
            }
            delegate.clear_selection();
            delegate.enabled_multiple_selection = false;
            cx.notify();
            true
        });
        if changed {
            cx.notify();
        }
    }

    pub(super) fn set_selected_folder(&mut self, folder: Option<SharedString>, cx: &mut Context<Self>) {
        let changed = self.key_tree_list_state.update(cx, |state, cx| {
            let delegate = state.delegate_mut();
            if delegate.selected_folder == folder {
                return false;
            }
            delegate.selected_folder = folder;
            cx.notify();
            true
        });
        if changed {
            cx.notify();
        }
    }

    /// Put the caret in the keyword filter (`EditorAction::Search` / ⌘F).
    pub fn focus_search(&self, window: &mut Window, cx: &mut App) {
        self.keyword_state.focus_handle(cx).focus(window, cx);
    }

    fn start_auto_refresh(&mut self, cx: &mut Context<Self>) {
        let auto_refresh_interval_sec = self.state.refresh_interval_sec;
        if auto_refresh_interval_sec == 0 {
            self.auto_refresh_task = None;
            return;
        }
        let server_state = self.server_state.clone();
        self.auto_refresh_task = Some(cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(auto_refresh_interval_sec as u64))
                    .await;
                server_state.update(cx, move |handle, cx| {
                    info!(keyword = handle.keyword().as_ref(), "auto refresh");
                    handle.handle_auto_refresh(cx);
                });
            }
        }));
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        let flat_view = cx.global::<ZedisGlobalStore>().read(cx).key_tree_flat_view();
        self.state = KeyTreeState {
            flat_view,
            ..Default::default()
        };
        // Picks are key names, and a rebuild keeps the ones that still have
        // a row — so another server or database, which may well have keys of
        // the same names, has to start with none.
        self.key_tree_list_state
            .update(cx, |state, _| state.delegate_mut().clear_selection());
    }
    fn reset_expand(&mut self, _cx: &mut Context<Self>) {
        self.state.expanded_items.clear();
        self.state.suppressed_auto_expand.clear();
        self.state.scroll_to_index = Some(IndexPath::new(0));
    }
    fn update_expand(&mut self, selected_key: SharedString, cx: &mut Context<Self>) {
        let (separator, max_depth) = {
            let s = self.server_state.read(cx);
            (s.key_separator().to_string(), s.max_key_tree_depth())
        };
        // The tree's own segmentation, so a hash tag or a timestamp in the
        // key opens the folders the tree really has.
        let mut inserted_count = 0;
        for prefix in folder_prefixes(&selected_key, &separator, max_depth) {
            // Jumping to a key opens its folders, closed by hand or not.
            self.state.suppressed_auto_expand.remove(prefix.as_str());
            if self.state.expanded_items.insert(prefix.into()) {
                inserted_count += 1;
            }
        }
        if inserted_count > 0 {
            self.check_and_expand_keys(cx);
            self.update_key_tree(true, cx);
            return;
        }
        // Nothing to open, so no rebuild will come to take the pending
        // scroll: the row is already there, or it never will be. Settle it
        // now rather than let the next SCAN page jump the list, and clear any
        // transient list selection from an earlier row click (#262).
        self.set_selected_folder(None, cx);
        self.state.pending_selected_index = Some(None);
        let should_scroll = self.state.pending_scroll_key.take().is_some();
        let index = self.key_tree_list_state.update(cx, |state, _cx| {
            let delegate = state.delegate_mut();
            let ix = delegate.items.iter().position(|item| item.id == selected_key);
            delegate.range_anchor = ix;
            if !delegate.enabled_multiple_selection && !delegate.selected_items.contains(&selected_key) {
                delegate.selected_items.clear();
                delegate.range_base.clear();
            }
            ix
        });
        if should_scroll && let Some(index) = index {
            self.state.scroll_to_index = Some(IndexPath::new(index));
        }
        cx.notify();
    }
    /// Bring a just-created view in line with a scan that already finished.
    ///
    /// Auto-expansion and `last_scan` hang off `KeyScanFinished`, and an
    /// event only reaches the views that were subscribed when it fired. The
    /// editor suite is built once the route resolves, which on a small
    /// database over a local link is *after* the first scan has come back:
    /// the tree then sat fully collapsed however few keys it held, and its
    /// first ⌘R counted as a new query instead of a refresh. Whether that
    /// happened came down to a couple of milliseconds either way, which is
    /// what made it look random. The state knows both facts without the
    /// event, so ask it.
    fn catch_up_with_finished_scan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (settled, keyword, query_spec) = {
            let server_state = self.server_state.read(cx);
            let settled =
                !server_state.scanning() && (server_state.scan_completed() || !server_state.keys().is_empty());
            (settled, server_state.keyword(), server_state.query_spec().clone())
        };
        if !settled {
            // Still paging, or never scanned: the round's end event is still
            // to come and this view will be there for it.
            return;
        }
        if self.keyword_state.read(cx).value() != keyword {
            self.keyword_state.update(cx, |input, cx| {
                input.set_value(keyword.clone(), window, cx);
            });
        }
        self.check_and_expand_keys(cx);
        // What the displayed tree was scanned for, so the first refresh is
        // recognised as one (see `finish_scan_round`).
        self.state.last_scan = Some(query_spec);
    }

    /// Settle a scan round that has stopped paging — either because all
    /// cursors returned to 0 (`KeyScanFinished`) or because the round filled
    /// its per-page target (`KeyScanPaged` with `!scanning`).
    fn finish_scan_round(&mut self, cx: &mut Context<Self>) {
        // Cancel any coalesced timer and reset the throttle timestamp so the
        // `KeyTreeUpdated` emitted at the end of the round rebuilds immediately
        // with the updated `expanded_items`.
        self.pending_tree_update = None;
        self.last_tree_update_at = None;
        self.check_and_expand_keys(cx);
        // Record what the freshly-built tree was scanned for, so a later
        // same-target refresh (`⌘R`) is recognised — including on databases
        // larger than a single page where `KeyScanFinished` has not fired yet.
        self.state.last_scan = Some(self.server_state.read(cx).query_spec().clone());
        if self.state.preserve_expand_on_scan && !self.state.expanded_items.is_empty() {
            let expanded = self.state.expanded_items.clone();
            self.server_state.update(cx, |state, cx| {
                state.reload_expanded_folders(&expanded, cx);
            });
        }
        cx.notify();
    }

    fn check_and_expand_keys(&mut self, cx: &mut Context<Self>) {
        let server_state = self.server_state.read(cx);
        let keys = server_state.keys();
        let key_separator = server_state.key_separator().to_string();
        let max_depth = server_state.max_key_tree_depth();
        let auto_expand_threshold = server_state.auto_expand_threshold();
        if keys.len() < auto_expand_threshold {
            // Every folder, except the ones the user closed: a refresh or a
            // jump re-ran this and opened them all again.
            let suppressed = &self.state.suppressed_auto_expand;
            let mut expanded_items: AHashSet<SharedString> = AHashSet::new();
            for key in keys.keys() {
                for prefix in folder_prefixes(key, &key_separator, max_depth) {
                    if !suppressed.contains(prefix.as_str()) {
                        expanded_items.insert(prefix.into());
                    }
                }
            }
            self.state.expanded_items = expanded_items;
        }
    }

    /// Coalesce `KeyTreeUpdated` bursts into at most one rebuild per
    /// [`pacing::KEY_TREE_UPDATE_COALESCE`] window. The first event of a burst
    /// rebuilds immediately (so the first scan page renders at once); the
    /// rest fold into one trailing rebuild, which snapshots whatever pages
    /// have landed by the time it fires — no event is ever lost, later
    /// pages just ride along.
    fn schedule_key_tree_update(&mut self, cx: &mut Context<Self>) {
        if self.pending_tree_update.is_some() {
            // The pending rebuild reads server state when it fires, so it
            // already covers this event.
            return;
        }
        let since_last = self.last_tree_update_at.map(|at| at.elapsed()).unwrap_or(Duration::MAX);
        if since_last >= pacing::KEY_TREE_UPDATE_COALESCE {
            self.last_tree_update_at = Some(Instant::now());
            self.update_key_tree(true, cx);
            return;
        }
        let wait = pacing::KEY_TREE_UPDATE_COALESCE - since_last;
        self.pending_tree_update = Some(cx.spawn(async move |handle, cx| {
            cx.background_executor().timer(wait).await;
            let _ = handle.update(cx, |this, cx| {
                this.pending_tree_update = None;
                this.last_tree_update_at = Some(Instant::now());
                this.update_key_tree(true, cx);
            });
        }));
    }

    /// Update the key tree structure when server state changes
    ///
    /// Rebuild the tree after a tag/note change so leaf rows and
    /// ancestor folder aggregates stay consistent (local-only, no re-SCAN).
    fn refresh_metadata_for_key(&mut self, _key: &SharedString, cx: &mut Context<Self>) {
        self.update_key_tree(true, cx);
    }

    /// Whether typing in the keyword box filters loaded keys client-side
    /// without starting a new `SCAN`: true once a full scan finished without a
    /// server-side `MATCH` keyword filter and outside `Exact`/regex modes.
    pub(super) fn is_live_filter_active(&self, cx: &App) -> bool {
        let server_state = self.server_state.read(cx);
        let query = server_state.query_spec();
        server_state.scan_completed()
            && query.keyword_str().is_empty()
            && query.effective_mode() != QueryMode::Exact
            && !query.regex_mode()
    }

    /// Pick a file and write the prepared keys CSV to it, reporting via a
    fn handle_filter(&mut self, force_new_query: bool, cx: &mut Context<Self>) {
        // Explicit searches (`force_new_query`) bump `scan_epoch` via `reset_scan`
        // to supersede a slow in-flight scan; background auto-refresh waits.
        let server_state_clone = self.server_state.clone();
        let server_state = self.server_state.read(cx);
        if !force_new_query && server_state.scanning() {
            return;
        }

        let keyword = self.keyword_state.read(cx).value();
        // Same keyword + query mode as the displayed tree ⇒ a refresh, not a
        // new query: keep the folder-expanded state (the `KeyScanReset` handler
        // consumes this flag). An explicit search-box search (`force_new_query`)
        // is never a refresh — it always collapses, so no folder is left
        // expanded-but-half-loaded.
        // `last_scan` is owned by the `KeyScanFinished` handler (so the
        // *initial* load — which never calls `handle_filter` — also
        // seeds it). Here we only read it to tell a refresh apart from
        // a new query.
        let next_spec = server_state.query_spec().with_keyword(keyword.clone());
        self.state.preserve_expand_on_scan = !force_new_query && self.state.last_scan.as_ref() == Some(&next_spec);

        let server_id_clone = server_state.server_id().to_string();
        let keyword_clone = keyword.clone();
        cx.spawn(async move |_, cx| {
            let result = cx
                .background_spawn(async move {
                    let search_history_manager = get_search_history_manager();
                    search_history_manager.add_record(server_id_clone.as_str(), keyword_clone.as_str())
                })
                .await;
            if let Ok(history) = result {
                server_state_clone.update(cx, |state, _cx| {
                    state.set_search_history(history.into_iter().map(Into::into).collect());
                });
            }
        })
        .detach();
        // A same-target refresh keeps the rows on screen until the new ones
        // land (the state layer drops them in `extend_keys`); a new query
        // clears them now.
        let refresh = self.state.preserve_expand_on_scan;
        self.server_state.update(cx, move |handle, cx| {
            handle.handle_filter(keyword, refresh, cx);
        });
    }
    fn handle_clear_history(&mut self, cx: &mut Context<Self>) {
        let server_state = self.server_state.read(cx);
        let server_id = server_state.server_id().to_string();
        self.server_state.update(cx, |state, cx| {
            state.clear_search_history(cx);
        });
        cx.spawn(async move |_, cx| {
            let _ = cx
                .background_spawn(async move {
                    let search_history_manager = get_search_history_manager();
                    let _ = search_history_manager.clear_history(server_id.as_str());
                })
                .await;
        })
        .detach();
    }

    /// Wire a workspace predicate so interactive key and DB switches confirm
    /// before discarding unsaved editor changes.
    pub(in crate::views) fn set_unsaved_checker(&mut self, checker: Option<UnsavedChecker>, cx: &mut Context<Self>) {
        self.unsaved_checker = checker.clone();
        self.db_select
            .update(cx, |select, _| select.set_unsaved_checker(checker));
    }

    pub(super) fn has_unsaved_edits(&self, cx: &App) -> bool {
        self.unsaved_checker.as_ref().is_some_and(|checker| checker(cx))
    }

    fn select_item_by_index(&mut self, ix: &IndexPath, toggle: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, is_folder, load_more, is_expanded)) = self.key_tree_list_state.update(cx, |state, _cx| {
            let item = state.delegate().items.get(ix.row)?;
            Some((item.id.clone(), item.is_folder, item.load_more.clone(), item.expanded))
        }) else {
            return;
        };
        // Synthetic "Load more" row → resume the folder or root scan rather
        // than selecting/expanding a key.
        if let Some(target) = load_more {
            self.set_selected_folder(None, cx);
            if toggle {
                self.server_state.update(cx, |state, cx| match target {
                    LoadMoreTarget::Root => state.scan_next(cx),
                    LoadMoreTarget::Folder(folder_id) => state.load_more_folder(folder_id, cx),
                });
            }
            return;
        }
        self.select_item(id, is_folder, toggle, is_expanded, window, cx);
    }

    fn commit_select_key(&mut self, item_id: SharedString, cx: &mut Context<Self>) {
        self.set_selected_folder(None, cx);
        if !item_id.is_empty() {
            self.state.suppress_next_scroll_key = Some(item_id.clone());
        }
        self.server_state.update(cx, |state, cx| {
            state.select_key(item_id, cx);
        });
    }

    fn select_item(
        &mut self,
        item_id: SharedString,
        is_folder: bool,
        toggle: bool,
        is_expanded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_folder {
            let multi_active = self.key_tree_list_state.read(cx).delegate().is_multi_selecting();
            if !multi_active {
                self.set_selected_folder(Some(item_id.clone()), cx);
            }
            // Arrow navigation (`ListEvent::Select`, `toggle == false`) only moves
            // selection onto the folder without auto-expanding or scanning it.
            // Click and Enter (`ListEvent::Confirm`, `toggle == true`) toggle it.
            if !toggle {
                return;
            }
            if is_expanded {
                // Collapse a folder shown open — whether expanded explicitly
                // or auto-opened as a single-child chain. Suppress the
                // auto-expand so the collapse sticks instead of being reopened
                // on the next rebuild.
                self.state.expanded_items.remove(&item_id);
                self.state.suppressed_auto_expand.insert(item_id.clone());
            } else {
                // Expand a collapsed folder: clear any suppression and load it.
                self.state.expanded_items.insert(item_id.clone());
                self.state.suppressed_auto_expand.remove(&item_id);
                self.server_state.update(cx, |state, cx| {
                    state.scan_folder(item_id, cx);
                });
            }
            self.update_key_tree(true, cx);
        } else {
            let is_selected = self.server_state.read(cx).key().as_ref() == Some(&item_id);
            if is_selected || item_id.is_empty() {
                self.set_selected_folder(None, cx);
                return;
            }
            if self.has_unsaved_edits(cx) {
                let tree = cx.entity().downgrade();
                confirm_discard_unsaved_edits(window, cx, move |_window, cx| {
                    let Some(tree) = tree.upgrade() else {
                        return;
                    };
                    tree.update(cx, |this, cx| {
                        this.commit_select_key(item_id, cx);
                    });
                });
            } else {
                self.commit_select_key(item_id, cx);
            }
        }
    }
}
