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
use gpui::{Pixels, px};

/// User-facing application name (window title, menus, About).
pub const APP_NAME: &str = "Zedis";

/// Freedesktop / Wayland `app_id` for AppImage and tarball installs.
///
/// Must match the desktop file id (`zedis.desktop` → `zedis`) and the
/// `Icon=` / `StartupWMClass` fields so KDE/GNOME can resolve the name and
/// icon. Flatpak overrides this at runtime via `$FLATPAK_ID`
/// (`io.github.vicanso.zedis`) — see [`linux_app_id`].
pub const APP_ID: &str = "zedis";

/// Wayland/X11 application id for the running process.
///
/// Flatpak exports `FLATPAK_ID` matching the manifest `app-id`
/// (`io.github.vicanso.zedis`); elsewhere we use [`APP_ID`] so
/// AppImage/`zedis.desktop` icon lookup works.
pub fn linux_app_id() -> String {
    std::env::var("FLATPAK_ID")
        .ok()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| APP_ID.to_string())
}

pub const SIDEBAR_WIDTH: Pixels = px(180.0);
pub const SIDEBAR_MIN_WIDTH: Pixels = px(160.0);
pub const SIDEBAR_MAX_WIDTH: Pixels = px(400.0);
pub const SIDEBAR_COLLAPSED_WIDTH: Pixels = px(52.0);
/// Window widths strictly below this auto-collapse the navigation sidebar
/// into its icon rail unless the user explicitly pinned it expanded/collapsed.
pub const SIDEBAR_AUTO_COLLAPSE_WIDTH: Pixels = px(1100.0);
pub const CONTENT_MIN_WIDTH: Pixels = px(600.0);
pub const KEY_TREE_MIN_WIDTH: Pixels = px(280.0);
pub const KEY_TREE_DEFAULT_WIDTH: Pixels = px(330.0);
pub const KEY_TREE_MAX_WIDTH: Pixels = px(800.0);
/// Cap on the default (unresized) key-tree width relative to `content_width`.
pub const KEY_TREE_DEFAULT_MAX_RATIO: f32 = 0.30;
pub const EDITOR_MIN_WIDTH: Pixels = px(270.0);
pub const STATUS_BAR_HEIGHT: Pixels = px(35.0);
pub const EDITOR_KEY_BAR_HEIGHT: Pixels = px(40.0);

const BASE_REM_PX: f32 = 14.0;

/// Scales [`STATUS_BAR_HEIGHT`] proportionally when UI font size grows beyond 14 px.
pub fn status_bar_height(rem_size: Pixels) -> Pixels {
    (rem_size * (STATUS_BAR_HEIGHT.as_f32() / BASE_REM_PX))
        .max(STATUS_BAR_HEIGHT)
        .round()
}

/// Scales [`KEY_TREE_MIN_WIDTH`] proportionally when UI font size grows beyond 14 px.
pub fn key_tree_min_width(rem_size: Pixels) -> Pixels {
    (rem_size * (KEY_TREE_MIN_WIDTH.as_f32() / BASE_REM_PX))
        .clamp(KEY_TREE_MIN_WIDTH, KEY_TREE_MAX_WIDTH)
        .round()
}

/// Scales [`KEY_TREE_DEFAULT_WIDTH`] proportionally when UI font size grows beyond 14 px.
pub fn key_tree_default_width(rem_size: Pixels) -> Pixels {
    (rem_size * (KEY_TREE_DEFAULT_WIDTH.as_f32() / BASE_REM_PX))
        .clamp(KEY_TREE_DEFAULT_WIDTH, KEY_TREE_MAX_WIDTH)
        .round()
}

/// Scales [`EDITOR_KEY_BAR_HEIGHT`] proportionally when UI font size grows beyond 14 px.
pub fn editor_key_bar_height(rem_size: Pixels) -> Pixels {
    (rem_size * (40.0 / BASE_REM_PX)).max(EDITOR_KEY_BAR_HEIGHT).round()
}

/// Scales [`SIDEBAR_WIDTH`] proportionally when UI font size grows beyond 14 px.
pub fn sidebar_width(rem_size: Pixels) -> Pixels {
    (rem_size * (180.0 / BASE_REM_PX)).max(SIDEBAR_WIDTH).round()
}

/// Scales [`SIDEBAR_MIN_WIDTH`] proportionally when UI font size grows beyond 14 px.
pub fn sidebar_min_width(rem_size: Pixels) -> Pixels {
    (rem_size * (160.0 / BASE_REM_PX)).max(SIDEBAR_MIN_WIDTH).round()
}

/// Maximum expanded sidebar width allowed for `viewport_width`, leaving at least
/// [`CONTENT_MIN_WIDTH`] for the right content column when the viewport is known.
pub fn sidebar_max_width(viewport_width: Pixels, min_width: Pixels) -> Pixels {
    if viewport_width <= Pixels::ZERO {
        return SIDEBAR_MAX_WIDTH.max(min_width);
    }
    SIDEBAR_MAX_WIDTH
        .min((viewport_width - CONTENT_MIN_WIDTH).max(min_width))
        .max(min_width)
        .round()
}

/// Scales [`SIDEBAR_COLLAPSED_WIDTH`] proportionally when UI font size grows beyond 14 px.
pub fn sidebar_collapsed_width(rem_size: Pixels) -> Pixels {
    (rem_size * (52.0 / BASE_REM_PX)).max(SIDEBAR_COLLAPSED_WIDTH).round()
}

/// Drag threshold (midpoint between minimum expanded width and collapsed rail)
/// below which dragging the sidebar border snaps it into the collapsed rail.
pub fn sidebar_collapse_threshold(rem_size: Pixels) -> Pixels {
    ((sidebar_min_width(rem_size) + sidebar_collapsed_width(rem_size)) * 0.5).round()
}

/// Effective rendered width of the sidebar given collapse state, user-preferred
/// width, current UI rem size, and window viewport width.
pub fn effective_sidebar_width(
    collapsed: bool,
    saved_width: Option<Pixels>,
    rem_size: Pixels,
    viewport_width: Pixels,
) -> Pixels {
    if collapsed {
        return sidebar_collapsed_width(rem_size);
    }
    let min_w = sidebar_min_width(rem_size);
    let max_w = sidebar_max_width(viewport_width, min_w);
    let preferred = saved_width.unwrap_or_else(|| sidebar_width(rem_size));
    preferred.clamp(min_w, max_w).round()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_sidebar_width_handles_defaults_clamping_and_collapse() {
        let base_rem = px(14.0);
        let wide_viewport = px(1280.0);

        // Default width without saved preference.
        assert_eq!(effective_sidebar_width(false, None, base_rem, wide_viewport), px(180.0));
        // Rem scaling at larger UI font size.
        assert_eq!(effective_sidebar_width(false, None, px(18.0), wide_viewport), px(231.0));

        // Custom widths clamp within [160, 400] on wide windows.
        assert_eq!(
            effective_sidebar_width(false, Some(px(120.0)), base_rem, wide_viewport),
            px(160.0)
        );
        assert_eq!(
            effective_sidebar_width(false, Some(px(260.0)), base_rem, wide_viewport),
            px(260.0)
        );
        assert_eq!(
            effective_sidebar_width(false, Some(px(500.0)), base_rem, wide_viewport),
            px(400.0)
        );

        // Narrow viewports preserve at least CONTENT_MIN_WIDTH without dropping below min_w.
        assert_eq!(
            effective_sidebar_width(false, Some(px(400.0)), base_rem, px(960.0)),
            px(360.0)
        );
        assert_eq!(
            effective_sidebar_width(false, Some(px(400.0)), base_rem, px(720.0)),
            px(160.0)
        );
        // Zero/unknown viewport falls back to static SIDEBAR_MAX_WIDTH.
        assert_eq!(
            effective_sidebar_width(false, Some(px(400.0)), base_rem, Pixels::ZERO),
            px(400.0)
        );

        // Collapsed rail ignores saved expanded width.
        assert_eq!(
            effective_sidebar_width(true, Some(px(260.0)), base_rem, wide_viewport),
            px(52.0)
        );
        assert_eq!(
            effective_sidebar_width(true, Some(px(260.0)), px(18.0), wide_viewport),
            px(67.0)
        );
    }

    #[test]
    fn sidebar_collapse_threshold_scales_with_rem() {
        assert_eq!(sidebar_collapse_threshold(px(14.0)), px(106.0));
        // At 18px rem: min = round(18 * 160 / 14) = 206, collapsed = round(18 * 52 / 14) = 67 -> 137
        assert_eq!(sidebar_collapse_threshold(px(18.0)), px(137.0));
    }

    #[test]
    fn key_tree_default_width_scales_with_rem() {
        assert_eq!(key_tree_default_width(px(14.0)), px(330.0));
        assert_eq!(key_tree_default_width(px(18.0)), px(424.0));
        assert_eq!(key_tree_default_width(px(20.0)), px(471.0));
    }
}
