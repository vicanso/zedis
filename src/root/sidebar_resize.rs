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
use crate::states::{ZedisGlobalStore, update_session_and_save_quiet, update_session_and_save_quiet_debounced};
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
            update_session_and_save_quiet_debounced(cx, "save_sidebar_layout", move |state, _| {
                state.set_sidebar_collapsed(next_collapsed);
                state.set_sidebar_width(next_saved);
            });
        }

        self.notify_sidebar_layout(next_collapsed != was_collapsed, cx);
    }

    fn reset_sidebar_width(&mut self, cx: &mut Context<Self>) {
        let store = cx.global::<ZedisGlobalStore>().clone();
        if store.read(cx).sidebar_collapsed() || store.read(cx).sidebar_width().is_none() {
            return;
        }
        store.update(cx, |state, _| {
            state.set_sidebar_width(None);
        });
        update_session_and_save_quiet(cx, "reset_sidebar_width", |state, _| {
            state.set_sidebar_width(None);
        });
        self.notify_sidebar_layout(false, cx);
    }

    fn notify_sidebar_layout(&self, collapsed_changed: bool, cx: &mut Context<Self>) {
        cx.notify();
        if collapsed_changed {
            self.sidebar.update(cx, |_, cx| cx.notify());
            if let Some(title_bar) = &self.title_bar {
                title_bar.update(cx, |_, cx| cx.notify());
            }
        }
        let content = self.active_content();
        let status_bar = content.read(cx).status_bar();
        content.update(cx, |_, cx| cx.notify());
        status_bar.update(cx, |_, cx| cx.notify());
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{open_root, open_root_with_size, stored};
    use super::*;
    use crate::test_support::init_ui;
    use gpui::{AnyWindowHandle, TestAppContext, point};
    use gpui_kit::test::{TestEventExt, TestWindowExt};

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

    fn sidebar_width_px(cx: &mut TestAppContext, handle: AnyWindowHandle) -> Pixels {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.find("sidebar-container").bounds().size.width
        })
        .expect("the window is open")
    }

    fn drag_sidebar_to(cx: &mut TestAppContext, handle: AnyWindowHandle, target_x: Pixels) {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let center = window.find(SIDEBAR_RESIZE_HANDLE_ID).bounds().center();
            window.drag(center, point(target_x, center.y), cx);
            window.render_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
    }

    #[gpui::test]
    fn sidebar_border_drag_resizes_clamps_and_double_click_resets(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _) = open_root(cx);

        assert_eq!(sidebar_width_px(cx, handle), px(180.));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find(SIDEBAR_RESIZE_HANDLE_ID).visible());
        })
        .expect("the window is open");

        drag_sidebar_to(cx, handle, px(280.));
        assert_eq!(sidebar_width_px(cx, handle), px(280.));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(280.)));

        // Upper clamp: 400px max.
        drag_sidebar_to(cx, handle, px(500.));
        assert_eq!(sidebar_width_px(cx, handle), px(400.));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(400.)));

        // Lower clamp above collapse threshold (106px < 140px < 160px).
        drag_sidebar_to(cx, handle, px(140.));
        assert_eq!(sidebar_width_px(cx, handle), px(160.));
        assert!(!stored(cx, |s| s.sidebar_collapsed()));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(160.)));

        // Widen again, then double-click handle to reset to default 180px.
        drag_sidebar_to(cx, handle, px(280.));
        assert_eq!(sidebar_width_px(cx, handle), px(280.));

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.double_click(SIDEBAR_RESIZE_HANDLE_ID, cx);
            window.render_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        assert_eq!(stored(cx, |s| s.sidebar_width()), None);
        assert_eq!(sidebar_width_px(cx, handle), px(180.));
    }

    /// The edge moves by the pointer's travel since the press (grabbing it
    /// off the hairline never jumps it), and past a width limit it follows
    /// damped, then snaps back to the stored legal width on release.
    #[gpui::test]
    fn sidebar_drag_keeps_grab_offset_and_rubber_bands_past_limits(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _) = open_root(cx);
        assert_eq!(sidebar_width_px(cx, handle), px(180.));

        let press = |cx: &mut TestAppContext, dx: Pixels| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let center = window.find(SIDEBAR_RESIZE_HANDLE_ID).bounds().center();
                let grab = point(center.x + dx, center.y);
                window.pointer_move(grab, None, cx);
                window.pointer_down(grab, MouseButton::Left, cx);
                grab
            })
            .expect("the window is open")
        };
        let move_to = |cx: &mut TestAppContext, to: gpui::Point<Pixels>| {
            cx.update_window(handle, |_, window, cx| {
                window.pointer_move(to, Some(MouseButton::Left), cx);
            })
            .expect("the window is open");
            cx.run_until_parked();
        };
        let release = |cx: &mut TestAppContext, at: gpui::Point<Pixels>| {
            cx.update_window(handle, |_, window, cx| window.pointer_up(at, MouseButton::Left, cx))
                .expect("the window is open");
            cx.run_until_parked();
        };

        // Grabbed 3px right of the hairline and moved 4px: the edge moves 4px.
        // (The first 3px start the drag; GPUI reports moves after that.)
        let grab = press(cx, px(3.));
        move_to(cx, point(grab.x + px(3.), grab.y));
        move_to(cx, point(grab.x + px(4.), grab.y));
        assert_eq!(sidebar_width_px(cx, handle), px(184.), "the edge keeps the grab offset");

        // Far past the maximum: drawn damped beyond 400px, stored at 400px.
        let far = point(grab.x + px(400.), grab.y);
        move_to(cx, far);
        let stretched = sidebar_width_px(cx, handle);
        assert!(
            stretched > px(400.) && stretched < px(454.),
            "rubber band past max: {stretched:?}"
        );
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(400.)));
        release(cx, far);
        assert_eq!(sidebar_width_px(cx, handle), px(400.), "snaps to the legal width");

        // Between the collapse threshold and the minimum: damped, not collapsed.
        let grab = press(cx, px(0.));
        move_to(cx, point(grab.x - px(3.), grab.y));
        let short = point(grab.x - px(270.), grab.y);
        move_to(cx, short);
        let squeezed = sidebar_width_px(cx, handle);
        assert!(
            squeezed > px(106.) && squeezed < px(160.),
            "rubber band past min: {squeezed:?}"
        );
        assert!(!stored(cx, |s| s.sidebar_collapsed()));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(160.)));
        release(cx, short);
        assert_eq!(sidebar_width_px(cx, handle), px(160.), "snaps to the minimum");
    }

    #[gpui::test]
    fn sidebar_drag_past_threshold_auto_collapses_reexpands_and_preserves_width(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _) = open_root(cx);

        drag_sidebar_to(cx, handle, px(260.));
        assert_eq!(sidebar_width_px(cx, handle), px(260.));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(260.)));

        // Begin a continuous drag gesture on the handle and pull left past 106px threshold.
        let handle_center = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let center = window.find(SIDEBAR_RESIZE_HANDLE_ID).bounds().center();
                window.pointer_move(center, None, cx);
                window.pointer_down(center, MouseButton::Left, cx);
                window.pointer_move(point(center.x - px(10.), center.y), Some(MouseButton::Left), cx);
                window.pointer_move(point(px(80.), center.y), Some(MouseButton::Left), cx);
                window.render_frame(cx);
                center
            })
            .expect("the window is open");
        cx.run_until_parked();

        assert!(stored(cx, |s| s.sidebar_collapsed()));
        assert_eq!(sidebar_width_px(cx, handle), px(52.));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(260.)));

        // Without releasing, drag back right past the threshold to re-expand seamlessly.
        cx.update_window(handle, |_, window, cx| {
            window.pointer_move(point(px(220.), handle_center.y), Some(MouseButton::Left), cx);
            window.render_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        assert!(!stored(cx, |s| s.sidebar_collapsed()));
        assert_eq!(sidebar_width_px(cx, handle), px(220.));

        // Pull left again past threshold and release pointer: collapses & restores pre-drag 260px.
        // The resize handle remains mounted on the collapsed rail edge so dragging right re-expands.
        cx.update_window(handle, |_, window, cx| {
            window.pointer_move(point(px(80.), handle_center.y), Some(MouseButton::Left), cx);
            window.pointer_up(point(px(80.), handle_center.y), MouseButton::Left, cx);
            window.render_frame(cx);
            assert!(window.find(SIDEBAR_RESIZE_HANDLE_ID).visible());
        })
        .expect("the window is open");
        cx.run_until_parked();

        assert!(stored(cx, |s| s.sidebar_collapsed()));
        assert_eq!(sidebar_width_px(cx, handle), px(52.));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(260.)));

        // Dragging the collapsed rail's border right past the threshold smoothly re-expands it.
        drag_sidebar_to(cx, handle, px(220.));
        assert!(!stored(cx, |s| s.sidebar_collapsed()));
        assert_eq!(sidebar_width_px(cx, handle), px(220.));

        // Collapse again via button, then restore saved pre-drag width on re-expand.
        cx.update_window(handle, |_, window, cx| {
            window.click("sidebar-rail-toggle", cx);
            window.render_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(stored(cx, |s| s.sidebar_collapsed()));

        // Clicking the rail expand button restores the saved 220px width.
        cx.update_window(handle, |_, window, cx| {
            window.click("sidebar-rail-toggle", cx);
            window.render_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        assert!(!stored(cx, |s| s.sidebar_collapsed()));
        assert_eq!(sidebar_width_px(cx, handle), px(220.));
    }

    #[gpui::test]
    fn narrow_window_clamps_rendered_sidebar_without_overwriting_saved_width(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>().clone().update(cx, |state, _| {
                state.set_sidebar_collapsed(false);
                state.set_sidebar_width(Some(px(400.)));
            });
        });

        let (handle, _) = open_root_with_size(cx, px(960.), px(600.));
        assert_eq!(sidebar_width_px(cx, handle), px(360.));
        assert_eq!(stored(cx, |s| s.sidebar_width()), Some(px(400.)));
    }

    #[gpui::test]
    fn narrow_window_auto_collapses_sidebar_until_user_expands(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _) = open_root_with_size(cx, px(960.), px(600.));

        assert_eq!(sidebar_width_px(cx, handle), px(52.));
        assert!(stored(cx, |s| s.sidebar_collapsed()));

        cx.update_window(handle, |_, window, cx| {
            window.click("sidebar-rail-toggle", cx);
            window.render_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        assert_eq!(sidebar_width_px(cx, handle), px(180.));
        assert!(!stored(cx, |s| s.sidebar_collapsed()));
    }

    #[gpui::test]
    fn editor_key_tree_stays_stable_when_sidebar_resizes(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, _) = open_root(cx);

        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .clone()
                .update(cx, |state, cx| state.connect_server("scratch".into(), 0, cx));
        });
        cx.run_until_parked();

        let before_tree_width = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
                window.find("key-tree-container").bounds().size.width
            })
            .expect("the window is open");

        drag_sidebar_to(cx, handle, px(300.));
        assert_eq!(sidebar_width_px(cx, handle), px(300.));

        let after_tree_width = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
                window.find("key-tree-container").bounds().size.width
            })
            .expect("the window is open");

        assert!(
            (after_tree_width - before_tree_width).abs() <= px(1.0),
            "key tree width drifted during sidebar resize: before={before_tree_width:?}, after={after_tree_width:?}"
        );
    }
}
