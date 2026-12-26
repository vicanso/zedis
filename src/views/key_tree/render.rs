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

//! Render half of the key tree: scan status line, sticky ancestor
//! overlay, the virtualized tree list and the keyword/filter bar.
//! Split out of `key_tree.rs`.

use super::bar_menus::{FilterMenu, TreeMoreMenu};
use super::*;
use gpui::{AnyElement, ClickEvent, rems};
use gpui_kit::TestSupportExt;
use gpui_kit::component::progress::Progress;

/// Compute a 0..=99 scan percentage while a scan is incomplete, or `None`
/// when total database size is unknown or zero. Never returns `100` because the
/// progress strip disappears once `scan_completed()` becomes true.
fn scan_progress_percent(loaded: u64, total: Option<u64>) -> Option<u64> {
    let total = total.filter(|&n| n > 0)?;
    if loaded == 0 {
        return Some(0);
    }
    if loaded >= total {
        return Some(99);
    }
    let pct = ((loaded as f64 / total as f64) * 100.0).round() as u64;
    Some(pct.clamp(1, 99))
}

impl ZedisKeyTree {
    pub(super) fn get_tree_status_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let server_state = self.server_state.read(cx);
        // if scanning, return None
        if server_state.scanning() {
            if self.key_tree_list_state.read(cx).delegate().items.is_empty() {
                return Some(
                    div()
                        .m_5()
                        .child(ZedisSkeletonLoading::new().text(i18n_common(cx, "loading")))
                        .into_any_element(),
                );
            }
            return None;
        }
        // A server without SCAN can never list keys: the auto-scan after
        // connect is skipped (see `ZedisServerState::select`), so an empty
        // tree here is permanent, not "no keys found". Show the open-by-name
        // banner instead — it clears as soon as an exact lookup lands a row.
        if self.key_tree_list_state.read(cx).delegate().items.is_empty()
            && server_state.command_block(ServerCommand::Scan).is_some()
        {
            let muted = cx.theme().muted_foreground;
            return Some(
                Empty::new()
                    .pt_5()
                    .px_3()
                    .header(
                        EmptyHeader::new()
                            .media(
                                EmptyMedia::new()
                                    .with_variant(EmptyMediaVariant::Icon)
                                    .child(Icon::new(IconName::Info)),
                            )
                            .title(
                                EmptyTitle::new().child(
                                    Label::new(i18n_features(cx, "key_tree_no_scan_title"))
                                        .text_sm()
                                        .font_semibold()
                                        .whitespace_normal(),
                                ),
                            )
                            .description(
                                EmptyDescription::new().child(
                                    Label::new(key_tree_no_scan_body(cx))
                                        .text_sm()
                                        .text_color(muted)
                                        .whitespace_normal(),
                                ),
                            ),
                    )
                    .into_any_element(),
            );
        }
        if !self.key_tree_list_state.read(cx).delegate().items.is_empty() {
            return None;
        }

        // No rows and nothing scanning. In Exact mode the lookup is the
        // selected value; otherwise a scan that has finished since the
        // server was selected found nothing (a failed connect finishes none,
        // and says so elsewhere). The mode is the one the query ran in: a
        // regex keyword is scanned whatever the box was left on.
        let query = server_state.query_spec();
        let is_exact = query.effective_mode() == QueryMode::Exact;
        let scan_incomplete = !is_exact && self.state.last_scan.is_some() && !server_state.scan_completed();
        let text = if is_exact {
            match server_state.value() {
                Some(value) if value.is_expired() => i18n_key_tree(cx, "key_not_exists"),
                _ => SharedString::default(),
            }
        } else if self.state.last_scan.is_some() {
            i18n_key_tree(cx, "no_keys_found")
        } else {
            SharedString::default()
        };
        if text.is_empty() {
            return Some(h_flex().into_any_element());
        }

        let muted = cx.theme().muted_foreground;
        let has_active_filter = !query.keyword_str().is_empty()
            || query.type_filter().is_some()
            || (server_state.show_key_tree_ttl() && !matches!(self.state.selected_ttl_filter, TtlFilter::All))
            || self.state.selected_tag_filter.is_some()
            || query.regex_mode()
            || self.state.sort != KeySort::NameAsc;
        let can_create = Capability::CreateKey.allowed(server_state.readonly());

        let mut empty = Empty::new().w_full().pt_5().px_2().header(
            EmptyHeader::new()
                .media(
                    EmptyMedia::new()
                        .with_variant(EmptyMediaVariant::Icon)
                        .child(Icon::new(IconName::Info)),
                )
                .title(
                    EmptyTitle::new().child(
                        Label::new(text)
                            .text_sm()
                            .text_color(muted)
                            .text_center()
                            .whitespace_normal(),
                    ),
                ),
        );
        let actions = self.empty_status_actions(is_exact, scan_incomplete, has_active_filter, can_create, cx);
        if !actions.is_empty() {
            empty = empty.content(
                EmptyContent::new().child(h_flex().w_full().flex_wrap().justify_center().gap_2().children(actions)),
            );
        }
        Some(empty.into_any_element())
    }

    fn empty_status_actions(
        &self,
        is_exact: bool,
        scan_incomplete: bool,
        has_active_filter: bool,
        can_create: bool,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let mut actions = Vec::new();
        if scan_incomplete {
            actions.push(
                Button::new("key-tree-empty-load-more")
                    .outline()
                    .small()
                    .label(i18n_key_tree(cx, "load_more"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.server_state.update(cx, |state, cx| state.scan_next(cx));
                    }))
                    .into_any_element(),
            );
        }
        if !is_exact && has_active_filter {
            actions.push(
                Button::new("key-tree-empty-clear-filters")
                    .outline()
                    .small()
                    .label(i18n_key_tree(cx, "clear_all_filters"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if !this.server_state.read(cx).keyword().is_empty() {
                            this.keyword_state.update(cx, |s, cx| s.set_value("", window, cx));
                            this.clear_all_filters(cx);
                            this.handle_filter(false, cx);
                        } else {
                            this.clear_all_filters(cx);
                        }
                    }))
                    .into_any_element(),
            );
        } else if !is_exact && can_create {
            actions.push(
                Button::new("key-tree-empty-new-key")
                    .outline()
                    .small()
                    .icon(IconName::Plus)
                    .label(i18n_shortcuts(cx, "new_key"))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.server_state
                            .update(cx, |state, cx| state.emit_editor_action(EditorAction::Create, cx));
                    }))
                    .into_any_element(),
            );
        }
        actions
    }

    /// Ancestor-folder chain of the first visible row — `(item index, label,
    /// depth)`, shallowest first — for the sticky overlay. Empty when the list
    /// is at the top / unmeasured, or the top row is top-level.
    ///
    /// The first visible index is derived from the scroll offset and a
    /// self-calibrated row pitch (content height ÷ row count — the List
    /// contract guarantees uniform row heights), so no height constant can
    /// drift out of sync with the row styling.
    pub(super) fn sticky_ancestors(&self, cx: &App) -> Vec<(usize, SharedString, usize)> {
        let state = self.key_tree_list_state.read(cx);
        let items = &state.delegate().items;
        if items.is_empty() {
            return Vec::new();
        }
        let handle = state.scroll_handle().base_handle();
        let scrolled = -handle.offset().y.as_f32();
        let viewport_h = handle.bounds().size.height.as_f32();
        if scrolled <= 0.0 || viewport_h <= 0.0 {
            return Vec::new();
        }
        let content_h = handle.max_offset().y.as_f32() + viewport_h;
        let row_h = content_h / items.len() as f32;
        if row_h <= 0.0 {
            return Vec::new();
        }
        let first_visible = ((scrolled / row_h) as usize).min(items.len() - 1);
        // The breadcrumb overlay covers roughly one row at the top, so the row
        // it must describe is the one just below it — anchoring on the covered
        // row makes the sticky switch a row late and linger at boundaries.
        let anchor = (first_visible + 1).min(items.len() - 1);
        let mut chain: Vec<(usize, SharedString, usize)> = Vec::new();
        let mut cur = items[anchor].parent_ix;
        while let Some(ix) = cur {
            chain.push((ix, items[ix].label.clone(), items[ix].depth));
            cur = items[ix].parent_ix;
        }
        chain.reverse();
        // Trim (deepest first) every folder whose entire subtree fits inside
        // a single viewport — short folders would otherwise flash a sticky
        // header while scrolling past them, while tall folders stay pinned
        // until their last child scrolls above the overlay (even near the
        // bottom of the list).
        let viewport_rows = (viewport_h / row_h).ceil() as usize;
        while let Some(&(folder_ix, _, _)) = chain.last() {
            if subtree_row_count(items, folder_ix) <= viewport_rows {
                chain.pop();
            } else {
                break;
            }
        }
        chain
    }

    /// Render the tree view or empty state message
    ///
    /// Displays:
    /// - Tree structure with keys and folders (normal state)
    /// - "Key not exists" message (Exact mode with expired key)
    /// - Error or "no keys found" message (empty state)
    pub(super) fn render_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(status_view) = self.get_tree_status_view(cx) {
            return status_view.into_any_element();
        }

        let sticky = self.sticky_ancestors(cx);
        let sticky_uniform_type = sticky.last().and_then(|(row_ix, _, _)| {
            self.key_tree_list_state
                .read(cx)
                .delegate()
                .items
                .get(*row_ix)
                .and_then(|item| item.uniform_leaf_type)
        });
        let border_color = cx.theme().border;
        let sticky_bg = cx.theme().sidebar;
        let icon_color = cx.theme().foreground.alpha(0.9);
        let label_color = cx.theme().foreground;
        // Getting here while scanning means the tree has rows to show: the
        // skeleton above only stands in for an empty one. Those rows are the
        // *previous* answer during a refresh (`begin_refresh_scan` keeps them
        // until the first batch replaces them), so say so — floating over the
        // list rather than above it, which would shift every row on ⌘R.
        let scanning = self.server_state.read(cx).scanning();
        let muted = cx.theme().muted_foreground;
        let popover_bg = cx.theme().popover;

        div()
            .p_1()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .h_full()
            // Positioning context for the sticky-ancestor overlay below.
            .relative()
            // Wheel/trackpad scrolling repaints the list without notifying its
            // entity, so nudge a re-render here to keep the sticky overlay in
            // step (scrollbar drags & keyboard nav land on existing notifies).
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .child(List::new(&self.key_tree_list_state))
            .when(scanning, |this| {
                this.child(
                    h_flex()
                        .absolute()
                        .bottom_2()
                        .left_0()
                        .right_0()
                        .justify_center()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .px_2()
                                .py_0p5()
                                .rounded_full()
                                .border_1()
                                .border_color(border_color)
                                .bg(popover_bg)
                                .child(Spinner::new().xsmall().color(muted))
                                .child(Label::new(i18n_common(cx, "loading")).text_xs().text_color(muted)),
                        ),
                )
            })
            .when(!sticky.is_empty(), |this| {
                // Pinned ancestor path as ONE breadcrumb row with per-segment
                // focusable jumps, keeping deep nesting compact.
                let separator = self.server_state.read(cx).key_separator().to_string();
                let path: SharedString = sticky
                    .iter()
                    .map(|(_, label, _)| label.as_ref())
                    .collect::<Vec<_>>()
                    .join(separator.as_str())
                    .into();
                let sticky_tooltip = path;
                let hover_bg = cx.theme().list_hover;
                let radius = cx.theme().radius;
                let compact = cx
                    .try_global::<ZedisGlobalStore>()
                    .is_some_and(|store| store.read(cx).row_density() == RowDensity::Compact);
                let mut crumb = h_flex()
                    .id("ktree-sticky-path")
                    .absolute()
                    // Anchor at the container's very top and re-create the
                    // `p_1` inset as own top padding — anchoring at top(4px)
                    // left a sliver of the scrolled rows peeking above the
                    // overlay (1px flicker while scrolling).
                    .top_0()
                    .left(px(4.))
                    .right(px(4.))
                    .when_else(compact, |this| this.pt_1p5().pb_1(), |this| this.pt_3().pb_2())
                    .px_2()
                    // Root indent + 3px for the rows' selection border so
                    // the icon lines up with top-level rows.
                    .pl(px(TREE_INDENT_OFFSET + 3.))
                    .items_center()
                    .gap_1()
                    .font_family(get_mono_font_family())
                    .when_else(compact, |this| this.text_xs(), |this| this.text_sm())
                    .bg(sticky_bg)
                    .border_b_1()
                    .border_color(border_color)
                    .tooltip(move |window, cx| Tooltip::new(sticky_tooltip.clone()).build(window, cx))
                    .child(
                        Icon::new(IconName::FolderOpen)
                            .when(compact, |this| this.small())
                            .text_color(icon_color),
                    );
                for (seg_idx, (ix, label, _)) in sticky.iter().enumerate() {
                    if seg_idx > 0 {
                        crumb = crumb.child(
                            Label::new(separator.clone())
                                .id(("ktree-sticky-sep", seg_idx))
                                .text_xs()
                                .text_color(muted),
                        );
                    }
                    let row_ix = *ix;
                    let is_last = seg_idx + 1 == sticky.len();
                    crumb = crumb.child(
                        focus_button(("ktree-sticky-seg", seg_idx), label.clone(), window, cx)
                            .px_1()
                            .py_0p5()
                            .rounded(radius)
                            .hover(move |s| s.bg(hover_bg))
                            .when(is_last, |this| this.flex_1().min_w_0().justify_start())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.key_tree_list_state.update(cx, |state, cx| {
                                    state.scroll_to_item(IndexPath::new(row_ix), ScrollStrategy::Center, window, cx);
                                });
                            }))
                            .child(
                                Label::new(label.clone())
                                    .when_else(compact, |this| this.text_xs(), |this| this.text_sm())
                                    .text_color(label_color)
                                    .when(is_last, |l| l.text_ellipsis())
                                    .whitespace_nowrap(),
                            ),
                    );
                }
                crumb = crumb.when_some(sticky_uniform_type, |this, ty| {
                    this.child(div().flex_none().pr_2().child(KeyTypeBadge::new(ty).plain(true)))
                });
                this.child(crumb)
            })
            .into_any_element()
    }
    /// Render the search/filter input bar with query mode selector
    ///
    /// Features:
    /// - Query mode dropdown (All/Prefix/Exact) with visual indicators
    /// - Search input field with placeholder
    /// - Search button (with loading state during scan)
    /// - Clearable input (X button appears when text entered)
    /// - Regex error line under the bar when the pattern will not compile
    pub(super) fn render_keyword_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let server_state_clone = self.server_state.clone();
        let server_state = self.server_state.read(cx);
        let scanning = server_state.scanning();
        let readonly = server_state.readonly();
        let server_id = server_state.server_id().to_string();
        let recent_scope = recent_keys_scope(server_id.as_str(), server_state.db());
        let server_id_changed = server_id.as_str() != self.state.server_id.as_str();
        let _ = server_state;
        if server_id_changed {
            self.state.server_id = server_id.clone().into();
            self.keyword_state.update(cx, |state, cx| {
                state.set_value(SharedString::default(), window, cx);
            });
        }
        let (query, module_types, show_key_tree_ttl) = {
            let server_state = self.server_state.read(cx);
            (
                server_state.query_spec().clone(),
                server_state.module_types_seen(),
                server_state.show_key_tree_ttl(),
            )
        };
        let query_mode = query.query_mode();
        let regex_mode = query.regex_mode();
        let type_filter = query.type_filter();
        let ttl_filter = self.state.selected_ttl_filter;
        let sort = self.state.sort;
        // Always offer the tag filter next to Type/TTL (not buried in ⋯ and
        // not gated on whether any tag records exist — empty servers still
        // show "All keys").
        let tag_filter_active = self.state.selected_tag_filter;

        // Select icon based on query mode. In regex mode the mode no longer
        // reaches the server — the scan runs unfiltered — so the box says
        // "regex" instead of pretending to be one of the three.
        let icon = if regex_mode {
            Icon::new(IconName::Regex)
        } else {
            match query_mode {
                QueryMode::All => Icon::new(IconName::Asterisk),     // * for all keys
                QueryMode::Prefix => Icon::new(IconName::ChevronUp), // ~ for prefix
                QueryMode::Exact => Icon::new(IconName::Equal),      // = for exact match
            }
        };
        let server_id_for_favorites: SharedString = server_id.clone().into();
        let filter_menu = FilterMenu {
            server_state_clone,
            server_id_for_favorites,
            recent_scope,
            query_mode,
            regex_mode,
            type_filter,
            module_types,
            tag_filter_active,
            show_key_tree_ttl,
            ttl_filter,
            sort,
        };
        let has_active_filter = type_filter.is_some()
            || (show_key_tree_ttl && !matches!(ttl_filter, TtlFilter::All))
            || tag_filter_active.is_some()
            || regex_mode
            || sort != KeySort::NameAsc;
        let dot_color = cx.theme().primary;
        let query_mode_dropdown = Button::new("key-tree-query-mode-btn")
            .ghost()
            .small()
            .compact()
            .px_1()
            .tooltip(i18n_key_tree(cx, "filter_menu_tooltip"))
            .child(
                h_flex()
                    .items_center()
                    .gap_0p5()
                    .child(icon.small())
                    .child(Icon::new(IconName::ChevronDown).xsmall())
                    .when(has_active_filter, |this| {
                        this.child(div().flex_none().size(px(6.)).rounded_full().bg(dot_color))
                    }),
            )
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, window, cx| {
                filter_menu.build(menu, window, cx)
            });
        let same_keyword_in_flight = scanning && self.keyword_state.read(cx).value() == query.keyword_str();
        let search_btn = Button::new("key-tree-search-btn")
            .ghost()
            .small()
            .compact()
            .loading(scanning)
            .disabled(same_keyword_in_flight)
            .tooltip(with_hot_key("search", &i18n_common(cx, "search")))
            .icon(IconName::Search)
            .on_click(cx.listener(|this, _, _, cx| {
                // Explicit search from the box → always a fresh query.
                this.handle_filter(true, cx);
            }));
        // keyword input
        let keyword_input = Input::new(&self.keyword_state)
            .w_full()
            .flex_1()
            .min_w_0()
            .px_0()
            .prefix(query_mode_dropdown)
            .suffix(search_btn)
            .cleanable(true);
        // "Multi-selecting" is the mode *or* any selection a modifier click
        // built without it — the menu entry has to say the same thing the
        // tree is doing.
        let (multi_select_mode, selected_count) = {
            let delegate = self.key_tree_list_state.read(cx).delegate();
            (delegate.enabled_multiple_selection, delegate.selected_items.len())
        };
        let enabled_multiple_selection = multi_select_mode || selected_count > 0;
        let refresh_interval_sec = self.state.refresh_interval_sec;
        let flat_view = self.state.flat_view;

        let more_menu = TreeMoreMenu {
            readonly,
            enabled_multiple_selection,
            refresh_interval_sec,
            flat_view,
            regex_mode,
        };
        let more_dropdown = Button::new("key-tree-more-dropdown")
            .outline()
            .icon(Icon::new(IconName::Ellipsis))
            .tooltip(i18n_key_tree(cx, "more_tooltip"))
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                more_menu.build(menu, window, cx)
            });

        let active_filters = self.active_filters(type_filter, regex_mode, show_key_tree_ttl, cx);

        // A regex that will not compile is reported under the bar, not by
        // emptying the tree: half a pattern is a normal state while typing.
        let regex_error = query.regex_error().cloned();
        let danger = cx.theme().danger;
        let show_db_select = self.db_select.read(cx).should_show(cx);
        let bar = h_flex()
            .flex_shrink_0()
            .px_1p5()
            // Subtract the outer container's 1px bottom border so the total
            // bar height matches `ZedisEditor`'s border-box bar height.
            .h(editor_key_bar_height(window.rem_size()) - px(1.))
            .items_center()
            .w_full()
            .gap_x_1()
            .when(show_db_select, |this| this.child(self.db_select.clone()))
            .child(keyword_input)
            .child(add_key_button(readonly, cx))
            .child(more_dropdown);

        v_flex()
            .flex_shrink_0()
            .w_full()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(bar)
            .when(enabled_multiple_selection, |this| {
                this.child(self.render_multi_select_bar(selected_count, readonly, &server_id, cx))
            })
            .children((!active_filters.is_empty()).then(|| {
                h_flex()
                    .w_full()
                    .px_2()
                    .pb_1p5()
                    .gap_1()
                    .flex_wrap()
                    .children(active_filters)
            }))
            .children(self.render_scan_progress_bar(cx))
            .children(regex_error.map(|message| {
                div()
                    .w_full()
                    .px_2()
                    .pb_1()
                    .child(Label::new(message).text_xs().text_color(danger).whitespace_normal())
            }))
    }

    /// Compact partial-scan progress strip anchored at the top of the key tree,
    /// replacing per-folder trailing `+` suffixes with a single scan indicator.
    fn render_scan_progress_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (loaded, total, scanning) = {
            let server_state = self.server_state.read(cx);
            if server_state.scan_completed()
                || (server_state.keys().is_empty() && self.state.last_scan.is_none())
                || server_state.keyword_query_mode() == QueryMode::Exact
                || server_state.command_block(ServerCommand::Scan).is_some()
            {
                return None;
            }
            (
                server_state.keys().len() as u64,
                server_state.dbsize(),
                server_state.scanning(),
            )
        };
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let loaded_text = group_thousands(loaded);
        let pct = scan_progress_percent(loaded, total);
        let (label, tooltip): (SharedString, SharedString) = match (pct, total) {
            (Some(percent), Some(total_keys)) if total_keys > 0 => (
                t!("key_tree.scanned_percent", percent = percent, locale = &locale)
                    .to_string()
                    .into(),
                t!(
                    "key_tree.load_more_keys",
                    loaded = &loaded_text,
                    total = group_thousands(total_keys),
                    locale = &locale
                )
                .to_string()
                .into(),
            ),
            _ => (
                t!("key_tree.scanned_partial", count = &loaded_text, locale = &locale)
                    .to_string()
                    .into(),
                t!(
                    "key_tree.load_more_keys_unknown_total",
                    loaded = &loaded_text,
                    locale = &locale
                )
                .to_string()
                .into(),
            ),
        };
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let bg = cx.theme().sidebar;

        Some(
            h_flex()
                .id("key-tree-scan-progress")
                .test_support()
                .w_full()
                .px_2()
                .py_1()
                .gap_2()
                .items_center()
                .border_t_1()
                .border_color(border.opacity(0.6))
                .bg(bg)
                .child(
                    div()
                        .id("key-tree-scan-progress-label")
                        .flex_none()
                        .child(Label::new(label).text_xs().text_color(muted).whitespace_nowrap())
                        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx)),
                )
                .when_some(pct, |this, percent| {
                    this.child(
                        div().flex_1().min_w(rems(2.0)).child(
                            Progress::new("key-tree-scan-progress-bar")
                                .small()
                                .value(percent as f32),
                        ),
                    )
                })
                .when(pct.is_none(), |this| this.child(div().flex_1()))
                .child(
                    Button::new("key-tree-scan-load-more")
                        .ghost()
                        .xsmall()
                        .px_1p5()
                        .flex_none()
                        .label(i18n_key_tree(cx, "load_more"))
                        .disabled(scanning)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.server_state.update(cx, |state, cx| {
                                state.scan_next(cx);
                            });
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_multi_select_bar(
        &self,
        selected_count: usize,
        readonly: bool,
        server_id: &str,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let notes_writable = !account_is_read_only_on(server_id);
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let has_picks = selected_count > 0;
        let status_text: SharedString = if has_picks {
            t!("key_tree.selected_count", count = selected_count, locale = &locale)
                .to_string()
                .into()
        } else {
            i18n_key_tree(cx, "multi_select_hint")
        };
        let muted = cx.theme().muted_foreground;
        let bar_bg = cx.theme().list_hover.alpha(0.5);
        let border = cx.theme().border;

        h_flex()
            .id("key-tree-multi-select-bar")
            .test_support()
            .w_full()
            .px_2()
            .py_1()
            .gap_1()
            .items_center()
            .border_t_1()
            .border_color(border)
            .bg(bar_bg)
            .child(
                Label::new(status_text)
                    .text_xs()
                    .font_semibold()
                    .when(!has_picks, |l| l.text_color(muted))
                    .truncate()
                    .flex_1()
                    .min_w_0(),
            )
            .child(
                Button::new("key-tree-select-all")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Check)
                    .tooltip(i18n_key_tree(cx, "select_all_visible"))
                    .on_click(cx.listener(|_this, _, window, cx| {
                        window.dispatch_action(Box::new(KeyTreeAction::SelectAllVisibleKeys), cx);
                    })),
            )
            .when(has_picks && Capability::DeleteKeys.allowed(readonly), |this| {
                this.child(
                    Button::new("key-tree-batch-delete")
                        .danger()
                        .xsmall()
                        .icon(IconName::Delete)
                        .tooltip(i18n_common(cx, "delete"))
                        .on_click(cx.listener(|_this, _, window, cx| {
                            window.dispatch_action(Box::new(KeyTreeAction::DeleteMultipleKeys), cx);
                        })),
                )
            })
            .when(has_picks && Capability::SetTtl.allowed(readonly), |this| {
                this.child(
                    Button::new("key-tree-batch-ttl")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Clock3)
                        .tooltip(i18n_key_tree(cx, "set_ttl_tooltip"))
                        .on_click(cx.listener(|_this, _, window, cx| {
                            window.dispatch_action(Box::new(KeyTreeAction::SetTtlMultipleKeys), cx);
                        })),
                )
            })
            .when(
                has_picks && Capability::EditLocalMetadata.allowed(readonly) && notes_writable,
                |this| {
                    this.child(
                        Button::new("key-tree-batch-tag")
                            .ghost()
                            .xsmall()
                            .icon(IconName::SwatchBook)
                            .tooltip(i18n_key_tag(cx, "edit_menu_label"))
                            .on_click(cx.listener(|_this, _, window, cx| {
                                window.dispatch_action(Box::new(KeyTreeAction::BatchTagSelectedKeys), cx);
                            })),
                    )
                },
            )
            .when(
                has_picks && saves_files() && Capability::ExportKeys.allowed(readonly),
                |this| {
                    this.child(
                        Button::new("key-tree-batch-export")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Save)
                            .tooltip(i18n_common(cx, "export"))
                            .on_click(cx.listener(|_this, _, window, cx| {
                                window.dispatch_action(Box::new(KeyTreeAction::ExportSelectedKeys), cx);
                            })),
                    )
                },
            )
            .child(
                Button::new("key-tree-clear-selection")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .tooltip(i18n_key_tree(cx, "clear_selection"))
                    .on_click(cx.listener(|_this, _, window, cx| {
                        window.dispatch_action(Box::new(KeyTreeAction::ClearSelection), cx);
                    })),
            )
    }

    /// What narrows the tree besides the keyword, one chip each, with the
    /// click that takes it off. The filters are picked three levels down
    /// a menu and used to leave no trace outside it: a tree showing 2 of
    /// 25 keys looked like a tree that had lost 23 (#184).
    fn active_filters(
        &self,
        type_filter: Option<KeyType>,
        regex_mode: bool,
        show_key_tree_ttl: bool,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let ttl_filter = self.state.selected_ttl_filter;
        let tag_filter_active = self.state.selected_tag_filter;
        let sort = self.state.sort;
        let mut active_filters: Vec<AnyElement> = Vec::new();
        if let Some(key_type) = type_filter {
            let label = format!(
                "{}: {}",
                i18n_key_tree(cx, "type_filter"),
                type_filter_label(key_type, cx)
            );
            active_filters.push(filter_chip(
                "key-tree-filter-type",
                label.into(),
                None,
                cx.listener(|this, _, _, cx| {
                    this.server_state
                        .update(cx, |state, cx| state.set_type_filter(None, cx));
                }),
                cx,
            ));
        }
        // Only where the TTL chips are on: without them the filter is not
        // applied either (`update_key_tree`).
        if show_key_tree_ttl && let Some(label_key) = ttl_filter_label_key(ttl_filter) {
            active_filters.push(filter_chip(
                "key-tree-filter-ttl",
                i18n_key_tree(cx, label_key),
                None,
                cx.listener(|this, _, _, cx| this.set_ttl_filter(TtlFilter::All, cx)),
                cx,
            ));
        }
        if let Some(color) = tag_filter_active {
            active_filters.push(filter_chip(
                "key-tree-filter-tag",
                i18n_key_tag(cx, tag_color_label_key(color)),
                Some(theme_color_for_tag(color, cx)),
                cx.listener(|this, _, _, cx| this.set_tag_filter(None, cx)),
                cx,
            ));
        }
        if regex_mode {
            active_filters.push(filter_chip(
                "key-tree-filter-regex",
                i18n_key_tree(cx, "regex_chip"),
                None,
                cx.listener(|this, _, _, cx| this.set_regex_mode(false, cx)),
                cx,
            ));
        }
        if sort != KeySort::NameAsc {
            let label = format!("{}: {}", i18n_key_tree(cx, "sort"), i18n_key_tree(cx, sort.i18n_key()));
            active_filters.push(filter_chip(
                "key-tree-filter-sort",
                label.into(),
                None,
                cx.listener(|this, _, _, cx| {
                    if this.state.sort != KeySort::NameAsc {
                        this.state.sort = KeySort::NameAsc;
                        this.update_key_tree(true, cx);
                    }
                }),
                cx,
            ));
        }
        if active_filters.len() >= 2 {
            active_filters.push(
                Button::new("key-tree-filter-clear-all")
                    .ghost()
                    .xsmall()
                    .label(i18n_key_tree(cx, "clear_all_filters"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.clear_all_filters(cx);
                    }))
                    .into_any_element(),
            );
        }
        active_filters
    }
}

/// New key, where the connection may write.
fn add_key_button(readonly: bool, cx: &Context<ZedisKeyTree>) -> Button {
    let can_create = Capability::CreateKey.allowed(readonly);
    Button::new("key-tree-add-btn")
        .disabled(!can_create)
        .when(!can_create, |this| this.tooltip(i18n_common(cx, "disable_in_readonly")))
        .when(can_create, |this| {
            this.tooltip(with_hot_key("new_key", &i18n_key_tree(cx, "add_key_tooltip")))
        })
        .outline()
        .icon(IconName::FilePlusCorner)
        .on_click(cx.listener(|this, _, window, cx| {
            this.handle_add_key(window, cx);
        }))
}

/// One active filter in the strip under the bar: what it is, and a click on
/// it takes it off.
fn filter_chip(
    id: &'static str,
    label: SharedString,
    swatch: Option<Hsla>,
    on_clear: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    Button::new(id)
        .outline()
        .xsmall()
        .tooltip(i18n_key_tree(cx, "remove_filter"))
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .when_some(swatch, |this, color| {
                    this.child(div().flex_none().size(px(8.)).rounded_full().bg(color))
                })
                .child(Label::new(label).text_xs())
                .child(Icon::new(IconName::Close).xsmall()),
        )
        .on_click(on_clear)
        .into_any_element()
}

/// A type filter as the Type menu names it.
fn type_filter_label(key_type: KeyType, cx: &App) -> SharedString {
    match key_type {
        KeyType::String => "String".into(),
        KeyType::Hash => "Hash".into(),
        KeyType::List => "List".into(),
        KeyType::Set => "Set".into(),
        KeyType::Zset => "Zset".into(),
        KeyType::Stream => "Stream".into(),
        KeyType::Array => "Array".into(),
        KeyType::Json => "JSON".into(),
        KeyType::TimeSeries => i18n_timeseries(cx, "title"),
        KeyType::Vectorset => i18n_vector_set(cx, "title"),
        KeyType::Probabilistic(_) => i18n_key_tree(cx, "type_probabilistic"),
        KeyType::Module(id) => id.name().into(),
        KeyType::Unknown | KeyType::Channel => key_type.as_str().into(),
    }
}

/// The label of a TTL filter that narrows the tree; `None` for "any TTL".
fn ttl_filter_label_key(filter: TtlFilter) -> Option<&'static str> {
    match filter {
        TtlFilter::All => None,
        TtlFilter::NoTtl => Some("ttl_filter_no_ttl"),
        TtlFilter::Expiring => Some("ttl_filter_expiring"),
        TtlFilter::Lt1h => Some("ttl_filter_lt_1h"),
        TtlFilter::Lt1d => Some("ttl_filter_lt_1d"),
        TtlFilter::Lt7d => Some("ttl_filter_lt_7d"),
        TtlFilter::Gte7d => Some("ttl_filter_gte_7d"),
    }
}

/// i18n key per tag colour — the `[key_tag]` section's.
pub(super) fn tag_color_label_key(color: TagColor) -> &'static str {
    match color {
        TagColor::Red => "color_red",
        TagColor::Orange => "color_orange",
        TagColor::Yellow => "color_yellow",
        TagColor::Green => "color_green",
        TagColor::Blue => "color_blue",
        TagColor::Purple => "color_purple",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::states::{KeyTypeFilter, QueryMode};
    use crate::test_support::init_ui;
    use gpui::{AnyWindowHandle, MouseButton, TestAppContext, VisualTestContext, point, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::{TestEventExt, TestWindowExt};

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
                "ChangeChannelMode",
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
                    state.link_problem().is_none()
                        && !state.scanning()
                        && state.scan_completed()
                        && state.features().probed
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
}
