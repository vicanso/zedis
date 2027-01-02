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

//! HyperLogLog viewer for string keys that hold an HLL sketch.
//!
//! Redis stores a HyperLogLog as a plain string whose `TYPE` is
//! `string`, so — unlike the RedisBloom structures — it cannot be
//! classified at the TYPE layer. Instead [`crate::views::ZedisEditor`]
//! peeks at the already-loaded value bytes: every HLL begins with the
//! 4-byte magic `"HYLL"` (see [`looks_like_hll`]), and when it matches
//! the raw bytes editor is swapped for this dedicated read-only card.
//!
//! The card shows the estimated cardinality (`PFCOUNT`), the internal
//! encoding (dense / sparse, read from the header byte) and the byte
//! size (`STRLEN`). A single `PFADD` input folds new elements in so the
//! user can watch the estimate move; that is the only mutation — the raw
//! sketch bytes are never editable.

use crate::{
    connection::{Capability, HllInfo, ServerDb, hll_info, pf_add, pf_merge},
    states::{ZedisServerState, dialog_button_props, i18n_common, i18n_hll},
};
use gpui::{Context, Entity, Hsla, SharedString, Subscription, Task, Window, div, prelude::*, px};
use gpui_kit::component::{
    ActiveTheme, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    label::Label,
    tag::Tag,
    v_flex,
};
use humansize::{DECIMAL, format_size};
use tracing::info;
use zedis_ui::ZedisDialog;

/// HLL header magic. Every Redis HyperLogLog string (dense or sparse)
/// starts with these 4 ASCII bytes followed by a 12-byte header, so a
/// minimum length of 16 guards against a short user string that merely
/// happens to begin with "HYLL".
const HLL_MAGIC: &[u8] = b"HYLL";

/// Whether `bytes` look like a Redis HyperLogLog sketch. Used by the
/// editor dispatch to route an HLL-bearing string key to this card
/// instead of the raw bytes editor.
pub(crate) fn looks_like_hll(bytes: &[u8]) -> bool {
    bytes.len() >= 16 && bytes.starts_with(HLL_MAGIC)
}

pub struct ZedisHllEditor {
    server_state: Entity<ZedisServerState>,
    key: SharedString,
    data: Option<HllInfo>,
    error: Option<SharedString>,
    loading: bool,
    /// `PFADD` element input.
    add_input: Entity<InputState>,
    /// Inline notice under the add row (e.g. empty input or a failed add).
    add_error: Option<SharedString>,
    /// In-flight fetch; dropped (and thereby cancelled) when the editor
    /// is recreated for a new key.
    load_task: Option<Task<()>>,
    /// In-flight `PFADD`; dropped likewise.
    add_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ZedisHllEditor {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let key = server_state.read(cx).key().unwrap_or_default();
        info!("Creating new HLL editor view");
        let placeholder = i18n_hll(cx, "add_placeholder").to_string();
        let add_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));

        let subscriptions = vec![cx.subscribe_in(&add_input, window, |this, _state, event, _window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.run_add(cx);
            }
        })];

        let mut this = Self {
            server_state,
            key,
            data: None,
            error: None,
            loading: false,
            add_input,
            add_error: None,
            load_task: None,
            add_task: None,
            _subscriptions: subscriptions,
        };
        this.load(cx);
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let state = self.server_state.read(cx);
        let server_id = state.server_id().to_string();
        let db = state.db();
        let key = self.key.to_string();
        if key.is_empty() {
            return;
        }
        self.loading = true;
        self.error = None;
        cx.notify();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = hll_info(&ServerDb::new(server_id, db), &key).await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(data) => {
                        this.data = Some(data);
                        this.error = None;
                    }
                    Err(e) => this.error = Some(SharedString::from(e.to_string())),
                }
                cx.notify();
            });
        }));
    }

    /// `PFADD key <elems>` from the add input (whitespace-split), then
    /// reload the estimate. Additive and non-destructive, so no confirm.
    fn run_add(&mut self, cx: &mut Context<Self>) {
        let raw = self.add_input.read(cx).value().to_string();
        let elems: Vec<String> = raw.split_whitespace().map(|s| s.to_string()).collect();
        if elems.is_empty() {
            self.add_error = Some(i18n_hll(cx, "add_empty"));
            cx.notify();
            return;
        }
        // A write, so it asks the connection like the table editors do — the
        // Enter key reaches here even where the button is not shown.
        if !self.server_state.read(cx).can(Capability::MutateContainer) {
            let reason_key = self.server_state.read(cx).readonly_reason_key();
            self.add_error = Some(i18n_common(cx, reason_key));
            cx.notify();
            return;
        }
        self.add_error = None;
        let state = self.server_state.read(cx);
        let server_id = state.server_id().to_string();
        let db = state.db();
        let key = self.key.to_string();
        cx.notify();
        self.add_task = Some(cx.spawn(async move |this, cx| {
            let result = pf_add(&ServerDb::new(server_id, db), &key, &elems).await.map(|_| ());
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    this.add_error = None;
                    // Refresh PFCOUNT / encoding / size.
                    this.load(cx);
                }
                Err(e) => {
                    this.add_error = Some(SharedString::from(e.to_string()));
                    cx.notify();
                }
            });
        }));
    }

    fn stat_row(&self, label: SharedString, value: String, muted: Hsla) -> impl IntoElement {
        let id = SharedString::from(format!("hll-stat-{label}"));
        h_flex()
            .id(id)
            .w_full()
            .gap_4()
            .items_baseline()
            .child(
                div()
                    .min_w(px(180.))
                    .child(Label::new(label).text_xs().text_color(muted)),
            )
            .child(Label::new(value).text_xs().font_semibold())
    }
}

impl ZedisHllEditor {
    /// `PFMERGE`: other HyperLogLog keys, one per line.
    ///
    /// Redis counts the destination among the sources, so this folds them
    /// into what this key already holds rather than replacing it — the
    /// opposite reading is natural enough that the hint says which it is.
    fn merge_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sources_state = cx.new(|cx| TextareaState::new(window, cx).rows(4));
        let label = i18n_hll(cx, "merge_sources");
        let hint = i18n_hll(cx, "merge_hint");
        let body_view = cx.new(|_| HllMergeForm {
            sources: sources_state.clone(),
            label,
            hint,
        });
        let submit = sources_state.clone();
        let focus = sources_state;
        let editor = cx.entity().downgrade();

        ZedisDialog::new(i18n_hll(cx, "merge"))
            .w(px(440.))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body_view.clone())
            .on_ok(move |_, _window, cx| {
                let sources: Vec<String> = submit
                    .read(cx)
                    .value()
                    .lines()
                    .map(|line| line.trim().to_string())
                    .filter(|line| !line.is_empty())
                    .collect();
                if sources.is_empty() {
                    return false;
                }
                if let Some(editor) = editor.upgrade() {
                    editor.update(cx, |this, inner| this.run_merge(sources, inner));
                }
                true
            })
            .open(window, cx);
        focus.update(cx, |state, cx| state.focus(window, cx));
    }

    /// `PFMERGE`, then reload so the cardinality reflects it.
    fn run_merge(&mut self, sources: Vec<String>, cx: &mut Context<Self>) {
        let state = self.server_state.read(cx);
        let server_id = state.server_id().to_string();
        let db = state.db();
        let key = self.key.to_string();
        self.add_task = Some(cx.spawn(async move |this, cx| {
            let result = async { pf_merge(&ServerDb::new(server_id, db), &key, &sources).await }.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    this.add_error = None;
                    this.load(cx);
                }
                Err(e) => {
                    this.add_error = Some(SharedString::from(e.to_string()));
                    cx.notify();
                }
            });
        }));
    }
}

impl Render for ZedisHllEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;

        let header = h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .child(Label::new(i18n_hll(cx, "title")).font_semibold())
            .child(
                Tag::secondary()
                    .small()
                    .rounded_full()
                    .px_1p5()
                    .py_0()
                    .child(Label::new("HLL").text_xs().text_color(muted)),
            );

        let body = if let Some(error) = self.error.clone() {
            div()
                .p_4()
                .child(Label::new(error).text_sm().text_color(danger))
                .into_any_element()
        } else if let Some(data) = self.data.as_ref() {
            let mut rows = v_flex().w_full().gap_1().child(self.stat_row(
                i18n_hll(cx, "estimated"),
                data.cardinality.to_string(),
                muted,
            ));
            if let Some(enc) = data.encoding.map(|encoding| encoding.as_str()) {
                rows = rows.child(self.stat_row(i18n_hll(cx, "encoding"), i18n_hll(cx, enc).to_string(), muted));
            }
            rows = rows.child(self.stat_row(i18n_hll(cx, "size"), format_size(data.size, DECIMAL), muted));
            rows.into_any_element()
        } else {
            div()
                .p_4()
                .child(Label::new(i18n_hll(cx, "loading")).text_sm().text_color(muted))
                .into_any_element()
        };

        let add_row = v_flex()
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .when(self.server_state.read(cx).can(Capability::MutateContainer), |this| {
                        this.child(div().flex_1().child(Input::new(&self.add_input).appearance(true)))
                            .child(
                                Button::new("hll-pfadd")
                                    .label(i18n_hll(cx, "add"))
                                    .on_click(cx.listener(|this, _, _window, cx| this.run_add(cx))),
                            )
                    })
                    .when(self.server_state.read(cx).can(Capability::HllMerge), |this| {
                        this.child(
                            Button::new("hll-pfmerge")
                                .ghost()
                                .label(i18n_hll(cx, "merge"))
                                .tooltip(i18n_hll(cx, "merge_tooltip"))
                                .on_click(cx.listener(|this, _, window, cx| this.merge_dialog(window, cx))),
                        )
                    }),
            )
            .when_some(self.add_error.clone(), |this, err| {
                this.child(Label::new(err).text_xs().text_color(danger))
            });

        v_flex()
            .size_full()
            .gap_3()
            .p_3()
            .child(header)
            .child(body)
            .child(add_row)
    }
}

struct HllMergeForm {
    sources: Entity<TextareaState>,
    label: SharedString,
    hint: SharedString,
}

impl Render for HllMergeForm {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .gap_2()
            .child(Label::new(self.label.clone()).text_xs())
            .child(Textarea::new(&self.sources))
            .child(Label::new(self.hint.clone()).text_xs())
    }
}

#[cfg(test)]
mod tests {
    use super::looks_like_hll;

    #[test]
    fn detects_hll_magic() {
        // A 16-byte buffer starting with the HYLL magic is an HLL.
        let mut buf = b"HYLL".to_vec();
        buf.extend_from_slice(&[0u8; 12]);
        assert!(looks_like_hll(&buf));
    }

    #[test]
    fn rejects_plain_strings() {
        assert!(!looks_like_hll(b"hello world this is plain"));
    }

    #[test]
    fn rejects_short_magic() {
        // Right prefix but too short to be a real header.
        assert!(!looks_like_hll(b"HYLL"));
    }
}
