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

//! Shared theme-derived colors, so the same surface reads identically across
//! views instead of each recomputing (and drifting from) the value.

use gpui::{App, Hsla, hsla, rgb};
use gpui_kit::component::{ActiveTheme, Colorize};

/// How far a card surface is lifted off the theme background — lightened in
/// dark themes, darkened in light. Note that gpui-component's `lighten` scales
/// lightness multiplicatively (`l * (1.0 + factor)`), so on a dark ground
/// (`l ≈ 0.039`) a factor of `1.0` lifts it by ~0.039 to ~0.078, matching the
/// subtle step of `darken(0.02)` in light themes.
const CARD_LIGHTEN_DARK: f32 = 1.0;
const CARD_DARKEN_LIGHT: f32 = 0.02;

/// Master color palette for cluster slot bar and node load cards (cycled by node index).
const TOPOLOGY_MASTER_PALETTE_DARK: [u32; 8] = [
    0x4c_8b_f5, // blue
    0x69_b0_83, // green
    0xe5_a5_4b, // amber
    0xe0_6c_75, // red
    0xc6_78_dd, // purple
    0x56_b6_c2, // cyan
    0xd1_9a_66, // orange
    0xab_b2_bf, // grey
];

const TOPOLOGY_MASTER_PALETTE_LIGHT: [u32; 8] = [
    0x25_63_eb, // blue
    0x15_80_3d, // green
    0xb4_53_09, // amber
    0xdc_26_26, // red
    0x93_33_ea, // purple
    0x0e_74_90, // cyan
    0xc2_41_0c, // orange
    0x47_55_69, // slate
];

/// Shared card surface color: one small step off the theme background. Used by
/// the server cards (Home) and the config-editor cards so the two match.
pub fn card_background(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        cx.theme().background.lighten(CARD_LIGHTEN_DARK)
    } else {
        cx.theme().background.darken(CARD_DARKEN_LIGHT)
    }
}

/// Recessed trough background for the workspace tab bar, ensuring inactive
/// tabs sit visibly distinct from the active tab's `background` fill even
/// on named themes where `tab_bar` falls back to `background`.
pub fn workspace_tab_bar_background(cx: &App) -> Hsla {
    let theme = cx.theme();
    let bg = theme.background;
    let tab_bar = theme.tab_bar;
    if (tab_bar.l - bg.l).abs() >= 0.03 {
        tab_bar
    } else if theme.is_dark() {
        if bg.l > 0.08 {
            bg.darken(0.22)
        } else {
            card_background(cx)
        }
    } else {
        bg.darken(0.04)
    }
}

/// Healthy link / latency indicator green, tuned for 4.5:1+ contrast in both themes.
pub fn healthy_color(dark: bool) -> Hsla {
    rgb(if dark { 0x69b083 } else { 0x1a7f37 }).into()
}

/// Selected database accent icon / monogram color in the sidebar.
pub fn sidebar_accent_color(dark: bool) -> Hsla {
    rgb(if dark { 0x6b95c4 } else { 0x2563eb }).into()
}

/// Subtle container `(background, border)` wrapping the active connected
/// server and its nested shortcut tools in the sidebar so the parent-child
/// unit separates cleanly from sibling connections in both themes.
pub fn sidebar_active_group_surface(cx: &App) -> (Hsla, Hsla) {
    let theme = cx.theme();
    let (bg_mix, border_mix) = if theme.is_dark() { (0.055, 0.08) } else { (0.035, 0.06) };
    let base = theme.sidebar;
    let fg = theme.sidebar_foreground;
    let bg = base.mix(fg, bg_mix);
    let border = base.blend(theme.sidebar_border).mix(fg, border_mix);
    (bg, border)
}

/// Production-environment banner and chip `(background, foreground)` pair.
pub fn prod_banner_colors(dark: bool) -> (Hsla, Hsla) {
    if dark {
        (rgb(0x3f1a2e).into(), rgb(0xf9a8d4).into())
    } else {
        (rgb(0xfdf2f8).into(), rgb(0xbe185d).into())
    }
}

/// Warm amber for expiring-soon (`< 1h`) TTL chips, accessible on both light and dark rows.
pub fn ttl_warning_color(dark: bool) -> Hsla {
    rgb(if dark { 0xcba26a } else { 0x8f5b00 }).into()
}

/// Monospace hex-dump address column foreground color.
pub fn hex_address_color(dark: bool) -> Hsla {
    if dark {
        hsla(0.108, 0.66, 0.69, 1.0)
    } else {
        rgb(0x9a5504).into()
    }
}

/// Theme-aware modal / palette backdrop scrim for a given polarity.
///
/// Light mode keeps a crisp neutral tint (`0.40`), while dark mode deepens the
/// scrim (`0.65`) so bright syntax-highlighted content behind floating palettes
/// visibly recedes for clear focal separation.
pub fn overlay_backdrop_color_for_mode(dark: bool) -> Hsla {
    if dark {
        hsla(0., 0., 0., 0.65)
    } else {
        hsla(0., 0., 0., 0.40)
    }
}

/// Standard modal / palette backdrop scrim, tuned for the active theme's polarity.
pub fn overlay_backdrop_color(cx: &App) -> Hsla {
    overlay_backdrop_color_for_mode(cx.theme().is_dark())
}

/// Canvas surface fill for pixel-grid bitmap and geo plots.
pub fn canvas_surface_background(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0x1a1d21).into()
    } else {
        cx.theme().muted
    }
}

/// High-contrast `(module_foreground, quiet_zone_background)` pair for QR codes
/// so phone cameras scan reliably in both light and dark UI themes.
pub fn qr_code_colors() -> (Hsla, Hsla) {
    (rgb(0x111827).into(), rgb(0xffffff).into())
}

/// Geospatial plot marker `(base, highlight)` colors per theme polarity.
pub fn geo_node_colors(dark: bool) -> (Hsla, Hsla) {
    if dark {
        (rgb(0x4fd1c5).into(), rgb(0x9af5ea).into())
    } else {
        (rgb(0x0f766e).into(), rgb(0x0d9488).into())
    }
}

/// Deterministic palette color for a cluster master node by index.
pub fn topology_master_color(index: usize, dark: bool) -> Hsla {
    let palette = if dark {
        &TOPOLOGY_MASTER_PALETTE_DARK
    } else {
        &TOPOLOGY_MASTER_PALETTE_LIGHT
    };
    rgb(palette[index % palette.len()]).into()
}

/// Heat color ramp for cluster load ratios in `0.0..=1.0` (green -> amber -> red).
pub fn topology_heat_color(ratio: f32, dark: bool) -> Hsla {
    let r = ratio.clamp(0.0, 1.0);
    let lerp_rgb = |from: (u8, u8, u8), to: (u8, u8, u8), t: f32| -> Hsla {
        let red = (from.0 as f32 + t * (to.0 as f32 - from.0 as f32)) as u8;
        let green = (from.1 as f32 + t * (to.1 as f32 - from.1 as f32)) as u8;
        let blue = (from.2 as f32 + t * (to.2 as f32 - from.2 as f32)) as u8;
        rgb(u32::from_be_bytes([0, red, green, blue])).into()
    };
    let (low, mid, high) = if dark {
        ((0x69, 0xb0, 0x83), (0xe5, 0xa5, 0x4b), (0xe0, 0x6c, 0x75))
    } else {
        ((0x15, 0x80, 0x3d), (0xb4, 0x53, 0x09), (0xdc, 0x26, 0x26))
    };
    if r < 0.5 {
        lerp_rgb(low, mid, r * 2.0)
    } else {
        lerp_rgb(mid, high, (r - 0.5) * 2.0)
    }
}

/// WCAG 2.x contrast ratio of two opaque colors — used to choose high-contrast
/// foreground ink on dynamic swatches and to verify AA 4.5:1 in tests.
pub fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
    let luminance = |color: Hsla| {
        let gpui::Rgba { r, g, b, .. } = gpui::Rgba::from(color);
        let linear = |c: f32| {
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_semantic_colors_meet_wcag_aa_contrast() {
        let light_bgs: [Hsla; 2] = [rgb(0xffffff).into(), rgb(0xf4f4f5).into()];
        let dark_bgs: [Hsla; 3] = [rgb(0x0a0a0a).into(), rgb(0x18181b).into(), rgb(0x1a1d21).into()];

        for bg in light_bgs {
            assert!(contrast_ratio(healthy_color(false), bg) >= 4.5);
            assert!(contrast_ratio(sidebar_accent_color(false), bg) >= 4.5);
            assert!(contrast_ratio(ttl_warning_color(false), bg) >= 4.5);
            assert!(contrast_ratio(hex_address_color(false), bg) >= 4.5);
        }
        for bg in dark_bgs {
            assert!(contrast_ratio(healthy_color(true), bg) >= 4.5);
            assert!(contrast_ratio(sidebar_accent_color(true), bg) >= 4.5);
            assert!(contrast_ratio(ttl_warning_color(true), bg) >= 4.5);
            assert!(contrast_ratio(hex_address_color(true), bg) >= 4.5);
        }

        for dark in [false, true] {
            let (bg, fg) = prod_banner_colors(dark);
            assert!(
                contrast_ratio(bg, fg) >= 4.5,
                "prod_banner_colors(dark={dark}) failed 4.5:1"
            );
        }
    }

    #[test]
    fn graphical_palettes_meet_non_text_contrast() {
        let light_bgs: [Hsla; 2] = [rgb(0xffffff).into(), rgb(0xf4f4f5).into()];
        let dark_bgs: [Hsla; 3] = [rgb(0x0a0a0a).into(), rgb(0x18181b).into(), rgb(0x1a1d21).into()];

        for (dark, bgs) in [(false, light_bgs.as_slice()), (true, dark_bgs.as_slice())] {
            let (base, highlight) = geo_node_colors(dark);
            for &bg in bgs {
                assert!(contrast_ratio(base, bg) >= 3.0, "geo base failed dark={dark}");
                assert!(contrast_ratio(highlight, bg) >= 3.0, "geo highlight failed dark={dark}");
            }
            for ix in 0..8 {
                let c = topology_master_color(ix, dark);
                for &bg in bgs {
                    assert!(
                        contrast_ratio(c, bg) >= 3.0,
                        "topology_master_color({ix}, dark={dark}) failed 3.0:1"
                    );
                }
            }
            for step in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let c = topology_heat_color(step, dark);
                for &bg in bgs {
                    assert!(
                        contrast_ratio(c, bg) >= 3.0,
                        "topology_heat_color({step}, dark={dark}) failed 3.0:1"
                    );
                }
            }
        }
    }

    #[test]
    fn overlay_backdrop_color_deepens_in_dark_mode() {
        let light = overlay_backdrop_color_for_mode(false);
        let dark = overlay_backdrop_color_for_mode(true);
        assert!((light.a - 0.40).abs() < 0.01, "light scrim alpha: {}", light.a);
        assert!((dark.a - 0.65).abs() < 0.01, "dark scrim alpha: {}", dark.a);
        assert!(dark.a > light.a);
    }

    #[gpui::test]
    fn overlay_backdrop_color_follows_active_theme(cx: &mut gpui::TestAppContext) {
        use crate::test_support::init_ui;
        use gpui_kit::component::{Theme, ThemeMode};

        init_ui(cx);
        cx.update(|cx| Theme::change(ThemeMode::Light, None, cx));
        let light = cx.read(overlay_backdrop_color);
        cx.update(|cx| Theme::change(ThemeMode::Dark, None, cx));
        let dark = cx.read(overlay_backdrop_color);

        assert_eq!(light, overlay_backdrop_color_for_mode(false));
        assert_eq!(dark, overlay_backdrop_color_for_mode(true));
        assert!(dark.a > light.a);
    }

    #[gpui::test]
    fn card_background_has_distinct_hover_separation_in_light_and_dark(cx: &mut gpui::TestAppContext) {
        use crate::test_support::init_ui;
        use gpui_kit::component::{Theme, ThemeMode};
        use zedis_ui::card_hover_colors;

        init_ui(cx);
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            cx.update(|cx| Theme::change(mode, None, cx));
            cx.read(|cx| {
                let bg = card_background(cx);
                let hover = card_hover_colors(cx.theme(), Some(bg));
                assert!(
                    (hover.background.l - bg.l).abs() >= 0.04,
                    "card hover must contrast with card_background in {mode:?}: bg={bg:?}, hover={:?}",
                    hover.background
                );
                assert_ne!(hover.border, cx.theme().border);
            });
        }
    }

    #[gpui::test]
    fn sidebar_active_group_surface_separates_from_sidebar_in_light_and_dark(cx: &mut gpui::TestAppContext) {
        use crate::test_support::init_ui;
        use gpui_kit::component::{Theme, ThemeMode};

        init_ui(cx);
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            cx.update(|cx| Theme::change(mode, None, cx));
            cx.read(|cx| {
                let sidebar = cx.theme().sidebar;
                let (bg, border) = sidebar_active_group_surface(cx);
                assert!(
                    (bg.l - sidebar.l).abs() >= 0.025,
                    "active group surface must separate from sidebar in {mode:?}: sidebar={sidebar:?}, bg={bg:?}"
                );
                assert!(
                    (border.l - bg.l).abs() >= 0.04,
                    "active group border must separate from group bg in {mode:?}: bg={bg:?}, border={border:?}"
                );
            });
        }
    }

    #[test]
    fn qr_code_colors_preserve_high_contrast() {
        let (fg, bg) = qr_code_colors();
        assert!(fg.l < 0.2, "QR modules must stay dark: {fg:?}");
        assert!(bg.l > 0.9, "QR quiet zone must stay light: {bg:?}");
    }
}
