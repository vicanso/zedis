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

use super::*;
use gpui::Role;

struct ConfigGroupSection<'a> {
    label: SharedString,
    desc: SharedString,
    configs: &'a [(SharedString, SharedString)],
    cols: u16,
    font_family: &'a SharedString,
    docs: &'a ConfigDocMap,
}

impl ZedisConfigEditor {
    /// Renders a single configuration group header (title, description, count)
    /// over a responsive grid of parameter rows.
    fn render_group(&self, group: ConfigGroupSection<'_>, cx: &mut Context<Self>) -> gpui::AnyElement {
        let ConfigGroupSection {
            label,
            desc,
            configs,
            cols,
            font_family,
            docs,
        } = group;
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let fg = cx.theme().foreground;

        let mut cards: Vec<gpui::AnyElement> = Vec::with_capacity(configs.len());
        for (k, v) in configs {
            cards.push(self.render_card(k.clone(), v.clone(), font_family, docs, cx));
        }

        let group_id = SharedString::from(format!("config-group-{label}"));
        v_flex()
            .id(group_id)
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .pb_2()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Label::new(label)
                            .font_family(font_family.clone())
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(fg),
                    )
                    .child(Label::new(desc).text_xs().text_color(muted))
                    .child(div().flex_1())
                    .child(
                        Tag::secondary()
                            .outline()
                            .small()
                            .rounded_full()
                            .px_2()
                            .py_0()
                            .child(Label::new(configs.len().to_string()).text_xs().text_color(muted)),
                    ),
            )
            .child(div().grid().grid_cols(cols).items_start().gap_x_6().children(cards))
            .into_any_element()
    }
}

impl Render for ZedisConfigEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(notification) = self.pending_notification.take() {
            window.push_notification(notification, cx);
        }

        let font_family: SharedString = get_mono_font_family().into();
        let grouped = self.grouped_configs();
        let (buckets, others) = (&grouped.buckets, &grouped.others);

        // Columns of rows, by the content-width proxy: a row wants its name
        // and a readable stretch of value, so fewer columns than cards did.
        let cols: u16 = cx
            .global::<ZedisGlobalStore>()
            .read(cx)
            .content_width()
            .map(|w| {
                let w = w.as_f32();
                if w > 1200. {
                    3
                } else if w > 600. {
                    2
                } else {
                    1
                }
            })
            .unwrap_or(1);

        v_flex()
            .id("config-editor")
            .role(Role::Region)
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus_handle)
            // While editing, declare the `ConfigEdit` key context so `escape`
            // maps to Cancel — deeper than the workspace's back binding, so it
            // wins; with no edit active there's no context and `escape` returns
            // to the editor as usual. Requires the editor to hold focus (the
            // edit handler focuses the input or this root).
            .when(self.editing_key.is_some(), |this| this.key_context("ConfigEdit"))
            .on_action(cx.listener(|this, _: &ConfigEditAction, _window, cx| {
                this.editing_key = None;
                this.enum_select = None;
                cx.notify();
            }))
            .child(
                panel_header()
                    .gap_2()
                    .child(Icon::new(IconName::Settings2))
                    .child(
                        Label::new(i18n_config_editor(cx, "title"))
                            .font_semibold()
                            .text_color(cx.theme().foreground),
                    )
                    // Inline loading indicator in the header — more noticeable
                    // than a centered body spinner while `CONFIG GET *` is slow
                    // (covers both the initial load and a cross-server compare).
                    .when(self.loading || self.comparing, |this| {
                        this.child(
                            h_flex()
                                .items_center()
                                .gap_1p5()
                                .child(Spinner::new().small().color(cx.theme().muted_foreground))
                                .child(
                                    Label::new(i18n_common(cx, "loading"))
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground),
                                ),
                        )
                    })
                    // CONFIG SET missing / denied on this server: say so up
                    // front instead of silently hiding every pencil.
                    .when_some(
                        self.server_state.read(cx).blocked_by(Capability::ConfigWrite),
                        |this, (command, status)| this.child(unavailable_chip(cx, command, status)),
                    )
                    // Whether an edit here survives a restart. A server with
                    // no config file can only be told at runtime, and saying
                    // so beats a button that is guaranteed to error.
                    .when(self.config_file.is_empty() && !self.loading, |this| {
                        this.child(
                            Label::new(i18n_config_editor(cx, "runtime_only_hint"))
                                .text_xs()
                                .text_color(cx.theme().muted_foreground),
                        )
                    })
                    .child(div().flex_1())
                    .when(
                        !self.config_file.is_empty()
                            && self.server_state.read(cx).can(Capability::ConfigWrite)
                            && self
                                .server_state
                                .read(cx)
                                .command_block(ServerCommand::ConfigRewrite)
                                .is_none(),
                        |this| {
                            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                            let tooltip = t!(
                                "config_editor.rewrite_tooltip",
                                path = self.config_file.as_ref(),
                                locale = &locale
                            )
                            .to_string();
                            this.child(
                                Button::new("config-rewrite")
                                    .outline()
                                    .icon(Icon::new(IconName::Save))
                                    .label(i18n_config_editor(cx, "rewrite"))
                                    .tooltip(tooltip)
                                    .on_click(cx.listener(|this, _, window, cx| this.open_rewrite_dialog(window, cx))),
                            )
                        },
                    )
                    .child(
                        Button::new("config-reload")
                            .ghost()
                            .icon(Icon::new(IconName::RotateCw))
                            .tooltip(i18n_common(cx, "reload"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.editing_key = None;
                                this.enum_select = None;
                                this.load_configs(cx);
                            })),
                    )
                    .child(
                        Button::new("config-compare")
                            .ghost()
                            .icon(Icon::new(IconName::GitCompareArrows))
                            .tooltip(i18n_config_editor(cx, "compare_tooltip"))
                            .on_click(cx.listener(|this, _, window, cx| this.open_compare_dialog(window, cx))),
                    )
                    .when(self.diff.is_some(), |this| {
                        this.child(
                            Button::new("config-exit-diff")
                                .ghost()
                                .label(i18n_config_editor(cx, "exit_diff"))
                                .on_click(cx.listener(|this, _, _, cx| this.close_diff(cx))),
                        )
                    })
                    .child(div().w(rems(12.5)).child(Input::new(&self.filter_state))),
            )
            .child(if let Some(diff) = &self.diff {
                let theme = cx.theme();
                let border = theme.border;
                let muted = theme.muted_foreground;
                if diff.state.read(cx).files().is_empty() {
                    Empty::new()
                        .size_full()
                        .header(EmptyHeader::new().title(
                            EmptyTitle::new().child(Label::new(i18n_config_editor(cx, "no_diff")).text_color(muted)),
                        ))
                        .into_any_element()
                } else {
                    let side_title = |mark: &'static str, color: Hsla, text: SharedString| {
                        h_flex()
                            .id(SharedString::from(format!("config-diff-side-title-{mark}")))
                            .flex_1()
                            .min_w_0()
                            .px_3()
                            .py_1()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .font_family(font_family.clone())
                                    .text_color(color)
                                    .child(mark),
                            )
                            .child(Label::new(text).text_xs().text_color(muted).truncate())
                    };
                    let header_row = h_flex()
                        .w_full()
                        .flex_none()
                        .border_b_1()
                        .border_color(border)
                        .bg(theme.muted.opacity(0.3))
                        .child(side_title("−", theme.red, diff.local_label.clone()))
                        .child(Separator::vertical())
                        .child(side_title("+", theme.green, diff.other_label.clone()));
                    v_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .child(header_row)
                        .child(
                            v_flex().flex_1().min_h_0().w_full().overflow_hidden().child(
                                Diff::new(&diff.state)
                                    .line_number(false)
                                    .header_visible(false)
                                    .hunk_separator(DiffHunkSeparator::Simple)
                                    .soft_wrap(true)
                                    .h_full()
                                    .w_full(),
                            ),
                        )
                        .into_any_element()
                }
            } else if self.configs.is_empty() && !self.loading {
                let (icon, message, color) = if let Some(err) = &self.error {
                    (IconName::TriangleAlert, err.clone(), cx.theme().red)
                } else {
                    (
                        IconName::Inbox,
                        i18n_config_editor(cx, "no_data"),
                        cx.theme().muted_foreground,
                    )
                };
                Empty::new()
                    .size_full()
                    .header(
                        EmptyHeader::new()
                            .media(EmptyMedia::new().child(Icon::new(icon).text_color(color)))
                            .title(EmptyTitle::new().child(Label::new(message).text_color(color))),
                    )
                    .into_any_element()
            } else {
                // View-scoped map: loaded in `new`, not on every scroll/repaint.
                self.refresh_docs_if_locale_changed(cx);
                let mut sections = v_flex().w_full().gap_4().px_4().py_3();
                for (i, group) in CONFIG_GROUPS.iter().enumerate() {
                    if buckets[i].is_empty() {
                        continue;
                    }
                    sections = sections.child(self.render_group(
                        ConfigGroupSection {
                            label: SharedString::from(group.label),
                            desc: i18n_config_editor(cx, group.desc_key),
                            configs: &buckets[i],
                            cols,
                            font_family: &font_family,
                            docs: &self.config_docs,
                        },
                        cx,
                    ));
                }
                if !others.is_empty() {
                    sections = sections.child(self.render_group(
                        ConfigGroupSection {
                            label: i18n_config_editor(cx, "group_others"),
                            desc: i18n_config_editor(cx, "group_others_desc"),
                            configs: others,
                            cols,
                            font_family: &font_family,
                            docs: &self.config_docs,
                        },
                        cx,
                    ));
                }
                div()
                    .id("config-editor-body")
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(sections)
                    .into_any_element()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_ui;
    use gpui::{AppContext, TestAppContext, VisualTestContext, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;

    #[gpui::test]
    fn config_diff_side_titles_expose_unique_a11y_nodes(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut editor_slot = None;
        let handle = cx.open_window(size(px(900.), px(640.)), |window, cx| {
            let editor = cx.new(|cx| ZedisConfigEditor::new(server_state.clone(), window, cx));
            editor_slot = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = editor_slot.expect("editor built");
        cx.run_until_parked();

        editor.update(cx, |ed, cx| {
            let rows = vec![("maxmemory".into(), "0".into(), "1073741824".into())];
            let files = build_config_diff_files(&rows, "");
            let state = cx.new(|cx| {
                DiffState::new(files, cx)
                    .with_mode(DiffMode::Split)
                    .with_context_lines(None)
                    .with_inline_unit(Some(DiffInlineUnit::Word))
            });
            ed.diff = Some(ConfigDiff {
                local_label: "local:6379".into(),
                other_label: "prod:6379".into(),
                rows,
                state,
            });
            cx.notify();
        });
        cx.run_until_parked();

        let mut vcx = VisualTestContext::from_window(handle.into(), cx);
        vcx.simulate_accessibility_activation();
        vcx.update(|window, cx| {
            window.render_frame(cx);
            let tree = window.debug_a11y_tree_json().expect("a11y tree");
            assert!(
                tree.contains("local:6379") && tree.contains("prod:6379"),
                "expected both config diff titles in a11y tree: {tree}"
            );
        });
    }
}
