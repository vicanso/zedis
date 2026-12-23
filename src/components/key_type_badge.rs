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

use crate::helpers::get_mono_font_family;
use crate::states::KeyType;
use gpui::{App, FontWeight, Hsla, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window, div};
use gpui_kit::component::{ActiveTheme, label::Label, tag::Tag};

// Constants for key type badge styling
const KEY_TYPE_FADE_ALPHA: f32 = 0.8; // Background transparency for key type badges

#[derive(IntoElement)]
pub struct KeyTypeBadge {
    key_type: KeyType,
    /// Plain uppercase text in muted foreground (no pill chrome) — the
    /// key-tree and search-list style. Default `false` keeps the colored
    /// filled pill (with the compact `badge_code`) used in the editor header.
    plain: bool,
}

impl KeyTypeBadge {
    pub fn new(key_type: KeyType) -> Self {
        Self { key_type, plain: false }
    }

    /// Render as plain neutral uppercase text instead of a colored filled pill.
    pub fn plain(mut self, plain: bool) -> Self {
        self.plain = plain;
        self
    }

    fn text_color(&self, cx: &App) -> Hsla {
        if self.plain {
            cx.theme().muted_foreground
        } else {
            self.key_type.color(cx.theme().is_dark())
        }
    }
}

impl RenderOnce for KeyTypeBadge {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.key_type == KeyType::Unknown {
            return div().into_any_element();
        }

        let color = self.text_color(cx);

        let code = self.key_type.badge_code();
        let label_id = SharedString::from(format!("key-type-badge-{code}"));

        if self.plain {
            // Plain neutral uppercase text (compact `badge_code` — STR / STRM
            // / VEC) keeps list and tree rows quiet while preserving the fixed
            // column alignment.
            return Label::new(code)
                .id(label_id)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .flex_none()
                .whitespace_nowrap()
                .text_color(color)
                .into_any_element();
        }

        // The border reuses the background's faded tint so the badge reads as a
        // single soft-filled pill (matching the design) instead of a filled
        // chip ringed by a brighter outline.
        let mut bg = color;
        bg.fade_out(KEY_TYPE_FADE_ALPHA);
        let border = bg;

        Tag::custom(bg, color, border)
            .px_1p5()
            .py_0()
            .rounded(cx.theme().radius)
            .flex_none()
            .child(
                Label::new(code)
                    .id(label_id)
                    .text_xs()
                    // Render in a concrete font (the app monospace) so the weight below
                    // actually renders bold: the default `.AppleSystemUIFont` resolves
                    // heavy weights poorly, while a real family (Menlo/Cascadia) has a
                    // proper Bold face — the same reason the key-tree badge looks bold.
                    .font_family(get_mono_font_family())
                    .font_weight(FontWeight::BOLD)
                    // The width hugs the text instead of being fixed: `flex_none`
                    // keeps the badge from being squeezed in the tight title /
                    // key-tree rows, `whitespace_nowrap` keeps it on a single line,
                    // and the horizontal padding gives every label the same breathing
                    // room — so "TS" stays compact while "STRM"/"CHANNEL" get the
                    // space they need instead of wrapping.
                    .whitespace_nowrap()
                    .text_color(color),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_ui;
    use gpui::{AppContext, Context, InteractiveElement, Render, Role, TestAppContext, px, size};
    use gpui_kit::TestSupportExt;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::component::{Root, Theme, ThemeMode, h_flex};
    use gpui_kit::test::{TestQueryExt, TestWindowExt};

    struct BadgeShowcase;

    impl Render for BadgeShowcase {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            h_flex()
                .gap_2()
                .p_2()
                .child(
                    div()
                        .id("plain-wrap")
                        .child(KeyTypeBadge::new(KeyType::Hash).plain(true)),
                )
                .child(
                    div()
                        .id("pill-wrap")
                        .child(KeyTypeBadge::new(KeyType::String).plain(false)),
                )
                .child(
                    div()
                        .id("unknown-wrap")
                        .test_support()
                        .child(KeyTypeBadge::new(KeyType::Unknown).plain(true)),
                )
        }
    }

    #[gpui::test]
    fn plain_and_pill_colors_follow_theme_mode(cx: &mut TestAppContext) {
        init_ui(cx);
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            cx.update(|cx| {
                Theme::change(mode, None, cx);
                let muted = cx.theme().muted_foreground;
                let plain = KeyTypeBadge::new(KeyType::Hash).plain(true);
                let pill = KeyTypeBadge::new(KeyType::Hash).plain(false);
                assert_eq!(plain.text_color(cx), muted);
                assert_eq!(pill.text_color(cx), KeyType::Hash.color(cx.theme().is_dark()));
                assert_ne!(plain.text_color(cx), pill.text_color(cx));

                let array_pill = KeyTypeBadge::new(KeyType::Array).plain(false);
                assert_eq!(KeyType::Array.badge_code().as_ref(), "ARR");
                assert_eq!(array_pill.text_color(cx), KeyType::Array.color(cx.theme().is_dark()));
                assert_ne!(plain.text_color(cx), array_pill.text_color(cx));
            });
        }
    }

    #[gpui::test]
    fn plain_renders_quiet_label_and_pill_renders_tinted_tag(cx: &mut TestAppContext) {
        init_ui(cx);
        let handle = cx.open_window(size(px(320.), px(120.)), |window, cx| {
            let view = cx.new(|_| BadgeShowcase);
            Root::new(view, window, cx)
        });

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            cx.update(|cx| Theme::change(mode, None, cx));
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);

                let plain = window.within("plain-wrap").find("key-type-badge-HASH");
                assert_eq!(plain.role(), Some(Role::Label));
                assert_eq!(plain.value(), Some("HASH"));
                assert!(plain.visible());

                let pill = window.within("pill-wrap").find("key-type-badge-STR");
                assert_eq!(pill.role(), Some(Role::Label));
                assert_eq!(pill.value(), Some("STR"));
                assert!(pill.visible());

                assert!(window.within("unknown-wrap").elements().is_empty());
                assert_eq!(window.find_all_by_role(Role::Label).len(), 2);

                let observed_texts = texts(window);
                assert!(observed_texts.iter().any(|t| t.text() == "HASH" && t.visible()));
                assert!(observed_texts.iter().any(|t| t.text() == "STR" && t.visible()));

                let is_dark = cx.theme().is_dark();
                let mut pill_bg = KeyType::String.color(is_dark);
                pill_bg.fade_out(KEY_TYPE_FADE_ALPHA);
                let mut plain_type_bg = KeyType::Hash.color(is_dark);
                plain_type_bg.fade_out(KEY_TYPE_FADE_ALPHA);

                let quads = window.painted_quads();
                assert!(
                    quads.iter().any(|quad| quad.background == pill_bg.into()),
                    "pill badge must paint its tinted tag background in {mode:?}"
                );
                assert!(
                    !quads.iter().any(|quad| quad.background == plain_type_bg.into()),
                    "plain badge must not paint a tinted tag background in {mode:?}"
                );
            })
            .expect("the window is open");
        }
    }
}
