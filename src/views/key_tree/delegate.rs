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

//! `ListDelegate` for the virtualized key tree: row rendering (icon,
//! tag bar, TTL chip, inline delete) and the selection; the right-click
//! menu is `row_menu`'s.

use super::render::tag_color_label_key;
use super::row_menu::RowMenu;
use super::*;
use crate::helpers::{effective_key_tree_width, ttl_warning_color};
use crate::states::content_area_width;
use gpui::{AnyElement, DismissEvent, Div, rems};
use gpui_kit::TestSupportExt;

fn current_row_density(cx: &App) -> RowDensity {
    cx.try_global::<ZedisGlobalStore>()
        .map(|store| store.read(cx).row_density())
        .unwrap_or_default()
}

/// The selection checkbox of a key row, with the row's index.
const ROW_CHECKBOX_ID: &str = "ktree-check";
/// The child-count label of a folder row, with the row's index.
const FOLDER_COUNT_ID: &str = "ktree-folder-count";

/// The keys between two rows, in visual order. Folders and the synthetic
/// "Load more" row are skipped: a folder id is a prefix, and every batch op
/// reads a selected id as a key name. The two ends may come in either
/// order, and an out-of-range end is clamped.
fn keys_between(items: &[KeyTreeItem], a: usize, b: usize) -> Vec<SharedString> {
    if items.is_empty() {
        return Vec::new();
    }
    let last = items.len() - 1;
    let (from, to) = if a <= b { (a, b) } else { (b, a) };
    items[from.min(last)..=to.min(last)]
        .iter()
        .filter(|item| !item.is_folder && item.load_more.is_none())
        .map(|item| item.id.clone())
        .collect()
}

/// What a Shift-click selects: the picks that stood when the anchor was
/// set, plus the keys spanned now. Built from the *base* rather than from
/// the current selection, so clicking a nearer row shrinks the range
/// instead of only ever growing it, while picks made before the anchor
/// survive either way.
fn range_selection(
    base: &AHashSet<SharedString>,
    items: &[KeyTreeItem],
    anchor: usize,
    row: usize,
) -> AHashSet<SharedString> {
    let mut selection = base.clone();
    selection.extend(keys_between(items, anchor, row));
    selection
}

/// Drop the picks that name no key row of `items`.
fn retain_picks_with_rows(picks: &mut AHashSet<SharedString>, items: &[KeyTreeItem]) {
    if picks.is_empty() {
        return;
    }
    let rows: AHashSet<&SharedString> = items
        .iter()
        .filter(|item| !item.is_folder && item.load_more.is_none())
        .map(|item| &item.id)
        .collect();
    picks.retain(|id| rows.contains(id));
}

pub(super) struct KeyTreeDelegate {
    pub(super) items: Vec<KeyTreeItem>,
    pub(super) enabled_multiple_selection: bool,
    pub(super) selected_items: AHashSet<SharedString>,
    /// Row the last non-Shift selecting click landed on — one end of a
    /// Shift range. Reset whenever the selection is cleared, so a range
    /// never spans two unrelated trees.
    pub(super) range_anchor: Option<usize>,
    /// The selection as it stood when that anchor was set. A Shift-click
    /// rebuilds the selection as this **plus** the new range, so clicking
    /// a nearer row shrinks the range instead of only ever growing it, and
    /// picks made before the anchor survive either way.
    pub(super) range_base: AHashSet<SharedString>,
    pub(super) readonly: bool,
    /// Read in `render_item` to highlight the row whose key is the editor's
    /// active key. Keyed off the persistent `ZedisServerState::key()` instead
    /// of the list's transient selected index (reset on every tree rebuild —
    /// which made the highlight vanish a moment after selecting).
    pub(super) server_state: Entity<ZedisServerState>,
    /// The key or folder whose right-click menu is open, if one is. Its row
    /// offers no name tooltip meanwhile: the tooltip waits half a second
    /// after the pointer arrives, a right-click does not cancel it, and it
    /// opened over the menu's first item — Delete key…, which a report then
    /// said was not there (#226).
    pub(super) menu_row: Rc<RefCell<Option<SharedString>>>,
    /// Folder row currently selected in the tree via click or keyboard
    /// navigation. While set, the tree highlights this folder instead of
    /// the editor's open leaf key so `delete_key` targets the visible
    /// selection unambiguously.
    pub(super) selected_folder: Option<SharedString>,
}

impl KeyTreeDelegate {
    pub(super) fn is_multi_selecting(&self) -> bool {
        self.enabled_multiple_selection || !self.selected_items.is_empty()
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected_items.clear();
        self.range_base.clear();
        self.range_anchor = None;
        self.selected_folder = None;
    }

    pub(super) fn select_all_visible(&mut self) {
        let before = self.selected_items.len();
        for item in &self.items {
            if !item.is_folder && item.load_more.is_none() {
                self.selected_items.insert(item.id.clone());
            }
        }
        if self.selected_items.len() != before || !self.selected_items.is_empty() {
            self.selected_folder = None;
        }
        self.range_anchor = None;
        self.range_base = self.selected_items.clone();
    }

    /// Keep the picks that still have a row after a rebuild. They are key
    /// names, so an expand, a SCAN page or a refresh need not drop them; a
    /// key that went away (or sits in a folder now closed) does, since an
    /// action on the selection should only reach rows the user can see. The
    /// Shift anchor is a row index, which a rebuild moves, so it restarts.
    pub(super) fn retain_selection(&mut self) {
        retain_picks_with_rows(&mut self.selected_items, &self.items);
        self.range_base = self.selected_items.clone();
        self.range_anchor = None;
        if let Some(folder) = &self.selected_folder
            && !self.items.iter().any(|item| item.is_folder && &item.id == folder)
        {
            self.selected_folder = None;
        }
    }

    /// Pick or unpick one key and move the Shift anchor to its row, as a
    /// secondary-modifier click does. The row's checkbox hands it the state
    /// it was ticked to; a row click toggles.
    pub(super) fn set_pick(&mut self, id: SharedString, picked: bool, row: usize) {
        if picked {
            self.selected_items.insert(id);
            self.selected_folder = None;
        } else {
            self.selected_items.remove(&id);
        }
        self.range_anchor = Some(row);
        self.range_base = self.selected_items.clone();
    }

    pub(super) fn toggle_multiple_selection(&mut self, cx: &mut Context<ListState<Self>>) {
        // The entry reads as "multi-selecting", which a modifier click can
        // start without the mode ever being on. So when either is true,
        // clicking it means *stop*: drop the picks and leave the mode off.
        let active = self.enabled_multiple_selection || !self.selected_items.is_empty();
        self.enabled_multiple_selection = !active;
        self.clear_selection();
        cx.notify();
    }
}

impl ListDelegate for KeyTreeDelegate {
    type Item = ListItem;

    fn items_count(&self, _section: usize, _cx: &App) -> usize {
        self.items.len()
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item> {
        let entry = self.items.get(ix.row)?;
        let compact = current_row_density(cx) == RowDensity::Compact;
        if entry.load_more.is_some() {
            return Some(load_more_row(ix, entry, compact, cx));
        }
        let is_folder = entry.is_folder;
        let hide_type_badge = !is_folder && entry.hide_type_badge;
        let icon = (!hide_type_badge).then(|| row_icon(entry, compact, cx));

        let is_dark = cx.theme().is_dark();
        let is_scanning = entry.is_scanning;

        // Selection — highlight either the folder currently focused in the
        // tree or the editor's active leaf key, keyed off persistent state so
        // it survives tree rebuilds without showing two active rows at once.
        let is_selected_row = match &self.selected_folder {
            Some(folder) => is_folder && folder == &entry.id,
            None => !is_folder && self.server_state.read(cx).key().as_ref() == Some(&entry.id),
        };
        // Theme-neutral selection fill (`list_active`) so the active key reads
        // clearly on any theme without competing with tag bars; checked
        // multi-select rows use a softer accent wash distinct from `list_active`.
        let selected_row_bg = cx.theme().list_active;
        let checked_row_bg = cx.theme().primary.alpha(if is_dark { 0.14 } else { 0.09 });

        let show_ttl = self.server_state.read(cx).show_key_tree_ttl();
        let ttl_chip = ttl_chip(entry, show_ttl, cx);

        // Quiet hover wash (`list_hover`), always weaker than `selected_row_bg`.
        let hover_bg = cx.theme().list_hover;
        // The check column appears in the mode, and also whenever a
        // selection exists — modifier clicks can build one without it.
        let show_check_icon = (self.enabled_multiple_selection || !self.selected_items.is_empty()) && !is_folder;
        let selected = if show_check_icon && let Some(item) = self.items.get(ix.row) {
            let id = &item.id;
            self.selected_items.contains(id)
        } else {
            false
        };
        let row_surface = cx.theme().sidebar;
        let opaque_selected_bg = row_surface.blend(selected_row_bg);
        let opaque_hover_bg = if is_selected_row {
            opaque_selected_bg
        } else if selected {
            row_surface.blend(checked_row_bg).blend(hover_bg)
        } else {
            row_surface.blend(hover_bg)
        };
        let selected_items_count = self.selected_items.len();
        let readonly = self.readonly;
        let menu_row = self.menu_row.clone();
        let menu_open_here = menu_row.borrow().as_ref() == Some(&entry.id);
        let tree = cx.entity().downgrade();
        // Remove TTL is offered unless the key is known not to expire
        // (`-1`), or known to be gone (`-2`); with the TTL column off it is
        // not known, and offered.
        let may_expire = entry.ttl_secs.is_none_or(|secs| secs >= 0);
        // Pre-resolve the tag colour (the left-edge bar) before the ListItem
        // builder chain: theming reads can't borrow `cx` across the chain.
        // The note and a folder's tags are `row_name`'s.
        let tag_color = entry.tag.map(|c| theme_color_for_tag(c, cx));
        // Left bar: the key's tag colour, transparent when untagged (so the
        // row is the same width either way). The selected row is marked by
        // its fill alone — it used to take this bar over in the accent
        // colour, which hid the tag of the one key being looked at.
        let row_border = tag_color.unwrap_or(gpui::transparent_black());
        let del_id = entry.id.clone();
        // Inline delete only on leaf keys (folders use their context-menu
        // delete), only when writes are allowed, and never beside the
        // selection checkbox: the row-hover button is drawn over the row's
        // end, which is where the checkbox sits, so ticking a key opened
        // its delete confirmation (#196). The context menu still deletes.
        let show_inline_delete = !is_folder && !show_check_icon && Capability::DeleteKey.allowed(readonly);
        // When the row shows a TTL chip, scope the inline delete to that chip
        // slot (hover the chip to swap it for the delete) instead of revealing
        // on hover of the whole row. Rows without a chip fall back to row-hover.
        let has_ttl_chip = ttl_chip.is_some();
        let content_width = content_area_width(window, cx);
        let stored_width = cx.global::<ZedisGlobalStore>().read(cx).key_tree_width();
        let (pane_width, _, _) = effective_key_tree_width(stored_width, window.rem_size(), content_width);
        let max_label_cols = leaf_label_col_budget(LeafLabelLayout {
            pane_width_px: pane_width.as_f32(),
            rem_px: window.rem_size().as_f32(),
            depth: entry.depth,
            has_type_badge: !hide_type_badge,
            has_checkbox: show_check_icon,
            has_ttl: has_ttl_chip,
            compact,
        });
        let delete_tooltip = i18n_key_tree(cx, "delete_key_tooltip");
        let guide_color = cx.theme().muted_foreground.alpha(0.5);
        let guides = depth_guides(entry.depth, guide_color, compact);
        let row_menu = RowMenu {
            id: entry.id.clone(),
            is_folder,
            selected,
            selected_items_count,
            readonly,
            may_expire,
        };
        Some(
            ListItem::new(ix)
                .font_family(get_mono_font_family())
                .w_full()
                // Padding/background/hover live on the content div below so the
                // hover fill is full-bleed and high-contrast; zero ListItem's
                // own padding here.
                .py_0()
                .px_0()
                .when_else(compact, |this| this.mb_0().text_xs(), |this| this.mb_1().text_sm())
                .child(
                    div()
                        // Hover group so the inline delete button (below)
                        // can reveal itself only while this row is hovered.
                        .group("ktree-row")
                        // Positioning context for the absolute dashed guides.
                        .relative()
                        .w_full()
                        .when_else(compact, |this| this.py_0p5(), |this| this.py_1p5())
                        .px_2()
                        .pl(px(TREE_INDENT_BASE) * entry.depth + px(TREE_INDENT_OFFSET))
                        // Extra right padding so the floating scrollbar (16px
                        // track) doesn't cover folder counts, TTL chips, or the
                        // inline delete button.
                        .pr(px(ROW_RIGHT_PADDING_PX))
                        // 3px left bar carries the tag colour; transparent when
                        // untagged, so the row never shifts.
                        .border_l_3()
                        .border_color(row_border)
                        // Checked rows get a subtle tint; the active row's fill
                        // overrides it, and hover stays quieter than selection.
                        .when(selected && !is_selected_row, |this| this.bg(checked_row_bg))
                        .when(is_selected_row, |this| this.bg(opaque_selected_bg))
                        .when(!is_selected_row, |this| this.hover(|s| s.bg(opaque_hover_bg)))
                        .children(guides)
                        .context_menu(move |menu, _window, cx| {
                            // This row's tooltip is withheld until the menu
                            // is dismissed (`menu_row`).
                            menu_row.replace(Some(row_menu.id.clone()));
                            let _ = tree.update(cx, |_, cx| cx.notify());
                            let open = menu_row.clone();
                            let tree = tree.clone();
                            cx.subscribe_self(move |_, _: &DismissEvent, cx| {
                                open.borrow_mut().take();
                                let _ = tree.update(cx, |_, cx| cx.notify());
                            })
                            .detach();
                            row_menu.build(menu, cx)
                        })
                        .child(
                            div()
                                .h_flex()
                                .gap_2()
                                .flex_1()
                                .min_w_0()
                                // Positioning context for the absolute, hover-only
                                // delete button below (out of flow → reserves no
                                // width). The TTL chip hides on hover so the button
                                // takes its spot without overlapping it.
                                .relative()
                                .children(icon)
                                .child(row_name(ix, entry, menu_open_here, max_label_cols, compact, cx))
                                // A checkbox of its own, not a picture of one: it
                                // picks the key whether or not the mode is on (a
                                // selection made with modifier clicks shows it
                                // too, where the row's plain click opens the key),
                                // and the row's click does not also run.
                                .when(show_check_icon, |this| {
                                    let pick_id = entry.id.clone();
                                    let row = ix.row;
                                    this.child(
                                        Checkbox::new((ROW_CHECKBOX_ID, ix.row))
                                            .when(compact, |this| this.small())
                                            .checked(selected)
                                            .tab_stop(false)
                                            .flex_none()
                                            .on_click(cx.listener(move |state, picked: &bool, _, cx| {
                                                cx.stop_propagation();
                                                state.delegate_mut().set_pick(pick_id.clone(), *picked, row);
                                                cx.notify();
                                            })),
                                    )
                                })
                                .when_some(ttl_chip, |this, (chip_label, chip_color)| {
                                    this.child(ttl_slot(
                                        ix.row,
                                        chip_label,
                                        chip_color,
                                        show_inline_delete,
                                        &del_id,
                                        &delete_tooltip,
                                    ))
                                })
                                .when(is_folder && is_scanning, |this| {
                                    // Inline spinner while this folder's lazy
                                    // prefix-scan is still in flight.
                                    this.child(Spinner::new().small().color(cx.theme().muted_foreground))
                                })
                                .when_some(entry.uniform_leaf_type, |this, uniform_type| {
                                    this.child(KeyTypeBadge::new(uniform_type).plain(true))
                                })
                                .when(entry.is_folder, |this| {
                                    this.child(folder_count(ix, entry, menu_open_here, cx))
                                })
                                .when(show_inline_delete && !has_ttl_chip, |this| {
                                    this.child(row_hover_delete(
                                        ix.row,
                                        del_id.clone(),
                                        delete_tooltip.clone(),
                                        opaque_hover_bg,
                                    ))
                                }),
                        ),
                ),
        )
    }

    /// Selection is state, not a mode: Shift and the platform's secondary
    /// modifier always work on it, because neither collides with a plain
    /// click, whose job here is to *open* the key. The mode only decides
    /// whether a plain click selects too — the touch-style path, kept for
    /// picking many rows without holding a key down.
    fn set_selected_index(&mut self, ix: Option<IndexPath>, window: &mut Window, _cx: &mut Context<ListState<Self>>) {
        let Some(ix) = ix else {
            return;
        };
        let Some(item) = self.items.get(ix.row) else {
            return;
        };
        // Neither gesture means anything on a folder or a "Load more" row.
        let selectable = !item.is_folder && item.load_more.is_none();
        let modifiers = window.modifiers();

        if modifiers.shift
            && let Some(anchor) = self.range_anchor
            && anchor < self.items.len()
        {
            // The base plus the new range, not the old selection plus it:
            // that is what lets a nearer second click shrink the range.
            self.selected_items = range_selection(&self.range_base, &self.items, anchor, ix.row);
            if !self.selected_items.is_empty() {
                self.selected_folder = None;
            }
            return;
        }
        if !selectable {
            return;
        }
        // `secondary` is Cmd on macOS, Ctrl elsewhere.
        if !modifiers.secondary(_cx) && !self.enabled_multiple_selection {
            // A plain click in normal mode opens the key; the anchor still
            // follows it, so a Shift-click right after works from where the
            // user is looking.
            self.range_anchor = Some(ix.row);
            self.range_base = self.selected_items.clone();
            return;
        }
        let id = item.id.clone();
        let picked = !self.selected_items.contains(&id);
        self.set_pick(id, picked, ix.row);
    }
}

/// Synthetic "Load more" row for an incomplete folder or root scan — a simple
/// clickable line indented to the target level. The list's Select event routes
/// the click to `load_more` (see `select_item_by_index`).
fn load_more_row(ix: IndexPath, entry: &KeyTreeItem, compact: bool, cx: &App) -> ListItem {
    let muted = cx.theme().muted_foreground;
    let loaded_count = entry.children_count;
    let label = entry.label.clone();
    ListItem::new(ix)
        .w_full()
        .when_else(
            compact,
            |this| this.py_0p5().mb_0().text_xs(),
            |this| this.py_1p5().text_sm(),
        )
        .pl_2()
        .pr(px(ROW_RIGHT_PADDING_PX))
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .items_center()
                // Indent to the folder's child level (same formula as
                // normal rows) so the row visually belongs to its
                // folder — centering it made nested folders' stacked
                // "Load more" rows indistinguishable.
                .pl(px(TREE_INDENT_BASE) * entry.depth + px(TREE_INDENT_OFFSET))
                // Same as kv-table headers: body foreground + bold mono
                // (no primary accent). System UI fonts often don't
                // paint BOLD without a real family face.
                .child(
                    Icon::new(IconName::ChevronsDown)
                        .when(compact, |this| this.small())
                        .text_color(cx.theme().foreground),
                )
                .child(
                    Label::new(label)
                        .when_else(compact, |this| this.text_xs(), |this| this.text_sm())
                        .font_family(get_mono_font_family())
                        .font_weight(FontWeight::BOLD)
                        .text_ellipsis(),
                )
                // Loaded-so-far count at the right edge, mirroring the
                // folder rows' count column (bare number, no wording).
                .when(loaded_count > 0, |this| {
                    this.child(div().flex_1()).child(
                        Label::new(group_thousands(loaded_count as u64))
                            .when_else(compact, |this| this.text_xs(), |this| this.text_sm())
                            .text_color(muted),
                    )
                }),
        )
}

/// A key's type label, or a folder's icon, open or closed.
fn row_icon(entry: &KeyTreeItem, compact: bool, cx: &App) -> AnyElement {
    // Folder icons use a calm neutral instead of a loud yellow — the folder
    // name (brighter) already carries the emphasis and the design keeps the
    // tree quiet.
    let folder_icon_color = cx.theme().foreground.alpha(0.7);
    if !entry.is_folder {
        // Key item: plain type label in a fixed-width column so the key
        // names line up regardless of type (design). The left margin opens
        // a gap between the folder guide line and the type label without
        // touching the per-level indent or the type→name spacing.
        div()
            .flex_none()
            .ml_2()
            .w(rems(TYPE_BADGE_COL_REMS))
            .overflow_hidden()
            .child(KeyTypeBadge::new(entry.key_type).plain(true))
            .into_any_element()
    } else if entry.expanded {
        // Expanded folder: open icon, one brightness step up (paired with
        // the brighter label below) so open folders are scannable among
        // collapsed siblings without adding a chevron column.
        Icon::new(IconName::FolderOpen)
            .when(compact, |this| this.small())
            .text_color(cx.theme().foreground.alpha(0.9))
            .into_any_element()
    } else {
        // Collapsed folder: Show closed folder icon
        Icon::new(IconName::Folder)
            .when(compact, |this| this.small())
            .text_color(folder_icon_color)
            .into_any_element()
    }
}

/// TTL text — rendered on a leaf row whose key expires. `< 1h` ⇒ warm
/// amber accent, anything calmer ⇒ muted gray. A key without a TTL
/// (`-1`) gets nothing: it used to get "∞", which put the same mark on
/// every row of most databases and buried the few keys that do expire.
/// Missing (`-2`, race between SCAN and TTL) renders nothing either.
/// Gated by the user setting; when off the SCAN loop also skipped the
/// TTL command (see `RedisClient::scan`).
fn ttl_chip(entry: &KeyTreeItem, show_ttl: bool, cx: &App) -> Option<(SharedString, Hsla)> {
    let is_folder = entry.is_folder;
    if is_folder || !show_ttl {
        None
    } else {
        entry.ttl_secs.and_then(|secs| {
            // `ttl_chip_kind` is the "render a chip?" gate (None ⇒ the -2
            // SCAN/TTL race, `Perm` ⇒ no expiry: no chip for either); the
            // colour below is keyed off the raw seconds so the warning
            // window is exactly "< 1h".
            if matches!(ttl_chip_kind(secs)?, TtlChipKind::Perm) {
                return None;
            }
            let label = format_ttl_chip(secs)?;
            // Three-tier TTL colour (design): seconds left (< 1m) ⇒ red
            // (about to vanish), minutes left (< 1h) ⇒ warm amber,
            // anything calmer (≥ 1h) ⇒ muted.
            let color = if (0..60).contains(&secs) {
                cx.theme().red
            } else if (60..3600).contains(&secs) {
                ttl_warning_color(cx.theme().is_dark())
            } else {
                cx.theme().muted_foreground
            };
            Some((label.into(), color))
        })
    }
}

/// Dashed tree connectors: one vertical guide per ancestor level so the
/// children under an expanded folder read as a connected group. Each
/// segment bridges the row's bottom gap (`-4px` in Comfortable, `0px` in
/// Compact) to meet the row below into a continuous dashed line. Top-level
/// rows (depth 0) have none.
fn depth_guides(depth: usize, guide_color: Hsla, compact: bool) -> Vec<AnyElement> {
    (1..=depth)
        .map(|level| {
            div()
                .absolute()
                .top_0()
                .when_else(compact, |this| this.bottom_0(), |this| this.bottom(px(-4.)))
                // Centered on the ancestor folder's icon (one indent level
                // left of the child content) so the line drops from the
                // folder; the wider TREE_INDENT_BASE leaves the gap before
                // the child's type label.
                .left(px((level - 1) as f32 * TREE_INDENT_BASE + TREE_INDENT_OFFSET + 8.0))
                .w_0()
                .border_l_1()
                .border_dashed()
                .border_color(guide_color)
                .into_any_element()
        })
        .collect()
}

use crate::helpers::{char_display_width, display_width};

const MIDDLE_TRUNCATE_MIN_COLS: usize = 8;
const MIDDLE_TRUNCATE_MAX_COLS: usize = 64;
const ROW_RIGHT_PADDING_PX: f32 = 12.0;

struct LeafLabelLayout {
    pane_width_px: f32,
    rem_px: f32,
    depth: usize,
    has_type_badge: bool,
    has_checkbox: bool,
    has_ttl: bool,
    compact: bool,
}

/// Estimate how many monospace ASCII columns fit in a leaf row's label slot
/// so middle truncation adapts to pane width, UI rem size, nesting depth, and
/// trailing badges without colliding with trailing `.text_ellipsis()`.
fn leaf_label_col_budget(layout: LeafLabelLayout) -> usize {
    let rem = layout.rem_px.max(10.0);
    let indent_px = layout.depth as f32 * TREE_INDENT_BASE + TREE_INDENT_OFFSET + 3.0;
    let outer_and_pad = 0.5 * rem + ROW_RIGHT_PADDING_PX;
    let icon_and_gap = if layout.has_type_badge {
        (TYPE_BADGE_COL_REMS + 1.0) * rem
    } else {
        0.5 * rem
    };
    let trailing = if layout.has_checkbox { 1.5 * rem } else { 0.0 } + if layout.has_ttl { 3.2 * rem } else { 0.0 };
    let avail = (layout.pane_width_px - indent_px - outer_and_pad - icon_and_gap - trailing).max(0.0);
    let char_px = if layout.compact { 0.45 * rem } else { 0.53 * rem };
    let cols = (avail / char_px).floor() as usize;
    cols.clamp(MIDDLE_TRUNCATE_MIN_COLS, MIDDLE_TRUNCATE_MAX_COLS)
}

/// Shorten very long leaf labels with a middle ellipsis so the distinguishing
/// suffix remains readable in flat view and collapsed deep segments.
fn middle_truncate_label(label: &str, max_cols: usize) -> SharedString {
    if display_width(label) <= max_cols || max_cols < MIDDLE_TRUNCATE_MIN_COLS {
        return label.to_string().into();
    }
    let usable = max_cols.saturating_sub(1);
    let head_budget = usable / 2;
    let tail_budget = usable - head_budget;

    let mut head = String::new();
    let mut head_used = 0;
    for ch in label.chars() {
        let w = char_display_width(ch);
        if head_used + w > head_budget {
            break;
        }
        head.push(ch);
        head_used += w;
    }

    let mut tail_rev = Vec::new();
    let mut tail_used = 0;
    for ch in label.chars().rev() {
        let w = char_display_width(ch);
        if tail_used + w > tail_budget {
            break;
        }
        tail_rev.push(ch);
        tail_used += w;
    }
    let tail: String = tail_rev.into_iter().rev().collect();
    format!("{head}…{tail}").into()
}

/// A row's name — the last segment of its key or prefix — with the whole
/// path in its tooltip, under it a key's note or a folder's tags; no
/// tooltip while the row's menu is open.
fn row_name(
    ix: IndexPath,
    entry: &KeyTreeItem,
    menu_open_here: bool,
    max_label_cols: usize,
    compact: bool,
    cx: &App,
) -> impl IntoElement {
    let is_folder = entry.is_folder;
    // Folders sit one brightness step below leaves; an *expanded* folder
    // steps back up to full foreground (with its open icon, see above) so
    // "which folders are open" reads at a glance.
    let label_color = if is_folder && !entry.expanded {
        cx.theme().foreground.alpha(0.85)
    } else {
        cx.theme().foreground
    };
    let display_label = if !is_folder && display_width(entry.label.as_ref()) > max_label_cols {
        middle_truncate_label(entry.label.as_ref(), max_label_cols)
    } else {
        entry.label.clone()
    };
    // Row label — built up front so the builder chain below just drops it
    // in. No weight change on selection (a font-weight swap re-rasterizes
    // the glyphs and reads as a flicker); the fill marks it.
    // `whitespace_nowrap` is what makes `text_ellipsis` actually truncate:
    // without it a long folder name wraps to a second line instead
    // (same pairing as the editor-header key name).
    let row_label = Label::new(display_label)
        .when_else(compact, |this| this.text_xs(), |this| this.text_sm())
        .text_color(label_color)
        .text_ellipsis()
        .whitespace_nowrap();
    let note = entry.note.clone();
    let has_note = !note.is_empty();
    // A folder's tags as the tooltip lists them ("Red 3 · Blue 1"),
    // worded in the language chosen now.
    let folder_tags = (is_folder && !entry.folder_tag_counts.is_empty()).then(|| {
        let tags = entry
            .folder_tag_counts
            .iter()
            .map(|&(color, count)| format!("{} {count}", i18n_key_tag(cx, tag_color_label_key(color))))
            .collect::<Vec<_>>()
            .join(" · ");
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let line = if entry.tag_mixed {
            t!("key_tree.folder_tags_mixed", tags = tags, locale = locale)
        } else {
            t!("key_tree.folder_tags", tags = tags, locale = locale)
        };
        line.to_string()
    });
    div()
        .id(("ktree-label", ix.row))
        .flex_1()
        .min_w_0()
        .when(!is_folder && entry.hide_type_badge, |this| this.ml_2())
        // Hover tooltip: full key / prefix path
        // (visible label is last segment only),
        // plus leaf note or folder tag aggregate —
        // none while the row's menu is open.
        .when(!menu_open_here, |this| {
            this.tooltip({
                let text: SharedString = if has_note {
                    format!("{}\n{}", entry.id, note).into()
                } else if let Some(tags) = &folder_tags {
                    format!("{}\n{tags}", entry.id).into()
                } else {
                    entry.id.clone()
                };
                move |window, cx| Tooltip::new(text.clone()).build(window, cx)
            })
        })
        .child(row_label)
}

/// Localized explanation for a partial-scan folder count (`"40+"`), withheld
/// while the row's context menu is open so the tooltip never overlaps it.
fn incomplete_folder_count_tooltip(
    entry: &KeyTreeItem,
    grouped_count: &str,
    menu_open_here: bool,
    cx: &App,
) -> Option<SharedString> {
    (entry.is_folder && entry.is_incomplete_folder && !menu_open_here).then(|| {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        t!(
            "key_tree.incomplete_folder_count_tooltip",
            count = grouped_count,
            locale = locale
        )
        .to_string()
        .into()
    })
}

/// A folder's child count at the row's trailing edge, kept visually quiet
/// (small mono tabular text, softer alpha when partial) without trailing `+`
/// clutter while keeping the incomplete-scan hover explanation.
fn folder_count(ix: IndexPath, entry: &KeyTreeItem, menu_open_here: bool, cx: &App) -> impl IntoElement {
    let grouped_count = group_thousands(entry.children_count as u64);
    let tooltip_text = incomplete_folder_count_tooltip(entry, &grouped_count, menu_open_here, cx);
    let alpha = if entry.is_incomplete_folder { 0.55 } else { 0.75 };
    div()
        .id((FOLDER_COUNT_ID, ix.row))
        .test_support()
        .flex_none()
        .when_some(tooltip_text, |this, text| {
            this.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
        })
        .child(
            Label::new(grouped_count)
                .text_xs()
                .font_family(get_mono_font_family())
                .text_color(cx.theme().muted_foreground.opacity(alpha)),
        )
}

/// A key's TTL, right-aligned; with the inline delete, the delete takes
/// its place while the TTL — not the whole row — is hovered, so the TTL
/// stays readable with the pointer elsewhere on the row.
fn ttl_slot(
    row: usize,
    chip_label: SharedString,
    chip_color: Hsla,
    show_inline_delete: bool,
    del_id: &SharedString,
    delete_tooltip: &SharedString,
) -> Div {
    div()
        // Hover scope limited to this chip slot
        // (its own group): hovering the chip — not
        // the whole row — swaps it for the delete
        // button, so the TTL stays visible when
        // hovering elsewhere on the row.
        .group("ktree-ttl")
        .relative()
        .flex_none()
        .child(
            div()
                .when(show_inline_delete, |this| {
                    this.group_hover("ktree-ttl", |s| s.invisible())
                })
                .child(
                    // Plain TTL text (no chip chrome) —
                    // calm and right-aligned, matching
                    // the design.
                    // One line whatever it
                    // says: a label that wraps
                    // makes the row two lines
                    // tall (#190).
                    Label::new(chip_label)
                        .text_size(rems(0.6875))
                        .w(rems(2.25))
                        .whitespace_nowrap()
                        .text_right()
                        .text_color(chip_color)
                        .flex_none(),
                ),
        )
        .when(show_inline_delete, |this| {
            let del_id = del_id.clone();
            let tooltip = delete_tooltip.clone();
            this.child(
                div()
                    .absolute()
                    .inset_0()
                    .pl_1()
                    .flex()
                    .items_center()
                    // Right-align so the small X hugs the
                    // right edge of the (wider) TTL slot
                    // instead of floating centred with a
                    // big gap to its right.
                    .justify_end()
                    .invisible()
                    .group_hover("ktree-ttl", |s| s.visible())
                    .child(inline_delete_button(row, del_id, tooltip)),
            )
        })
}

/// Row-hover inline delete — used only when the row has
/// no TTL chip (chip rows scope the delete to the chip
/// slot above). Absolutely positioned (out of flow → no
/// reserved width); dispatches the same `DeleteKey`
/// action as the context menu (confirm + PROD escalation).
fn row_hover_delete(row: usize, del_id: SharedString, tooltip: SharedString, opaque_hover_bg: Hsla) -> Div {
    div()
        .absolute()
        .right_0()
        .top_0()
        .bottom_0()
        .w(px(INLINE_DELETE_WIDTH))
        .bg(opaque_hover_bg)
        .pl_1()
        .flex()
        .items_center()
        // Right-align the X to the slot's right edge so it
        // doesn't sit centred with a big gap to its right.
        .justify_end()
        .invisible()
        .group_hover("ktree-row", |s| s.visible())
        .child(inline_delete_button(row, del_id, tooltip))
}

/// A key row's inline delete: the menu's `DeleteKey`, with its
/// confirmation and production escalation.
fn inline_delete_button(row: usize, del_id: SharedString, tooltip: SharedString) -> Button {
    Button::new(("ktree-del", row))
        .ghost()
        .xsmall()
        .icon(IconName::X)
        .tooltip(tooltip)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            window.dispatch_action(Box::new(KeyTreeAction::DeleteKey(del_id.clone())), cx);
        })
}

#[cfg(test)]
mod tests;
