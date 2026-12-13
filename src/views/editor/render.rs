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

//! Editor body dispatch: per-type sub-editor selection plus the
//! inline load-error / value-too-large / no-key panels and the root
//! `Render` impl. Split out of `editor.rs`.

use super::*;
use crate::connection::Capability;
use crate::helpers::{has_file_dialogs, value_write_limit};
use crate::views::{open_zmpop_dialog, past_write_limit};
use gpui::{TextAlign, rems};
use rust_i18n::t;

/// The no-key screen's shortcut list, by hot key id — only actions that work
/// with nothing selected (key-bound ones like save / TTL / rename / delete
/// would be misleading there), find/browse on the left, act on the right.
/// Each id is also its description key in the `shortcuts.` section, as in
/// the ⌘/ overlay. A shortcut that does not work here drops out through
/// [`hot_key_label`]: in the browser, ⌘N (a browser window).
pub(super) const FIND_HINTS: [&str; 4] = ["search", "command_palette", "recent_keys", "multi_search"];
pub(super) const ACT_HINTS: [&str; 4] = ["new_key", "reload_keys", "terminal", "keyboard_shortcuts"];
/// The empty editor's *New key* button.
pub(super) const EMPTY_NEW_KEY_ID: &str = "empty-new-key";

/// Above this a "load anyway" is warned about in plainer words: the wait is
/// seconds, not a blink, and the memory is the larger cost.
const SLOW_LOAD_SIZE: u64 = 16_000_000;

impl ZedisEditor {
    /// Render the appropriate editor based on the key type
    /// Inline error panel shown when a value load failed (the key stays
    /// selected). Offers a Retry that re-fetches the current key.
    pub(super) fn render_load_error(&mut self, message: SharedString, cx: &mut Context<Self>) -> impl IntoElement {
        let title = i18n_editor(cx, "value_load_failed");
        let retry = i18n_editor(cx, "retry");
        let danger = cx.theme().danger;
        let muted = cx.theme().muted_foreground;
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
            .child(Label::new(title).font_semibold().text_color(danger))
            .child(
                Label::new(message)
                    .text_sm()
                    .text_color(muted)
                    .text_center()
                    .whitespace_normal()
                    .max_w(rems(32.5)),
            )
            .child(
                Button::new("value-reload-retry")
                    .outline()
                    .label(retry)
                    .on_click(cx.listener(|this, _, _window, cx| {
                        let key = this.server_state.read(cx).key();
                        if let Some(key) = key {
                            this.server_state.update(cx, |state, cx| state.reload_value(key, cx));
                        }
                    })),
            )
    }

    /// The card for a key type Zedis has no viewer for: what the server
    /// calls it, which modules it runs, and the value as its DUMP bytes when
    /// they were fetched — else why not (size unknown, above the DUMP cap,
    /// DUMP unavailable). Type-agnostic actions in the toolbar (rename, TTL,
    /// delete, copy to another server) work as for any key.
    pub(super) fn render_module_value(
        &mut self,
        id: ModuleTypeId,
        size: u64,
        has_dump: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let title: SharedString = t!("editor.module_no_viewer", type_name = id.name(), locale = &locale)
            .to_string()
            .into();
        let modules = self.server_state.read(cx).nodes_description().modules.clone();
        let loaded: Option<SharedString> = (!modules.is_empty()).then(|| {
            t!("editor.module_loaded_modules", modules = modules, locale = &locale)
                .to_string()
                .into()
        });
        let dump_usable = self.server_state.read(cx).can(Capability::ExportKeys);
        let why_not: Option<SharedString> = if has_dump {
            None
        } else if size == 0 {
            Some(i18n_editor(cx, "module_size_unknown"))
        } else if size > MAX_MODULE_DUMP_BYTES {
            Some(
                t!(
                    "editor.module_too_large",
                    size = format_size(size, DECIMAL),
                    limit = format_size(MAX_MODULE_DUMP_BYTES, DECIMAL),
                    locale = &locale
                )
                .to_string()
                .into(),
            )
        } else if !dump_usable {
            Some(i18n_editor(cx, "module_dump_unavailable"))
        } else {
            None
        };
        let muted = cx.theme().muted_foreground;
        let hint = i18n_editor(cx, "module_hint");
        let open_terminal = i18n_editor(cx, "module_open_terminal");
        let mut card = v_flex()
            .size_full()
            .gap_2()
            .p_4()
            .child(Label::new(title))
            .when_some(loaded, |this, text| {
                this.child(Label::new(text).text_sm().text_color(muted))
            })
            .child(Label::new(hint).text_sm().text_color(muted))
            .child(
                div().child(
                    Button::new("module-open-terminal")
                        .outline()
                        .label(open_terminal)
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.server_state.update(cx, |state, cx| state.toggle_terminal(cx));
                        })),
                ),
            );
        if has_dump {
            let editor = self
                .bytes_editor
                .get_or_insert_with(|| {
                    debug!("Creating new bytes editor for a module value");
                    cx.new(|cx| ZedisBytesEditor::new(self.server_state.clone(), window, cx))
                })
                .clone();
            card = card.child(v_flex().flex_1().min_h_0().w_full().child(editor));
        } else if let Some(text) = why_not {
            card = card.child(Label::new(text).text_sm().text_color(muted));
        }
        card
    }

    /// Shown when a newly selected key is still loading after the 300ms delay.
    pub(super) fn render_value_loading(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .p_5()
            .child(ZedisSkeletonLoading::new().text(i18n_common(cx, "loading")))
    }

    /// Shown while a value is loaded past the size gate: a spinner, the
    /// size on its way, and Cancel — back to the panel the load came from.
    pub(super) fn render_large_load(&mut self, size: u64, cx: &mut Context<Self>) -> impl IntoElement {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let message: SharedString = t!(
            "editor.loading_value",
            size = format_size(size, DECIMAL),
            locale = locale
        )
        .to_string()
        .into();
        let muted = cx.theme().muted_foreground;
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_4()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Spinner::new().color(muted))
                    .child(Label::new(message).text_color(muted)),
            )
            .child(
                Button::new("value-load-cancel")
                    .outline()
                    .label(i18n_common(cx, "cancel"))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.server_state.update(cx, |state, cx| state.cancel_large_load(cx));
                    })),
            )
    }

    /// Inline panel shown when the oversized-value gate skipped the load:
    /// the probed size, the cap it exceeded, and an explicit bypass load.
    pub(super) fn render_value_too_large(&mut self, size: u64, cx: &mut Context<Self>) -> impl IntoElement {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let title = i18n_editor(cx, "value_too_large");
        // A module value is fetched with DUMP, which stalls the *server*,
        // not just this UI — say so before the bypass.
        let is_module = self
            .server_state
            .read(cx)
            .value()
            .is_some_and(|v| matches!(v.key_type(), KeyType::Module(_)));
        // Past `SLOW_LOAD_SIZE` "may briefly freeze" undersells it: a 22 MB
        // string is a couple of seconds and some twenty times its size in
        // memory, even shown unwrapped (`SOFT_WRAP_MAX_BYTES`).
        let message_key = if is_module {
            "editor.module_value_too_large_message"
        } else if size > SLOW_LOAD_SIZE {
            "editor.value_very_large_message"
        } else {
            "editor.value_too_large_message"
        };
        let message: SharedString = t!(
            message_key,
            size = format_size(size, DECIMAL),
            limit = format_size(MAX_INLINE_VALUE_SIZE, DECIMAL),
            locale = locale
        )
        .to_string()
        .into();
        // A String can be read in part, so it also offers its first bytes —
        // usually enough to tell what the value is without the whole load.
        let preview: Option<SharedString> = self
            .server_state
            .read(cx)
            .value()
            .is_some_and(|v| v.key_type() == KeyType::String)
            .then(|| {
                t!(
                    "editor.preview_value",
                    size = format_size(VALUE_PREVIEW_BYTES as u64, DECIMAL),
                    locale = locale
                )
                .to_string()
                .into()
            });
        let load_anyway = i18n_editor(cx, "load_anyway");
        let muted = cx.theme().muted_foreground;
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
            .child(Label::new(title))
            .child(Label::new(message).text_sm().text_color(muted))
            .child(
                h_flex()
                    .gap_2()
                    .when_some(preview, |this, label| {
                        this.child(
                            Button::new("value-preview")
                                .primary()
                                .label(label)
                                .on_click(cx.listener(|this, _, _window, cx| {
                                    let key = this.server_state.read(cx).key();
                                    if let Some(key) = key {
                                        this.server_state
                                            .update(cx, |state, cx| state.load_value_preview(key, cx));
                                    }
                                })),
                        )
                    })
                    .child(
                        Button::new("value-load-anyway")
                            .outline()
                            .label(load_anyway)
                            .on_click(cx.listener(|this, _, _window, cx| {
                                let key = this.server_state.read(cx).key();
                                if let Some(key) = key {
                                    this.server_state
                                        .update(cx, |state, cx| state.load_value_ignore_size_limit(key, cx));
                                }
                            })),
                    ),
            )
    }

    /// The strip above a preview: how much of the value is shown, chunk
    /// pagination (`GETRANGE`), that it is read-only, and the way to load the
    /// whole value.
    fn render_preview_banner(&self, total: u64, cx: &mut Context<Self>) -> impl IntoElement {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let (offset, shown, busy) = {
            let state = self.server_state.read(cx);
            let val = state.value();
            let offset = val.map_or(0, |v| v.preview_offset());
            let shown = val.and_then(|v| v.bytes_value()).map_or(0, |b| b.bytes.len() as u64);
            let busy = val.is_some_and(|v| v.is_busy());
            (offset, shown, busy)
        };
        let step = VALUE_PREVIEW_BYTES as u64;
        let end_byte = offset.saturating_add(shown).min(total);
        let message: SharedString = if offset == 0 {
            t!(
                "editor.value_preview_banner",
                shown = format_size(shown, DECIMAL.decimal_places(0)),
                size = format_size(total, DECIMAL),
                locale = locale
            )
            .to_string()
            .into()
        } else {
            t!(
                "editor.value_preview_range_banner",
                start = format_size(offset, DECIMAL.decimal_places(0)),
                end = format_size(end_byte, DECIMAL.decimal_places(0)),
                size = format_size(total, DECIMAL),
                locale = locale
            )
            .to_string()
            .into()
        };
        let page_count = total.max(1).div_ceil(step);
        let current_page = (offset / step) + 1;
        let has_prev = offset > 0 && !busy;
        let prev_offset = offset.saturating_sub(step);
        let next_offset = (offset / step).saturating_add(1).saturating_mul(step);
        let has_next = next_offset < total && !busy;
        let theme = cx.theme();
        h_flex()
            .flex_none()
            .mx_4()
            .my_1()
            .px_3()
            .py_1()
            .gap_2()
            .items_center()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(Icon::new(IconName::Lock).xsmall().text_color(theme.muted_foreground))
            .child(Label::new(message).text_xs().text_color(theme.muted_foreground))
            .child(div().flex_1())
            .when(page_count > 1, |this| {
                this.child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new("value-preview-prev")
                                .xsmall()
                                .ghost()
                                .icon(IconName::ChevronLeft)
                                .disabled(!has_prev)
                                .tooltip(i18n_editor(cx, "preview_prev_chunk"))
                                .on_click(cx.listener(move |this, _, _window, cx| {
                                    if let Some(key) = this.server_state.read(cx).key() {
                                        this.server_state
                                            .update(cx, |state, cx| state.load_value_range(key, prev_offset, cx));
                                    }
                                })),
                        )
                        .child(
                            Label::new(format!("{current_page} / {page_count}"))
                                .text_xs()
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            Button::new("value-preview-next")
                                .xsmall()
                                .ghost()
                                .icon(IconName::ChevronRight)
                                .disabled(!has_next)
                                .tooltip(i18n_editor(cx, "preview_next_chunk"))
                                .on_click(cx.listener(move |this, _, _window, cx| {
                                    if let Some(key) = this.server_state.read(cx).key() {
                                        this.server_state
                                            .update(cx, |state, cx| state.load_value_range(key, next_offset, cx));
                                    }
                                })),
                        ),
                )
            })
            .child(
                Button::new("value-preview-load-whole")
                    .xsmall()
                    .outline()
                    .label(i18n_editor(cx, "load_whole_value"))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        let key = this.server_state.read(cx).key();
                        if let Some(key) = key {
                            this.server_state
                                .update(cx, |state, cx| state.load_value_ignore_size_limit(key, cx));
                        }
                    })),
            )
    }

    pub(super) fn render_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A failed value load keeps the key selected — surface the error
        // inline (with a Retry) instead of a blank/looks-empty sub-editor.
        if let Some(message) = self.server_state.read(cx).value().and_then(|v| v.failure_message()) {
            return self.render_load_error(message, cx).into_any_element();
        }
        // An oversized value was skipped by the size gate — offer an
        // explicit "load anyway" instead of a blank editor.
        if let Some(size) = self.server_state.read(cx).value().and_then(|v| v.too_large_size()) {
            return self.render_value_too_large(size, cx).into_any_element();
        }
        let Some(value) = self.server_state.read(cx).value() else {
            self.reset_editors(KeyType::Unknown);
            return div().into_any_element();
        };

        // A value being loaded past the size gate: say so, with its size and
        // a way back, instead of the blank an ordinary load shows for an
        // instant — this one can take a while.
        if let Some(size) = value.large_load_size() {
            return self.render_large_load(size, cx).into_any_element();
        }

        // Switching keys: drop the previous editor immediately. Empty for
        // 300ms so a local GET does not flash grey bars; then the skeleton.
        if value.is_pending_first_load() {
            self.reset_editors(value.key_type());
            if pending_load_shows_skeleton(self.is_selected_key_recently()) {
                return self.render_value_loading(cx).into_any_element();
            }
            return div().into_any_element();
        }

        // A module type without a viewer: the module card — type name,
        // loaded modules, and the DUMP bytes (read-only) when they were
        // fetched. The bytes editor is kept: it renders the hex.
        if let KeyType::Module(id) = value.key_type() {
            let size = value.size;
            let has_dump = value.bytes_value().is_some();
            self.reset_editors(KeyType::String);
            return self
                .render_module_value(id, size, has_dump, window, cx)
                .into_any_element();
        }

        // HyperLogLog sketches live in string keys; detect them from the
        // already-loaded bytes (the "HYLL" magic) so the dispatch can show
        // the dedicated read-only card instead of the raw bytes editor.
        // The first bytes of an oversized String: always the bytes editor
        // (read-only), whatever those bytes happen to look like.
        let preview_of = value.preview_of();
        let is_hll = value.key_type() == KeyType::String
            && preview_of.is_none()
            && value.bytes_value().is_some_and(|b| looks_like_hll(b.bytes.as_ref()));
        // Bitmap view: only for genuinely opaque (`DataFormat::Bytes`) non-HLL
        // string keys — anything the format pipeline decoded (Protobuf,
        // MessagePack, JSON, timestamps, compressed, …) keeps its own viewer.
        // Then the user's explicit override, else the small-binary heuristic.
        let bitmap_view = value.key_type() == KeyType::String
            && preview_of.is_none()
            && !is_hll
            && value.bytes_value().is_some_and(|b| {
                matches!(b.format, DataFormat::Bytes)
                    && self
                        .bitmap_override
                        .unwrap_or_else(|| looks_like_bitmap(b.bytes.as_ref()))
            });

        match value.key_type() {
            KeyType::List => {
                self.reset_editors(KeyType::List);
                let editor = self.list_editor.get_or_insert_with(|| {
                    debug!("Creating new list editor");
                    cx.new(|cx| ZedisListEditor::new(self.server_state.clone(), window, cx))
                });
                editor.clone().into_any_element()
            }
            KeyType::Set => {
                self.reset_editors(KeyType::Set);
                let editor = self.set_editor.get_or_insert_with(|| {
                    debug!("Creating new set editor");
                    cx.new(|cx| ZedisSetEditor::new(self.server_state.clone(), window, cx))
                });
                editor.clone().into_any_element()
            }
            KeyType::Zset => {
                self.reset_editors(KeyType::Zset);
                // Map mode only when a GEOPOS probe confirmed GEO data.
                let map_mode = self.zset_map_mode && self.zset_is_geo == Some(true);

                if map_mode {
                    let map = self.geo_map.get_or_insert_with(|| {
                        debug!("Creating new geo map");
                        let map = cx.new(|cx| ZedisGeoMap::new(self.server_state.clone(), window, cx));
                        // Switch back to the table when the map's toggle fires.
                        cx.subscribe(&map, |this, _, _event: &GeoMapEvent, cx| {
                            if this.zset_map_mode {
                                this.zset_map_mode = false;
                                cx.notify();
                            }
                        })
                        .detach();
                        map
                    });
                    map.clone().into_any_element()
                } else {
                    let editor = self.zset_editor.get_or_insert_with(|| {
                        debug!("Creating new zset editor");
                        let editor = cx.new(|cx| ZedisZsetEditor::new(self.server_state.clone(), window, cx));
                        // Inject the Table/Map toggle into the table footer, beside
                        // the keyword filter. Self-gates on the GEO probe so it only
                        // appears for geospatial sorted sets.
                        let weak = cx.weak_entity();
                        editor.update(cx, |ze, cx| {
                            ze.set_action_button_factory(
                                Box::new(move |_window, cx| {
                                    let Some(ed) = weak.upgrade() else {
                                        return vec![];
                                    };
                                    let mut buttons = Vec::new();
                                    // Score order: the chevron shows the
                                    // current walk (ZRANGE up, ZREVRANGE
                                    // down), a click flips it.
                                    let server_state = ed.read(cx).server_state.clone();
                                    let zmpop_eligible = {
                                        let s = server_state.read(cx);
                                        s.supports(floors::ZMPOP) && s.can(Capability::MutateContainer)
                                    };
                                    if zmpop_eligible {
                                        let state_for_zmpop = server_state.clone();
                                        buttons.push(
                                            Button::new("zset-zmpop-btn")
                                                .ghost()
                                                .small()
                                                .icon(IconName::ArrowRight)
                                                .tooltip(i18n_zset_editor(cx, "zmpop_button"))
                                                .on_click(move |_, window, cx| {
                                                    open_zmpop_dialog(state_for_zmpop.clone(), window, cx);
                                                }),
                                        );
                                    }
                                    if let Some(order) = server_state.read(cx).zset_sort_order() {
                                        let (icon, tooltip) = match order {
                                            SortOrder::Asc => {
                                                (IconName::ChevronUp, i18n_zset_editor(cx, "sort_desc_tooltip"))
                                            }
                                            SortOrder::Desc => {
                                                (IconName::ChevronDown, i18n_zset_editor(cx, "sort_asc_tooltip"))
                                            }
                                        };
                                        buttons.push(
                                            Button::new("zset-sort-order")
                                                .ghost()
                                                .small()
                                                .icon(icon)
                                                .tooltip(tooltip)
                                                .on_click(move |_, _, cx| {
                                                    server_state.update(cx, |state, cx| {
                                                        state.set_zset_sort_order(order.toggled(), cx);
                                                    });
                                                }),
                                        );
                                    }
                                    if ed.read(cx).zset_is_geo == Some(true) {
                                        let w_map = weak.clone();
                                        // Icon-only button matching the footer's
                                        // Add/Bulk style; opens the GEO map view.
                                        buttons.push(
                                            Button::new("zset-view-map")
                                                .ghost()
                                                .small()
                                                .icon(IconName::Map)
                                                .tooltip(i18n_geo_map(cx, "map"))
                                                .on_click(move |_, _, cx| {
                                                    let _ = w_map.update(cx, |e, cx| {
                                                        if !e.zset_map_mode {
                                                            e.zset_map_mode = true;
                                                            cx.notify();
                                                        }
                                                    });
                                                }),
                                        );
                                    }
                                    buttons
                                }),
                                cx,
                            );
                        });
                        editor
                    });
                    editor.clone().into_any_element()
                }
            }
            KeyType::Hash => {
                self.reset_editors(KeyType::Hash);
                let editor = self.hash_editor.get_or_insert_with(|| {
                    debug!("Creating new hash editor");
                    cx.new(|cx| ZedisHashEditor::new(self.server_state.clone(), window, cx))
                });
                editor.clone().into_any_element()
            }
            KeyType::Stream => {
                self.reset_editors(KeyType::Stream);
                let editor = self.stream_editor.get_or_insert_with(|| {
                    debug!("Creating new stream editor");
                    cx.new(|cx| ZedisStreamEditor::new(self.server_state.clone(), window, cx))
                });
                editor.clone().into_any_element()
            }
            KeyType::Channel => {
                self.reset_editors(KeyType::Channel);
                let editor = self.pubsub_editor.get_or_insert_with(|| {
                    debug!("Creating new pubsub editor");
                    cx.new(|cx| ZedisPubsubEditor::new(self.server_state.clone(), window, cx))
                });
                editor.clone().into_any_element()
            }
            KeyType::TimeSeries => {
                self.reset_editors(KeyType::TimeSeries);
                let editor = self.timeseries_editor.get_or_insert_with(|| {
                    debug!("Creating new time series editor");
                    cx.new(|cx| ZedisTimeSeriesEditor::new(self.server_state.clone(), window, cx))
                });
                editor.clone().into_any_element()
            }
            KeyType::Probabilistic(kind) => {
                self.reset_editors(KeyType::Probabilistic(kind));
                let editor = self.probabilistic_editor.get_or_insert_with(|| {
                    debug!("Creating new probabilistic editor");
                    cx.new(|cx| ZedisProbabilisticEditor::new(self.server_state.clone(), kind, window, cx))
                });
                editor.clone().into_any_element()
            }
            KeyType::Vectorset => {
                self.reset_editors(KeyType::Vectorset);
                let editor = self.vector_set_editor.get_or_insert_with(|| {
                    debug!("Creating new vector set editor");
                    cx.new(|cx| ZedisVectorSetEditor::new(self.server_state.clone(), window, cx))
                });
                editor.clone().into_any_element()
            }
            _ => {
                // Default to bytes editor for String type and other types
                self.reset_editors(KeyType::String);

                // A string key holding an HLL sketch gets the dedicated
                // read-only card instead of the (binary-garbage) bytes view.
                if is_hll {
                    let _ = self.bytes_editor.take();
                    let editor = self.hll_editor.get_or_insert_with(|| {
                        debug!("Creating new HLL editor");
                        cx.new(|cx| ZedisHllEditor::new(self.server_state.clone(), window, cx))
                    });
                    return editor.clone().into_any_element();
                }
                let _ = self.hll_editor.take();

                // Bitmap view: chosen by the heuristic or an explicit toggle
                // (computed above as `bitmap_view`).
                if bitmap_view {
                    let readonly = self.readonly;
                    let editor = self.bitmap_editor.get_or_insert_with(|| {
                        debug!("Creating new bitmap editor");
                        let editor =
                            cx.new(|cx| ZedisBitmapEditor::new(self.server_state.clone(), readonly, window, cx));
                        // The "Raw" toggle pins the raw bytes view for this key.
                        cx.subscribe(&editor, |this, _, _event: &BitmapEvent, cx| {
                            this.bitmap_override = Some(false);
                            cx.notify();
                        })
                        .detach();
                        editor
                    });
                    return editor.clone().into_any_element();
                }
                let _ = self.bitmap_editor.take();

                let editor = self
                    .bytes_editor
                    .get_or_insert_with(|| {
                        debug!("Creating new bytes editor");
                        cx.new(|cx| ZedisBytesEditor::new(self.server_state.clone(), window, cx))
                    })
                    .clone();
                // Swap the bytes editor out for the side-by-side diff
                // view when a session is open. The bytes editor itself
                // stays alive in `self.bytes_editor` so closing the
                // diff returns the user to it without losing pending
                // edits.
                if let Some(diff_view) = self.diff_view.as_ref() {
                    diff_view.clone().into_any_element()
                } else if let Some(total) = preview_of {
                    v_flex()
                        .size_full()
                        .child(self.render_preview_banner(total, cx))
                        .child(v_flex().flex_1().min_h_0().child(editor))
                        .into_any_element()
                } else {
                    editor.into_any_element()
                }
            }
        }
    }

    /// Centered empty state for the right panel when no key is selected.
    ///
    /// The editor pane is otherwise a blank rectangle on first connect —
    /// before the user clicks anything in the tree — which reads as dead
    /// space. Layout:
    /// 1. Calm hero (icon + title + hint)
    /// 2. Quick-action buttons for the most common no-key flows
    /// 3. One guide card: keyboard shortcuts, key-tree tips, and
    ///    status-bar orientation
    ///
    /// Shortcut descriptions reuse the `shortcuts.` locale section so
    /// the ⌘/ overlay and this list can never drift apart in wording.
    /// Shown in place of the no-key screen while the link is down: the
    /// reason in words, the error as the server or the driver gave it, and
    /// the ways out — reconnect, fix the entry, find out what is wrong.
    fn link_down_hint_key(kind: ConnectionErrorKind) -> Option<&'static str> {
        match kind {
            ConnectionErrorKind::Auth => Some("diag_hint_auth_rejected"),
            ConnectionErrorKind::Tls => Some("diag_hint_tls"),
            ConnectionErrorKind::Tunnel => Some("diag_hint_ssh_tunnel"),
            ConnectionErrorKind::Network => Some("diag_hint_tcp_refused"),
            ConnectionErrorKind::Timeout => Some("diag_hint_tcp_unreachable"),
            ConnectionErrorKind::Loading => Some("diag_hint_redis"),
            _ => None,
        }
    }

    pub(super) fn render_link_down(&self, problem: LinkProblem, cx: &mut Context<Self>) -> impl IntoElement {
        let server_id = self.server_state.read(cx).server_id().to_string();
        let server = get_server(&server_id).ok();
        let (title, hint, detail, retrying) = match problem {
            LinkProblem::Disconnected => (
                i18n_editor(cx, "link_down_disconnected"),
                None,
                SharedString::default(),
                false,
            ),
            LinkProblem::Failed { kind, detail, retrying } => {
                let title = match (kind, &server) {
                    // The one reason an address makes plainer than a word.
                    (ConnectionErrorKind::Network, Some(server)) => {
                        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                        let address = format!("{}:{}", server.host, server.port);
                        t!("editor.link_down_unreachable", address = address, locale = locale)
                            .to_string()
                            .into()
                    }
                    (ConnectionErrorKind::Unknown, _) => i18n_editor(cx, "link_down_failed"),
                    _ => i18n_status_bar(cx, kind.reason_key()),
                };
                let hint = Self::link_down_hint_key(kind).map(|key| i18n_servers(cx, key));
                (title, hint, detail, retrying)
            }
        };
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let warning = theme.warning;
        let fg = theme.foreground;
        let copied_message = i18n_common(cx, "copied_to_clipboard");
        let copy_tooltip = i18n_common(cx, "copy");

        let actions = h_flex()
            .gap_2()
            .flex_wrap()
            .justify_center()
            .child(
                Button::new("link-down-reconnect")
                    .primary()
                    .icon(Icon::new(IconName::RotateCw))
                    .label(i18n_editor(cx, "reconnect"))
                    .loading(retrying)
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.server_state.update(cx, |state, cx| state.reconnect(cx));
                    })),
            )
            .child(
                Button::new("link-down-edit")
                    .outline()
                    .label(i18n_editor(cx, "edit_connection"))
                    .on_click({
                        let server_id = server_id.clone();
                        move |_, _window, cx| edit_connection(&server_id, cx)
                    }),
            );
        let actions = actions.when_some(server, |this, server| {
            this.child(
                Button::new("link-down-diagnose")
                    .outline()
                    .label(i18n_servers(cx, "diagnose_connection"))
                    .on_click(move |_, window, cx| open_connection_diagnostics(server.clone(), window, cx)),
            )
        });

        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .pb_8()
            .px_6()
            .gap_2()
            .child(
                Icon::new(IconName::TriangleAlert)
                    .with_size(px(24.))
                    .text_color(warning),
            )
            .child(Label::new(title).font_medium().text_color(fg))
            .when_some(hint, |this, hint| {
                this.child(
                    div().max_w(rems(35.0)).child(
                        Label::new(hint)
                            .text_sm()
                            .text_color(muted)
                            .whitespace_normal()
                            .text_align(TextAlign::Center),
                    ),
                )
            })
            .when(!detail.is_empty(), |this| {
                let text = detail.clone();
                this.child(
                    h_flex()
                        .max_w(px(560.))
                        .items_start()
                        .gap_1()
                        .child(
                            Label::new(detail)
                                .text_xs()
                                .font_family(get_mono_font_family())
                                .text_color(muted)
                                .whitespace_normal(),
                        )
                        .child(
                            Button::new("link-down-copy")
                                .ghost()
                                .xsmall()
                                .tooltip(copy_tooltip)
                                .icon(IconName::Copy)
                                .on_click(move |_, window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                                    window.push_notification(Notification::info(copied_message.clone()), cx);
                                }),
                        ),
                )
            })
            .child(div().pt_2().child(actions))
    }

    pub(super) fn render_no_key_selected(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let show_guide = !cx
            .global::<ZedisGlobalStore>()
            .read(cx)
            .hint_dismissed(HINT_EDITOR_GUIDE);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let fg = theme.foreground;
        let border = theme.border;
        let card_bg = card_background(cx);
        let mono = get_mono_font_family();

        // Chip-first rows: fixed min width on the keystroke so labels
        // start on one vertical line inside each column.
        let kbd_chip = |shortcut: String| Kbd::label(shortcut).outline().min_w(px(52.)).font_family(mono.clone());
        let hint_column = |cx: &mut Context<Self>, hints: &[&str]| {
            let mut column = v_flex().flex_1().min_w_0().gap_1p5();
            for id in hints {
                let Some(shortcut) = hot_key_label(id) else {
                    continue;
                };
                column = column.child(
                    h_flex()
                        .id(SharedString::from(format!("empty-guide-hint-{id}")))
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(kbd_chip(shortcut))
                        .child(
                            Label::new(i18n_shortcuts(cx, id))
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .text_color(muted)
                                .whitespace_normal(),
                        ),
                );
            }
            column
        };

        let tip_row = |id: &'static str, icon: Icon, text: SharedString| {
            h_flex()
                .id(SharedString::from(format!("empty-guide-tip-{id}")))
                .test_support()
                .w_full()
                .min_w_0()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .w(px(16.))
                        .flex_none()
                        .pt_0p5()
                        .flex()
                        .justify_center()
                        .child(icon.with_size(px(13.)).text_color(muted.alpha(0.85))),
                )
                .child(
                    Label::new(text)
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(muted)
                        .whitespace_normal(),
                )
        };

        // The one action that is not already on the tree or a shortcut
        // the guide lists: create a key. Search / terminal / multi-search
        // live in the card below (and ⌘F / ⌘J / ⌘⇧F). Only where a key can
        // be created: on a read-only connection or account the press did
        // nothing at all (`emit_editor_action` refuses it), while the tree's
        // own button says why it is grey.
        let can_create = self.server_state.read(cx).can(Capability::CreateKey);
        let quick_actions = h_flex().mt_3().justify_center().when(can_create, |row| {
            row.child(
                Button::new(EMPTY_NEW_KEY_ID)
                    .outline()
                    .small()
                    .icon(IconName::Plus)
                    .label(i18n_shortcuts(cx, "new_key"))
                    .when_some(hot_key_label("new_key"), |button, chord| button.tooltip(chord))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.server_state
                            .update(cx, |state, cx| state.emit_editor_action(EditorAction::Create, cx));
                    })),
            )
        });

        let shortcut = hot_key_label("command_palette")
            .unwrap_or_default()
            .replace(' ', "\u{00A0}");
        let panels_tip: SharedString = t!(
            "editor.guide_panels",
            shortcut = shortcut,
            locale = cx.global::<ZedisGlobalStore>().read(cx).locale()
        )
        .to_string()
        .into();

        // One card for discoverability blocks — shared width, border, and
        // hairline dividers keep hierarchy without floating sections.
        let guide = v_flex()
            .mt_4()
            .w_full()
            .min_w_0()
            .max_w(rems(30.))
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(border)
            .bg(card_bg)
            .overflow_hidden()
            .child(
                v_flex()
                    .px_4()
                    .pt_3()
                    .pb_3()
                    .gap_2p5()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                Label::new(i18n_shortcuts(cx, "title"))
                                    .text_xs()
                                    .font_medium()
                                    .text_color(muted),
                            )
                            // The card is for the first visits; after that it
                            // is the same two lists every time no key is
                            // open. Closing it is remembered (⌘/ still has
                            // the shortcuts).
                            .child(
                                Button::new("empty-guide-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .tooltip(i18n_editor(cx, "hide_guide"))
                                    .on_click(cx.listener(|_this, _, _window, cx| {
                                        update_app_state_and_save_quiet(cx, "dismiss_hint_editor_guide", |state, _| {
                                            state.dismiss_hint(HINT_EDITOR_GUIDE)
                                        });
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .gap_x_6()
                            .gap_y_2()
                            .child(hint_column(cx, &FIND_HINTS))
                            .child(hint_column(cx, &ACT_HINTS)),
                    ),
            )
            .child(
                v_flex()
                    .px_4()
                    .py_3()
                    .gap_1p5()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        Label::new(i18n_editor(cx, "tree_tips_title"))
                            .text_xs()
                            .font_medium()
                            .text_color(muted),
                    )
                    .child(tip_row(
                        "select",
                        Icon::new(IconName::FolderOpen),
                        i18n_editor(cx, "tree_tip_select"),
                    ))
                    // The two tips that mention export have a wording without
                    // it for the build that has none (`has_file_dialogs`).
                    .child(tip_row(
                        "context",
                        Icon::new(IconName::Menu),
                        i18n_editor(
                            cx,
                            if has_file_dialogs() {
                                "tree_tip_context"
                            } else {
                                "tree_tip_context_web"
                            },
                        ),
                    ))
                    .child(tip_row(
                        "filters",
                        Icon::new(IconName::Settings2),
                        i18n_editor(cx, "tree_tip_filters"),
                    ))
                    .child(tip_row(
                        "multi",
                        Icon::new(IconName::SquareCheck),
                        i18n_editor(
                            cx,
                            if has_file_dialogs() {
                                "tree_tip_multi"
                            } else {
                                "tree_tip_multi_web"
                            },
                        ),
                    ))
                    .child(tip_row("panels", Icon::new(IconName::LayoutDashboard), panels_tip)),
            );

        div().id("editor-no-key-scroll").test_support().size_full().child(
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                // Optical centering: with the taller card the geometric
                // center reads a little low — bias the whole block upward.
                .pt_4()
                .pb_8()
                .px_6()
                .gap_2()
                .child(
                    Icon::new(IconName::Inbox)
                        .with_size(px(40.))
                        .text_color(muted.alpha(0.5)),
                )
                .child(
                    Label::new(i18n_editor(cx, "no_key_selected_title"))
                        .font_medium()
                        .text_color(fg),
                )
                .child(
                    Label::new(i18n_editor(cx, "no_key_selected_hint"))
                        .text_sm()
                        .text_color(muted)
                        .text_center(),
                )
                .child(quick_actions)
                .when(show_guide, |this| this.child(guide))
                .overflow_y_scrollbar(),
        )
    }
}

impl Render for ZedisEditor {
    /// Main render method - displays key info bar and appropriate editor
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.placeholders.follow(window, cx);
        let server_state = self.server_state.read(cx);
        let is_channel_mode = server_state.is_channel_mode();
        let no_key_selected = !is_channel_mode && server_state.key().is_none();

        // Right after connecting (no key clicked yet) the pane would
        // otherwise be blank — show a centered empty-state hint instead. Not
        // while the link is down: that screen offers "New key", and what
        // there is to say then is why nothing loaded and how to get it back.
        if no_key_selected {
            if let Some(problem) = server_state.link_problem() {
                return self.render_link_down(problem, cx).into_any_element();
            }
            return self.render_no_key_selected(cx).into_any_element();
        }
        // A script viewer that matched this key and failed. The value below
        // is then what it would be with no rule at all, so this is the only
        // thing on screen that says the rule ran — it used to be a line in
        // the log (#187).
        let viewer_failure = server_state
            .value()
            .and_then(|value| value.bytes_value())
            .and_then(|bytes| bytes.viewer_failure.clone());
        // A value the page cannot send back to the bridge opens read-only
        // (`past_write_limit`); this is what says so, and why. Not over a
        // value that is read-only for a reason of its own.
        let unsendable = server_state
            .value()
            .filter(|value| {
                !server_state.readonly()
                    && value.preview_of().is_none()
                    && !matches!(value.key_type(), KeyType::Module(_))
            })
            .and_then(|value| value.bytes_value())
            .map(|bytes| bytes.bytes.len())
            .filter(|len| past_write_limit(*len));
        if let Some(true) = self.should_enter_ttl_edit_mode.take() {
            self.enter_ttl_edit_mode(window, cx);
        }
        if std::mem::take(&mut self.pending_rename_dialog) {
            self.open_rename_dialog(window, cx);
        }
        if let Some((old, new)) = self.pending_overwrite_confirm.take() {
            self.open_overwrite_confirm(old, new, window, cx);
        }
        if let Some((key, draft)) = self.pending_save_conflict.take() {
            self.open_save_conflict_dialog(key, draft, window, cx);
        }

        let viewer_notice = viewer_failure.map(|failure| {
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
            let (title_key, fallback_key) = match failure.kind {
                ViewerKind::Proto => ("editor.proto_failed_title", "proto_failed_fallback"),
                ViewerKind::Script => ("editor.script_failed_title", "script_failed_fallback"),
            };
            let title = t!(title_key, name = failure.rule.as_ref(), locale = locale).to_string();
            // What the viewer said, then what is on screen instead — on a
            // line of its own, since the first is the viewer's wording and
            // ends wherever it ends.
            let message: SharedString = format!("{}\n{}", failure.error, i18n_editor(cx, fallback_key)).into();
            div()
                .flex_none()
                .px_2()
                .pt_2()
                .child(Alert::warning("editor-viewer-failed", message).small().title(title))
        });
        let write_limit_notice = unsendable.map(|len| {
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
            let message = t!(
                "editor.read_only_past_write_limit",
                size = format_size(len as u64, DECIMAL),
                limit = format_size(value_write_limit().unwrap_or_default() as u64, DECIMAL),
                locale = locale
            )
            .to_string();
            div().flex_none().px_2().pt_2().child(
                Alert::info("editor-past-write-limit", message)
                    .small()
                    .title(i18n_editor(cx, "read_only_past_write_limit_title")),
            )
        });

        v_flex()
            .track_focus(&self.focus_handle)
            .w_full()
            .h_full()
            .when(!is_channel_mode, |this| this.child(self.render_select_key(window, cx)))
            .children(viewer_notice)
            .children(write_limit_notice)
            // The key bar above is fixed-height; the editor body must be a
            // bounded flex item (`flex_1` + `min_h_0`) so children that scroll
            // internally — e.g. the side-by-side diff view's panes — have a
            // definite parent height to shrink against. Without this the diff
            // panes grow to their content height and never show a scrollbar.
            .child(v_flex().flex_1().min_h_0().child(self.render_editor(window, cx)))
            .on_action(cx.listener(move |this, event: &KeyOpAction, window, cx| {
                let Some(key) = this.server_state.read(cx).key() else {
                    return;
                };
                open_key_op_dialog(this.server_state.clone(), key, *event, window, cx);
            }))
            .on_action(cx.listener(move |this, event: &EditorAction, window, cx| match event {
                EditorAction::Save => {
                    this.save(window, cx);
                }
                EditorAction::AutoRefresh(interval) => {
                    this.start_auto_refresh(Some(*interval as u64), cx);
                }
                EditorAction::LoadHistory(idx) => {
                    this.load_history_entry(*idx, window, cx);
                }
                EditorAction::DiffHistory(idx) => {
                    this.open_diff_session(*idx, cx);
                }
                EditorAction::ExportValue => {
                    this.export_value_to_file(cx);
                }
                EditorAction::ImportValue => {
                    this.import_value_from_file(cx);
                }
                EditorAction::ViewBitmap => {
                    this.bitmap_override = Some(true);
                    cx.notify();
                }
                EditorAction::Delete => {
                    this.delete_key(false, window, cx);
                }
                EditorAction::DeleteWithoutConfirm => {
                    this.delete_key(true, window, cx);
                }
                EditorAction::Rename => {
                    this.open_rename_dialog(window, cx);
                }
                EditorAction::CopyTo => {
                    this.open_copy_dialog(window, cx);
                }
                EditorAction::CopyKeyLink => {
                    let (server, db, key) = {
                        let state = this.server_state.read(cx);
                        let Some(key) = state.key().filter(|k| !k.is_empty()) else {
                            return;
                        };
                        let server_id = state.server_id();
                        let name = get_server(server_id)
                            .map(|s| s.name)
                            .unwrap_or_else(|_| server_id.to_string());
                        (name, state.db(), key.to_string())
                    };
                    let uri = DeepLink {
                        server,
                        db: Some(db),
                        key: Some(key),
                        view: None,
                    }
                    .to_zedis_uri();
                    cx.write_to_clipboard(ClipboardItem::new_string(uri));
                    window.push_notification(Notification::info(i18n_common(cx, "copied_key_link")), cx);
                }
                EditorAction::DiffWithServer => {
                    this.open_diff_with_server_dialog(window, cx);
                }
                EditorAction::StringLcs => {
                    open_lcs_dialog(this.server_state.clone(), window, cx);
                }
                EditorAction::EditTtlDuration => {
                    this.enter_ttl_edit_mode(window, cx);
                }
                EditorAction::EditTtlAbsolute => {
                    this.open_expire_at_dialog(window, cx);
                }
                EditorAction::PersistTtl => {
                    this.persist_current_key_ttl(cx);
                }
                EditorAction::FindReplace => {
                    if let Some(bytes_editor) = this.bytes_editor.clone() {
                        bytes_editor.update(cx, |editor, cx| editor.open_find_replace(window, cx));
                    }
                }
                EditorAction::ChangeLog => {
                    open_change_log_dialog(this.server_state.clone(), window, cx);
                }
                EditorAction::WatchTimeline => {
                    open_key_timeline_dialog(this.server_state.clone(), window, cx);
                }
                EditorAction::FormatJson | EditorAction::MinifyJson => {
                    let pretty = matches!(event, EditorAction::FormatJson);
                    if let Some(bytes_editor) = this.bytes_editor.clone() {
                        bytes_editor.update(cx, |editor, cx| editor.reformat_json(pretty, window, cx));
                    }
                }
                _ => {
                    cx.propagate();
                }
            }))
            .into_any_element()
    }
}
use crate::states::{MAX_MODULE_DUMP_BYTES, ModuleTypeId};
use crate::states::{SortOrder, i18n_zset_editor};
