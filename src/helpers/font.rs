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

use arc_swap::ArcSwap;
use gpui::{App, FontFallbacks, SharedString, Styled, px};
use gpui_kit::component::Theme;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

/// Bundled and registered at startup via `add_fonts` (see `main.rs` +
/// `assets/fonts/JetBrainsMono-*.ttf`), so it renders identically on every
/// platform with real Regular/Bold faces. The default when the user hasn't
/// chosen their own monospace font.
const DEFAULT_MONO_FONT: &str = "JetBrains Mono";
/// GPUI's portable system-UI-font token (`.AppleSystemUIFont` on macOS, Segoe
/// UI on Windows, the default sans on Linux). The default UI font.
const DEFAULT_UI_FONT: &str = ".SystemUIFont";

/// App-wide rem base (`1rem` / default body size). gpui-component ships 16
/// (CSS convention); 14 sits closer to native desktop body (~13pt on macOS)
/// without going as small as AppKit controls.
///
/// Written onto `Theme::font_size` so `Root` cascades it every frame. Must be
/// re-applied after every `Theme::change` / `apply_config` — those rebuild
/// Theme from stock defaults and reset `font_size` to 16.
pub const DEFAULT_UI_FONT_SIZE: f32 = 14.0;

/// Inclusive rem range, in whole pixels. Settings and ⌘+/⌘− share this.
pub const UI_FONT_SIZE_MIN: f32 = 12.0;
pub const UI_FONT_SIZE_MAX: f32 = 20.0;

/// Default value/code editor font size in pixels (matches gpui-component's
/// stock `Theme::mono_font_size`).
pub const DEFAULT_EDITOR_FONT_SIZE: f32 = 13.0;

/// Inclusive value/code editor font size range, in whole pixels.
pub const EDITOR_FONT_SIZE_MIN: f32 = 10.0;
pub const EDITOR_FONT_SIZE_MAX: f32 = 28.0;

/// Pin [`DEFAULT_UI_FONT_SIZE`] on the global theme after theme init or switch.
pub fn apply_default_ui_font_size(cx: &mut App) {
    Theme::global_mut(cx).font_size = px(DEFAULT_UI_FONT_SIZE);
}

/// Process-wide monospace family, read by every `.font_family(...)` mono call
/// site (~80 of them) so a settings change reaches all of them without
/// threading state through each. Overridden via [`apply_fonts`].
static MONO_FONT_FAMILY: LazyLock<ArcSwap<String>> =
    LazyLock::new(|| ArcSwap::from_pointee(DEFAULT_MONO_FONT.to_string()));

/// The UI family last applied, so [`reapply_fonts`] can put it back after a
/// theme application without a handle on the app state.
static UI_FONT_FAMILY: LazyLock<ArcSwap<String>> = LazyLock::new(|| ArcSwap::from_pointee(DEFAULT_UI_FONT.to_string()));

/// The value/code editor font size last applied, so [`reapply_fonts`] preserves
/// it across theme changes.
static EDITOR_FONT_SIZE: LazyLock<ArcSwap<f32>> = LazyLock::new(|| ArcSwap::from_pointee(DEFAULT_EDITOR_FONT_SIZE));

pub fn get_mono_font_family() -> String {
    MONO_FONT_FAMILY.load().as_ref().clone()
}

/// Normalize a user-entered family: trim, and treat empty as "use `default`".
/// GPUI's `font_family` is a *single* family name (not a CSS comma stack), so
/// a name is taken verbatim; an unresolvable one falls back at render time.
fn resolve_family<'a>(name: Option<&'a str>, default: &'a str) -> &'a str {
    name.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(default)
}

/// Apply the user's font choices for the whole app:
/// - the monospace global (all `get_mono_font_family()` call sites);
/// - the theme's `font_family` (which gpui-component's `Root` cascades to every
///   element) and `mono_font_family` (used by gpui-component's own widgets);
/// - the theme's light / dark config slots, so the next `Theme::change`
///   keeps the families.
///
/// `None`/empty falls back to the system UI font / bundled JetBrains Mono.
///
/// Every theme application (`Theme::change`, `apply_config`) rebuilds the
/// typography from stock defaults unless the config names a family, which is
/// why the slots are written too: a light / dark switch then keeps the
/// user's fonts. A named theme replaces the live values outright —
/// [`reapply_fonts`] after it. (gpui-component's mono-font probe, a full
/// font enumeration of ~100ms on macOS, runs once inside
/// `gpui_kit::component::init`'s own `Theme::change` and is cached for the
/// process; nothing here can move it.)
pub fn apply_fonts(cx: &mut App, ui_font: Option<&str>, mono_font: Option<&str>) {
    let ui = resolve_family(ui_font, DEFAULT_UI_FONT).to_string();
    let mono = resolve_family(mono_font, DEFAULT_MONO_FONT).to_string();
    MONO_FONT_FAMILY.store(Arc::new(mono.clone()));
    UI_FONT_FAMILY.store(Arc::new(ui.clone()));
    write_families(cx, ui, mono);
}

/// Put the families [`apply_fonts`] last recorded back onto the live theme and
/// its light / dark slots. Call after anything that applies a theme config
/// (`apply_named_theme`, `restore_default_themes`).
pub fn reapply_fonts(cx: &mut App) {
    let ui = UI_FONT_FAMILY.load().as_ref().clone();
    let mono = MONO_FONT_FAMILY.load().as_ref().clone();
    write_families(cx, ui, mono);
}

/// Apply the user's editor font size choice (value/code editors, JSON tree,
/// Hex viewer, and Diff) onto `Theme::mono_font_size` and its light/dark slots.
/// `None` resets to [`DEFAULT_EDITOR_FONT_SIZE`].
pub fn apply_editor_font_size(cx: &mut App, size_px: Option<f32>) {
    let size = size_px
        .map(|s| s.round().clamp(EDITOR_FONT_SIZE_MIN, EDITOR_FONT_SIZE_MAX))
        .unwrap_or(DEFAULT_EDITOR_FONT_SIZE);
    EDITOR_FONT_SIZE.store(Arc::new(size));
    write_editor_font_size(cx, size);
}

fn write_editor_font_size(cx: &mut App, size: f32) {
    let theme = Theme::global_mut(cx);
    theme.mono_font_size = px(size);
    for slot in [&mut theme.light_theme, &mut theme.dark_theme] {
        let mut config = (**slot).clone();
        config.mono_font_size = Some(size);
        *slot = Rc::new(config);
    }
    cx.refresh_windows();
}

fn write_families(cx: &mut App, ui: String, mono: String) {
    let ui = SharedString::from(ui);
    let mono = SharedString::from(mono);
    let editor_size = **EDITOR_FONT_SIZE.load();
    let theme = Theme::global_mut(cx);
    theme.font_family = ui.clone();
    theme.mono_font_family = mono.clone();
    theme.mono_font_size = px(editor_size);
    for slot in [&mut theme.light_theme, &mut theme.dark_theme] {
        let mut config = (**slot).clone();
        config.font_family = Some(ui.clone());
        config.mono_font_family = Some(mono.clone());
        config.mono_font_size = Some(editor_size);
        *slot = Rc::new(config);
    }
    cx.refresh_windows();
}

#[cfg(target_os = "windows")]
fn fallback_font_names() -> &'static [&'static str] {
    &[
        "Microsoft YaHei UI",
        "Microsoft YaHei",
        "Microsoft JhengHei UI",
        "Microsoft JhengHei",
        "Yu Gothic UI",
        "Malgun Gothic",
    ]
}

#[cfg(target_os = "linux")]
fn fallback_font_names() -> &'static [&'static str] {
    &[
        "Noto Sans CJK SC",
        "Noto Sans CJK TC",
        "Noto Sans CJK JP",
        "Noto Sans CJK KR",
        "WenQuanYi Micro Hei",
    ]
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn fallback_font_names() -> &'static [&'static str] {
    &[]
}

/// Returns platform CJK fallback fonts for UI and monospace text styles, or
/// `None` on macOS and wasm where the host text system handles fallbacks.
pub fn default_font_fallbacks() -> Option<FontFallbacks> {
    let names = fallback_font_names();
    if names.is_empty() {
        return None;
    }
    Some(FontFallbacks::from_fonts(
        names.iter().map(|name| (*name).to_string()).collect(),
    ))
}

/// Applies platform CJK font fallbacks to a root or container element so UI and
/// nested `.font_family(...)` monospace styles inherit them from `Window::text_style()`.
pub fn apply_font_fallbacks<E: Styled>(mut element: E) -> E {
    if let Some(fallbacks) = default_font_fallbacks() {
        element.text_style().font_fallbacks = Some(fallbacks);
    }
    element
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Refineable, TextStyle, div};

    #[test]
    fn platform_fallback_behavior_and_mono_inheritance() {
        let fallbacks = default_font_fallbacks();
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        assert!(fallbacks.is_some());
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        assert!(fallbacks.is_none());

        let mut styled = apply_font_fallbacks(div());
        assert_eq!(styled.text_style().font_fallbacks, fallbacks);

        // Explicit FontFallbacks on a parent text style must survive child
        // `.font_family(...)` overrides for monospace regions.
        let sample = FontFallbacks::from_fonts(vec!["Microsoft YaHei UI".to_string(), "Microsoft YaHei".to_string()]);
        let root_style = TextStyle {
            font_fallbacks: Some(sample.clone()),
            ..Default::default()
        };
        let mut mono_div = div().font_family("ZedMono Nerd Font");
        let mut refined = root_style.clone();
        refined.refine(mono_div.text_style());
        assert_eq!(refined.font().fallbacks, Some(sample));
        assert_eq!(refined.font().family.as_ref(), "ZedMono Nerd Font");
    }
}
