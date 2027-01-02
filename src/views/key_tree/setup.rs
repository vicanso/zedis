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

//! Initialization and reactive subscriptions for [`ZedisKeyTree`].

use super::delegate::KeyTreeDelegate;
use super::{EXPANDED_ITEMS_INITIAL_CAPACITY, KeyTreeState, ZedisKeyTree, db_select};
use crate::helpers::{EditorAction, clearing_an_applied_filter, folder_prefixes};
use crate::states::{
    GlobalEvent, QueryMode, ServerEvent, ServerView, ZedisGlobalStore, ZedisServerState, get_session_option,
    i18n_common,
};
use crate::views::placeholders::Placeholders;
use ahash::AHashSet;
use gpui::{AppContext, Context, Entity, FocusHandle, Subscription, Window};
use gpui_kit::component::WindowExt;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::list::{ListEvent, ListState};
use std::str::FromStr;
use tracing::info;

impl ZedisKeyTree {
    fn subscribe_global_events(subscriptions: &mut Vec<Subscription>, cx: &mut Context<Self>) {
        // Pause auto-refresh while the editor suite is cached but not
        // visible (user is on Metrics/Slowlog/…). Resume when Editor is
        // shown again so SCAN doesn't run against a hidden tree.
        let global_state = cx.global::<ZedisGlobalStore>().state();
        subscriptions.push(cx.subscribe(&global_state, |this, _global, event, cx| match event {
            GlobalEvent::RouteChanged(route) => {
                if route.server_view() == Some(ServerView::Editor) {
                    this.start_auto_refresh(cx);
                } else {
                    this.auto_refresh_task = None;
                }
            }
            // In the browser, tags and notes another account set on this
            // server (ADR 17): the rows carry them from the build.
            GlobalEvent::PageDataRefreshed { key_notes_of, rows, .. } => {
                if key_notes_of
                    .iter()
                    .any(|id| id.as_str() == this.state.server_id.as_ref())
                {
                    this.update_key_tree(true, cx);
                } else if *rows {
                    // Favorites and recent keys are read as the tree is drawn.
                    cx.notify();
                }
            }
            GlobalEvent::RowDensityChanged(_) => {
                this.key_tree_list_state.update(cx, |_, cx| cx.notify());
                cx.notify();
            }
            _ => {}
        }));
    }

    fn subscribe_server_events(
        subscriptions: &mut Vec<Subscription>,
        server_state: &Entity<ZedisServerState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A scan can be started programmatically (e.g. Memory Analyzer's
        // "search this prefix"): mirror the externally-set keyword into the
        // search box and the local caches so the tree, box and auto-refresh
        // all agree. A scan typed into the box is a no-op here (values match).
        subscriptions.push(cx.subscribe_in(
            server_state,
            window,
            |this, server_state, event: &ServerEvent, window, cx| {
                if !matches!(event, ServerEvent::KeyScanStarted) {
                    return;
                }
                let keyword = server_state.read(cx).keyword();
                if this.keyword_state.read(cx).value() == keyword {
                    return;
                }
                this.keyword_state.update(cx, |input, cx| {
                    input.set_value(keyword.clone(), window, cx);
                });
                this.state.preserve_expand_on_scan = false;
            },
        ));
        subscriptions.push(cx.subscribe(server_state, |this, server_state, event, cx| match event {
            ServerEvent::KeyCollapseAll => {
                this.state.expanded_items.clear();
                this.state.suppressed_auto_expand.clear();
            }
            ServerEvent::FeaturesProbed => {
                // The no-SCAN banner (`get_tree_status_view`) reads the
                // probed matrix, which lands after the initial render —
                // repaint so the banner appears (or clears on re-probe).
                cx.notify();
            }
            ServerEvent::ServerSelected(_) => {
                this.reset(cx);
            }
            ServerEvent::KeyTreeUpdated => {
                this.schedule_key_tree_update(cx);
            }
            ServerEvent::ServerInfoUpdated => {
                let readonly = server_state.read(cx).readonly();
                this.key_tree_list_state.update(cx, |state, _cx| {
                    state.delegate_mut().readonly = readonly;
                });
            }
            ServerEvent::EditionActionTriggered(action) if action == &EditorAction::Create => {
                this.should_enter_add_key_mode = Some(true);
                cx.notify();
            }
            ServerEvent::EditionActionTriggered(action) if action == &EditorAction::ReloadKeyTree => {
                // Manual refresh (cmd-r / ⋯ menu): re-scan with the
                // current keyword + query mode, keeping expanded folders.
                this.handle_filter(false, cx);
            }
            ServerEvent::KeySelected(key) => {
                // Remember the target for external jumps (command palette,
                // recent keys, multi-search, deep link); tree clicks keep
                // the user's current scroll position.
                let from_tree = this.state.suppress_next_scroll_key.take().as_ref() == Some(key);
                this.set_selected_folder(None, cx);
                if !from_tree {
                    this.state.pending_scroll_key = Some(key.clone());
                }
                this.update_expand(key.clone(), cx);
            }
            ServerEvent::KeyScanReset if !this.state.preserve_expand_on_scan => {
                // New query / server switch: collapse + scroll to
                // top, and drop `last_scan` until the new scan settles
                // so an in-flight empty query does not show stale
                // partial-scan controls. A same-target refresh keeps
                // the flag set (cleared on KeyScanFinished) so this
                // arm is skipped and the expanded folders survive.
                this.state.last_scan = None;
                this.reset_expand(cx);
            }
            ServerEvent::KeyScanFinished => {
                this.finish_scan_round(cx);
            }
            ServerEvent::KeyScanPaged if !server_state.read(cx).scanning() => {
                this.finish_scan_round(cx);
            }
            _ => {}
        }));
    }

    fn build_keyword_input(
        subscriptions: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Placeholders) {
        let keyword_state = cx.new(|cx| InputState::new(window, cx).clean_on_escape());
        // Placeholder carries the focus shortcut (`EditorAction::Search` as
        // bound) so the affordance is discoverable right where it lands.
        // Single-line — a `\n` in a placeholder panics the wrapped-lines
        // cache (see CLAUDE.md).
        let mut placeholders = Placeholders::new(cx);
        placeholders.add(&keyword_state, |cx| i18n_common(cx, "keyword_placeholder"), window, cx);
        keyword_state.update(cx, |state, cx| {
            state.focus(window, cx);
        });

        // Enter always searches. × / Escape / delete-to-empty after a MATCH
        // scan starts an unfiltered SCAN — the loaded set is those hits, so
        // a local rebuild cannot restore the tree. On a completed unfiltered
        // scan, typing filters loaded keys live without extra SCAN round-trips;
        // otherwise `cx.notify()` updates the unsubmitted Enter hint.
        subscriptions.push(
            cx.subscribe_in(&keyword_state, window, |view, input, event, _, cx| match event {
                InputEvent::PressEnter { .. } => {
                    view.handle_filter(true, cx);
                }
                InputEvent::Change
                    if clearing_an_applied_filter(
                        input.read(cx).value().as_ref(),
                        view.server_state.read(cx).keyword().as_ref(),
                    ) =>
                {
                    view.handle_filter(true, cx);
                }
                InputEvent::Change => {
                    if view.is_live_filter_active(cx) {
                        view.update_key_tree(true, cx);
                    } else {
                        cx.notify();
                    }
                }
                _ => {}
            }),
        );
        (keyword_state, placeholders)
    }

    fn build_tree_list_state(
        subscriptions: &mut Vec<Subscription>,
        server_state: Entity<ZedisServerState>,
        readonly: bool,
        focus_handle: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ListState<KeyTreeDelegate>> {
        let delegate = KeyTreeDelegate {
            items: Vec::new(),
            enabled_multiple_selection: false,
            selected_items: AHashSet::with_capacity(5),
            range_anchor: None,
            range_base: AHashSet::new(),
            readonly,
            server_state,
            menu_row: Default::default(),
            selected_folder: None,
            highlighted_row: None,
        };
        let key_tree_list_state = cx.new(|cx| ListState::new(delegate, window, cx));
        subscriptions.push(cx.on_focus_out(focus_handle, window, |this, _event, window, cx| {
            if window.has_active_dialog(cx) {
                return;
            }
            let delegate = this.key_tree_list_state.read(cx).delegate();
            if delegate.menu_row.borrow().is_some() || delegate.selected_folder.is_none() {
                return;
            }
            this.key_tree_list_state.update(cx, |state, cx| {
                state.delegate_mut().selected_folder = None;
                state.set_selected_index(None, window, cx);
                cx.notify();
            });
            cx.notify();
        }));
        subscriptions.push(
            cx.subscribe_in(&key_tree_list_state, window, |view, _, event, window, cx| match event {
                ListEvent::Select(ix) => {
                    view.select_item_by_index(ix, false, window, cx);
                }
                ListEvent::Confirm(ix) => {
                    view.select_item_by_index(ix, true, window, cx);
                }
                ListEvent::Cancel => {
                    view.exit_or_clear_multi_select(cx);
                }
            }),
        );
        // Programmatic scrolls (keyboard navigation, the sticky-breadcrumb /
        // scroll_to_item jumps) notify the list state without any wheel event
        // reaching the container, which would leave the sticky breadcrumb
        // stale. Re-render when the offset actually moved; the comparison
        // keeps unrelated list notifies from ping-ponging renders.
        subscriptions.push(cx.observe(&key_tree_list_state, |this, state, cx| {
            let y = state.read(cx).scroll_handle().base_handle().offset().y.as_f32();
            if (y - this.last_observed_scroll_y).abs() > f32::EPSILON {
                this.last_observed_scroll_y = y;
                cx.notify();
            }
        }));
        key_tree_list_state
    }

    fn restore_session_query_mode(
        server_state: &Entity<ZedisServerState>,
        cx: &mut Context<Self>,
    ) -> (String, u32, bool) {
        let (server_id, session_query_mode, readonly) = {
            let server_state_value = server_state.read(cx);
            (
                server_state_value.server_id().to_string(),
                server_state_value.query_mode(),
                server_state_value.readonly(),
            )
        };
        let mut option_query_mode = None;
        let mut refresh_interval_sec = 0;
        if let Ok(option) = get_session_option(&server_id) {
            option_query_mode = option.query_mode.as_deref().and_then(|s| QueryMode::from_str(s).ok());
            refresh_interval_sec = option.refresh_interval_sec.unwrap_or_default();
        }
        if !server_id.is_empty()
            && let Some(query_mode) = option_query_mode
            && query_mode != session_query_mode
        {
            server_state.update(cx, |state, cx| state.set_query_mode(query_mode, cx));
        }
        (server_id, refresh_interval_sec, readonly)
    }

    /// Create a new key tree view with event subscriptions.
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        Self::subscribe_global_events(&mut subscriptions, cx);
        Self::subscribe_server_events(&mut subscriptions, &server_state, window, cx);

        let (keyword_state, placeholders) = Self::build_keyword_input(&mut subscriptions, window, cx);
        let db_select = cx.new(|cx| db_select::KeyTreeDbSelect::new(server_state.clone(), window, cx));
        let (server_id, refresh_interval_sec, readonly) = Self::restore_session_query_mode(&server_state, cx);
        info!(server_id, "Creating new key tree view");

        let key_tree_list_state = Self::build_tree_list_state(
            &mut subscriptions,
            server_state.clone(),
            readonly,
            &focus_handle,
            window,
            cx,
        );
        let flat_view = cx.global::<ZedisGlobalStore>().read(cx).key_tree_flat_view();

        let mut this = Self {
            focus_handle,
            state: KeyTreeState {
                flat_view,
                server_id: server_id.into(),
                refresh_interval_sec,
                expanded_items: AHashSet::with_capacity(EXPANDED_ITEMS_INITIAL_CAPACITY),
                ..Default::default()
            },
            key_tree_list_state,
            keyword_state,
            placeholders,
            server_state,
            db_select,
            unsaved_checker: None,
            should_enter_add_key_mode: None,
            auto_refresh_task: None,
            pending_tree_update: None,
            build_task: None,
            last_tree_update_at: None,
            last_observed_scroll_y: 0.0,
            _subscriptions: subscriptions,
        };

        this.catch_up_with_finished_scan(window, cx);
        if let Some(selected_key) = this.server_state.read(cx).key().filter(|k| !k.is_empty()) {
            let (separator, max_depth) = {
                let s = this.server_state.read(cx);
                (s.key_separator().to_string(), s.max_key_tree_depth())
            };
            for prefix in folder_prefixes(&selected_key, &separator, max_depth) {
                this.state.expanded_items.insert(prefix.into());
            }
            this.state.pending_scroll_key = Some(selected_key);
        }
        this.update_key_tree(true, cx);
        this.start_auto_refresh(cx);
        this
    }
}
