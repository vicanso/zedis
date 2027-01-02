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
use gpui::{AnyElement, ClickEvent, Div, Stateful, rems};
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

fn scan_progress_labels(
    matched: u64,
    scanned_raw: u64,
    filtered: bool,
    total: Option<u64>,
    locale: &str,
) -> (SharedString, SharedString, Option<u64>) {
    let scanned = if filtered { scanned_raw.max(matched) } else { matched };
    let display_scanned = total
        .filter(|&n| n > 0)
        .map_or(scanned, |total_keys| scanned.min(total_keys));
    let matches_text = group_thousands(matched);
    let scanned_text = group_thousands(display_scanned);
    let pct = scan_progress_percent(scanned, total);
    let (label, tooltip): (SharedString, SharedString) = if filtered {
        match (pct, total) {
            (Some(percent), Some(total_keys)) if total_keys > 0 => (
                t!(
                    "key_tree.filtered_scan_percent",
                    matches = &matches_text,
                    percent = percent,
                    locale = locale
                )
                .to_string()
                .into(),
                t!(
                    "key_tree.filtered_scan_tooltip",
                    matches = &matches_text,
                    scanned = &scanned_text,
                    total = group_thousands(total_keys),
                    locale = locale
                )
                .to_string()
                .into(),
            ),
            _ => (
                t!(
                    "key_tree.filtered_scan_partial",
                    matches = &matches_text,
                    scanned = &scanned_text,
                    locale = locale
                )
                .to_string()
                .into(),
                t!(
                    "key_tree.filtered_scan_tooltip_unknown_total",
                    matches = &matches_text,
                    scanned = &scanned_text,
                    locale = locale
                )
                .to_string()
                .into(),
            ),
        }
    } else {
        match (pct, total) {
            (Some(percent), Some(total_keys)) if total_keys > 0 => (
                t!("key_tree.scanned_percent", percent = percent, locale = locale)
                    .to_string()
                    .into(),
                t!(
                    "key_tree.load_more_keys",
                    loaded = &scanned_text,
                    total = group_thousands(total_keys),
                    locale = locale
                )
                .to_string()
                .into(),
            ),
            _ => (
                t!("key_tree.scanned_partial", count = &scanned_text, locale = locale)
                    .to_string()
                    .into(),
                t!(
                    "key_tree.load_more_keys_unknown_total",
                    loaded = &scanned_text,
                    locale = locale
                )
                .to_string()
                .into(),
            ),
        }
    };
    (label, tooltip, pct)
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
        let has_live_keyword = self.is_live_filter_active(cx) && !self.keyword_state.read(cx).value().is_empty();
        let has_scan_context = self.state.last_scan.is_some() || !server_state.keys().is_empty();
        let scan_incomplete = !is_exact && has_scan_context && !server_state.scan_completed();
        let (text, description) = self.empty_status_copy(server_state, is_exact, scan_incomplete, has_live_keyword, cx);
        if text.is_empty() {
            return Some(h_flex().into_any_element());
        }

        let muted = cx.theme().muted_foreground;
        let has_active_filter = !query.keyword_str().is_empty()
            || has_live_keyword
            || query.type_filter().is_some()
            || (server_state.show_key_tree_ttl() && !matches!(self.state.selected_ttl_filter, TtlFilter::All))
            || self.state.selected_tag_filter.is_some()
            || query.regex_mode()
            || self.state.sort != KeySort::NameAsc;
        let (can_create, is_write_locked) = {
            let s = self.server_state.read(cx);
            (Capability::CreateKey.allowed(s.readonly()), s.is_write_locked())
        };

        let mut header = EmptyHeader::new()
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
            );
        if let Some(desc) = description {
            header = header.description(
                EmptyDescription::new().child(
                    Label::new(desc)
                        .text_xs()
                        .text_color(muted)
                        .text_center()
                        .whitespace_normal(),
                ),
            );
        }
        let mut empty = Empty::new().w_full().pt_5().px_2().header(header);
        let actions = self.empty_status_actions(
            is_exact,
            scan_incomplete,
            has_active_filter,
            can_create,
            is_write_locked,
            cx,
        );
        if !actions.is_empty() {
            empty = empty.content(
                EmptyContent::new().child(h_flex().w_full().flex_wrap().justify_center().gap_2().children(actions)),
            );
        }
        Some(empty.into_any_element())
    }

    fn empty_status_copy(
        &self,
        server_state: &ZedisServerState,
        is_exact: bool,
        scan_incomplete: bool,
        has_live_keyword: bool,
        cx: &App,
    ) -> (SharedString, Option<SharedString>) {
        if is_exact {
            return match server_state.value() {
                Some(value) if value.is_expired() => (i18n_key_tree(cx, "key_not_exists"), None),
                _ => (SharedString::default(), None),
            };
        }
        if scan_incomplete {
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
            let scanned = server_state.scanned_estimate();
            let desc = if scanned > 0 {
                match server_state.dbsize().filter(|&n| n > 0) {
                    Some(total_keys) => t!(
                        "key_tree.no_matches_yet_desc",
                        scanned = group_thousands(scanned.min(total_keys)),
                        total = group_thousands(total_keys),
                        locale = &locale
                    )
                    .to_string()
                    .into(),
                    None => t!(
                        "key_tree.no_matches_yet_desc_unknown",
                        scanned = group_thousands(scanned),
                        locale = &locale
                    )
                    .to_string()
                    .into(),
                }
            } else {
                i18n_key_tree(cx, "no_matches_yet_desc_start")
            };
            return (i18n_key_tree(cx, "no_matches_yet"), Some(desc));
        }
        if self.state.last_scan.is_some() || has_live_keyword {
            return (i18n_key_tree(cx, "no_keys_found"), None);
        }
        (SharedString::default(), None)
    }

    fn empty_status_actions(
        &self,
        is_exact: bool,
        scan_incomplete: bool,
        has_active_filter: bool,
        can_create: bool,
        is_write_locked: bool,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let mut actions = Vec::new();
        if scan_incomplete {
            actions.push(
                Button::new("key-tree-empty-load-more")
                    .primary()
                    .small()
                    .label(i18n_key_tree(cx, "scan_more"))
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
                        let server_has_keyword = !this.server_state.read(cx).keyword().is_empty();
                        if !this.keyword_state.read(cx).value().is_empty() {
                            this.keyword_state.update(cx, |s, cx| s.set_value("", window, cx));
                        }
                        this.clear_all_filters(cx);
                        if server_has_keyword {
                            this.handle_filter(false, cx);
                        }
                    }))
                    .into_any_element(),
            );
        } else if !is_exact && (can_create || is_write_locked) {
            actions.push(
                Button::new("key-tree-empty-new-key")
                    .outline()
                    .small()
                    .icon(IconName::Plus)
                    .label(i18n_shortcuts(cx, "new_key"))
                    .when(is_write_locked, |this| {
                        this.tooltip(i18n_common(cx, "unlock_to_continue"))
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.handle_add_key(window, cx);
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
    fn render_sticky_breadcrumb(
        &self,
        sticky: &[(usize, SharedString, usize)],
        sticky_uniform_type: Option<KeyType>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let separator = self.server_state.read(cx).key_separator().to_string();
        let sticky_tooltip: SharedString = sticky
            .iter()
            .map(|(_, label, _)| label.as_ref())
            .collect::<Vec<_>>()
            .join(separator.as_str())
            .into();
        let theme = cx.theme();
        let border_color = theme.border;
        let sticky_bg = theme.sidebar;
        let icon_color = theme.foreground.alpha(0.9);
        let label_color = theme.foreground;
        let muted = theme.muted_foreground;
        let hover_bg = theme.list_hover;
        let radius = theme.radius;
        let compact = cx
            .try_global::<ZedisGlobalStore>()
            .is_some_and(|store| store.read(cx).row_density() == RowDensity::Compact);

        let mut crumb = h_flex()
            .id("ktree-sticky-path")
            .absolute()
            .top_0()
            .left(px(4.))
            .right(px(4.))
            .when_else(compact, |this| this.pt_1p5().pb_1(), |this| this.pt_3().pb_2())
            .px_2()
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
        crumb.when_some(sticky_uniform_type, |this, ty| {
            this.child(div().flex_none().pr_2().child(KeyTypeBadge::new(ty).plain(true)))
        })
    }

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
        let scanning = self.server_state.read(cx).scanning();
        let muted = cx.theme().muted_foreground;
        let popover_bg = cx.theme().popover;
        let crumb =
            (!sticky.is_empty()).then(|| self.render_sticky_breadcrumb(&sticky, sticky_uniform_type, window, cx));

        div()
            .p_1()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .h_full()
            .relative()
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
            .children(crumb)
            .into_any_element()
    }

    fn build_query_mode_dropdown(
        &self,
        query: &KeyQuerySpec,
        server_id: &str,
        recent_scope: String,
        module_types: Vec<ModuleTypeId>,
        show_key_tree_ttl: bool,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let query_mode = query.query_mode();
        let regex_mode = query.regex_mode();
        let type_filter = query.type_filter();
        let ttl_filter = self.state.selected_ttl_filter;
        let sort = self.state.sort;
        let tag_filter_active = self.state.selected_tag_filter;
        let icon = if regex_mode {
            Icon::new(IconName::Regex)
        } else {
            match query_mode {
                QueryMode::All => Icon::new(IconName::Asterisk),
                QueryMode::Prefix => Icon::new(IconName::ChevronUp),
                QueryMode::Exact => Icon::new(IconName::Equal),
            }
        };
        let filter_menu = FilterMenu {
            server_state_clone: self.server_state.clone(),
            server_id_for_favorites: server_id.to_string().into(),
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
        Button::new("key-tree-query-mode-btn")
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
            })
    }

    fn sync_keyword_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder: SharedString = {
            let server_state = self.server_state.read(cx);
            let query = server_state.query_spec();
            let is_exact = query.effective_mode() == QueryMode::Exact;
            if server_state.scan_completed() && query.keyword_str().is_empty() && !is_exact {
                i18n_key_tree(cx, "filter_keys_placeholder")
            } else if !server_state.scan_completed() && !server_state.keys().is_empty() && !is_exact {
                i18n_key_tree(cx, "search_scan_placeholder")
            } else {
                i18n_common(cx, "keyword_placeholder")
            }
        };
        if self.state.last_keyword_placeholder != placeholder {
            self.state.last_keyword_placeholder = placeholder.clone();
            self.keyword_state.update(cx, |state, cx| {
                state.set_placeholder(placeholder, window, cx);
            });
        }
    }

    /// Render the search/filter input bar with query mode selector
    pub(super) fn render_keyword_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            scanning,
            readonly,
            is_write_locked,
            reason_key,
            server_id,
            recent_scope,
            query,
            module_types,
            show_key_tree_ttl,
        ) = {
            let server_state = self.server_state.read(cx);
            let server_id = server_state.server_id().to_string();
            let recent_scope = recent_keys_scope(server_id.as_str(), server_state.db());
            (
                server_state.scanning(),
                server_state.readonly(),
                server_state.is_write_locked(),
                server_state.readonly_reason_key(),
                server_id,
                recent_scope,
                server_state.query_spec().clone(),
                server_state.module_types_seen(),
                server_state.show_key_tree_ttl(),
            )
        };
        if server_id.as_str() != self.state.server_id.as_str() {
            self.state.server_id = server_id.clone().into();
            self.keyword_state.update(cx, |state, cx| {
                state.set_value(SharedString::default(), window, cx);
            });
        }
        self.sync_keyword_placeholder(window, cx);
        let regex_mode = query.regex_mode();
        let type_filter = query.type_filter();
        let query_mode_dropdown =
            self.build_query_mode_dropdown(&query, &server_id, recent_scope, module_types, show_key_tree_ttl, cx);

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
                this.handle_filter(true, cx);
            }));
        let keyword_input = Input::new(&self.keyword_state)
            .w_full()
            .flex_1()
            .min_w_0()
            .px_0()
            .prefix(query_mode_dropdown)
            .suffix(search_btn)
            .cleanable(true);

        let (multi_select_mode, selected_count) = {
            let delegate = self.key_tree_list_state.read(cx).delegate();
            (delegate.enabled_multiple_selection, delegate.selected_items.len())
        };
        let enabled_multiple_selection = multi_select_mode || selected_count > 0;
        let more_menu = TreeMoreMenu {
            readonly,
            is_write_locked,
            enabled_multiple_selection,
            refresh_interval_sec: self.state.refresh_interval_sec,
            flat_view: self.state.flat_view,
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
        let regex_error = query.regex_error().cloned();
        let danger = cx.theme().danger;
        let muted = cx.theme().muted_foreground;
        let show_db_select = self.db_select.read(cx).should_show(cx);
        let (client_scope_hint, enter_hint) = self.keyword_input_hints(same_keyword_in_flight, cx);
        let bar = h_flex()
            .flex_shrink_0()
            .px_1p5()
            .h(editor_key_bar_height(window.rem_size()) - px(1.))
            .items_center()
            .w_full()
            .gap_x_1()
            .when(show_db_select, |this| this.child(self.db_select.clone()))
            .child(keyword_input)
            .child(add_key_button(readonly, is_write_locked, reason_key, cx))
            .child(more_dropdown);

        v_flex()
            .flex_shrink_0()
            .w_full()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(bar)
            .when(enabled_multiple_selection, |this| {
                this.child(self.render_multi_select_bar(selected_count, readonly, is_write_locked, &server_id, cx))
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
            .children(client_scope_hint.map(|hint| {
                div()
                    .id("key-tree-client-filter-scope")
                    .test_support()
                    .w_full()
                    .px_2()
                    .pb_1()
                    .child(Label::new(hint).text_xs().text_color(muted).whitespace_normal())
            }))
            .children(enter_hint.map(|hint| {
                div()
                    .id("key-tree-unsubmitted-scan-hint")
                    .test_support()
                    .w_full()
                    .px_2()
                    .pb_1()
                    .child(Label::new(hint).text_xs().text_color(muted).whitespace_normal())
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

    fn keyword_input_hints(
        &self,
        same_keyword_in_flight: bool,
        cx: &App,
    ) -> (Option<SharedString>, Option<SharedString>) {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let (query, type_filter, show_key_tree_ttl, scan_completed, scan_blocked, loaded_keys_count) = {
            let server_state = self.server_state.read(cx);
            (
                server_state.query_spec().clone(),
                server_state.type_filter(),
                server_state.show_key_tree_ttl(),
                server_state.scan_completed(),
                server_state.command_block(ServerCommand::Scan).is_some(),
                server_state.keys().len(),
            )
        };
        let client_only_filter = (show_key_tree_ttl && !matches!(self.state.selected_ttl_filter, TtlFilter::All))
            || (type_filter.is_some() && query.scan_type_arg().is_none())
            || self.state.selected_tag_filter.is_some();
        let client_scope_hint = (client_only_filter
            && !scan_completed
            && !scan_blocked
            && (loaded_keys_count > 0 || self.state.last_scan.is_some()))
        .then(|| {
            t!(
                "key_tree.filtered_within_loaded",
                count = group_thousands(loaded_keys_count as u64),
                locale = &locale
            )
            .to_string()
            .into()
        });

        let draft_keyword = self.keyword_state.read(cx).value();
        let enter_hint = if !draft_keyword.is_empty()
            && draft_keyword.as_ref() != query.keyword_str()
            && !self.is_live_filter_active(cx)
            && !same_keyword_in_flight
        {
            let key = if query.with_keyword(draft_keyword.clone()).effective_mode() == QueryMode::Exact {
                "key_tree.press_enter_to_lookup"
            } else {
                "key_tree.press_enter_to_scan"
            };
            Some(
                t!(key, keyword = draft_keyword.as_ref(), locale = &locale)
                    .to_string()
                    .into(),
            )
        } else {
            None
        };
        (client_scope_hint, enter_hint)
    }

    /// Compact partial-scan progress strip anchored at the top of the key tree,
    /// replacing per-folder trailing `+` suffixes with a single scan indicator.
    fn render_scan_progress_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (matched, scanned_raw, filtered, total, scanning) = {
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
                server_state.scanned_estimate(),
                server_state.query_spec().is_filtered(),
                server_state.dbsize(),
                server_state.scanning(),
            )
        };
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let (label, tooltip, pct) = scan_progress_labels(matched, scanned_raw, filtered, total, &locale);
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
                        .test_support()
                        .min_w_0()
                        .overflow_hidden()
                        .child(Label::new(label).text_xs().text_color(muted).truncate())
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
        is_write_locked: bool,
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
            .when(
                has_picks && (Capability::DeleteKeys.allowed(readonly) || is_write_locked),
                |this| {
                    let tooltip = if is_write_locked {
                        i18n_common(cx, "unlock_to_continue")
                    } else {
                        i18n_common(cx, "delete")
                    };
                    this.child(
                        Button::new("key-tree-batch-delete")
                            .danger()
                            .xsmall()
                            .icon(IconName::Delete)
                            .tooltip(tooltip)
                            .on_click(cx.listener(|_this, _, window, cx| {
                                window.dispatch_action(Box::new(KeyTreeAction::DeleteMultipleKeys), cx);
                            })),
                    )
                },
            )
            .when(
                has_picks && (Capability::SetTtl.allowed(readonly) || is_write_locked),
                |this| {
                    let tooltip = if is_write_locked {
                        i18n_common(cx, "unlock_to_continue")
                    } else {
                        i18n_key_tree(cx, "set_ttl_tooltip")
                    };
                    this.child(
                        Button::new("key-tree-batch-ttl")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Clock3)
                            .tooltip(tooltip)
                            .on_click(cx.listener(|_this, _, window, cx| {
                                window.dispatch_action(Box::new(KeyTreeAction::SetTtlMultipleKeys), cx);
                            })),
                    )
                },
            )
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

/// New key, where the connection may write or can be temporarily unlocked.
fn add_key_button(
    readonly: bool,
    is_write_locked: bool,
    reason_key: &'static str,
    cx: &Context<ZedisKeyTree>,
) -> Button {
    let can_create = Capability::CreateKey.allowed(readonly);
    let disabled = !can_create && !is_write_locked;
    let tooltip: SharedString = if can_create {
        with_hot_key("new_key", &i18n_key_tree(cx, "add_key_tooltip")).into()
    } else if is_write_locked {
        i18n_common(cx, "unlock_to_continue")
    } else {
        i18n_common(cx, reason_key)
    };
    Button::new("key-tree-add-btn")
        .disabled(disabled)
        .tooltip(tooltip)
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
        KeyType::Unknown => key_type.as_str().into(),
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
mod tests;
