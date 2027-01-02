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

//! What `ZedisSettingEditor::new` builds, a section at a time: each
//! section's fields from the settings as they are, and what saves them.

use super::*;

use crate::helpers::apply_default_ui_font_size;
use crate::states::{ZedisAppState, i18n_sidebar};
use crate::window_setup::{apply_named_theme, restore_default_themes, theme_mode_for_appearance};
use gpui::SharedString;
use gpui_kit::component::{Theme, ThemeMode, ThemeRegistry};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ThemeChoice {
    System,
    Light,
    Dark,
    Named(String),
}

fn build_theme_options(cx: &App) -> (Vec<String>, Vec<ThemeChoice>, Option<usize>) {
    let mut labels = vec![
        i18n_sidebar(cx, "system").to_string(),
        i18n_sidebar(cx, "light").to_string(),
        i18n_sidebar(cx, "dark").to_string(),
    ];
    let mut choices = vec![ThemeChoice::System, ThemeChoice::Light, ThemeChoice::Dark];

    let registry = ThemeRegistry::global(cx);
    let default_light = registry.default_light_theme().name.clone();
    let default_dark = registry.default_dark_theme().name.clone();
    for config in registry.sorted_themes() {
        let name = config.name.clone();
        if name == default_light || name == default_dark {
            continue;
        }
        labels.push(name.to_string());
        choices.push(ThemeChoice::Named(name.to_string()));
    }

    let store = cx.global::<ZedisGlobalStore>().read(cx);
    let selected = if let Some(theme_name) = store.theme_name()
        && let Some(pos) = choices
            .iter()
            .position(|choice| matches!(choice, ThemeChoice::Named(name) if name == &theme_name))
    {
        pos
    } else {
        match store.theme() {
            Some(ThemeMode::Light) => 1,
            Some(ThemeMode::Dark) => 2,
            None => 0,
        }
    };

    (labels, choices, Some(selected))
}

fn apply_and_save_theme_choice(choice: &ThemeChoice, cx: &mut Context<ZedisSettingEditor>) {
    match choice {
        ThemeChoice::System | ThemeChoice::Light | ThemeChoice::Dark => {
            let mode = match choice {
                ThemeChoice::Light => Some(ThemeMode::Light),
                ThemeChoice::Dark => Some(ThemeMode::Dark),
                ThemeChoice::System => None,
                ThemeChoice::Named(_) => return,
            };
            let render_mode = mode.unwrap_or_else(|| theme_mode_for_appearance(cx.window_appearance()));
            restore_default_themes(cx);
            Theme::change(render_mode, None, cx);
            apply_default_ui_font_size(cx);
            cx.refresh_windows();
            update_app_state_and_save(cx, "save_theme", move |state, _cx| {
                state.set_theme(mode);
            });
        }
        ThemeChoice::Named(name) => {
            let name = name.clone();
            if apply_named_theme(&name, cx) {
                cx.refresh_windows();
                update_app_state_and_save(cx, "save_theme_name", move |state, _cx| {
                    state.set_theme_name(Some(name));
                });
            }
        }
    }
}

pub(super) struct AppearanceFields {
    pub(super) theme_select: Entity<ZedisSelect>,
    pub(super) theme_choices: Vec<ThemeChoice>,
    pub(super) font_size_state: Entity<InputState>,
    pub(super) editor_font_size_state: Entity<InputState>,
    pub(super) row_density_select: Entity<ZedisSelect>,
    pub(super) locale_select: Entity<ZedisSelect>,
    pub(super) ui_font_select: Entity<ZedisSelect>,
    pub(super) mono_font_select: Entity<ZedisSelect>,
    pub(super) ui_font_values: Vec<Option<String>>,
    pub(super) mono_font_values: Vec<Option<String>>,
    pub(super) ui_font: Option<String>,
    pub(super) mono_font: Option<String>,
}

struct FontSizeInputSpec {
    initial: f32,
    min: f32,
    max: f32,
    placeholder: SharedString,
    parse: fn(&str) -> Option<f32>,
    clamp: fn(&str, f32) -> f32,
    fallback: fn(&App) -> f32,
    save: fn(&mut Context<ZedisSettingEditor>, f32),
}

fn font_size_input(
    spec: FontSizeInputSpec,
    window: &mut Window,
    cx: &mut Context<ZedisSettingEditor>,
    subscriptions: &mut Vec<Subscription>,
) -> Entity<InputState> {
    let state = cx.new(|cx| {
        let initial = spec.initial.clamp(spec.min, spec.max).round() as i32;
        InputState::new(window, cx)
            .placeholder(spec.placeholder)
            .default_value(initial.to_string())
            .step(1.0)
            .min(spec.min as f64)
            .max(spec.max as f64)
    });
    let parse = spec.parse;
    let clamp = spec.clamp;
    let fallback = spec.fallback;
    let save = spec.save;
    subscriptions.push(cx.subscribe_in(
        &state,
        window,
        move |_view, state, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                if let Some(px) = parse(state.read(cx).value().as_ref()) {
                    save(cx, px);
                }
            }
            InputEvent::Blur | InputEvent::PressEnter { .. } => {
                let px = clamp(state.read(cx).value().as_ref(), fallback(cx));
                let shown = (px as i32).to_string();
                if state.read(cx).value().as_ref() != shown.as_str() {
                    state.update(cx, |input, cx| input.set_value(shown, window, cx));
                }
                save(cx, px);
            }
            _ => {}
        },
    ));
    state
}

pub(super) struct DateTimeFields {
    pub(super) time_zone_select: Entity<ZedisSelect>,
    pub(super) date_format_select: Entity<ZedisSelect>,
}

pub(super) struct KeyBehaviorFields {
    pub(super) max_key_tree_depth_state: Entity<InputState>,
    pub(super) key_scan_count_state: Entity<InputState>,
    pub(super) auto_expand_threshold_state: Entity<InputState>,
    pub(super) max_truncate_length_state: Entity<InputState>,
    pub(super) value_search_scan_cap_state: Entity<InputState>,
    pub(super) value_search_time_budget_state: Entity<InputState>,
    pub(super) value_search_max_matches_state: Entity<InputState>,
    pub(super) json_view_select: Entity<ZedisSelect>,
}

struct KeyBehaviorInputs<'a> {
    max_key_tree_depth_state: &'a Entity<InputState>,
    key_scan_count_state: &'a Entity<InputState>,
    value_search_scan_cap_state: &'a Entity<InputState>,
    value_search_time_budget_state: &'a Entity<InputState>,
    value_search_max_matches_state: &'a Entity<InputState>,
    auto_expand_threshold_state: &'a Entity<InputState>,
    max_truncate_length_state: &'a Entity<InputState>,
}

#[cfg(not(target_family = "wasm"))]
pub(super) struct RedisFields {
    pub(super) redis_connection_timeout_state: Entity<InputState>,
    pub(super) redis_response_timeout_state: Entity<InputState>,
}

#[cfg(not(target_family = "wasm"))]
pub(super) struct AiFields {
    pub(super) ai_base_url_state: Entity<InputState>,
    pub(super) ai_api_key_state: Entity<InputState>,
    pub(super) ai_model_state: Entity<InputState>,
}

#[cfg(not(target_family = "wasm"))]
pub(super) struct SystemFields {
    pub(super) http_proxy_state: Entity<InputState>,
    pub(super) config_dir_state: Entity<InputState>,
}

impl ZedisSettingEditor {
    /// The Appearance section: the font size, saved as it is typed; the
    /// language; the UI and monospace fonts.
    pub(super) fn appearance_fields(
        window: &mut Window,
        cx: &mut Context<Self>,
        subscriptions: &mut Vec<Subscription>,
    ) -> AppearanceFields {
        let store = cx.global::<ZedisGlobalStore>().read(cx);
        let font_rem = store.font_rem_px().unwrap_or(DEFAULT_UI_FONT_SIZE);
        let editor_font_size = store.editor_font_size_px().unwrap_or(DEFAULT_EDITOR_FONT_SIZE);
        let row_density = store.row_density();
        let ui_font = store.ui_font_family();
        let mono_font = store.mono_font_family();
        let locale = store.locale().to_string();

        let (theme_labels, theme_choices, theme_index) = build_theme_options(cx);
        let theme_select = cx.new(|cx| ZedisSelect::new_searchable(theme_labels, theme_index, window, cx));
        subscriptions.push(cx.subscribe(&theme_select, |this, _sel, event: &ZedisSelectEvent, cx| {
            let ZedisSelectEvent::Change(index) = event;
            if let Some(choice) = this.theme_choices.get(*index).cloned() {
                apply_and_save_theme_choice(&choice, cx);
            }
        }));

        let font_size_state = font_size_input(
            FontSizeInputSpec {
                initial: font_rem,
                min: UI_FONT_SIZE_MIN,
                max: UI_FONT_SIZE_MAX,
                placeholder: i18n_settings(cx, "font_size_placeholder"),
                parse: parse_font_rem_px,
                clamp: clamp_font_rem_px,
                fallback: |cx| {
                    cx.global::<ZedisGlobalStore>()
                        .read(cx)
                        .font_rem_px()
                        .unwrap_or(DEFAULT_UI_FONT_SIZE)
                },
                save: persist_font_size,
            },
            window,
            cx,
            subscriptions,
        );
        let editor_font_size_state = font_size_input(
            FontSizeInputSpec {
                initial: editor_font_size,
                min: EDITOR_FONT_SIZE_MIN,
                max: EDITOR_FONT_SIZE_MAX,
                placeholder: i18n_settings(cx, "editor_font_size_placeholder"),
                parse: parse_editor_font_size_px,
                clamp: clamp_editor_font_size_px,
                fallback: |cx| {
                    cx.global::<ZedisGlobalStore>()
                        .read(cx)
                        .editor_font_size_px()
                        .unwrap_or(DEFAULT_EDITOR_FONT_SIZE)
                },
                save: persist_editor_font_size,
            },
            window,
            cx,
            subscriptions,
        );
        let row_density_labels: Vec<String> = RowDensity::ALL
            .iter()
            .map(|density| {
                let key = match density {
                    RowDensity::Comfortable => "row_density_comfortable",
                    RowDensity::Compact => "row_density_compact",
                };
                i18n_settings(cx, key).to_string()
            })
            .collect();
        let row_density_index = RowDensity::ALL.iter().position(|d| *d == row_density);
        let row_density_select = cx.new(|cx| ZedisSelect::new(row_density_labels, row_density_index, window, cx));
        subscriptions.push(cx.subscribe_in(
            &row_density_select,
            window,
            |_view, _select, event: &ZedisSelectEvent, _window, cx| {
                let ZedisSelectEvent::Change(index) = event;
                let density = RowDensity::ALL.get(*index).copied().unwrap_or_default();
                cx.global::<ZedisGlobalStore>()
                    .clone()
                    .update(cx, |state, cx| state.apply_row_density(density, cx));
                update_app_state_and_save(cx, "save_row_density", move |state, _| {
                    state.set_row_density(density);
                });
            },
        ));
        let locale_select = cx.new(|cx| {
            ZedisSelect::new(
                LOCALES.iter().map(|(_, label)| label.to_string()).collect(),
                Some(locale_to_index(&locale)),
                window,
                cx,
            )
        });

        subscriptions.push(cx.subscribe_in(
            &locale_select,
            window,
            |_view, _select, event: &ZedisSelectEvent, _window, cx| {
                let ZedisSelectEvent::Change(index) = event;
                let locale = index_to_locale(*index);
                save_ui_locale(cx, locale);
            },
        ));
        // UI + monospace font pickers: searchable dropdowns of the installed
        // families (drop the `.`-prefixed internal ones), each led by a
        // "default" entry. Changing either applies + persists both.
        let all_fonts: Vec<String> = cx
            .text_system()
            .all_font_names()
            .into_iter()
            .filter(|n| !n.starts_with('.'))
            .collect();
        // The bundled JetBrains Mono is registered at runtime (`add_fonts`), so
        // CoreText's enumeration may not list it — offer it explicitly.
        let mut mono_fonts = all_fonts.clone();
        if !mono_fonts.iter().any(|f| f == "JetBrains Mono") {
            mono_fonts.push("JetBrains Mono".to_string());
            mono_fonts.sort_unstable();
        }
        let (ui_labels, ui_font_values, ui_index) = build_font_options(
            &all_fonts,
            &ui_font,
            i18n_settings(cx, "font_system_default").to_string(),
        );
        let (mono_labels, mono_font_values, mono_index) = build_font_options(
            &mono_fonts,
            &mono_font,
            i18n_settings(cx, "font_mono_default").to_string(),
        );
        let ui_font_select = cx.new(|cx| ZedisSelect::new_searchable(ui_labels, ui_index, window, cx));
        let mono_font_select = cx.new(|cx| ZedisSelect::new_searchable(mono_labels, mono_index, window, cx));
        subscriptions.push(
            cx.subscribe(&ui_font_select, |this, _sel, event: &ZedisSelectEvent, cx| {
                let ZedisSelectEvent::Change(index) = event;
                this.ui_font = this.ui_font_values.get(*index).cloned().flatten();
                this.apply_and_save_fonts(cx);
            }),
        );
        subscriptions.push(
            cx.subscribe(&mono_font_select, |this, _sel, event: &ZedisSelectEvent, cx| {
                let ZedisSelectEvent::Change(index) = event;
                this.mono_font = this.mono_font_values.get(*index).cloned().flatten();
                this.apply_and_save_fonts(cx);
            }),
        );
        AppearanceFields {
            theme_select,
            theme_choices,
            font_size_state,
            editor_font_size_state,
            row_density_select,
            locale_select,
            ui_font_select,
            mono_font_select,
            ui_font_values,
            mono_font_values,
            ui_font,
            mono_font,
        }
    }

    /// The Date & time section: the time zone and the date layout.
    pub(super) fn date_time_fields(
        window: &mut Window,
        cx: &mut Context<Self>,
        subscriptions: &mut Vec<Subscription>,
    ) -> DateTimeFields {
        let store = cx.global::<ZedisGlobalStore>().read(cx);
        let time_zone = store.time_zone();
        let date_format = store.date_format();

        // Time zone + date layout: both mirror into the process-wide slot
        // right away (`set_datetime_prefs`), so every open panel renders the
        // new choice on its next frame — no restart, no window reopen.
        let zone_labels: Vec<String> = TimeZonePref::ALL
            .iter()
            .map(|zone| {
                let key = match zone {
                    TimeZonePref::Local => "time_zone_local",
                    TimeZonePref::Utc => "time_zone_utc",
                };
                i18n_settings(cx, key).to_string()
            })
            .collect();
        let zone_index = TimeZonePref::ALL.iter().position(|zone| *zone == time_zone);
        let time_zone_select = cx.new(|cx| ZedisSelect::new(zone_labels, zone_index, window, cx));
        subscriptions.push(cx.subscribe_in(
            &time_zone_select,
            window,
            |_view, _select, event: &ZedisSelectEvent, _window, cx| {
                let ZedisSelectEvent::Change(index) = event;
                let zone = TimeZonePref::ALL.get(*index).copied().unwrap_or_default();
                update_app_state_and_save(cx, "save_time_zone", move |state, _| {
                    state.set_time_zone(zone);
                    set_datetime_prefs(zone, &state.date_format());
                });
            },
        ));
        // The select shows a fixed sample instant in each layout — the
        // sample explains a format better than a name would.
        let format_labels: Vec<String> = DATE_FORMATS.iter().map(date_format_sample).collect();
        let format_index = DATE_FORMATS.iter().position(|format| format.id == date_format);
        let date_format_select = cx.new(|cx| ZedisSelect::new(format_labels, format_index, window, cx));
        subscriptions.push(cx.subscribe_in(
            &date_format_select,
            window,
            |_view, _select, event: &ZedisSelectEvent, _window, cx| {
                let ZedisSelectEvent::Change(index) = event;
                let Some(format) = DATE_FORMATS.get(*index) else {
                    return;
                };
                update_app_state_and_save(cx, "save_date_format", move |state, _| {
                    state.set_date_format(format.id);
                    set_datetime_prefs(state.time_zone(), format.id);
                });
            },
        ));
        DateTimeFields {
            time_zone_select,
            date_format_select,
        }
    }

    /// The Key behavior section's fields: the tree's depth, scan and expansion,
    /// the truncation, the value search's guardrails, how a JSON value opens.
    pub(super) fn key_behavior_fields(
        window: &mut Window,
        cx: &mut Context<Self>,
        subscriptions: &mut Vec<Subscription>,
    ) -> KeyBehaviorFields {
        let store = cx.global::<ZedisGlobalStore>().read(cx);
        let max_key_tree_depth = store.max_key_tree_depth();
        let auto_expand_threshold = store.auto_expand_threshold();
        let max_truncate_length = store.max_truncate_length();
        let key_scan_count = store.key_scan_count();
        let value_search_scan_cap = store.value_search_scan_cap();
        let value_search_time_budget = store.value_search_time_budget_secs();
        let value_search_max_matches = store.value_search_max_matches();
        let json_view = store.json_view();

        let max_key_tree_depth_state = Self::create_input_state(
            window,
            cx,
            "max_key_tree_depth_placeholder",
            max_key_tree_depth.to_string(),
            None,
        );
        let key_scan_count_state = Self::create_input_state(
            window,
            cx,
            "key_scan_count_placeholder",
            key_scan_count.to_string(),
            Some(|s| s.parse::<usize>().is_ok()),
        );
        let value_search_scan_cap_state = Self::create_input_state(
            window,
            cx,
            "value_search_scan_cap_placeholder",
            value_search_scan_cap.to_string(),
            Some(|s| s.parse::<usize>().is_ok()),
        );
        let value_search_time_budget_state = Self::create_input_state(
            window,
            cx,
            "value_search_time_budget_placeholder",
            value_search_time_budget.to_string(),
            Some(|s| s.parse::<u64>().is_ok()),
        );
        let value_search_max_matches_state = Self::create_input_state(
            window,
            cx,
            "value_search_max_matches_placeholder",
            value_search_max_matches.to_string(),
            Some(|s| s.parse::<usize>().is_ok()),
        );
        let auto_expand_threshold_state = Self::create_input_state(
            window,
            cx,
            "auto_expand_threshold_placeholder",
            auto_expand_threshold.to_string(),
            Some(|s| s.parse::<usize>().is_ok()),
        );
        let max_truncate_length_state = Self::create_input_state(
            window,
            cx,
            "max_truncate_length_placeholder",
            max_truncate_length.to_string(),
            Some(|s| s.parse::<usize>().is_ok()),
        );
        Self::bind_key_behavior_inputs(
            window,
            cx,
            subscriptions,
            &KeyBehaviorInputs {
                max_key_tree_depth_state: &max_key_tree_depth_state,
                key_scan_count_state: &key_scan_count_state,
                value_search_scan_cap_state: &value_search_scan_cap_state,
                value_search_time_budget_state: &value_search_time_budget_state,
                value_search_max_matches_state: &value_search_max_matches_state,
                auto_expand_threshold_state: &auto_expand_threshold_state,
                max_truncate_length_state: &max_truncate_length_state,
            },
        );
        // How a JSON value opens. Read when a key is opened, so the next one
        // follows the choice.
        let json_view_labels: Vec<String> = JsonView::ALL
            .iter()
            .map(|view| {
                // The switch's own words, so the two read the same.
                let key = match view {
                    JsonView::Text => "json_view_text",
                    JsonView::Tree => "json_view_tree",
                };
                i18n_editor(cx, key).to_string()
            })
            .collect();
        let json_view_index = JsonView::ALL.iter().position(|view| *view == json_view);
        let json_view_select = cx.new(|cx| ZedisSelect::new(json_view_labels, json_view_index, window, cx));
        subscriptions.push(cx.subscribe_in(
            &json_view_select,
            window,
            |_view, _select, event: &ZedisSelectEvent, _window, cx| {
                let ZedisSelectEvent::Change(index) = event;
                let view = JsonView::ALL.get(*index).copied().unwrap_or_default();
                update_app_state_and_save(cx, "save_json_view", move |state, _| {
                    state.set_json_view(view);
                });
            },
        ));
        KeyBehaviorFields {
            max_key_tree_depth_state,
            key_scan_count_state,
            auto_expand_threshold_state,
            max_truncate_length_state,
            value_search_scan_cap_state,
            value_search_time_budget_state,
            value_search_max_matches_state,
            json_view_select,
        }
    }

    fn bind_key_behavior_inputs(
        window: &mut Window,
        cx: &mut Context<Self>,
        subscriptions: &mut Vec<Subscription>,
        inputs: &KeyBehaviorInputs<'_>,
    ) {
        subscriptions.push(Self::bind_live_save(
            cx,
            inputs.max_key_tree_depth_state,
            window,
            |text, cx| {
                if let Ok(value) = parse_optional_usize(text) {
                    update_app_state_and_save_debounced(cx, "save_max_key_tree_depth", move |state, _| {
                        state.set_max_key_tree_depth(value);
                    });
                }
            },
            |text, state, window, cx| {
                if let Ok(value) = parse_optional_usize(text) {
                    update_app_state_and_save(cx, "save_max_key_tree_depth", move |state, _| {
                        state.set_max_key_tree_depth(value);
                    });
                } else {
                    let saved = cx
                        .global::<ZedisGlobalStore>()
                        .read(cx)
                        .max_key_tree_depth()
                        .to_string();
                    state.update(cx, |input, cx| input.set_value(saved, window, cx));
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            inputs.max_key_tree_depth_state,
            window,
            |_view, state, event, window, cx| {
                let NumberInputEvent::Step(action) = event;
                let Ok(current_val) = state.read(cx).value().parse::<u16>() else {
                    return;
                };
                let new_val = match action {
                    StepAction::Increment => current_val.saturating_add(1),
                    StepAction::Decrement => current_val.saturating_sub(1),
                };
                if new_val != current_val {
                    state.update(cx, |input, cx| input.set_value(new_val.to_string(), window, cx));
                    update_app_state_and_save(cx, "save_max_key_tree_depth", move |state, _| {
                        state.set_max_key_tree_depth(new_val as usize);
                    });
                }
            },
        ));
        subscriptions.push(Self::bind_key_scan_count_save(inputs.key_scan_count_state, window, cx));
        subscriptions.push(bind_clamped_usize_input(
            inputs.value_search_scan_cap_state,
            window,
            cx,
            "save_value_search_scan_cap",
            1_000,
            |s| s.value_search_scan_cap(),
            |s, v| s.set_value_search_scan_cap(v),
        ));
        subscriptions.push(bind_clamped_u64_input(
            inputs.value_search_time_budget_state,
            window,
            cx,
            "save_value_search_time_budget",
            3,
            |s| s.value_search_time_budget_secs(),
            |s, v| s.set_value_search_time_budget_secs(v),
        ));
        subscriptions.push(bind_clamped_usize_input(
            inputs.value_search_max_matches_state,
            window,
            cx,
            "save_value_search_max_matches",
            50,
            |s| s.value_search_max_matches(),
            |s, v| s.set_value_search_max_matches(v),
        ));
        subscriptions.push(bind_floored_usize_input(
            inputs.auto_expand_threshold_state,
            window,
            cx,
            FlooredUsizeSpec {
                action: "save_auto_expand_threshold",
                min: 100,
                invalid_key: "invalid_auto_expand_threshold",
                read: |s| s.auto_expand_threshold(),
                write: |s, v| s.set_auto_expand_threshold(v),
            },
        ));
        subscriptions.push(bind_floored_usize_input(
            inputs.max_truncate_length_state,
            window,
            cx,
            FlooredUsizeSpec {
                action: "save_max_truncate_length",
                min: 10,
                invalid_key: "invalid_max_truncate_length",
                read: |s| s.max_truncate_length(),
                write: |s, v| s.set_max_truncate_length(v),
            },
        ));
    }

    fn bind_key_scan_count_save(state: &Entity<InputState>, window: &Window, cx: &mut Context<Self>) -> Subscription {
        Self::bind_live_save(
            cx,
            state,
            window,
            |text, cx| {
                let text = text.trim();
                if text.is_empty() {
                    update_app_state_and_save_debounced(cx, "save_key_scan_count", |state, _| {
                        state.set_key_scan_count(0);
                    });
                } else if let Ok(parsed) = text.parse::<usize>()
                    && (MIN_KEY_SCAN_COUNT..=MAX_KEY_SCAN_COUNT).contains(&parsed)
                {
                    update_app_state_and_save_debounced(cx, "save_key_scan_count", move |state, _| {
                        state.set_key_scan_count(parsed);
                    });
                }
            },
            |text, state, window, cx| {
                let text = text.trim();
                // Range lives in the setter; write the clamped (or default)
                // value back so the box matches what SCAN will use. Live
                // validate stays parse-only: a min of 1000 would reject the
                // prefixes of 1000 itself.
                let shown = if text.is_empty() {
                    update_app_state_and_save(cx, "save_key_scan_count", |state, _| {
                        state.set_key_scan_count(0);
                    });
                    DEFAULT_KEY_SCAN_COUNT
                } else if let Ok(parsed) = text.parse::<usize>() {
                    let value = parsed.clamp(MIN_KEY_SCAN_COUNT, MAX_KEY_SCAN_COUNT);
                    update_app_state_and_save(cx, "save_key_scan_count", move |state, _| {
                        state.set_key_scan_count(value);
                    });
                    value
                } else {
                    let saved = cx.global::<ZedisGlobalStore>().read(cx).key_scan_count().to_string();
                    reject_invalid_input(state, saved, "invalid_key_scan_count", window, cx);
                    return;
                };
                let shown = shown.to_string();
                if state.read(cx).value().as_ref() != shown.as_str() {
                    state.update(cx, |input, cx| input.set_value(shown, window, cx));
                }
            },
        )
    }

    /// The Redis connection section: the connection and response timeouts.
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn redis_fields(
        window: &mut Window,
        cx: &mut Context<Self>,
        subscriptions: &mut Vec<Subscription>,
    ) -> RedisFields {
        let store = cx.global::<ZedisGlobalStore>().read(cx);
        let redis_connection_timeout = store.redis_connection_timeout();
        let redis_response_timeout = store.redis_response_timeout();

        let redis_connection_timeout_state = Self::create_input_state(
            window,
            cx,
            "redis_connection_timeout_placeholder",
            redis_connection_timeout,
            None,
        );
        let redis_response_timeout_state = Self::create_input_state(
            window,
            cx,
            "redis_response_timeout_placeholder",
            redis_response_timeout,
            None,
        );
        subscriptions.push(bind_timeout_input(
            &redis_connection_timeout_state,
            window,
            cx,
            "save_redis_connection_timeout",
            |s| s.redis_connection_timeout(),
            |s, d| s.set_redis_connection_timeout(d),
        ));
        subscriptions.push(bind_timeout_input(
            &redis_response_timeout_state,
            window,
            cx,
            "save_redis_response_timeout",
            |s| s.redis_response_timeout(),
            |s, d| s.set_redis_response_timeout(d),
        ));
        RedisFields {
            redis_connection_timeout_state,
            redis_response_timeout_state,
        }
    }

    /// The AI section: the endpoint, its key and the model, saved without a
    /// window refresh.
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn ai_fields(
        window: &mut Window,
        cx: &mut Context<Self>,
        subscriptions: &mut Vec<Subscription>,
    ) -> AiFields {
        let store = cx.global::<ZedisGlobalStore>().read(cx);
        let ai_base_url = store.ai_base_url();
        let ai_api_key = store.ai_api_key();
        let ai_model = store.ai_model();

        let ai_base_url_state = Self::create_input_state(window, cx, "ai_base_url_placeholder", ai_base_url, None);
        let ai_api_key_state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n_settings(cx, "ai_api_key_placeholder"))
                .default_value(ai_api_key)
                .masked(true)
        });
        let ai_model_state = Self::create_input_state(window, cx, "ai_model_placeholder", ai_model, None);
        // AI credentials have no visual output — persist without the
        // app-wide window refresh, and save on debounced Change so closing
        // Settings without blurring never drops typed changes.
        subscriptions.push(bind_quiet_text_input(
            &ai_base_url_state,
            window,
            cx,
            "save_ai_base_url",
            |s, v| s.set_ai_base_url(v),
        ));
        subscriptions.push(bind_quiet_text_input(
            &ai_api_key_state,
            window,
            cx,
            "save_ai_api_key",
            |s, v| s.set_ai_api_key(v),
        ));
        subscriptions.push(bind_quiet_text_input(
            &ai_model_state,
            window,
            cx,
            "save_ai_model",
            |s, v| s.set_ai_model(v),
        ));
        AiFields {
            ai_base_url_state,
            ai_api_key_state,
            ai_model_state,
        }
    }

    /// The System section's fields: the HTTP proxy, and the configuration
    /// directory to read.
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn system_fields(
        window: &mut Window,
        cx: &mut Context<Self>,
        subscriptions: &mut Vec<Subscription>,
    ) -> SystemFields {
        let store = cx.global::<ZedisGlobalStore>().read(cx);
        let http_proxy = store.http_proxy();

        // Empty = follow env/OS system proxy; "none" = always direct; else a
        // proxy URI. No live validator: `InputState::validate` rejects any
        // keystroke whose *resulting* text fails, and URI validity isn't
        // prefix-closed — "http:/" is invalid, so the second slash of
        // "http://" could never be typed. Validation happens on blur instead.
        let http_proxy_state = Self::create_input_state(window, cx, "http_proxy_placeholder", http_proxy, None);
        let config_dir = config_dir_text();
        let config_dir_state = cx.new(|cx| InputState::new(window, cx).default_value(config_dir.clone()));
        let expected_config_dir = config_dir;
        subscriptions.push(
            cx.subscribe_in(&config_dir_state, window, move |_view, state, event, window, cx| {
                if matches!(event, InputEvent::Change) && state.read(cx).value().as_ref() != expected_config_dir {
                    let value = expected_config_dir.clone();
                    state.update(cx, |input, cx| input.set_value(value, window, cx));
                }
            }),
        );
        subscriptions.push(Self::bind_live_save(
            cx,
            &http_proxy_state,
            window,
            |text, cx| {
                let text = text.trim().to_string();
                if proxy_setting_accepted(&text) {
                    update_app_state_and_save_quiet_debounced(cx, "save_http_proxy", move |state, _| {
                        state.set_http_proxy(text);
                    });
                }
            },
            |text, state, window, cx| {
                let text = text.trim().to_string();
                if proxy_setting_accepted(&text) {
                    update_app_state_and_save_quiet(cx, "save_http_proxy", move |state, _| {
                        state.set_http_proxy(text);
                    });
                } else {
                    // Never persist a value `app_proxy` can't act on; put
                    // the last saved value back and explain why.
                    let saved = cx.global::<ZedisGlobalStore>().read(cx).http_proxy();
                    reject_invalid_input(state, saved, "invalid_http_proxy", window, cx);
                }
            },
        ));
        SystemFields {
            http_proxy_state,
            config_dir_state,
        }
    }
}

fn parse_optional_usize(text: &str) -> Result<usize, ()> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        Ok(0)
    } else {
        trimmed.parse::<usize>().map_err(|_| ())
    }
}

fn reject_invalid_input(
    state: &Entity<InputState>,
    saved_value: String,
    message_key: &'static str,
    window: &mut Window,
    cx: &mut Context<ZedisSettingEditor>,
) {
    state.update(cx, |input, cx| input.set_value(saved_value, window, cx));
    window.push_notification(Notification::error(i18n_settings(cx, message_key)), cx);
}

fn bind_clamped_usize_input(
    state: &Entity<InputState>,
    window: &Window,
    cx: &mut Context<ZedisSettingEditor>,
    action: &'static str,
    live_min: usize,
    read: fn(&ZedisAppState) -> usize,
    write: fn(&mut ZedisAppState, usize),
) -> Subscription {
    ZedisSettingEditor::bind_live_save(
        cx,
        state,
        window,
        move |text, cx| {
            if let Ok(value) = parse_optional_usize(text)
                && (value == 0 || value >= live_min)
            {
                update_app_state_and_save_quiet_debounced(cx, action, move |state, _| write(state, value));
            }
        },
        move |text, state, window, cx| {
            if let Ok(value) = parse_optional_usize(text) {
                update_app_state_and_save(cx, action, move |state, _| write(state, value));
            } else {
                let saved = read(cx.global::<ZedisGlobalStore>().read(cx)).to_string();
                state.update(cx, |input, cx| input.set_value(saved, window, cx));
            }
        },
    )
}

fn bind_clamped_u64_input(
    state: &Entity<InputState>,
    window: &Window,
    cx: &mut Context<ZedisSettingEditor>,
    action: &'static str,
    live_min: u64,
    read: fn(&ZedisAppState) -> u64,
    write: fn(&mut ZedisAppState, u64),
) -> Subscription {
    ZedisSettingEditor::bind_live_save(
        cx,
        state,
        window,
        move |text, cx| {
            let trimmed = text.trim();
            let parsed = if trimmed.is_empty() {
                Ok(0)
            } else {
                trimmed.parse::<u64>()
            };
            if let Ok(value) = parsed
                && (value == 0 || value >= live_min)
            {
                update_app_state_and_save_quiet_debounced(cx, action, move |state, _| write(state, value));
            }
        },
        move |text, state, window, cx| {
            let trimmed = text.trim();
            let parsed = if trimmed.is_empty() {
                Ok(0)
            } else {
                trimmed.parse::<u64>()
            };
            if let Ok(value) = parsed {
                update_app_state_and_save(cx, action, move |state, _| write(state, value));
            } else {
                let saved = read(cx.global::<ZedisGlobalStore>().read(cx)).to_string();
                state.update(cx, |input, cx| input.set_value(saved, window, cx));
            }
        },
    )
}

struct FlooredUsizeSpec {
    action: &'static str,
    min: usize,
    invalid_key: &'static str,
    read: fn(&ZedisAppState) -> usize,
    write: fn(&mut ZedisAppState, usize),
}

fn bind_floored_usize_input(
    state: &Entity<InputState>,
    window: &Window,
    cx: &mut Context<ZedisSettingEditor>,
    spec: FlooredUsizeSpec,
) -> Subscription {
    let FlooredUsizeSpec {
        action,
        min,
        invalid_key,
        read,
        write,
    } = spec;
    ZedisSettingEditor::bind_live_save(
        cx,
        state,
        window,
        move |text, cx| {
            if let Ok(value) = parse_optional_usize(text)
                && (value == 0 || value >= min)
            {
                update_app_state_and_save_debounced(cx, action, move |state, _| write(state, value));
            }
        },
        move |text, state, window, cx| {
            if let Ok(value) = parse_optional_usize(text)
                && (value == 0 || value >= min)
            {
                update_app_state_and_save(cx, action, move |state, _| write(state, value));
            } else {
                let saved = read(cx.global::<ZedisGlobalStore>().read(cx)).to_string();
                reject_invalid_input(state, saved, invalid_key, window, cx);
            }
        },
    )
}

#[cfg(not(target_family = "wasm"))]
fn bind_timeout_input(
    state: &Entity<InputState>,
    window: &Window,
    cx: &mut Context<ZedisSettingEditor>,
    action: &'static str,
    read: fn(&ZedisAppState) -> String,
    write: fn(&mut ZedisAppState, Option<std::time::Duration>),
) -> Subscription {
    ZedisSettingEditor::bind_live_save(
        cx,
        state,
        window,
        move |text, cx| {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                update_app_state_and_save_quiet_debounced(cx, action, move |state, _| write(state, None));
            } else if let Ok(duration) = parse_duration(trimmed) {
                update_app_state_and_save_quiet_debounced(cx, action, move |state, _| write(state, Some(duration)));
            }
        },
        move |text, state, window, cx| {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                update_app_state_and_save(cx, action, move |state, _| write(state, None));
            } else if let Ok(duration) = parse_duration(trimmed) {
                update_app_state_and_save(cx, action, move |state, _| write(state, Some(duration)));
            } else {
                let saved = read(cx.global::<ZedisGlobalStore>().read(cx));
                reject_invalid_input(state, saved, "invalid_timeout", window, cx);
            }
        },
    )
}

#[cfg(not(target_family = "wasm"))]
fn bind_quiet_text_input(
    state: &Entity<InputState>,
    window: &Window,
    cx: &mut Context<ZedisSettingEditor>,
    action: &'static str,
    write: fn(&mut ZedisAppState, String),
) -> Subscription {
    ZedisSettingEditor::bind_live_save(
        cx,
        state,
        window,
        move |text, cx| {
            let text = text.to_string();
            update_app_state_and_save_quiet_debounced(cx, action, move |state, _| write(state, text));
        },
        move |text, _state, _window, cx| {
            let text = text.to_string();
            update_app_state_and_save_quiet(cx, action, move |state, _| write(state, text));
        },
    )
}
