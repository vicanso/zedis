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

//! The dialog that asks for a TTL: the key tree's Set TTL… on a selection,
//! a folder or one key (#226), and a hash row's Set field TTL… (#225).

use crate::connection::ExpireCondition;
use crate::helpers::{TtlJitter, format_human_duration, ttl_secs, ttl_secs_range};
use crate::states::{ZedisGlobalStore, dialog_button_props, i18n_common, i18n_key_tree};
use gpui::{AnyElement, App, AppContext, Context, Entity, SharedString, Subscription, Window, prelude::*, px};
use gpui_kit::component::{
    ActiveTheme, Disableable, Selectable, Sizable, WindowExt,
    button::{Button, ButtonGroup},
    input::{Input, InputEvent, InputState},
    label::Label,
    notification::Notification,
    radio::{Radio, RadioGroup},
    v_flex,
};
use rust_i18n::t;
use std::time::Duration;
use zedis_ui::ZedisDialog;

/// Radio order in the dialog: unconditional first, then the four `EXPIRE`
/// option words; the second field is the label's i18n key.
const TTL_CONDITION_CHOICES: [(Option<ExpireCondition>, &str); 5] = [
    (None, "batch_ttl_cond_none"),
    (Some(ExpireCondition::Nx), "batch_ttl_cond_nx"),
    (Some(ExpireCondition::Xx), "batch_ttl_cond_xx"),
    (Some(ExpireCondition::Gt), "batch_ttl_cond_gt"),
    (Some(ExpireCondition::Lt), "batch_ttl_cond_lt"),
];

pub(crate) fn render_ttl_jitter_section(
    id_prefix: &'static str,
    raw_ttl: &str,
    jitter: TtlJitter,
    on_pick: impl Fn(TtlJitter, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let explicit_range = raw_ttl.contains("..");
    let preview = ttl_secs_range(raw_ttl, jitter).and_then(|(lo, hi)| {
        if lo >= hi {
            return None;
        }
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let min = format_human_duration(Duration::from_secs(lo));
        let max = format_human_duration(Duration::from_secs(hi));
        Some(t!("key_tree.batch_ttl_jitter_range", min = min, max = max, locale = locale).to_string())
    });
    v_flex()
        .gap_1()
        .child(
            Label::new(i18n_key_tree(cx, "batch_ttl_jitter"))
                .text_xs()
                .text_color(muted),
        )
        .child(
            ButtonGroup::new(id_prefix)
                .compact()
                .small()
                .outline()
                .children(TtlJitter::ALL.into_iter().enumerate().map(|(ix, preset)| {
                    let label = preset
                        .short_label()
                        .map(SharedString::from)
                        .unwrap_or_else(|| i18n_key_tree(cx, "batch_ttl_jitter_off"));
                    Button::new((id_prefix, ix))
                        .label(label)
                        .selected(!explicit_range && jitter == preset)
                        .disabled(explicit_range)
                }))
                .on_click(move |clicks: &Vec<usize>, window, cx| {
                    if let Some(&preset) = clicks.first().and_then(|ix| TtlJitter::ALL.get(*ix)) {
                        on_pick(preset, window, cx);
                    }
                }),
        )
        .when_some(preview, |this, text| {
            this.child(Label::new(text).text_xs().text_color(muted))
        })
        .into_any_element()
}

/// The dialog body as a **view entity** (a dialog body holding an
/// `InputState` must be one — see the CLAUDE.md dialog gotcha — and the
/// condition/jitter controls need `cx.notify` to repaint): the sentence that says
/// what is being set, the TTL input, optional random jitter presets, and, where
/// offered, the `EXPIRE` condition (NX / XX / GT / LT).
struct TtlForm {
    prompt: SharedString,
    ttl: Entity<InputState>,
    show_jitter: bool,
    jitter: TtlJitter,
    /// Offer the condition radios (`EXPIRE` option words, Redis 7.0+).
    show_condition: bool,
    condition: Option<ExpireCondition>,
    _subscriptions: Vec<Subscription>,
}

impl TtlForm {
    fn new(
        prompt: SharedString,
        show_jitter: bool,
        show_condition: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder_key = if show_jitter {
            "batch_ttl_range_placeholder"
        } else {
            "batch_ttl_placeholder"
        };
        let ttl = cx.new(|cx| InputState::new(window, cx).placeholder(i18n_key_tree(cx, placeholder_key)));
        let mut subscriptions = Vec::new();
        if show_jitter {
            subscriptions.push(cx.subscribe(&ttl, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }));
        }
        Self {
            prompt,
            ttl,
            show_jitter,
            jitter: TtlJitter::Off,
            show_condition,
            condition: None,
            _subscriptions: subscriptions,
        }
    }

    /// What the dialog submits: the parsed TTL range (`None` keeps the dialog
    /// open) and the condition — never one on a server that predates the
    /// option words, so nothing extra goes on the wire there.
    fn submission(&self, cx: &App) -> Option<((u64, u64), Option<ExpireCondition>)> {
        let raw = self.ttl.read(cx).value();
        let range = if self.show_jitter {
            ttl_secs_range(raw.as_ref(), self.jitter)?
        } else {
            let secs = ttl_secs(raw.as_ref())?;
            (secs, secs)
        };
        Some((range, self.show_condition.then_some(self.condition).flatten()))
    }
}

impl Render for TtlForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let selected = TTL_CONDITION_CHOICES.iter().position(|(c, _)| *c == self.condition);
        let raw_ttl = self.ttl.read(cx).value().to_string();
        let entity = cx.entity().clone();
        v_flex()
            .gap_2()
            .w_full()
            .child(Label::new(self.prompt.clone()).text_sm())
            .child(Input::new(&self.ttl))
            .when(self.show_jitter, |this| {
                this.child(render_ttl_jitter_section(
                    "batch-ttl-jitter",
                    &raw_ttl,
                    self.jitter,
                    move |preset, _window, cx| {
                        entity.update(cx, |this, cx| {
                            this.jitter = preset;
                            cx.notify();
                        });
                    },
                    cx,
                ))
            })
            .when(self.show_condition, |this| {
                this.child(
                    Label::new(i18n_key_tree(cx, "batch_ttl_condition"))
                        .text_xs()
                        .text_color(muted),
                )
                .child(
                    RadioGroup::vertical("batch-ttl-condition")
                        .selected_index(selected)
                        .children(
                            TTL_CONDITION_CHOICES
                                .iter()
                                .map(|(_, key)| Radio::new(*key).label(i18n_key_tree(cx, key))),
                        )
                        .on_click(cx.listener(|this, index: &usize, _window, cx| {
                            this.condition = TTL_CONDITION_CHOICES.get(*index).and_then(|(c, _)| *c);
                            cx.notify();
                        })),
                )
            })
    }
}

/// Ask for a single TTL and hand it to `apply`. Used for single keys and
/// individual hash fields (no jitter or `EXPIRE` condition clutter).
pub(crate) fn open_ttl_dialog(
    prompt: SharedString,
    show_condition: bool,
    apply: impl Fn(u64, Option<ExpireCondition>, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    open_batch_ttl_dialog(
        prompt,
        false,
        show_condition,
        move |(min, _), condition, cx| apply(min, condition, cx),
        window,
        cx,
    );
}

/// Ask for a batch TTL (with optional anti-stampede random jitter and `EXPIRE`
/// condition) and hand `(min_secs, max_secs)` + condition to `apply`.
pub(crate) fn open_batch_ttl_dialog(
    prompt: SharedString,
    show_jitter: bool,
    show_condition: bool,
    apply: impl Fn((u64, u64), Option<ExpireCondition>, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let form = cx.new(|cx| TtlForm::new(prompt, show_jitter, show_condition, window, cx));
    let body = form.clone();
    let field = form.read(cx).ttl.clone();
    ZedisDialog::new(i18n_key_tree(cx, "batch_ttl_title"))
        .w(px(380.))
        .ok_text(i18n_key_tree(cx, "set_ttl_confirm"))
        .cancel_text(i18n_common(cx, "cancel"))
        .button_props(
            dialog_button_props(cx)
                .ok_text(i18n_key_tree(cx, "set_ttl_confirm"))
                .cancel_text(i18n_common(cx, "cancel")),
        )
        .child(move || body.clone())
        .on_ok(move |_, window, cx| match form.read(cx).submission(cx) {
            Some((range, condition)) => {
                apply(range, condition, cx);
                true
            }
            None => {
                window.push_notification(Notification::error(i18n_common(cx, "ttl_invalid")), cx);
                false
            }
        })
        .open(window, cx);
    // Opening the dialog takes the focus for it, so the field is focused
    // after: it is ready to type into without a click.
    field.update(cx, |field, cx| field.focus(window, cx));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::test_support::init_ui;
    use gpui::{TestAppContext, div, size};
    use gpui_kit::component::{Root, Theme};
    use gpui_kit::test::TestWindowExt;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[gpui::test]
    fn batch_ttl_dialog_applies_jitter_preset_and_explicit_range(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        struct Page;
        impl Render for Page {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }
        let handle = cx.open_window(size(px(800.), px(600.)), |window, cx| {
            let page = cx.new(|_| Page);
            Root::new(page, window, cx)
        });
        let submitted: Rc<RefCell<Vec<(u64, u64)>>> = Rc::new(RefCell::new(Vec::new()));
        let submitted_cb = submitted.clone();
        cx.update_window(handle.into(), |_, window, cx| {
            open_batch_ttl_dialog(
                "Set TTL".into(),
                true,
                false,
                move |range, _, _| submitted_cb.borrow_mut().push(range),
                window,
                cx,
            );
        })
        .expect("window open");
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.input("1h", cx);
            window.click(("batch-ttl-jitter", 1usize), cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("window open");
        cx.run_until_parked();
        assert_eq!(*submitted.borrow(), vec![(3240, 3960)]);

        // Re-open and submit an explicit range `1h..2h`.
        let submitted_cb = submitted.clone();
        cx.update_window(handle.into(), |_, window, cx| {
            open_batch_ttl_dialog(
                "Set TTL".into(),
                true,
                false,
                move |range, _, _| submitted_cb.borrow_mut().push(range),
                window,
                cx,
            );
        })
        .expect("window open");
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.input("1h..2h", cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("window open");
        cx.run_until_parked();
        assert_eq!(*submitted.borrow(), vec![(3240, 3960), (3600, 7200)]);
    }

    #[gpui::test]
    fn ttl_form_input_renders_at_medium_height(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let mut form = None;
        let handle = cx.open_window(size(px(420.), px(320.)), |window, cx| {
            let view = cx.new(|cx| TtlForm::new("Set TTL".into(), false, false, window, cx));
            form = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        let form = form.expect("form built");
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let input_id = ("input", form.read(cx).ttl.entity_id());
            assert_eq!(window.find(input_id).bounds().size.height, px(28.));
        })
        .expect("window renders");
    }
}
