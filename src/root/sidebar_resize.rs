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

use super::Zedis;
use crate::constants::{sidebar_collapse_threshold, sidebar_max_width, sidebar_min_width};
use crate::states::{ZedisGlobalStore, update_app_state_and_save_quiet, update_app_state_and_save_quiet_debounced};
use gpui::{AppContext, Axis, Context, DragMoveEvent, Empty, IntoElement, Pixels, Render, Window};
use gpui_kit::component::{InteractiveElementExt, resizable::resize_handle};

pub(super) const SIDEBAR_RESIZE_HANDLE_ID: &str = "sidebar-resize-handle";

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

impl Zedis {
    /// Straddling resize handle mounted along the seam between sidebar and content column.
    pub(super) fn sidebar_resize_handle(
        &self,
        saved_width: Option<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        resize_handle(SIDEBAR_RESIZE_HANDLE_ID, Axis::Horizontal)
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

    /// Update sidebar width (and collapse state across the midpoint threshold) during drag.
    pub(super) fn on_sidebar_drag_move(
        &mut self,
        event: &DragMoveEvent<ResizeSidebar>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let drag = event.drag(cx).clone();
        let raw_width = event.event.position.x - event.bounds.left();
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

        let (next_collapsed, next_saved) = if raw_width < collapse_threshold {
            // Preserve the pre-drag expanded width so clicking expand later returns there.
            (true, drag.start_saved_width)
        } else {
            (false, Some(raw_width.clamp(min_w, max_w).round()))
        };

        if next_collapsed == was_collapsed && next_saved == prev_saved {
            return;
        }

        store.update(cx, |state, _| {
            state.set_sidebar_collapsed(next_collapsed);
            state.set_sidebar_width(next_saved);
        });
        update_app_state_and_save_quiet_debounced(cx, "save_sidebar_layout", move |state, _| {
            state.set_sidebar_collapsed(next_collapsed);
            state.set_sidebar_width(next_saved);
        });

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
