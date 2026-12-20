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

//! The capability matrix dialog: every probed command with its verdict on
//! the connected server, opened from the tools menu's "Server capabilities…
//! · N limited" entry. The list is a snapshot of the matrix at open time;
//! "Re-probe" discards the cache, runs the probe again and closes the dialog
//! (the menu's count updates when `FeaturesProbed` fires).
//!
//! The rows are in the order of their verdict, the limited ones first, and
//! the count the menu showed is repeated above them. They used to be in the
//! matrix's own order, which opens on a screenful of commands every server
//! has: an entry that said "15 limited" led to a list that showed none of
//! them without scrolling, and read as a count that was wrong (#174).

use crate::connection::{CommandStatus, ServerCommand};
use crate::helpers::get_mono_font_family;
use crate::states::{ZedisGlobalStore, ZedisServerState, i18n_common, i18n_features};
use gpui::{App, Entity, SharedString, Window, div, prelude::*, px, rems};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable, WindowExt,
    button::Button,
    description_list::{DescriptionItem, DescriptionList},
    h_flex,
    label::Label,
    scroll::ScrollableElement,
    v_flex,
};
use rust_i18n::t;
use zedis_ui::ZedisDialog;

/// Where a verdict goes in the list: what the user came to see first. A
/// denied command is one they can do something about, a missing one is the
/// server's, and the available ones — most of the matrix on any server — are
/// what is left to scroll through.
fn verdict_rank(status: CommandStatus) -> u8 {
    match status {
        CommandStatus::Denied => 0,
        CommandStatus::Missing => 1,
        CommandStatus::Unknown => 2,
        CommandStatus::Available => 3,
    }
}

pub fn open_features_dialog(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut App) {
    let features = server_state.read(cx).features();
    let intro = i18n_features(cx, "dialog_intro");
    let flavor: SharedString = format!("{}: {}", i18n_features(cx, "flavor"), features.flavor.label()).into();
    let not_probed = (!features.probed).then(|| i18n_features(cx, "not_probed"));
    let mut rows: Vec<(SharedString, SharedString, CommandStatus)> = ServerCommand::ALL
        .iter()
        .map(|c| {
            let status = features.status(*c);
            (c.label().into(), i18n_features(cx, status.i18n_key()), status)
        })
        .collect();
    // Stable: within a verdict the matrix's own order is kept.
    rows.sort_by_key(|(_, _, status)| verdict_rank(*status));
    // The same number, in the same words, as the menu entry that opened this.
    let limited = features.unusable().len();
    let limited_label: Option<SharedString> = (limited > 0).then(|| {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        t!("status_bar.capabilities_limited", count = limited, locale = &locale)
            .to_string()
            .into()
    });
    let theme = cx.theme();
    let (muted, green, red, yellow) = (theme.muted_foreground, theme.green, theme.red, theme.yellow);
    let mono = get_mono_font_family();
    let reprobe = i18n_features(cx, "reprobe");

    ZedisDialog::new(i18n_features(cx, "dialog_title"))
        .icon(IconName::Info)
        .w(px(560.))
        .child(move || {
            v_flex()
                .gap_2()
                .child(
                    Label::new(intro.clone())
                        .text_sm()
                        .text_color(muted)
                        .whitespace_normal(),
                )
                .child(
                    h_flex()
                        .gap_3()
                        .child(Label::new(flavor.clone()).text_xs().text_color(muted))
                        .when_some(limited_label.clone(), |this, text| {
                            this.child(Label::new(text).text_xs().text_color(yellow))
                        })
                        .when_some(not_probed.clone(), |this, text| {
                            this.child(Label::new(text).text_xs().text_color(yellow))
                        }),
                )
                .child(
                    // A definite height, not `max_h`: `Scrollable` + `max_h`
                    // clips instead of scrolling (see CLAUDE.md).
                    v_flex().h(px(320.)).overflow_y_scrollbar().child(
                        DescriptionList::horizontal()
                            .columns(1)
                            .bordered(false)
                            .small()
                            .label_width(rems(14.))
                            .children(rows.iter().enumerate().map(|(ix, (command, reason, status))| {
                                let slot = div().w(rems(1.25)).flex_none().flex().justify_center();
                                let slot = match status {
                                    CommandStatus::Available => {
                                        slot.text_color(green).child(Icon::new(IconName::Check).text_xs())
                                    }
                                    CommandStatus::Missing => {
                                        slot.text_color(red).child(Icon::new(IconName::CircleX).text_xs())
                                    }
                                    CommandStatus::Denied => slot
                                        .text_color(yellow)
                                        .child(Icon::new(IconName::TriangleAlert).text_xs()),
                                    CommandStatus::Unknown => slot.text_color(muted).child("○"),
                                };
                                DescriptionItem::new(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(slot)
                                        .child(
                                            Label::new(command.clone())
                                                .id(("features-cmd", ix))
                                                .text_sm()
                                                .font_family(mono.clone()),
                                        )
                                        .into_any_element(),
                                )
                                .value(
                                    Label::new(reason.clone())
                                        .id(("features-reason", ix))
                                        .text_xs()
                                        .text_color(muted)
                                        .into_any_element(),
                                )
                            })),
                    ),
                )
        })
        .footer_child(move || {
            let server_state = server_state.clone();
            Button::new("features-dialog-reprobe")
                .outline()
                .label(reprobe.clone())
                .on_click(move |_, window, cx| {
                    server_state.update(cx, |state, cx| state.reprobe_features(cx));
                    window.close_dialog(cx);
                })
        })
        .ok_text(i18n_common(cx, "confirm"))
        .open(window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_ui;
    use gpui::{AppContext, Render, TestAppContext, VisualTestContext, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;

    struct Host;

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    /// The limited commands lead the list, in the matrix's own order within
    /// each verdict — they are what the menu's count sent the user to see.
    #[test]
    fn limited_commands_are_listed_before_the_available_ones() {
        let mut rows = [
            ("INFO", CommandStatus::Available),
            ("HOTKEYS GET", CommandStatus::Missing),
            ("SCAN", CommandStatus::Available),
            ("CONFIG GET", CommandStatus::Denied),
            ("TS.ADD", CommandStatus::Missing),
            ("ACL LOG", CommandStatus::Unknown),
        ];
        rows.sort_by_key(|(_, status)| verdict_rank(*status));
        let names: Vec<&str> = rows.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            ["CONFIG GET", "HOTKEYS GET", "TS.ADD", "ACL LOG", "INFO", "SCAN"]
        );
    }

    #[gpui::test]
    fn features_dialog_exposes_unique_a11y_nodes_for_all_commands(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let handle = cx.open_window(size(px(800.), px(640.)), |window, cx| {
            let host = cx.new(|_| Host);
            Root::new(host, window, cx)
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            open_features_dialog(server_state.clone(), window, cx);
            window.render_frame(cx);
        })
        .expect("window open");
        cx.run_until_parked();

        let mut vcx = VisualTestContext::from_window(handle.into(), cx);
        vcx.simulate_accessibility_activation();
        vcx.update(|window, cx| {
            window.render_frame(cx);
            let tree = window.debug_a11y_tree_json().expect("a11y tree");
            assert!(
                tree.contains("INFO") && tree.contains("SCAN"),
                "expected probed commands in a11y tree: {tree}"
            );
        });
    }
}
