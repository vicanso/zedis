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

//! Advice panels for [`ZedisMemoryAnalysis`]: offline recommendations card
//! and optional AI analysis panel.

use super::*;
use crate::helpers::has_ai_assistant;

impl ZedisMemoryAnalysis {
    /// Render the AI advice panel. Hidden until an AI request has been
    /// started; then shows a loading line, the model's Markdown advice,
    /// or an error message, with a button to dismiss it.
    pub(super) fn render_ai_panel(&self, cx: &mut gpui::Context<Self>) -> Option<gpui::AnyElement> {
        if self.ai_status == AiStatus::Idle {
            return None;
        }
        // Theme colors must be copied out before the `cx.listener`
        // closure below (can't borrow `cx` across it).
        let border = cx.theme().border;
        let panel_bg = cx.theme().muted.opacity(0.4);
        let muted_fg = cx.theme().muted_foreground;
        let danger = cx.theme().red;

        let header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(IconName::Bot))
                    .child(Label::new(i18n_memory_analysis(cx, "ai_panel_title")).font_semibold()),
            )
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    // Copy the model's Markdown reply to the clipboard.
                    .when(self.ai_status == AiStatus::Done, |this| {
                        this.child(
                            Button::new("ai-copy-reply")
                                .ghost()
                                .small()
                                .icon(IconName::Copy)
                                .tooltip(i18n_common(cx, "copy"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let Some(reply) = this.ai_output.clone() else {
                                        return;
                                    };
                                    cx.write_to_clipboard(ClipboardItem::new_string(reply.to_string()));
                                    window.push_notification(
                                        Notification::info(i18n_common(cx, "copied_to_clipboard")),
                                        cx,
                                    );
                                })),
                        )
                    })
                    .child(
                        Button::new("ai-panel-close")
                            .ghost()
                            .small()
                            .icon(IconName::Close)
                            .tooltip(i18n_common(cx, "close"))
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.clear_ai_result(cx);
                            })),
                    ),
            );

        let content = match self.ai_status {
            AiStatus::Running => Label::new(i18n_memory_analysis(cx, "ai_running"))
                .text_color(muted_fg)
                .into_any_element(),
            AiStatus::Done => {
                TextView::markdown("memory-analysis-ai-result", self.ai_output.clone().unwrap_or_default())
                    .style(ai_markdown_style())
                    .into_any_element()
            }
            AiStatus::Error => Label::new(self.ai_output.clone().unwrap_or_default())
                .text_color(danger)
                .into_any_element(),
            AiStatus::Idle => return None,
        };

        Some(
            v_flex()
                .w_full()
                .flex_none()
                .gap_2()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(border)
                .bg(panel_bg)
                .child(header)
                .child(content)
                .into_any_element(),
        )
    }

    /// Map a recommendation to its localized `(title, subject, detail)`. The
    /// subject is the language-neutral concrete fact (key/prefix name, sizes,
    /// percentages) composed in Rust; title/detail come from the locale files.
    pub(super) fn reco_text(
        &self,
        reco: &Recommendation,
        cx: &gpui::App,
    ) -> (SharedString, Option<SharedString>, SharedString) {
        let k = |key: &str| i18n_memory_analysis(cx, key);
        match &reco.kind {
            RecoKind::BigKey { key, key_type, bytes } => (
                k("reco_big_key_title"),
                Some(format!("{key} · {key_type} · {}", format_memory(*bytes)).into()),
                k("reco_big_key_detail"),
            ),
            RecoKind::UnevictableKeys { no_ttl_pct, policy } => (
                k("reco_unevictable_title"),
                Some(format!("{policy} · {no_ttl_pct}%").into()),
                k("reco_unevictable_detail"),
            ),
            RecoKind::NoEvictionPolicy => (
                k("reco_noeviction_title"),
                Some("noeviction".into()),
                k("reco_noeviction_detail"),
            ),
            RecoKind::HighFragmentation { ratio, waste_bytes } => (
                k("reco_fragmentation_title"),
                Some(format!("{ratio:.2}× · {}", format_memory(*waste_bytes)).into()),
                k("reco_fragmentation_detail"),
            ),
            RecoKind::ManySmallStrings {
                prefix,
                keys,
                avg_bytes,
            } => (
                k("reco_small_strings_title"),
                Some(
                    format!(
                        "{prefix} · {} · ~{}",
                        format_thousands(*keys),
                        format_memory(*avg_bytes)
                    )
                    .into(),
                ),
                k("reco_small_strings_detail"),
            ),
            RecoKind::DominantPrefix { prefix, pct } => (
                k("reco_dominant_prefix_title"),
                Some(format!("{prefix} · {pct}%").into()),
                k("reco_dominant_prefix_detail"),
            ),
        }
    }

    /// Flatten the current recommendations into a plain-text block for the
    /// clipboard — one localized `[SEVERITY] Title (subject)` line plus its
    /// detail per finding.
    pub(super) fn recommendations_plaintext(&self, cx: &gpui::App) -> String {
        let mut s = String::new();
        for reco in &self.recommendations {
            let (title, subject, detail) = self.reco_text(reco, cx);
            let sev = match reco.severity {
                RecoSeverity::Critical => "[CRITICAL]",
                RecoSeverity::Warning => "[WARNING]",
                RecoSeverity::Info => "[INFO]",
            };
            s.push_str(sev);
            s.push(' ');
            s.push_str(&title);
            if let Some(sub) = subject {
                s.push_str(" (");
                s.push_str(&sub);
                s.push(')');
            }
            s.push('\n');
            s.push_str(&detail);
            s.push_str("\n\n");
        }
        s
    }

    /// The offline rule engine's verdict, shown automatically once a scan
    /// finishes. A green "healthy" line when there are no findings, otherwise
    /// a severity-colored list. Hidden entirely until a scan completes.
    pub(super) fn render_recommendations_panel(&self, cx: &mut gpui::Context<Self>) -> Option<gpui::AnyElement> {
        if self.status != AnalysisStatus::Finished {
            return None;
        }
        // Copy theme colors out before any `cx.listener` closure below.
        let border = cx.theme().border;
        let panel_bg = cx.theme().muted.opacity(0.4);
        let muted_fg = cx.theme().muted_foreground;
        let green = cx.theme().green;
        let c_critical = cx.theme().danger;
        let c_warning = cx.theme().warning;
        let c_info = cx.theme().blue;
        let sev_color = move |s: RecoSeverity| match s {
            RecoSeverity::Critical => c_critical,
            RecoSeverity::Warning => c_warning,
            RecoSeverity::Info => c_info,
        };
        let sev_icon = |s: RecoSeverity| match s {
            RecoSeverity::Critical => IconName::CircleX,
            RecoSeverity::Warning => IconName::TriangleAlert,
            RecoSeverity::Info => IconName::Info,
        };

        let count = self.recommendations.len();
        // The AI deep-dive trigger lives here in the panel header (next to
        // Copy), not in the toolbar — it surfaces exactly when a finished
        // scan has data worth sending to the model.
        let has_data = self.prefix_count > 0 || self.single_count > 0;
        let ai_running = self.ai_status == AiStatus::Running;
        let header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(IconName::ListCheck))
                    .child(Label::new(i18n_memory_analysis(cx, "reco_panel_title")).font_semibold())
                    .when(count > 0, |this| {
                        this.child(Label::new(format!("{count}")).text_xs().text_color(muted_fg))
                    }),
            )
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    // AI advice: send the report (key names / sizes / TTLs
                    // only) to the configured OpenAI-compatible endpoint.
                    .when(has_ai_assistant() && has_data, |this| {
                        this.child(
                            Button::new("reco-ai-analysis")
                                .ghost()
                                .small()
                                .icon(IconName::Bot)
                                .disabled(ai_running)
                                .label(if ai_running {
                                    i18n_memory_analysis(cx, "ai_analyzing")
                                } else {
                                    i18n_memory_analysis(cx, "ai_analyze")
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.start_ai_analysis(window, cx);
                                })),
                        )
                    })
                    .when(count > 0, |this| {
                        this.child(
                            Button::new("reco-copy")
                                .ghost()
                                .small()
                                .icon(IconName::Copy)
                                .tooltip(i18n_common(cx, "copy"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let text = this.recommendations_plaintext(cx);
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                    window.push_notification(
                                        Notification::info(i18n_common(cx, "copied_to_clipboard")),
                                        cx,
                                    );
                                })),
                        )
                    }),
            );

        let body = if count == 0 {
            h_flex()
                .gap_2()
                .items_center()
                .child(Icon::new(IconName::CircleCheckBig).text_color(green))
                .child(
                    Label::new(i18n_memory_analysis(cx, "reco_healthy"))
                        .text_sm()
                        .text_color(muted_fg),
                )
                .into_any_element()
        } else {
            let mut list = v_flex().w_full().gap_2();
            for (ix, reco) in self.recommendations.iter().enumerate() {
                let (title, subject, detail) = self.reco_text(reco, cx);
                let action = self.render_reco_action(ix, reco, cx);
                let color = sev_color(reco.severity);
                list = list.child(
                    h_flex()
                        .id(("memory-reco", ix))
                        .w_full()
                        .gap_2()
                        .items_start()
                        .child(Icon::new(sev_icon(reco.severity)).text_color(color))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(Label::new(title).font_medium().text_color(color))
                                        .when_some(subject, |this, sub| {
                                            this.child(Label::new(sub).text_xs().text_color(muted_fg))
                                        }),
                                )
                                .child(Label::new(detail).text_sm().text_color(muted_fg)),
                        )
                        .when_some(action, |this, btn| this.child(btn)),
                );
            }
            list.into_any_element()
        };

        Some(
            v_flex()
                .w_full()
                .flex_none()
                .gap_2()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(border)
                .bg(panel_bg)
                .child(header)
                .child(body)
                .into_any_element(),
        )
    }
}
