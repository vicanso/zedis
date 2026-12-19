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

//! Pointer handling for [`ZedisGeoMap`]'s canvas — cursor-anchored zoom,
//! drag-pan that always lets go, hit-testing — and the edge-aware placement
//! of the hover tooltip.

use super::*;

/// Smallest and largest user zoom on top of the fit-to-bounds scale.
const MIN_ZOOM: f32 = 0.2;
const MAX_ZOOM: f32 = 50.0;
/// Zoom step per wheel notch.
const ZOOM_STEP: f32 = 1.1;

/// Gap between the hovered point and its tooltip (pixels).
const TOOLTIP_GAP: f32 = 12.0;
/// Widest the tooltip is allowed to grow (pixels).
const TOOLTIP_MAX_W: f32 = 260.0;
/// Narrowest width the tooltip is squeezed to before it would overlap
/// the point instead (pixels).
const TOOLTIP_MIN_W: f32 = 120.0;
/// Laid-out height of the two `text_xs` lines plus padding and border,
/// used to decide whether the tooltip fits below the point (pixels).
const TOOLTIP_EST_H: f32 = 44.0;
/// Space kept between the tooltip and the canvas edge (pixels).
const TOOLTIP_MARGIN: f32 = 4.0;

/// Which edge of the canvas a tooltip axis is measured from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum TooltipEdge {
    /// Inset from the left / top edge (tooltip to the right of / below the point).
    Start(f32),
    /// Inset from the right / bottom edge (tooltip to the left of / above the point).
    End(f32),
}

/// Where the hover tooltip sits inside the canvas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TooltipPlacement {
    pub(super) x: TooltipEdge,
    pub(super) y: TooltipEdge,
    /// Width cap so the tooltip never runs past the canvas edge.
    pub(super) max_w: f32,
}

/// The offset that keeps the world point under `cursor` pinned there when
/// the zoom changes by `ratio` (new zoom / old zoom).
///
/// [`project`] puts a world point at `center + (w - c) * k + offset`;
/// solving for the offset that leaves that screen position unchanged when
/// `k` becomes `k * ratio` gives `(cursor - center) * (1 - ratio) +
/// offset * ratio` — independent of the data's bounding box.
pub(super) fn zoom_about(cursor: Point<f32>, center: Point<f32>, offset: Point<f32>, ratio: f32) -> Point<f32> {
    point(
        (cursor.x - center.x) * (1.0 - ratio) + offset.x * ratio,
        (cursor.y - center.y) * (1.0 - ratio) + offset.y * ratio,
    )
}

/// Place the tooltip for a point at canvas-local `(sx, sy)` in a `vw × vh`
/// canvas: right of and below the point by default, flipped to the left
/// near the right edge and above near the bottom edge, and clamped inside
/// the canvas so `overflow_hidden` never cuts it off.
///
/// Flipped axes are anchored by the far edge (`right` / `bottom`), so the
/// tooltip's real laid-out size never has to be known.
pub(super) fn tooltip_placement(sx: f32, sy: f32, vw: f32, vh: f32) -> TooltipPlacement {
    // Insets are kept within the canvas even when the point itself has
    // been panned out of view (the side list can hover any point).
    let max_x_inset = (vw - TOOLTIP_MARGIN - TOOLTIP_MIN_W).max(TOOLTIP_MARGIN);
    let max_y_inset = (vh - TOOLTIP_MARGIN - TOOLTIP_EST_H).max(TOOLTIP_MARGIN);

    let right_space = vw - (sx + TOOLTIP_GAP) - TOOLTIP_MARGIN;
    let left_space = sx - TOOLTIP_GAP - TOOLTIP_MARGIN;
    let (x, inset) = if right_space >= TOOLTIP_MAX_W || right_space >= left_space {
        let inset = (sx + TOOLTIP_GAP).clamp(TOOLTIP_MARGIN, max_x_inset);
        (TooltipEdge::Start(inset), inset)
    } else {
        let inset = (vw - sx + TOOLTIP_GAP).clamp(TOOLTIP_MARGIN, max_x_inset);
        (TooltipEdge::End(inset), inset)
    };
    let max_w = (vw - TOOLTIP_MARGIN - inset).clamp(0.0, TOOLTIP_MAX_W);

    let below_space = vh - (sy + TOOLTIP_GAP) - TOOLTIP_MARGIN;
    let above_space = sy - TOOLTIP_GAP - TOOLTIP_MARGIN;
    let y = if below_space >= TOOLTIP_EST_H || below_space >= above_space {
        TooltipEdge::Start((sy + TOOLTIP_GAP).clamp(TOOLTIP_MARGIN, max_y_inset))
    } else {
        TooltipEdge::End((vh - sy + TOOLTIP_GAP).clamp(TOOLTIP_MARGIN, max_y_inset))
    };

    TooltipPlacement { x, y, max_w }
}

impl ZedisGeoMap {
    /// Local cursor position (canvas-relative pixels) for a window event.
    pub(super) fn local(&self, position: Point<Pixels>) -> Option<Point<f32>> {
        let vp = self.viewport.get()?;
        Some(point(
            (position.x - vp.origin.x).as_f32(),
            (position.y - vp.origin.y).as_f32(),
        ))
    }

    /// Wheel zoom, anchored on the cursor: the coordinate under the pointer
    /// stays under it, the way every map zooms.
    pub(super) fn on_scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let dy = event.delta.pixel_delta(px(20.0)).y.as_f32();
        if dy == 0.0 {
            return;
        }
        let factor = if dy > 0.0 { ZOOM_STEP } else { 1.0 / ZOOM_STEP };
        let zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        if zoom == self.zoom {
            return;
        }
        if let (Some(vp), Some(local)) = (self.viewport.get(), self.local(event.position)) {
            let center = point(vp.size.width.as_f32() / 2.0, vp.size.height.as_f32() / 2.0);
            self.offset = zoom_about(local, center, self.offset, zoom / self.zoom);
            self.cursor = Some(local);
        }
        self.zoom = zoom;
        // Points moved under a still cursor: what it hovers may have changed.
        self.hovered = self.cursor.and_then(|c| self.hit_test(c));
        cx.notify();
    }

    pub(super) fn on_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        // Shift+click measures: pick data nodes (A then B); a 3rd pick or a
        // click on empty space resets the ruler.
        if event.modifiers.shift {
            if let Some(local) = self.local(event.position) {
                match self.hit_test(local) {
                    Some(ix) => {
                        if self.ruler.len() >= 2 {
                            self.ruler.clear();
                        }
                        self.ruler.push(ix);
                    }
                    None => self.ruler.clear(),
                }
                cx.notify();
            }
            return;
        }
        // A normal click dismisses any active measurement.
        if !self.ruler.is_empty() {
            self.ruler.clear();
        }
        self.dragging = true;
        self.drag_last = event.position;
        cx.notify();
    }

    /// Ends a drag-pan, wherever the button came up — over the canvas
    /// (`on_mouse_up`) or past its edge (`on_mouse_up_out`).
    pub(super) fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.dragging {
            self.dragging = false;
            cx.notify();
        }
    }

    pub(super) fn on_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.dragging {
            if event.pressed_button == Some(MouseButton::Left) {
                let dx = (event.position.x - self.drag_last.x).as_f32();
                let dy = (event.position.y - self.drag_last.y).as_f32();
                self.offset.x += dx;
                self.offset.y += dy;
                self.drag_last = event.position;
                cx.notify();
                return;
            }
            // The release happened somewhere no listener saw (another
            // window, a system gesture): a plain move must not pan.
            self.dragging = false;
        }
        let Some(local) = self.local(event.position) else {
            return;
        };
        self.cursor = Some(local);
        self.hovered = self.hit_test(local);
        cx.notify();
    }

    /// Find the nearest point within [`HIT_RADIUS`] of the local cursor.
    pub(super) fn hit_test(&self, local: Point<f32>) -> Option<usize> {
        let vp = self.viewport.get()?;
        let data = self.data.as_ref()?;
        let (vw, vh) = (vp.size.width.as_f32(), vp.size.height.as_f32());
        let mut best: Option<(usize, f32)> = None;
        for (ix, p) in data.points.iter().enumerate() {
            let (sx, sy) = project(p.wx, p.wy, data.bbox, vw, vh, self.zoom, self.offset);
            let d = (sx - local.x).hypot(sy - local.y);
            if d <= HIT_RADIUS && best.is_none_or(|(_, bd)| d < bd) {
                best = Some((ix, d));
            }
        }
        best.map(|(ix, _)| ix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_ui;
    use gpui::{AnyWindowHandle, Modifiers, MouseUpEvent, PlatformInput, ScrollDelta, TestAppContext};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;

    // The fit view leaves room for the hover halo, so a point on the data's
    // edge is never drawn as a half circle.
    const _: () = assert!(FIT_PADDING >= HALO_RADIUS);

    const BBOX: (f32, f32, f32, f32) = (0.70, 0.38, 0.84, 0.42);

    fn world_at(local: Point<f32>, vw: f32, vh: f32, zoom: f32, offset: Point<f32>) -> (f64, f64) {
        unproject(local, BBOX, vw, vh, zoom, offset)
    }

    #[test]
    fn zoom_about_keeps_the_coordinate_under_the_cursor() {
        let (vw, vh) = (640.0, 420.0);
        let center = point(vw / 2.0, vh / 2.0);
        let mut zoom = 1.0;
        let mut offset = point(35.0, -20.0);
        // Off-centre in every quadrant, zooming in and out.
        for (cursor, ratio) in [
            (point(40.0, 30.0), 1.1),
            (point(600.0, 400.0), 1.1),
            (point(500.0, 60.0), 1.0 / 1.1),
            (point(90.0, 380.0), 3.0),
        ] {
            let before = world_at(cursor, vw, vh, zoom, offset);
            offset = zoom_about(cursor, center, offset, ratio);
            zoom *= ratio;
            let after = world_at(cursor, vw, vh, zoom, offset);
            assert!((before.0 - after.0).abs() < 1e-3, "lon drifted: {before:?} → {after:?}");
            assert!((before.1 - after.1).abs() < 1e-3, "lat drifted: {before:?} → {after:?}");
        }
    }

    #[test]
    fn zoom_about_the_centre_leaves_an_untouched_view_untouched() {
        let center = point(320.0, 210.0);
        assert_eq!(zoom_about(center, center, point(0.0, 0.0), 2.0), point(0.0, 0.0));
    }

    #[test]
    fn tooltip_sits_right_and_below_with_room() {
        let placement = tooltip_placement(100.0, 100.0, 800.0, 600.0);
        assert_eq!(placement.x, TooltipEdge::Start(112.0));
        assert_eq!(placement.y, TooltipEdge::Start(112.0));
        assert_eq!(placement.max_w, TOOLTIP_MAX_W);
    }

    #[test]
    fn tooltip_flips_left_near_the_right_edge_and_up_near_the_bottom() {
        let (vw, vh) = (800.0, 600.0);
        let placement = tooltip_placement(780.0, 590.0, vw, vh);
        // Anchored by its right edge 12 px left of the point …
        assert_eq!(placement.x, TooltipEdge::End(vw - 780.0 + TOOLTIP_GAP));
        // … and by its bottom edge 12 px above it.
        assert_eq!(placement.y, TooltipEdge::End(vh - 590.0 + TOOLTIP_GAP));
        assert_eq!(placement.max_w, TOOLTIP_MAX_W);
    }

    #[test]
    fn tooltip_stays_inside_a_narrow_canvas_and_for_points_out_of_view() {
        // Too narrow for the full width on either side: the wider side wins
        // and the width is capped to what is left.
        let placement = tooltip_placement(150.0, 20.0, 320.0, 200.0);
        let TooltipEdge::Start(left) = placement.x else {
            panic!("the wider right side wins: {placement:?}");
        };
        assert!(left + placement.max_w <= 320.0 - TOOLTIP_MARGIN + 0.01, "{placement:?}");

        // A point panned past the bottom-right corner keeps its tooltip in.
        let placement = tooltip_placement(2000.0, 2000.0, 800.0, 600.0);
        let (TooltipEdge::End(right), TooltipEdge::End(bottom)) = (placement.x, placement.y) else {
            panic!("flipped on both axes: {placement:?}");
        };
        assert!(right >= TOOLTIP_MARGIN && right + placement.max_w <= 800.0 - TOOLTIP_MARGIN + 0.01);
        assert!(bottom >= TOOLTIP_MARGIN && bottom + TOOLTIP_EST_H <= 600.0 - TOOLTIP_MARGIN + 0.01);

        // And one panned past the top-left corner.
        let placement = tooltip_placement(-500.0, -500.0, 800.0, 600.0);
        assert_eq!(placement.x, TooltipEdge::Start(TOOLTIP_MARGIN));
        assert_eq!(placement.y, TooltipEdge::Start(TOOLTIP_MARGIN));
    }

    fn sample() -> GeoData {
        let member = |name: &str, lon, lat| GeoMember {
            member: name.to_string(),
            position: Some((lon, lat)),
        };
        project_geo(GeoSample {
            total: 3,
            members: vec![
                member("beijing", 116.39, 39.90),
                member("shanghai", 121.47, 31.23),
                member("guangzhou", 113.26, 23.13),
            ],
        })
    }

    /// A map with [`sample`] points, laid out in a window.
    fn open_map(cx: &mut TestAppContext) -> (Entity<ZedisGeoMap>, AnyWindowHandle) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::new_for_test("geo-map-test-srv"));
        let mut map = None;
        let handle = cx.open_window(size(px(1000.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisGeoMap::new(server_state.clone(), window, cx));
            map = Some(view.clone());
            Root::new(view, window, cx)
        });
        let map = map.expect("geo map created");
        cx.update_window(handle.into(), |_, window, cx| {
            map.update(cx, |this, _| this.data = Some(sample()));
            window.render_frame(cx);
        })
        .expect("window open");
        (map, handle.into())
    }

    fn viewport(map: &Entity<ZedisGeoMap>, cx: &mut TestAppContext) -> Bounds<Pixels> {
        cx.read(|cx| map.read(cx).viewport.get()).expect("canvas painted")
    }

    fn dispatch(cx: &mut TestAppContext, handle: AnyWindowHandle, event: PlatformInput) {
        cx.update_window(handle, |_, window, cx| {
            let _ = window.dispatch_event(event, cx);
            window.render_frame(cx);
        })
        .expect("window open");
        cx.run_until_parked();
    }

    fn move_to(position: Point<Pixels>, pressed_button: Option<MouseButton>) -> PlatformInput {
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button,
            modifiers: Modifiers::default(),
        })
    }

    fn button(down: bool, position: Point<Pixels>) -> PlatformInput {
        if down {
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            })
        } else {
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            })
        }
    }

    #[gpui::test]
    fn wheel_zoom_off_centre_keeps_the_hovered_coordinate_still(cx: &mut TestAppContext) {
        let (map, handle) = open_map(cx);
        let vp = viewport(&map, cx);
        // Well off the canvas centre, towards its top-left.
        let local = point(vp.size.width.as_f32() * 0.2, vp.size.height.as_f32() * 0.25);
        let position = point(vp.origin.x + px(local.x), vp.origin.y + px(local.y));
        let world = |cx: &mut TestAppContext| {
            cx.read(|cx| {
                let this = map.read(cx);
                let data = this.data.as_ref().expect("sample loaded");
                unproject(
                    local,
                    data.bbox,
                    vp.size.width.as_f32(),
                    vp.size.height.as_f32(),
                    this.zoom,
                    this.offset,
                )
            })
        };
        let before = world(cx);
        for _ in 0..3 {
            dispatch(
                cx,
                handle,
                PlatformInput::Scroll(ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.), px(20.))),
                    ..Default::default()
                }),
            );
        }
        let zoom = cx.read(|cx| map.read(cx).zoom);
        assert!(zoom > 1.3, "three notches zoomed in, got {zoom}");
        let after = world(cx);
        assert!((before.0 - after.0).abs() < 1e-3, "lon drifted: {before:?} → {after:?}");
        assert!((before.1 - after.1).abs() < 1e-3, "lat drifted: {before:?} → {after:?}");
    }

    #[gpui::test]
    fn a_drag_released_past_the_canvas_edge_stops_panning(cx: &mut TestAppContext) {
        let (map, handle) = open_map(cx);
        let vp = viewport(&map, cx);
        let start = point(vp.origin.x + px(200.), vp.origin.y + px(200.));
        let moved = point(start.x + px(40.), start.y + px(30.));

        dispatch(cx, handle, move_to(start, None));
        dispatch(cx, handle, button(true, start));
        dispatch(cx, handle, move_to(moved, Some(MouseButton::Left)));
        let (dragging, offset) = cx.read(|cx| (map.read(cx).dragging, map.read(cx).offset));
        assert!(dragging);
        assert_eq!(offset, point(40.0, 30.0), "drag pans 1:1");

        // Released over the side list, left of the canvas.
        let outside = point(vp.origin.x - px(60.), start.y);
        assert!(!vp.contains(&outside));
        dispatch(cx, handle, button(false, outside));
        assert!(!cx.read(|cx| map.read(cx).dragging), "mouse-up outside ends the drag");

        // Coming back over the canvas with no button held does not pan.
        dispatch(cx, handle, move_to(start, None));
        assert_eq!(cx.read(|cx| map.read(cx).offset), point(40.0, 30.0));
    }

    #[gpui::test]
    fn a_move_without_the_button_held_ends_a_stale_drag(cx: &mut TestAppContext) {
        let (map, handle) = open_map(cx);
        let vp = viewport(&map, cx);
        let start = point(vp.origin.x + px(150.), vp.origin.y + px(150.));

        dispatch(cx, handle, move_to(start, None));
        dispatch(cx, handle, button(true, start));
        assert!(cx.read(|cx| map.read(cx).dragging));
        // The release never reached the window (another app took it).
        dispatch(cx, handle, move_to(point(start.x + px(80.), start.y), None));
        let (dragging, offset) = cx.read(|cx| (map.read(cx).dragging, map.read(cx).offset));
        assert!(!dragging, "a buttonless move ends the drag");
        assert_eq!(offset, point(0.0, 0.0), "and does not pan");
    }
}
