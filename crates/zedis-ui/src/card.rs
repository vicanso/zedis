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

use gpui::{
    AnyElement, App, ClickEvent, Context, ElementId, Fill, Hsla, Role, SharedString, Window, div, prelude::*, px, rems,
};
use gpui_kit::TestSupportExt;
use gpui_kit::component::{
    ActiveTheme, Colorize, Icon, Sizable, StyledExt, Theme, ThemeStyled,
    button::Button,
    h_flex,
    label::Label,
    menu::{ContextMenuExt, PopupMenu},
    tooltip::Tooltip,
    v_flex,
};
use std::rc::Rc;

/// Hover/pressed fill and border tokens derived from the active theme for [`ZedisCard`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardHoverColors {
    pub background: Hsla,
    pub active_background: Hsla,
    pub border: Hsla,
}

/// Compute hover/pressed background and border colors from the active theme tokens.
///
/// Mixes toward `foreground` so dark cards lift cleanly above `card_background`
/// and light cards tint perceptibly below it, paired with a crisper border.
pub fn card_hover_colors(theme: &Theme, base_bg: Option<Hsla>) -> CardHoverColors {
    let base = base_bg.unwrap_or(theme.background);
    let (hover_mix, active_mix) = if theme.is_dark() { (0.08, 0.12) } else { (0.055, 0.09) };
    CardHoverColors {
        background: base.mix(theme.foreground, hover_mix),
        active_background: base.mix(theme.foreground, active_mix),
        border: theme.border.mix(theme.foreground, 0.22),
    }
}

/// Type alias for the click handler closure.
type ZedisCardOnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
/// Type alias for the right-click / Shift+F10 context-menu builder closure.
type ZedisCardContextMenu = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static>;

/// A customizable Card component used to display grouped content.
///
/// It supports an icon, title, description, action buttons, a time stamp,
/// and custom background styling. It wraps a `ListItem` to provide standard
/// interactive behaviors.
#[derive(IntoElement)]
pub struct ZedisCard {
    /// Unique identifier for the element.
    id: ElementId,
    /// Optional leading icon.
    icon: Option<Icon>,
    /// Main title text (rendered bold/primary).
    title: Option<SharedString>,
    /// Secondary line under the title — smaller, muted, optionally
    /// monospace. Used for the host:port address so it visually
    /// separates from the human-readable name.
    subtitle: Option<SharedString>,
    /// Font family for the subtitle (e.g. a monospace family). The
    /// platform-correct family lives in the app crate, so the caller
    /// passes it in rather than this crate hard-coding one.
    subtitle_font: Option<SharedString>,
    /// Secondary description text.
    description: Option<SharedString>,
    /// Optional tag chip rendered in the header row (e.g. "PROD").
    /// The label and its resolved `(background, foreground)` colors are
    /// supplied by the caller — this crate has no access to the app's
    /// tag-color presets. `None` colors fall back to the muted theme
    /// token.
    tag: Option<(SharedString, Option<(Hsla, Hsla)>)>,
    /// List of action buttons to display in the header.
    actions: Option<Vec<Button>>,
    /// Action buttons that are only visible while the card is hovered.
    /// Rendered in the same action row as `actions`, just to the left.
    /// Useful for low-priority/cluttery controls (reorder arrows,
    /// pinning) that shouldn't take visual weight at rest.
    hover_only_actions: Option<Vec<Button>>,
    /// Handler for click events.
    on_click: Option<ZedisCardOnClick>,
    /// Optional right-click / Shift+F10 context menu builder.
    context_menu: Option<ZedisCardContextMenu>,
    /// An element at the start of the last row, before the description —
    /// a time stamp.
    meta: Option<AnyElement>,
    /// An element at the end of the title row that is always there — the
    /// card's own buttons, which a hover must not be needed to find.
    trailing: Option<AnyElement>,
    /// Custom background fill.
    bg: Option<Fill>,
    /// Disables card click and hover feedback when true.
    disabled: bool,
}
impl ZedisCard {
    /// Creates a new `Card` with the given element ID.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            icon: None,
            title: None,
            subtitle: None,
            subtitle_font: None,
            description: None,
            tag: None,
            actions: None,
            hover_only_actions: None,
            on_click: None,
            context_menu: None,
            meta: None,
            trailing: None,
            bg: None,
            disabled: false,
        }
    }

    /// Sets the leading icon for the card.
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Sets the title text.
    /// Accepts any type that can be converted into a `SharedString`.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Sets the subtitle (second title line — host:port, etc.).
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// Sets the subtitle font family (pass a monospace family for
    /// addresses). No-op unless `subtitle` is also set.
    pub fn subtitle_font(mut self, family: impl Into<SharedString>) -> Self {
        self.subtitle_font = Some(family.into());
        self
    }

    /// Sets the description text displayed below the header.
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Sets a colored tag chip shown in the header row. An empty
    /// `label` is treated as "no tag". `colors` is the
    /// `(background, foreground)` pair resolved by the caller
    /// (preset → HSLA for the active theme mode); `None` falls back to
    /// the muted token.
    pub fn tag(mut self, label: impl Into<SharedString>, colors: Option<(Hsla, Hsla)>) -> Self {
        let label = label.into();
        if !label.is_empty() {
            self.tag = Some((label, colors));
        }
        self
    }

    /// Sets the action buttons displayed on the right side of the header.
    pub fn actions(mut self, actions: impl Into<Vec<Button>>) -> Self {
        self.actions = Some(actions.into());
        self
    }

    /// Sets action buttons that only appear while the card is hovered.
    /// Rendered to the left of the always-visible `actions` in the
    /// header row.
    pub fn hover_only_actions(mut self, actions: impl Into<Vec<Button>>) -> Self {
        self.hover_only_actions = Some(actions.into());
        self
    }

    /// Sets the click event handler for the card.
    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    /// Attaches a context menu (opened by right-click or Shift+F10) to the card.
    pub fn context_menu(
        mut self,
        builder: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> Self {
        self.context_menu = Some(Rc::new(builder));
        self
    }

    /// Sets the element shown at the start of the last row, before the
    /// description.
    pub fn meta(mut self, meta: impl IntoElement) -> Self {
        self.meta = Some(meta.into_any_element());
        self
    }

    /// Sets the always-visible element at the end of the title row.
    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing = Some(trailing.into_any_element());
        self
    }

    /// Overrides the default background color/fill.
    pub fn bg(mut self, bg: impl Into<Fill>) -> Self {
        self.bg = Some(bg.into());
        self
    }

    /// Disables click interaction and hover feedback on this card.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for ZedisCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Shared name across every card. Hover detection finds the
        // nearest matching ancestor, which is always the containing
        // card's outer ListItem (cards never nest), so cards do not
        // bleed into each other's hover state.
        const CARD_GROUP: &str = "zedis-card";

        let card_id = self.id.clone();
        let hover_only_actions = self.hover_only_actions;
        let muted = cx.theme().muted_foreground;
        // Three rows. The first is what a card is found by — the name and its
        // environment — with the actions at its end. The address has the
        // second to itself, so a long host name is read whole. The third is
        // when the entry was last used, then the description as far as it
        // fits (whole in its tooltip).
        //
        // It has been four rows (a blank one wherever there was no
        // description, and a screen showed four cards) and two (address,
        // time and description on one line, which read as cramped and cut
        // the host name of every cloud entry). Three keeps each row to one
        // kind of thing, and the time stamp is what keeps the last from
        // being blank.
        let title_row = h_flex()
            .w_full()
            .items_center()
            .gap_2()
            // Leading icon in a bordered, subtly-filled rounded square so it
            // reads as an "avatar" rather than a loose glyph.
            .when_some(self.icon, |this, icon| {
                this.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(rems(1.5))
                        .rounded(cx.theme().radius)
                        .border_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().muted)
                        .child(icon.small()),
                )
            })
            .when_some(self.title, |this, title| {
                // The name sizes to its content yet truncates when long; the
                // chip is `flex_none` so it always stays beside the name.
                this.child(
                    div().flex_initial().min_w_0().overflow_hidden().child(
                        Label::new(title)
                            .text_sm()
                            .font_semibold()
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    ),
                )
            })
            .when_some(self.tag, |row, (label, colors)| {
                let (bg, fg) = colors.unwrap_or((Hsla { a: 0.15, ..muted }, muted));
                row.child(
                    div()
                        .flex_none()
                        .px_1p5()
                        .rounded_full()
                        .bg(bg)
                        .child(Label::new(label).text_xs().font_semibold().text_color(fg)),
                )
            })
            .child(div().flex_1())
            // Hover-only actions keep their box while invisible, so showing
            // them does not move what is beside them.
            .when_some(hover_only_actions, |this, actions| {
                this.child(
                    h_flex()
                        .flex_none()
                        .invisible()
                        .group_hover(CARD_GROUP, |s| s.visible())
                        .children(actions),
                )
            })
            .when_some(self.actions, |this, actions| {
                this.child(h_flex().flex_none().children(actions))
            })
            .when_some(self.trailing, |this, trailing| {
                this.child(div().flex_none().child(trailing))
            });

        let subtitle_font = self.subtitle_font;
        // A detail row starts under the name, past the icon block (2rem = 32px at 16px rem).
        let detail_row = || h_flex().w_full().items_center().gap_1p5().pl_8();
        let address_row = self.subtitle.map(|subtitle| {
            let mut label = Label::new(subtitle)
                .text_xs()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(muted);
            if let Some(family) = subtitle_font {
                label = label.font_family(family);
            }
            detail_row().child(div().flex_1().min_w_0().overflow_hidden().child(label))
        });
        let has_meta = self.meta.is_some();
        let has_description = self.description.is_some();
        let note_row = detail_row()
            .when_some(self.meta, |row, meta| row.child(div().flex_none().child(meta)))
            .when_some(self.description, |row, description| {
                let full = description.clone();
                row.when(has_meta, |row| {
                    row.child(Label::new("·").text_xs().text_color(muted).flex_none())
                })
                .child(
                    div()
                        .id((card_id, "description"))
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(
                            Label::new(description)
                                .text_xs()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(muted),
                        )
                        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx)),
                )
            })
            // Neither a time nor a description: the row keeps its line, so
            // every card in the grid is the same height.
            .when(!has_meta && !has_description, |row| {
                row.child(Label::new("\u{a0}").text_xs())
            });

        let active_handler = self.on_click.filter(|_| !self.disabled);
        let interactive = active_handler.is_some();
        let focus_state = interactive.then(|| {
            let focus_key: SharedString = format!("{}-focus", self.id).into();
            let handle = window
                .use_keyed_state(focus_key, cx, |_, cx| cx.focus_handle().tab_index(0).tab_stop(true))
                .read(cx)
                .clone();
            let is_focused = handle.is_focused(window);
            (handle, is_focused)
        });
        let theme = cx.theme();
        let base_hsla = self
            .bg
            .as_ref()
            .and_then(|fill| fill.color())
            .and_then(|bg| bg.as_solid());
        let hover_colors = card_hover_colors(theme, base_hsla);

        let card = h_flex()
            .id(self.id)
            .test_support()
            .when_some(focus_state, |this, (handle, is_focused)| {
                this.role(Role::Button)
                    .track_focus(&handle)
                    .when(is_focused, |el| el.focus_ring_style(window, cx))
            })
            .relative()
            .w_full()
            .items_center()
            .justify_between()
            .border(px(1.))
            .border_color(theme.border)
            .p_2p5()
            .rounded(theme.radius)
            .text_color(if self.disabled { muted } else { theme.foreground })
            .when_some(self.bg, |this, bg| this.bg(bg))
            .when(interactive, |this| {
                this.hover(move |s| s.bg(hover_colors.background).border_color(hover_colors.border))
                    .active(move |s| s.bg(hover_colors.active_background).border_color(hover_colors.border))
            })
            .when_some(active_handler, |this, handler| {
                this.on_click(move |event, window, cx| handler(event, window, cx))
            })
            .child(
                v_flex().w_full().gap_1().child(title_row).child(
                    v_flex()
                        .w_full()
                        .gap_0p5()
                        .when_some(address_row, |rows, row| rows.child(row))
                        .child(note_row),
                ),
            );

        let body = match self.context_menu {
            Some(builder) => card
                .context_menu(move |menu, window, cx| builder(menu, window, cx))
                .into_any_element(),
            None => card.into_any_element(),
        };

        div().group(CARD_GROUP).child(body).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext, Render, Role, TestAppContext, size};
    use gpui_kit::assets::IconName;
    use gpui_kit::component::button::ButtonVariants;
    use gpui_kit::component::{Root, v_flex};
    use gpui_kit::test::{TestQueryExt, TestWindowExt};
    use std::collections::HashSet;

    struct CardsHarness;

    impl Render for CardsHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .gap_2()
                .p_4()
                .child(
                    ZedisCard::new("card-alpha")
                        .icon(Icon::new(IconName::Database))
                        .title("Primary Redis")
                        .subtitle("127.0.0.1:6379")
                        .tag("PROD", None)
                        .meta(Label::new("2m ago"))
                        .description("Main production cache cluster")
                        .hover_only_actions(vec![
                            Button::new("card-alpha-up")
                                .ghost()
                                .xsmall()
                                .icon(IconName::ChevronUp)
                                .tooltip("Move up"),
                        ])
                        .actions(vec![
                            Button::new("card-alpha-edit")
                                .ghost()
                                .xsmall()
                                .icon(IconName::FilePenLine)
                                .tooltip("Edit"),
                        ])
                        .trailing(
                            Button::new("card-alpha-more")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Ellipsis)
                                .tooltip("More"),
                        ),
                )
                .child(
                    ZedisCard::new("card-beta")
                        .icon(Icon::new(IconName::Database))
                        .title("Staging Redis")
                        .subtitle("10.0.0.2:6380")
                        .tag("STG", None)
                        .meta(Label::new("5m ago"))
                        .description("Staging environment cache")
                        .hover_only_actions(vec![
                            Button::new("card-beta-up")
                                .ghost()
                                .xsmall()
                                .icon(IconName::ChevronUp)
                                .tooltip("Move up"),
                        ])
                        .actions(vec![
                            Button::new("card-beta-edit")
                                .ghost()
                                .xsmall()
                                .icon(IconName::FilePenLine)
                                .tooltip("Edit"),
                        ])
                        .trailing(
                            Button::new("card-beta-more")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Ellipsis)
                                .tooltip("More"),
                        ),
                )
                .child(
                    ZedisCard::new("card-gamma")
                        .icon(Icon::new(IconName::Database))
                        .title("Local Scratch")
                        .subtitle("127.0.0.1:6381"),
                )
        }
    }

    #[gpui::test]
    fn multiple_cards_with_descriptions_render_distinct_ids_and_labels(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let handle = cx.open_window(size(px(640.), px(480.)), |window, cx| {
            let view = cx.new(|_| CardsHarness);
            Root::new(view, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);

            assert!(window.try_find("zedis-card-description").is_none());

            for card_id in ["card-alpha", "card-beta", "card-gamma"] {
                let card = window.find(card_id);
                assert!(card.visible(), "{card_id} should be visible");
            }

            let alpha_desc_id = ElementId::from((ElementId::from("card-alpha"), "description"));
            let beta_desc_id = ElementId::from((ElementId::from("card-beta"), "description"));
            let alpha_desc = window.find(alpha_desc_id.clone());
            let beta_desc = window.find(beta_desc_id.clone());
            assert!(alpha_desc.visible());
            assert!(beta_desc.visible());
            assert_ne!(alpha_desc.bounds().origin.y, beta_desc.bounds().origin.y);
            assert!(window.within("card-alpha").try_find(beta_desc_id).is_none());
            assert!(window.within("card-beta").try_find(alpha_desc_id).is_none());

            for action_id in [
                "card-alpha-up",
                "card-alpha-edit",
                "card-alpha-more",
                "card-beta-up",
                "card-beta-edit",
                "card-beta-more",
            ] {
                assert!(window.try_find(action_id).is_some(), "missing {action_id}");
            }

            let labels = window.find_all_by_role(Role::Label);
            let unique_paths: HashSet<_> = labels.iter().map(|node| node.path().to_vec()).collect();
            assert_eq!(
                unique_paths.len(),
                labels.len(),
                "every label across concurrent cards must have a unique global path"
            );
            let values: Vec<&str> = labels.iter().filter_map(|node| node.value()).collect();
            for expected in [
                "Primary Redis",
                "127.0.0.1:6379",
                "PROD",
                "2m ago",
                "Main production cache cluster",
                "Staging Redis",
                "10.0.0.2:6380",
                "STG",
                "5m ago",
                "Staging environment cache",
                "Local Scratch",
                "127.0.0.1:6381",
            ] {
                assert!(
                    values.contains(&expected),
                    "missing label {expected:?} in Role::Label nodes: {values:?}"
                );
            }
        })
        .expect("the window is open");
    }

    #[gpui::test]
    fn card_hover_colors_separate_cleanly_in_light_and_dark_themes(cx: &mut TestAppContext) {
        use gpui_kit::component::ThemeMode;

        cx.update(gpui_kit::component::init);
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            cx.update(|cx| Theme::change(mode, None, cx));
            cx.read(|cx| {
                let theme = cx.theme();
                let base = if theme.is_dark() {
                    theme.background.lighten(1.0)
                } else {
                    theme.background.darken(0.02)
                };
                let hover = card_hover_colors(theme, Some(base));
                let delta_l = (hover.background.l - base.l).abs();
                assert!(
                    delta_l >= 0.04,
                    "hover background must lift clearly from card base in {mode:?}: base={base:?}, hover={:?}",
                    hover.background
                );
                let active_delta = (hover.active_background.l - base.l).abs();
                assert!(
                    active_delta > delta_l,
                    "pressed state must exceed hover wash in {mode:?}: hover={delta_l}, active={active_delta}"
                );
                assert!(
                    (hover.border.l - theme.border.l).abs() >= 0.10,
                    "hover border must separate clearly from rest border in {mode:?}: rest={:?}, hover={:?}",
                    theme.border,
                    hover.border
                );
            });
        }
    }

    #[gpui::test]
    fn interactive_card_activates_via_keyboard_enter_without_hijacking_child_buttons(cx: &mut TestAppContext) {
        use std::cell::Cell;

        let card_clicks = Rc::new(Cell::new(0usize));
        let edit_clicks = Rc::new(Cell::new(0usize));
        let card_clicks_render = card_clicks.clone();
        let edit_clicks_render = edit_clicks.clone();

        struct KeyboardCardHarness {
            card_clicks: Rc<Cell<usize>>,
            edit_clicks: Rc<Cell<usize>>,
        }

        impl Render for KeyboardCardHarness {
            fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                let card_clicks = self.card_clicks.clone();
                let edit_clicks = self.edit_clicks.clone();
                ZedisCard::new("kb-card")
                    .title("Keyboard Server")
                    .actions(vec![
                        Button::new("kb-card-edit")
                            .ghost()
                            .xsmall()
                            .icon(IconName::FilePenLine)
                            .tooltip("Edit")
                            .on_click(move |_, _, _| edit_clicks.set(edit_clicks.get() + 1)),
                    ])
                    .on_click(move |_, _, _| card_clicks.set(card_clicks.get() + 1))
            }
        }

        cx.update(gpui_kit::component::init);
        let handle = cx.open_window(size(px(480.), px(240.)), |window, cx| {
            let view = cx.new(|_| KeyboardCardHarness {
                card_clicks: card_clicks_render,
                edit_clicks: edit_clicks_render,
            });
            Root::new(view, window, cx)
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("kb-card").role(), Some(Role::Button));
            window.press("tab", cx);
            window.render_frame(cx);
            window.press("enter", cx);
            assert_eq!(card_clicks.get(), 1, "Enter on focused card must activate on_click");
            assert_eq!(edit_clicks.get(), 0);

            window.press("tab", cx);
            window.render_frame(cx);
            window.press("enter", cx);
            assert_eq!(edit_clicks.get(), 1, "Enter on child Edit button must activate child");
            assert_eq!(card_clicks.get(), 1, "Enter on child button must not fire parent card");
        })
        .expect("window open");
    }
}
