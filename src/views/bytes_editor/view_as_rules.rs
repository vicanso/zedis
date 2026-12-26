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

//! Persisted key-pattern `"View as"` rule menu, dialog, and state updates
//! shared between [`super::ZedisBytesEditor`] and the collection detail panel.

use super::view_as::{ViewAsOption, render_view_as_picker};
use crate::db::{MatchMode, ViewAsRule, ViewAsRuleManager};
use crate::helpers::get_mono_font_family;
use crate::states::{
    DataFormat, GlobalEvent, ZedisGlobalStore, ZedisServerState, dialog_button_props, i18n_common, i18n_editor,
    session_element_view_as, session_view_as, set_session_element_view_as, set_session_view_as,
};
use gpui::{
    AnyElement, App, Context, Entity, EntityId, ScrollHandle, SharedString, Subscription, Window, div, prelude::*, rems,
};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::select::{Select, SelectItem, SelectState};
use gpui_kit::component::separator::Separator;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, IndexPath, Selectable, Sizable, WindowExt, h_flex, v_flex};
use rust_i18n::t;
use zedis_core::codec::DecodeFormat;
use zedis_ui::ZedisDialog;

const MODES: [MatchMode; 4] = [MatchMode::Prefix, MatchMode::Suffix, MatchMode::Regex, MatchMode::Exact];

#[derive(Debug, Clone)]
struct MatchModeOption {
    mode: MatchMode,
    title: SharedString,
}

impl SelectItem for MatchModeOption {
    type Value = MatchMode;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.mode
    }
}

/// Active key/server context used when remembering or clearing a persisted
/// `"View as"` pattern rule.
#[derive(Debug, Clone)]
pub(crate) struct ViewAsRuleContext {
    pub(crate) server_id: SharedString,
    pub(crate) db: usize,
    pub(crate) server_state_id: EntityId,
    pub(crate) key: SharedString,
    pub(crate) key_separator: SharedString,
    pub(crate) element_id: Option<SharedString>,
    pub(crate) current_format: DecodeFormat,
    pub(crate) data_format: Option<DataFormat>,
}

/// Suggests a sensible default `(pattern, mode)` from the active key and server
/// separator: `<prefix><sep>` (`MatchMode::Prefix`) when segmented, or exact
/// key (`MatchMode::Exact`) otherwise.
pub(crate) fn suggest_rule_pattern(key: &str, separator: &str) -> (String, MatchMode) {
    if !separator.is_empty()
        && let Some(idx) = key.rfind(separator)
        && idx > 0
    {
        return (key[..idx + separator.len()].to_string(), MatchMode::Prefix);
    }
    (key.to_string(), MatchMode::Exact)
}

fn default_rule_format(
    current: DecodeFormat,
    matched: Option<DecodeFormat>,
    detected: Option<DataFormat>,
) -> DecodeFormat {
    if current != DecodeFormat::Auto {
        return current;
    }
    if let Some(fmt) = matched {
        return fmt;
    }
    match detected {
        Some(DataFormat::Xml) => DecodeFormat::Xml,
        Some(DataFormat::Yaml) => DecodeFormat::Yaml,
        Some(DataFormat::MessagePack) => DecodeFormat::MessagePack,
        Some(DataFormat::Cbor) => DecodeFormat::Cbor,
        Some(DataFormat::Bson) => DecodeFormat::Bson,
        Some(DataFormat::JavaSerialized) => DecodeFormat::JavaSerialized,
        Some(DataFormat::Hessian2) => DecodeFormat::Hessian2,
        Some(DataFormat::Pickle) => DecodeFormat::Pickle,
        Some(DataFormat::PhpSerialized) => DecodeFormat::PhpSerialized,
        Some(DataFormat::ProtobufRaw) => DecodeFormat::ProtobufRaw,
        Some(DataFormat::Jwt) => DecodeFormat::Jwt,
        Some(DataFormat::UrlEncoded) => DecodeFormat::UrlEncoded,
        Some(DataFormat::Base64) => DecodeFormat::Base64,
        Some(DataFormat::Gzip) => DecodeFormat::Gzip,
        Some(DataFormat::Zlib) => DecodeFormat::Zlib,
        Some(DataFormat::Zstd) => DecodeFormat::Zstd,
        Some(DataFormat::Snappy) => DecodeFormat::SnappyFramed,
        Some(DataFormat::Lz4) => DecodeFormat::Lz4Frame,
        Some(DataFormat::Timestamp) => DecodeFormat::UnixTimestamp,
        _ => DecodeFormat::Json,
    }
}

fn mode_label(mode: &MatchMode, cx: &App) -> SharedString {
    match mode {
        MatchMode::Prefix => i18n_editor(cx, "view_as_rule_mode_prefix"),
        MatchMode::Suffix => i18n_editor(cx, "view_as_rule_mode_suffix"),
        MatchMode::Regex => i18n_editor(cx, "view_as_rule_mode_regex"),
        MatchMode::Exact => i18n_editor(cx, "view_as_rule_mode_exact"),
    }
}

fn format_rule_summary(rule: &ViewAsRule, format: DecodeFormat, cx: &App) -> SharedString {
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
    let mode = mode_label(&rule.mode, cx);
    t!(
        "editor.view_as_rule_active",
        mode = mode.as_ref(),
        pattern = rule.match_pattern.as_str(),
        format = format.label(),
        locale = locale
    )
    .to_string()
    .into()
}

fn rule_format_options() -> Vec<ViewAsOption> {
    DecodeFormat::ALL
        .into_iter()
        .filter(|fmt| *fmt != DecodeFormat::Auto)
        .map(|format| ViewAsOption {
            format,
            title: SharedString::from(format.label()),
        })
        .collect()
}

fn emit_rules_changed(cx: &mut App) {
    if let Some(store) = cx.try_global::<ZedisGlobalStore>().cloned() {
        store.update(cx, |_, cx| cx.emit(GlobalEvent::ViewAsRulesChanged));
    }
}

fn clear_auto_session_override(ctx: &ViewAsRuleContext, cx: &mut App) {
    if session_view_as(cx, ctx.server_state_id, &ctx.server_id, ctx.db, &ctx.key) == Some(DecodeFormat::Auto) {
        set_session_view_as(cx, ctx.server_state_id, &ctx.server_id, ctx.db, &ctx.key, None);
    }
    if let Some(el_id) = &ctx.element_id
        && session_element_view_as(cx, ctx.server_state_id, &ctx.server_id, ctx.db, &ctx.key, el_id)
            == Some(DecodeFormat::Auto)
    {
        set_session_element_view_as(cx, ctx.server_state_id, &ctx.server_id, ctx.db, &ctx.key, el_id, None);
    }
}

fn clear_active_rule(rule_id: &str, ctx: &ViewAsRuleContext, cx: &mut App) {
    if ViewAsRuleManager::delete(rule_id).is_err() {
        return;
    }
    clear_auto_session_override(ctx, cx);
    emit_rules_changed(cx);
}

/// View entity backing the compact `"Remember View as format"` [`ZedisDialog`].
pub(crate) struct ViewAsRuleDialog {
    ctx: ViewAsRuleContext,
    existing_id: Option<String>,
    saved_rules: Vec<(String, ViewAsRule)>,
    rules_scroll_handle: ScrollHandle,
    pattern_input: Entity<InputState>,
    mode_select: Entity<SelectState<Vec<MatchModeOption>>>,
    format_select: Entity<SelectState<Vec<ViewAsOption>>>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl ViewAsRuleDialog {
    fn new(ctx: ViewAsRuleContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let matched = ViewAsRuleManager::match_rule(&ctx.server_id, &ctx.key);
        // Keep the matched rule ID only when the current format comes from that
        // rule (no differing session override). If the user overrode a broader
        // rule with another format, start a narrower new rule instead of
        // overwriting the broad rule.
        let matched_without_override = matched.filter(|(_, _, fmt)| ctx.current_format == *fmt);
        let (existing_id, initial_pattern, initial_mode, matched_format) = match matched_without_override {
            Some((id, rule, fmt)) => (Some(id), rule.match_pattern, rule.mode, Some(fmt)),
            None => {
                let (pattern, mode) = suggest_rule_pattern(&ctx.key, &ctx.key_separator);
                (None, pattern, mode, None)
            }
        };
        let initial_format = default_rule_format(ctx.current_format, matched_format, ctx.data_format);
        let saved_rules = ViewAsRuleManager::list_for_server(&ctx.server_id);

        let pattern_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n_editor(cx, "view_as_rule_pattern_placeholder"))
                .default_value(initial_pattern)
        });
        let mode_options: Vec<MatchModeOption> = MODES
            .iter()
            .map(|mode| MatchModeOption {
                mode: mode.clone(),
                title: mode_label(mode, cx),
            })
            .collect();
        let mode_idx = MODES.iter().position(|m| *m == initial_mode).map(IndexPath::new);
        let mode_select = cx.new(|cx| SelectState::new(mode_options, mode_idx, window, cx));

        let format_options = rule_format_options();
        let format_idx = format_options
            .iter()
            .position(|opt| opt.format == initial_format)
            .map(IndexPath::new);
        let format_select = cx.new(|cx| SelectState::new(format_options, format_idx, window, cx).searchable(true));

        let sub = cx.subscribe_in(&pattern_input, window, |this, _, event, window, cx| match event {
            InputEvent::Change if this.error.is_some() => {
                this.error = None;
                cx.notify();
            }
            InputEvent::PressEnter { .. } if this.save(cx) => {
                window.close_dialog(cx);
            }
            _ => {}
        });
        let mut subscriptions = vec![sub];
        if let Some(global_state) = cx.try_global::<ZedisGlobalStore>().map(ZedisGlobalStore::state) {
            let store_sub = cx.subscribe(&global_state, |this, _, event, cx| {
                if matches!(
                    event,
                    GlobalEvent::ViewAsRulesChanged
                        | GlobalEvent::PageDataRefreshed {
                            view_as_rules: true,
                            ..
                        }
                ) {
                    this.saved_rules = ViewAsRuleManager::list_for_server(&this.ctx.server_id);
                    if let Some(id) = &this.existing_id
                        && !this.saved_rules.iter().any(|(rule_id, _)| rule_id == id)
                    {
                        this.existing_id = None;
                    }
                    cx.notify();
                }
            });
            subscriptions.push(store_sub);
        }

        Self {
            ctx,
            existing_id,
            saved_rules,
            rules_scroll_handle: ScrollHandle::default(),
            pattern_input,
            mode_select,
            format_select,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn save(&mut self, cx: &mut Context<Self>) -> bool {
        let pattern = self.pattern_input.read(cx).value().to_string();
        if pattern.trim().is_empty() {
            self.error = Some(i18n_common(cx, "match_pattern_required"));
            cx.notify();
            return false;
        }
        let mode = self
            .mode_select
            .read(cx)
            .selected_value()
            .cloned()
            .unwrap_or(MatchMode::Prefix);
        let format = self
            .format_select
            .read(cx)
            .selected_value()
            .copied()
            .unwrap_or(DecodeFormat::Json);
        let saved_id = match ViewAsRuleManager::save_rule(
            self.existing_id.as_deref(),
            &self.ctx.server_id,
            mode,
            &pattern,
            format,
        ) {
            Ok(id) => id,
            Err(err) => {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                let message = t!(
                    "editor.view_as_rule_invalid_regex",
                    error = err.to_string(),
                    locale = locale
                )
                .to_string()
                .into();
                self.error = Some(message);
                cx.notify();
                return false;
            }
        };
        self.existing_id = Some(saved_id);
        self.saved_rules = ViewAsRuleManager::list_for_server(&self.ctx.server_id);
        set_session_view_as(
            cx,
            self.ctx.server_state_id,
            &self.ctx.server_id,
            self.ctx.db,
            &self.ctx.key,
            None,
        );
        if let Some(el_id) = &self.ctx.element_id {
            set_session_element_view_as(
                cx,
                self.ctx.server_state_id,
                &self.ctx.server_id,
                self.ctx.db,
                &self.ctx.key,
                el_id,
                None,
            );
        }
        emit_rules_changed(cx);
        true
    }

    pub(crate) fn delete_rule(&mut self, rule_id: &str, cx: &mut Context<Self>) {
        let was_active =
            ViewAsRuleManager::match_rule(&self.ctx.server_id, &self.ctx.key).is_some_and(|(id, _, _)| id == rule_id);
        if let Err(err) = ViewAsRuleManager::delete(rule_id) {
            self.error = Some(err.to_string().into());
            cx.notify();
            return;
        }
        if self.existing_id.as_deref() == Some(rule_id) {
            self.existing_id = None;
        }
        if was_active {
            clear_auto_session_override(&self.ctx, cx);
        }
        self.saved_rules = ViewAsRuleManager::list_for_server(&self.ctx.server_id);
        emit_rules_changed(cx);
        cx.notify();
    }

    fn render_saved_rules(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let list_hover = theme.list_hover;
        let list_active = theme.list_active;
        let radius = theme.radius;
        let delete_tooltip = i18n_editor(cx, "view_as_delete_rule_tooltip");

        let rows = self.saved_rules.iter().map(|(rule_id, rule)| {
            let is_editing = self.existing_id.as_deref() == Some(rule_id.as_str());
            let mode = mode_label(&rule.mode, cx);
            let format_label: SharedString = rule
                .decode_format()
                .map_or_else(|| rule.format.clone(), |fmt| fmt.label().to_string())
                .into();
            let pattern_text: SharedString = rule.match_pattern.clone().into();
            let pattern_tip = pattern_text.clone();
            let delete_id = rule_id.clone();
            let btn_id = SharedString::from(format!("view-as-rule-delete-{rule_id}"));
            let row_id = SharedString::from(format!("view-as-rule-row-{rule_id}"));
            let pat_id = SharedString::from(format!("view-as-rule-pattern-{rule_id}"));
            let a11y_label: SharedString = format!("{delete_tooltip}: {pattern_text}").into();

            h_flex()
                .id(row_id)
                .test_support()
                .w_full()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(radius)
                .when(is_editing, |this| this.bg(list_active))
                .when(!is_editing, |this| this.hover(move |s| s.bg(list_hover)))
                .child(Tag::secondary().small().flex_none().child(Label::new(mode).text_xs()))
                .child(
                    div()
                        .id(pat_id)
                        .flex_1()
                        .min_w_0()
                        .tooltip(move |window, cx| Tooltip::new(pattern_tip.clone()).build(window, cx))
                        .child(
                            Label::new(pattern_text)
                                .text_xs()
                                .font_family(get_mono_font_family())
                                .truncate(),
                        ),
                )
                .child(Label::new(format_label).text_xs().text_color(muted).flex_none())
                .child(
                    Button::new(btn_id)
                        .ghost()
                        .small()
                        .icon(IconName::Delete)
                        .tooltip(delete_tooltip.clone())
                        .accessibility_label(a11y_label)
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.delete_rule(&delete_id, cx);
                        })),
                )
        });

        v_flex()
            .w_full()
            .gap_1p5()
            .child(Separator::horizontal())
            .child(
                Label::new(i18n_editor(cx, "view_as_saved_rules"))
                    .text_xs()
                    .text_color(muted),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .child(
                        div()
                            .id("view-as-saved-rules-list")
                            .w_full()
                            .max_h(rems(12.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.rules_scroll_handle)
                            .pr_2()
                            .child(v_flex().w_full().gap_1().children(rows)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .bottom_0()
                            .child(Scrollbar::vertical(&self.rules_scroll_handle).mode(ScrollbarMode::Always)),
                    ),
            )
            .into_any_element()
    }
}

impl Render for ViewAsRuleDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .w_full()
            .gap_3()
            .child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        Label::new(i18n_editor(cx, "view_as_rule_pattern"))
                            .text_xs()
                            .text_color(muted),
                    )
                    .child(
                        Input::new(&self.pattern_input)
                            .id("view-as-rule-pattern-input")
                            .font_family(get_mono_font_family()),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_1()
                            .child(
                                Label::new(i18n_editor(cx, "view_as_rule_mode"))
                                    .text_xs()
                                    .text_color(muted),
                            )
                            .child(Select::new(&self.mode_select).id("view-as-rule-mode-select").w_full()),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_1()
                            .child(
                                Label::new(i18n_editor(cx, "view_as_rule_format"))
                                    .text_xs()
                                    .text_color(muted),
                            )
                            .child(
                                Select::new(&self.format_select)
                                    .id("view-as-rule-format-select")
                                    .w_full(),
                            ),
                    ),
            )
            .when_some(self.error.clone(), |this, message| {
                this.child(Alert::error("view-as-rule-error", message).small())
            })
            .when(!self.saved_rules.is_empty(), |this| {
                this.child(self.render_saved_rules(cx))
            })
    }
}

/// Opens the `"Remember View as format"` [`ZedisDialog`] for `ctx`.
pub(crate) fn open_view_as_rule_dialog(ctx: ViewAsRuleContext, window: &mut Window, cx: &mut App) {
    if ctx.server_id.is_empty() || ctx.key.is_empty() {
        return;
    }
    let view = cx.new(|cx| ViewAsRuleDialog::new(ctx, window, cx));
    let body = view.clone();
    let input = view.read(cx).pattern_input.clone();
    let ok_label = i18n_common(cx, "save");
    let cancel_label = i18n_common(cx, "cancel");

    ZedisDialog::new(i18n_editor(cx, "view_as_rule_dialog_title"))
        .w(window.rem_size() * 30.0)
        .ok_text(ok_label.clone())
        .cancel_text(cancel_label.clone())
        .button_props(dialog_button_props(cx).ok_text(ok_label).cancel_text(cancel_label))
        .child(move || body.clone())
        .on_ok(move |_, _, cx| view.update(cx, |dialog, cx| dialog.save(cx)))
        .open(window, cx);
    input.update(cx, |field, cx| field.focus(window, cx));
}

/// Renders the compact rule menu trigger paired beside the `"View as"` `Select`.
pub(crate) fn render_view_as_rule_button(
    id: &'static str,
    ctx: ViewAsRuleContext,
    xsmall: bool,
    cx: &App,
) -> AnyElement {
    let active_rule = ViewAsRuleManager::match_rule(&ctx.server_id, &ctx.key);
    let has_rule = active_rule.is_some();
    let tooltip = active_rule
        .as_ref()
        .map(|(_, rule, fmt)| format_rule_summary(rule, *fmt, cx))
        .unwrap_or_else(|| i18n_editor(cx, "view_as_rules_tooltip"));
    let disabled = ctx.server_id.is_empty() || ctx.key.is_empty();

    let mut btn = Button::new(id)
        .icon(IconName::Settings2)
        .tooltip(tooltip)
        .disabled(disabled);
    btn = if xsmall { btn.xsmall() } else { btn.small() };
    btn = if has_rule {
        btn.outline().selected(true)
    } else {
        btn.ghost()
    };

    btn.dropdown_menu(move |mut menu, _window, cx| {
        let open_ctx = ctx.clone();
        let clear_ctx = ctx.clone();
        if let Some((_, rule, fmt)) = &active_rule {
            menu = menu
                .item(PopupMenuItem::label(format_rule_summary(rule, *fmt, cx)))
                .separator();
        }
        menu = menu.item(
            PopupMenuItem::new(i18n_editor(cx, "view_as_remember_pattern"))
                .icon(IconName::Save)
                .on_click(move |_, window, cx| open_view_as_rule_dialog(open_ctx.clone(), window, cx)),
        );
        if let Some((rule_id, _, _)) = &active_rule {
            let rule_id = rule_id.clone();
            menu = menu.item(
                PopupMenuItem::new(i18n_editor(cx, "view_as_clear_pattern"))
                    .icon(IconName::Eraser)
                    .danger()
                    .on_click(move |_, _window, cx| clear_active_rule(&rule_id, &clear_ctx, cx)),
            );
        }
        menu
    })
    .into_any_element()
}

/// Captures [`ViewAsRuleContext`] from `server_state` and optional element id.
pub(crate) fn build_view_as_rule_context(
    server_state: &Entity<ZedisServerState>,
    element_id: Option<SharedString>,
    current_format: DecodeFormat,
    data_format: Option<DataFormat>,
    cx: &App,
) -> ViewAsRuleContext {
    let state = server_state.read(cx);
    ViewAsRuleContext {
        server_id: SharedString::from(state.server_id().to_string()),
        db: state.db(),
        server_state_id: server_state.entity_id(),
        key: state.key().unwrap_or_default(),
        key_separator: SharedString::from(state.key_separator().to_string()),
        element_id,
        current_format,
        data_format,
    }
}

/// Renders the `"View as"` format dropdown paired with the key-pattern rules menu button.
pub(crate) fn render_view_as_controls(
    select_id: &'static str,
    rule_button_id: &'static str,
    select_state: &Entity<SelectState<Vec<ViewAsOption>>>,
    ctx: ViewAsRuleContext,
    xsmall: bool,
    cx: &App,
) -> AnyElement {
    h_flex()
        .items_center()
        .gap_1()
        .flex_none()
        .child(render_view_as_picker(select_id, select_state, xsmall, cx))
        .child(render_view_as_rule_button(rule_button_id, ctx, xsmall, cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bytes::Bytes;
    use gpui::{AppContext, TestAppContext, px, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;

    use super::*;
    use crate::states::{KeyType, RedisBytesValue, RedisValue, RedisValueData, ServerEvent};
    use crate::test_support::init_ui;
    use crate::views::ZedisBytesEditor;

    fn bytes_val(bytes: Vec<u8>, server_id: &str, key: &str) -> RedisValue {
        let mut inner = RedisBytesValue {
            format: DataFormat::Bytes,
            bytes: Bytes::from(bytes),
            ..Default::default()
        };
        inner.detect_and_update(server_id, key, 1000);
        RedisValue {
            key_type: KeyType::String,
            data: Some(RedisValueData::Bytes(Arc::new(inner))),
            ..Default::default()
        }
    }

    #[test]
    fn suggests_prefix_for_delimited_keys_and_exact_otherwise() {
        assert_eq!(
            suggest_rule_pattern("user:123", ":"),
            ("user:".to_string(), MatchMode::Prefix)
        );
        assert_eq!(
            suggest_rule_pattern("app:user:123", ":"),
            ("app:user:".to_string(), MatchMode::Prefix)
        );
        assert_eq!(
            suggest_rule_pattern("orders/42", "/"),
            ("orders/".to_string(), MatchMode::Prefix)
        );
        assert_eq!(
            suggest_rule_pattern("singleton", ":"),
            ("singleton".to_string(), MatchMode::Exact)
        );
        assert_eq!(
            suggest_rule_pattern(":leading", ":"),
            (":leading".to_string(), MatchMode::Exact)
        );
    }

    #[gpui::test]
    fn view_as_rule_dialog_prefills_saves_overrides_and_clears(cx: &mut TestAppContext) {
        init_ui(cx);
        let srv = "srv-rule-ui";
        let mut f32_bytes = Vec::new();
        f32_bytes.extend_from_slice(&3.0_f32.to_le_bytes());
        f32_bytes.extend_from_slice(&4.0_f32.to_le_bytes());

        let server_state = cx.new(|_| ZedisServerState::new_for_test(srv));
        server_state.update(cx, |state, cx| state.select_key("rule:1".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, _| {
            state.show_value_for_test(bytes_val(f32_bytes.clone(), srv, "rule:1"));
        });

        let mut editor_slot = None;
        let handle = cx.open_window(size(px(1080.), px(640.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            editor_slot = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = editor_slot.expect("open editor");
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("bytes-view-as-rules").is_some());
        })
        .expect("render frame");

        // Open dialog entity directly on the window to test prefill + save + validation.
        let dialog_entity = cx
            .update_window(handle.into(), |_, window, cx| {
                let ctx = build_view_as_rule_context(&server_state, None, DecodeFormat::Float32Le, None, cx);
                cx.new(|cx| ViewAsRuleDialog::new(ctx, window, cx))
            })
            .expect("build dialog");

        dialog_entity.read_with(cx, |dialog, cx| {
            assert_eq!(dialog.pattern_input.read(cx).value().as_ref(), "rule:");
            assert_eq!(dialog.mode_select.read(cx).selected_value(), Some(&MatchMode::Prefix));
            assert_eq!(
                dialog.format_select.read(cx).selected_value(),
                Some(&DecodeFormat::Float32Le)
            );
        });

        // Empty pattern and invalid regex validation keep dialog open with inline error.
        let empty_ok = cx
            .update_window(handle.into(), |_, window, cx| {
                let input = dialog_entity.read(cx).pattern_input.clone();
                input.update(cx, |state, cx| state.set_value("", window, cx));
                dialog_entity.update(cx, |dialog, cx| dialog.save(cx))
            })
            .expect("empty validation");
        assert!(!empty_ok);
        dialog_entity.read_with(cx, |dialog, _| assert!(dialog.error.is_some()));

        let regex_bad_ok = cx
            .update_window(handle.into(), |_, window, cx| {
                let (input, mode_select) = {
                    let d = dialog_entity.read(cx);
                    (d.pattern_input.clone(), d.mode_select.clone())
                };
                mode_select.update(cx, |s, cx| s.set_selected_index(Some(IndexPath::new(2)), window, cx));
                input.update(cx, |state, cx| state.set_value("[unclosed", window, cx));
                dialog_entity.update(cx, |dialog, cx| dialog.save(cx))
            })
            .expect("regex validation");
        assert!(!regex_bad_ok);
        dialog_entity.read_with(cx, |dialog, _| assert!(dialog.error.is_some()));

        // Restoring valid prefix pattern saves persisted rule and updates open editor live.
        let saved_ok = cx
            .update_window(handle.into(), |_, window, cx| {
                let (input, mode_select) = {
                    let d = dialog_entity.read(cx);
                    (d.pattern_input.clone(), d.mode_select.clone())
                };
                mode_select.update(cx, |s, cx| s.set_selected_index(Some(IndexPath::new(0)), window, cx));
                input.update(cx, |state, cx| state.set_value("rule:", window, cx));
                dialog_entity.update(cx, |dialog, cx| dialog.save(cx))
            })
            .expect("save valid rule");
        assert!(saved_ok);
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("render ruled");

        editor.read_with(cx, |editor, cx| {
            assert_eq!(editor.view_as, DecodeFormat::Float32Le);
            assert!(editor.readonly, "persisted rule view stays read-only");
            assert_eq!(editor.data_text().as_deref(), Some("[3, 4]"));
            assert_eq!(
                editor.view_as_select.read(cx).selected_value(),
                Some(&DecodeFormat::Float32Le)
            );
        });

        // Another matching key picks up the persisted rule automatically.
        server_state.update(cx, |state, cx| state.select_key("rule:2".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(bytes_val(f32_bytes.clone(), srv, "rule:2"));
            cx.emit(ServerEvent::ValueLoaded);
        });
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.view_as, DecodeFormat::Float32Le);
            assert_eq!(editor.data_text().as_deref(), Some("[3, 4]"));
        });

        // Session override beats the persisted rule.
        editor.update(cx, |editor, cx| editor.set_view_as(DecodeFormat::Json, cx));
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.view_as, DecodeFormat::Json);
            assert!(editor.view_as_error.is_some());
        });

        // Manual Auto temporarily overrides the persisted rule for this session.
        editor.update(cx, |editor, cx| editor.set_view_as(DecodeFormat::Auto, cx));
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.view_as, DecodeFormat::Auto);
            assert!(editor.is_hex_data());
        });

        // Clearing the persisted rule removes it from ViewAsRuleManager and resets cleanly.
        let (rule_id, _, _) = ViewAsRuleManager::match_rule(srv, "rule:2").expect("matched rule");
        cx.update(|cx| {
            let ctx = build_view_as_rule_context(&server_state, None, DecodeFormat::Auto, None, cx);
            clear_active_rule(&rule_id, &ctx, cx);
        });
        cx.run_until_parked();
        assert!(ViewAsRuleManager::match_rule(srv, "rule:2").is_none());
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.view_as, DecodeFormat::Auto);
            assert!(editor.is_hex_data());
        });
    }

    #[gpui::test]
    fn view_as_rule_dialog_widens_matched_rule_in_place_without_shadowing(cx: &mut TestAppContext) {
        init_ui(cx);
        let srv = "srv-rule-widen";
        let exact_id = ViewAsRuleManager::upsert_rule(srv, MatchMode::Exact, "widen:1", DecodeFormat::Float32Le)
            .expect("seed exact");

        let mut f32_bytes = Vec::new();
        f32_bytes.extend_from_slice(&3.0_f32.to_le_bytes());
        f32_bytes.extend_from_slice(&4.0_f32.to_le_bytes());

        let server_state = cx.new(|_| ZedisServerState::new_for_test(srv));
        server_state.update(cx, |state, cx| state.select_key("widen:1".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, _| {
            state.show_value_for_test(bytes_val(f32_bytes, srv, "widen:1"));
        });

        let mut editor_slot = None;
        let handle = cx.open_window(size(px(1080.), px(640.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            editor_slot = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = editor_slot.expect("open editor");
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("render frame");

        // Current format comes from the matched rule -> keep existing_id.
        let dialog_entity = cx
            .update_window(handle.into(), |_, window, cx| {
                let current_format = editor.read(cx).view_as;
                let ctx = build_view_as_rule_context(&server_state, None, current_format, None, cx);
                cx.new(|cx| ViewAsRuleDialog::new(ctx, window, cx))
            })
            .expect("build dialog");

        dialog_entity.read_with(cx, |dialog, cx| {
            assert_eq!(dialog.existing_id.as_deref(), Some(exact_id.as_str()));
            assert_eq!(dialog.pattern_input.read(cx).value().as_ref(), "widen:1");
            assert_eq!(dialog.mode_select.read(cx).selected_value(), Some(&MatchMode::Exact));
            assert_eq!(
                dialog.format_select.read(cx).selected_value(),
                Some(&DecodeFormat::Float32Le)
            );
        });

        // Widen to Prefix "widen:" with a different format (Base64). Updating
        // in place replaces the old Exact rule instead of leaving it behind
        // to shadow "widen:1".
        let saved_ok = cx
            .update_window(handle.into(), |_, window, cx| {
                let (input, mode_select, format_select) = {
                    let d = dialog_entity.read(cx);
                    (d.pattern_input.clone(), d.mode_select.clone(), d.format_select.clone())
                };
                input.update(cx, |state, cx| state.set_value("widen:", window, cx));
                mode_select.update(cx, |s, cx| s.set_selected_index(Some(IndexPath::new(0)), window, cx));
                let b64_ix = rule_format_options()
                    .iter()
                    .position(|opt| opt.format == DecodeFormat::Base64)
                    .expect("Base64 option");
                format_select.update(cx, |s, cx| {
                    s.set_selected_index(Some(IndexPath::new(b64_ix)), window, cx)
                });
                dialog_entity.update(cx, |dialog, cx| dialog.save(cx))
            })
            .expect("save widened rule");
        assert!(saved_ok);
        cx.run_until_parked();

        let rules = ViewAsRuleManager::list_for_server(srv);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].0, exact_id);
        assert_eq!(rules[0].1.mode, MatchMode::Prefix);
        assert_eq!(rules[0].1.match_pattern, "widen:");
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "widen:1"),
            Some(DecodeFormat::Base64)
        );
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "widen:2"),
            Some(DecodeFormat::Base64)
        );
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.view_as, DecodeFormat::Base64);
        });

        let _ = ViewAsRuleManager::delete(&exact_id);
    }

    #[gpui::test]
    fn view_as_rule_dialog_creates_narrow_rule_when_overriding_broad_rule(cx: &mut TestAppContext) {
        init_ui(cx);
        let srv = "srv-rule-override";
        let broad_id =
            ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "user:", DecodeFormat::Json).expect("seed broad");

        let mut f32_bytes = Vec::new();
        f32_bytes.extend_from_slice(&1.5_f32.to_le_bytes());
        f32_bytes.extend_from_slice(&2.5_f32.to_le_bytes());

        let server_state = cx.new(|_| ZedisServerState::new_for_test(srv));
        server_state.update(cx, |state, cx| state.select_key("user:vip:1".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, _| {
            state.show_value_for_test(bytes_val(f32_bytes, srv, "user:vip:1"));
        });

        let mut editor_slot = None;
        let handle = cx.open_window(size(px(1080.), px(640.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            editor_slot = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = editor_slot.expect("open editor");
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("render frame");

        // User applies a session format override on top of the broad "user:" -> Json rule.
        editor.update(cx, |editor, cx| editor.set_view_as(DecodeFormat::Float32Le, cx));
        cx.run_until_parked();

        let dialog_entity = cx
            .update_window(handle.into(), |_, window, cx| {
                let current_format = editor.read(cx).view_as;
                let ctx = build_view_as_rule_context(&server_state, None, current_format, None, cx);
                cx.new(|cx| ViewAsRuleDialog::new(ctx, window, cx))
            })
            .expect("build dialog");

        dialog_entity.read_with(cx, |dialog, cx| {
            assert_eq!(dialog.existing_id, None);
            assert_eq!(dialog.pattern_input.read(cx).value().as_ref(), "user:vip:");
            assert_eq!(dialog.mode_select.read(cx).selected_value(), Some(&MatchMode::Prefix));
            assert_eq!(
                dialog.format_select.read(cx).selected_value(),
                Some(&DecodeFormat::Float32Le)
            );
        });

        let saved_ok = cx
            .update_window(handle.into(), |_, window, cx| {
                let _ = window;
                dialog_entity.update(cx, |dialog, cx| dialog.save(cx))
            })
            .expect("save narrower rule");
        assert!(saved_ok);
        cx.run_until_parked();

        let rules = ViewAsRuleManager::list_for_server(srv);
        assert_eq!(rules.len(), 2);
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:vip:1"),
            Some(DecodeFormat::Float32Le)
        );
        // Broad prefix rule must remain intact for sibling keys.
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:std:1"),
            Some(DecodeFormat::Json)
        );
        let broad_rule = ViewAsRuleManager::get(&broad_id).expect("broad rule intact");
        assert_eq!(broad_rule.match_pattern, "user:");
        assert_eq!(broad_rule.decode_format(), Some(DecodeFormat::Json));

        for (id, _) in rules {
            let _ = ViewAsRuleManager::delete(&id);
        }
    }

    #[gpui::test]
    fn view_as_rule_dialog_lists_and_deletes_orphan_rules(cx: &mut TestAppContext) {
        init_ui(cx);
        let srv = "srv-rule-orphan";
        let other_srv = "srv-rule-other";
        let orphan_kb_id =
            ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "typo:", DecodeFormat::Xml).expect("orphan 1");
        let orphan_click_id =
            ViewAsRuleManager::upsert_rule(srv, MatchMode::Regex, "^stale:[0-9]+$", DecodeFormat::Cbor)
                .expect("orphan 2");
        let other_id =
            ViewAsRuleManager::upsert_rule(other_srv, MatchMode::Prefix, "typo:", DecodeFormat::Json).expect("other");

        let server_state = cx.new(|_| ZedisServerState::new_for_test(srv));
        server_state.update(cx, |state, cx| state.select_key("normal:1".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, _| {
            state.show_value_for_test(bytes_val(b"hello".to_vec(), srv, "normal:1"));
        });

        let handle = cx.open_window(size(px(1080.), px(720.)), |window, cx| {
            let editor = cx.new(|cx| ZedisBytesEditor::new(server_state.clone(), window, cx));
            Root::new(editor, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let ctx = build_view_as_rule_context(&server_state, None, DecodeFormat::Auto, None, cx);
            open_view_as_rule_dialog(ctx, window, cx);
        })
        .expect("open dialog");
        cx.run_until_parked();

        let kb_btn_id: SharedString = format!("view-as-rule-delete-{orphan_kb_id}").into();
        let click_btn_id: SharedString = format!("view-as-rule-delete-{orphan_click_id}").into();
        let other_btn_id: SharedString = format!("view-as-rule-delete-{other_id}").into();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let kb_btn = window.find(kb_btn_id.clone());
            assert!(kb_btn.label().is_some_and(|l| !l.is_empty()));
            assert!(window.try_find(click_btn_id.clone()).is_some());
            assert!(window.try_find(other_btn_id.clone()).is_none());

            // Keyboard Tab + Enter deletes the focused orphan rule without closing the dialog.
            for _ in 0..24 {
                if window.find(kb_btn_id.clone()).focused() == Some(true) {
                    break;
                }
                window.press("tab", cx);
            }
            assert_eq!(window.find(kb_btn_id.clone()).focused(), Some(true));
            window.press("enter", cx);
        })
        .expect("delete via keyboard");
        cx.run_until_parked();

        assert!(ViewAsRuleManager::get(&orphan_kb_id).is_err());

        // Pointer click deletes the remaining orphan rule; other server's rule stays intact.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(kb_btn_id.clone()).is_none());
            window.click(click_btn_id.clone(), cx);
        })
        .expect("delete via click");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(click_btn_id.clone()).is_none());
        })
        .expect("verify removed from UI");

        assert!(ViewAsRuleManager::list_for_server(srv).is_empty());
        assert!(ViewAsRuleManager::get(&other_id).is_ok());

        let _ = ViewAsRuleManager::delete(&other_id);
    }
}
