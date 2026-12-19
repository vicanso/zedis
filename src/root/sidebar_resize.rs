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

//! Drag-to-resize handle, drag-to-collapse threshold, and double-click reset
//! for the root navigation sidebar.
//!
//! The edge follows the pointer by the distance it has moved since the handle
//! was pressed, so grabbing the handle a few pixels off the hairline never
//! jumps the edge under the pointer. Past the minimum or maximum width the
//! edge keeps following, damped (a rubber band), and snaps back to the legal
//! width on release; past the collapse threshold the sidebar commits to its
//! rail at once. Width never animates: layout changes jump, only the preview
//! tracks the pointer.

use super::Zedis;
use crate::constants::{effective_sidebar_width, sidebar_collapse_threshold, sidebar_max_width, sidebar_min_width};
use crate::states::{ZedisGlobalStore, update_app_state_and_save_quiet, update_app_state_and_save_quiet_debounced};
use gpui::{
    App, AppContext, Axis, Context, DragMoveEvent, Empty, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    Pixels, Render, Window, px,
};
use gpui_kit::component::{InteractiveElementExt, resizable::resize_handle};

pub(super) const SIDEBAR_RESIZE_HANDLE_ID: &str = "sidebar-resize-handle";

/// How stiff the rubber band is past a width limit: the share of the
/// overshoot the edge follows at first, before it flattens out.
const RUBBER_BAND_STIFFNESS: f32 = 0.55;

/// Drag payload tracking the pre-drag width preference across auto-collapse.
#[derive(Clone)]
pub(super) struct ResizeSidebar {
    /// User's saved `sidebar_width` preference before the drag started (`None` = default),
    /// restored if the drag collapses the sidebar so expanding later returns here.
    start_saved_width: Option<Pixels>,
}

impl Render for ResizeSidebar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// Transient state of one press-and-drag on the resize handle. Nothing here
/// is persisted: the store only ever holds a legal width.
#[derive(Default)]
pub(super) struct SidebarDrag {
    /// Pointer x and rendered sidebar width when the handle was pressed.
    anchor: Option<(Pixels, Pixels)>,
    /// Rubber-band width drawn while the pointer is past a width limit.
    preview: Option<Pixels>,
}

/// The width the pointer asks for: the width at the press, moved by however
/// far the pointer has travelled since. Keeps the grab offset, so the edge
/// never jumps to the pointer.
pub(super) fn drag_width(start_width: Pixels, press_x: Pixels, pointer_x: Pixels) -> Pixels {
    start_width + (pointer_x - press_x)
}

/// `value` inside `[min, max]` unchanged; past either limit, the limit plus a
/// damped share of the overshoot that approaches `dim` but never reaches it.
pub(super) fn rubber_band(value: Pixels, min: Pixels, max: Pixels, dim: Pixels) -> Pixels {
    let damp = |overshoot: Pixels| {
        let dim = dim.as_f32();
        if dim <= 0. {
            return px(0.);
        }
        px(dim * (1. - 1. / (overshoot.as_f32() * RUBBER_BAND_STIFFNESS / dim + 1.)))
    };
    if value < min {
        min - damp(min - value)
    } else if value > max {
        max + damp(value - max)
    } else {
        value
    }
}

impl Zedis {
    /// Straddling resize handle mounted along the seam between sidebar and content column.
    pub(super) fn sidebar_resize_handle(
        &self,
        saved_width: Option<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        resize_handle(SIDEBAR_RESIZE_HANDLE_ID, Axis::Horizontal)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.begin_sidebar_press(event.position.x, window, cx);
                }),
            )
            .on_drag(
                ResizeSidebar {
                    start_saved_width: saved_width,
                },
                |drag, _cursor_offset, _window, cx| {
                    cx.stop_propagation();
                    cx.new(|_| drag.clone())
                },
            )
            .on_double_click(cx.listener(|this, _event, _window, cx| {
                this.reset_sidebar_width(cx);
            }))
    }

    /// The width the sidebar is drawn at: the rubber-band preview while a
    /// drag holds the edge past a limit, otherwise the stored width.
    pub(super) fn sidebar_render_width(
        &mut self,
        collapsed: bool,
        saved_width: Option<Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Pixels {
        // A drag ends on mouse up, which redraws the window: the preview goes
        // with it and the edge snaps to the legal width it stored.
        if !cx.has_active_drag() {
            self.sidebar_drag.preview = None;
        }
        let stored = effective_sidebar_width(collapsed, saved_width, window.rem_size(), window.viewport_size().width);
        match self.sidebar_drag.preview {
            Some(preview) if !collapsed => preview,
            _ => stored,
        }
    }

    /// Remember where the handle was pressed and how wide the sidebar was.
    fn begin_sidebar_press(&mut self, pointer_x: Pixels, window: &Window, cx: &App) {
        let state = cx.global::<ZedisGlobalStore>().read(cx);
        let width = effective_sidebar_width(
            state.sidebar_collapsed(),
            state.sidebar_width(),
            window.rem_size(),
            window.viewport_size().width,
        );
        self.sidebar_drag = SidebarDrag {
            anchor: Some((pointer_x, width)),
            preview: None,
        };
    }

    /// Update sidebar width (and collapse state across the threshold) during drag.
    pub(super) fn on_sidebar_drag_move(
        &mut self,
        event: &DragMoveEvent<ResizeSidebar>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let drag = event.drag(cx).clone();
        let pointer_x = event.event.position.x;
        let rem_size = window.rem_size();
        let viewport_width = window.viewport_size().width;
        let min_w = sidebar_min_width(rem_size);
        let max_w = sidebar_max_width(viewport_width, min_w);
        let collapse_threshold = sidebar_collapse_threshold(rem_size);

        let store = cx.global::<ZedisGlobalStore>().clone();
        let (was_collapsed, prev_saved) = {
            let state = store.read(cx);
            (state.sidebar_collapsed(), state.sidebar_width())
        };
        // A press the handle never saw (it always does) anchors here instead.
        let (press_x, start_width) = *self.sidebar_drag.anchor.get_or_insert_with(|| {
            (
                pointer_x,
                effective_sidebar_width(was_collapsed, prev_saved, rem_size, viewport_width),
            )
        });
        let raw_width = drag_width(start_width, press_x, pointer_x);

        let (next_collapsed, next_saved, next_preview) = if raw_width < collapse_threshold {
            // Preserve the pre-drag expanded width so clicking expand later returns there.
            (true, drag.start_saved_width, None)
        } else {
            let band = min_w - collapse_threshold;
            (
                false,
                Some(raw_width.clamp(min_w, max_w).round()),
                Some(rubber_band(raw_width, min_w, max_w, band).round()),
            )
        };

        let store_changed = next_collapsed != was_collapsed || next_saved != prev_saved;
        let preview_changed = next_preview != self.sidebar_drag.preview;
        if !store_changed && !preview_changed {
            return;
        }
        self.sidebar_drag.preview = next_preview;

        if store_changed {
            store.update(cx, |state, _| {
                state.set_sidebar_collapsed(next_collapsed);
                state.set_sidebar_width(next_saved);
            });
            update_app_state_and_save_quiet_debounced(cx, "save_sidebar_layout", move |state, _| {
                state.set_sidebar_collapsed(next_collapsed);
                state.set_sidebar_width(next_saved);
            });
        }

        self.notify_sidebar_layout(next_collapsed != was_collapsed, cx);
    }

    fn reset_sidebar_width(&mut self, cx: &mut Context<Self>) {
        let store = cx.global::<ZedisGlobalStore>().clone();
        if store.read(cx).sidebar_width().is_none() {
            return;
        }
        store.update(cx, |state, _| {
            state.set_sidebar_width(None);
        });
        update_app_state_and_save_quiet(cx, "reset_sidebar_width", |state, _| {
            state.set_sidebar_width(None);
        });
        self.notify_sidebar_layout(false, cx);
    }

    fn notify_sidebar_layout(&self, collapsed_changed: bool, cx: &mut Context<Self>) {
        cx.notify();
        if collapsed_changed {
            self.sidebar.update(cx, |_, cx| cx.notify());
        }
        let content = self.active_content();
        let status_bar = content.read(cx).status_bar();
        content.update(cx, |_, cx| cx.notify());
        status_bar.update(cx, |_, cx| cx.notify());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_edge_moves_by_the_pointer_travel_and_keeps_the_grab_offset() {
        // Pressed 3px right of the hairline at a 200px sidebar.
        let start = px(200.);
        let press = px(203.);
        assert_eq!(drag_width(start, press, press), start, "no travel, no jump");
        assert_eq!(drag_width(start, press, px(253.)), px(250.));
        assert_eq!(drag_width(start, press, px(153.)), px(150.));
        // Pressed left of the hairline: the same travel moves the edge alike.
        assert_eq!(drag_width(start, px(197.), px(247.)), px(250.));
    }

    #[test]
    fn the_rubber_band_is_identity_inside_and_damped_past_either_limit() {
        let (min, max, dim) = (px(160.), px(400.), px(54.));
        for inside in [160., 161., 280., 399., 400.] {
            assert_eq!(rubber_band(px(inside), min, max, dim), px(inside));
        }

        let mut last = max;
        for overshoot in 1..=2000 {
            let value = rubber_band(max + px(overshoot as f32), min, max, dim);
            assert!(value > last, "monotonic past the maximum: {value:?} after {last:?}");
            assert!(value < max + dim, "bounded past the maximum: {value:?}");
            assert!(
                value - max < px(overshoot as f32),
                "damped: follows less than the pointer"
            );
            last = value;
        }

        let mut last = min;
        for overshoot in 1..=2000 {
            let value = rubber_band(min - px(overshoot as f32), min, max, dim);
            assert!(value < last, "monotonic past the minimum: {value:?} after {last:?}");
            assert!(value > min - dim, "bounded past the minimum: {value:?}");
            last = value;
        }

        // A degenerate band never moves the edge past the limit.
        assert_eq!(rubber_band(px(500.), min, max, px(0.)), max);
    }

    #[test]
    fn the_lower_rubber_band_stays_clear_of_the_collapse_threshold() {
        let rem = px(14.);
        let min = sidebar_min_width(rem);
        let threshold = sidebar_collapse_threshold(rem);
        let preview = rubber_band(threshold, min, px(400.), min - threshold);
        assert!(
            preview > threshold && preview < min,
            "{threshold:?} < {preview:?} < {min:?}"
        );
    }
}
