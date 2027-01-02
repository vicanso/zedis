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
use crate::helpers::DEFAULT_DATE_FORMAT;
use crate::states::{GlobalEvent, ZedisAppState};
use crate::test_support::{hold_the_datetime_prefs, hold_the_proxy, init_ui, reload_persisted_app_state};
use gpui::{ElementId, TestAppContext};
use gpui_kit::component::{Root, Theme, ThemeMode};
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use std::cell::RefCell;
use std::rc::Rc;

/// The desktop saves any proxy its own HTTP can use, and clearing the
/// field; what it cannot act on is refused rather than kept.
#[test]
fn the_desktop_saves_a_proxy_it_can_use() {
    assert!(proxy_setting_accepted(""));
    assert!(proxy_setting_accepted("none"));
    assert!(proxy_setting_accepted("http://127.0.0.1:8080"));
    assert!(!proxy_setting_accepted("http:/"));
}

/// The page is built in one language — the lists' entries and the
/// fields' placeholders are made in `new` — so a language change builds
/// it again, and leaves the user on the section they were reading. The
/// font lists went on saying "System default" over a German page.
#[gpui::test]
fn a_language_change_builds_the_page_again_on_the_same_section(cx: &mut TestAppContext) {
    init_ui(cx);
    let mut view = None;
    let handle = cx.open_window(size(px(700.), px(560.)), |window, cx| {
        let editor = cx.new(|cx| ZedisSettingEditor::new(window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    let view = view.expect("the window built the page");
    let first_build = cx
        .update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            view.update(cx, |view, _| view.section = SettingsSection::System);
            view.read(cx).ui_font_select.entity_id()
        })
        .expect("the window is open");

    let other = if cx.update(|cx| cx.global::<ZedisGlobalStore>().read(cx).locale() == "de") {
        "en"
    } else {
        "de"
    };
    cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().clone();
        store.update(cx, |state, _| state.set_locale(other.to_string()));
        cx.refresh_windows();
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let view = view.read(cx);
        assert_eq!(view.built_in, other);
        assert_ne!(view.ui_font_select.entity_id(), first_build, "the lists are new ones");
        assert_eq!(view.section, SettingsSection::System);
    })
    .expect("the window is open");
}

fn open_settings(cx: &mut TestAppContext) -> (gpui::AnyWindowHandle, Entity<ZedisSettingEditor>) {
    let mut view = None;
    let handle = cx.open_window(size(px(700.), px(560.)), |window, cx| {
        let editor = cx.new(|cx| ZedisSettingEditor::new(window, cx));
        view = Some(editor.clone());
        Root::new(editor, window, cx)
    });
    (handle.into(), view.expect("the window built the page"))
}

type Field = fn(&ZedisSettingEditor) -> Entity<InputState>;

/// Put `text` in a field and leave it, as a person does: the text
/// changes, then the field loses the focus.
fn enter(
    cx: &mut TestAppContext,
    handle: gpui::AnyWindowHandle,
    view: &Entity<ZedisSettingEditor>,
    field: Field,
    text: &str,
) {
    cx.update_window(handle, |_, window, cx| {
        let state = field(view.read(cx));
        state.update(cx, |input, cx| {
            input.set_value(text.to_string(), window, cx);
            cx.emit(InputEvent::Blur);
        });
    })
    .expect("the window is open");
    cx.run_until_parked();
}

fn shown(cx: &mut TestAppContext, view: &Entity<ZedisSettingEditor>, field: Field) -> String {
    cx.read(|cx| field(view.read(cx)).read(cx).value().to_string())
}

fn stored<T>(cx: &mut TestAppContext, read: impl FnOnce(&ZedisAppState) -> T) -> T {
    cx.read(|cx| read(cx.global::<ZedisGlobalStore>().read(cx)))
}

/// What a setting reads after `change`, from the defaults: the setter's
/// own clamping, so a test asks only that the field reached it.
fn after<T>(change: impl FnOnce(&mut ZedisAppState), read: impl FnOnce(&ZedisAppState) -> T) -> T {
    let mut state = ZedisAppState::default();
    change(&mut state);
    read(&state)
}

/// Every field starts from its setting and saves what it is left with,
/// through its setter and its own rule: the scan count shown as the
/// count the scan will use, a threshold under its floor not kept, a
/// proxy that cannot be used put back to the one in effect, a font size
/// set right on leaving.
#[gpui::test]
fn every_field_starts_from_its_setting_and_saves_when_left(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, view) = open_settings(cx);
    let depth: Field = |v| v.max_key_tree_depth_state.clone();
    let scan_count: Field = |v| v.key_scan_count_state.clone();
    let connect: Field = |v| v.redis_connection_timeout_state.clone();
    assert_eq!(
        shown(cx, &view, depth),
        stored(cx, |s| s.max_key_tree_depth().to_string())
    );
    assert_eq!(
        shown(cx, &view, scan_count),
        stored(cx, |s| s.key_scan_count().to_string())
    );
    assert_eq!(shown(cx, &view, connect), stored(cx, |s| s.redis_connection_timeout()));

    enter(cx, handle, &view, depth, "7");
    assert_eq!(stored(cx, |s| s.max_key_tree_depth()), 7);

    enter(cx, handle, &view, scan_count, "1");
    assert_eq!(stored(cx, |s| s.key_scan_count()), MIN_KEY_SCAN_COUNT);
    assert_eq!(shown(cx, &view, scan_count), MIN_KEY_SCAN_COUNT.to_string());
    enter(cx, handle, &view, scan_count, "");
    assert_eq!(shown(cx, &view, scan_count), DEFAULT_KEY_SCAN_COUNT.to_string());
    assert_eq!(
        stored(cx, |s| s.key_scan_count()),
        after(|s| s.set_key_scan_count(0), |s| s.key_scan_count())
    );

    enter(cx, handle, &view, |v| v.value_search_scan_cap_state.clone(), "1234");
    assert_eq!(
        stored(cx, |s| s.value_search_scan_cap()),
        after(|s| s.set_value_search_scan_cap(1234), |s| s.value_search_scan_cap())
    );
    enter(cx, handle, &view, |v| v.value_search_time_budget_state.clone(), "9");
    assert_eq!(
        stored(cx, |s| s.value_search_time_budget_secs()),
        after(
            |s| s.set_value_search_time_budget_secs(9),
            |s| s.value_search_time_budget_secs()
        )
    );
    enter(cx, handle, &view, |v| v.value_search_max_matches_state.clone(), "77");
    assert_eq!(
        stored(cx, |s| s.value_search_max_matches()),
        after(|s| s.set_value_search_max_matches(77), |s| s.value_search_max_matches())
    );

    let expand: Field = |v| v.auto_expand_threshold_state.clone();
    let before = stored(cx, |s| s.auto_expand_threshold());
    enter(cx, handle, &view, expand, "50");
    assert_eq!(stored(cx, |s| s.auto_expand_threshold()), before, "under its floor");
    enter(cx, handle, &view, expand, "500");
    assert_eq!(stored(cx, |s| s.auto_expand_threshold()), 500);

    let truncate: Field = |v| v.max_truncate_length_state.clone();
    let before = stored(cx, |s| s.max_truncate_length());
    enter(cx, handle, &view, truncate, "5");
    assert_eq!(stored(cx, |s| s.max_truncate_length()), before, "under its floor");
    enter(cx, handle, &view, truncate, "80");
    assert_eq!(stored(cx, |s| s.max_truncate_length()), 80);

    enter(cx, handle, &view, connect, "15s");
    assert_eq!(
        stored(cx, |s| s.redis_connection_timeout()),
        after(
            |s| s.set_redis_connection_timeout(parse_duration("15s").ok()),
            |s| s.redis_connection_timeout()
        )
    );
    enter(cx, handle, &view, |v| v.redis_response_timeout_state.clone(), "20s");
    assert_eq!(
        stored(cx, |s| s.redis_response_timeout()),
        after(
            |s| s.set_redis_response_timeout(parse_duration("20s").ok()),
            |s| s.redis_response_timeout()
        )
    );

    enter(
        cx,
        handle,
        &view,
        |v| v.ai_base_url_state.clone(),
        "https://ai.example/v1",
    );
    enter(cx, handle, &view, |v| v.ai_api_key_state.clone(), "sk-test");
    enter(cx, handle, &view, |v| v.ai_model_state.clone(), "a-model");
    assert_eq!(
        stored(cx, |s| (s.ai_base_url(), s.ai_api_key(), s.ai_model())),
        (
            "https://ai.example/v1".to_string(),
            "sk-test".to_string(),
            "a-model".to_string()
        )
    );

    {
        let _proxy = hold_the_proxy();
        let proxy: Field = |v| v.http_proxy_state.clone();
        enter(cx, handle, &view, proxy, "http:/");
        assert_eq!(stored(cx, |s| s.http_proxy()), "");
        assert_eq!(shown(cx, &view, proxy), "", "put back to the one in effect");
        enter(cx, handle, &view, proxy, "http://127.0.0.1:8080");
        assert_eq!(stored(cx, |s| s.http_proxy()), "http://127.0.0.1:8080");
        enter(cx, handle, &view, proxy, "");
    }

    let font_size: Field = |v| v.font_size_state.clone();
    enter(cx, handle, &view, font_size, "25");
    assert_eq!(shown(cx, &view, font_size), "20");
    assert_eq!(stored(cx, |s| s.font_rem_px()), Some(20.));

    let editor_font_size: Field = |v| v.editor_font_size_state.clone();
    enter(cx, handle, &view, editor_font_size, "18");
    assert_eq!(shown(cx, &view, editor_font_size), "18");
    assert_eq!(stored(cx, |s| s.editor_font_size_px()), Some(18.));
    assert_eq!(cx.read(|cx| Theme::global(cx).mono_font_size), px(18.));

    enter(cx, handle, &view, editor_font_size, "40");
    assert_eq!(shown(cx, &view, editor_font_size), "28");
    assert_eq!(stored(cx, |s| s.editor_font_size_px()), Some(28.));
    assert_eq!(cx.read(|cx| Theme::global(cx).mono_font_size), px(28.));

    cx.update(|cx| apply_editor_font_size(cx, None));
}

/// The depth steps by one, and every list saves what is picked in it.
#[gpui::test]
fn each_list_saves_what_is_picked(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, view) = open_settings(cx);
    let pick = |cx: &mut TestAppContext, select: fn(&ZedisSettingEditor) -> Entity<ZedisSelect>, index: usize| {
        cx.update(|cx| {
            select(view.read(cx)).update(cx, |_, cx| cx.emit(ZedisSelectEvent::Change(index)));
        });
        cx.run_until_parked();
    };

    let depth = stored(cx, |s| s.max_key_tree_depth());
    cx.update_window(handle, |_, _, cx| {
        view.read(cx)
            .max_key_tree_depth_state
            .clone()
            .update(cx, |_, cx| cx.emit(NumberInputEvent::Step(StepAction::Increment)));
    })
    .expect("the window is open");
    cx.run_until_parked();
    assert_eq!(
        cx.read(|cx| view.read(cx).max_key_tree_depth_state.read(cx).value().to_string()),
        (depth + 1).to_string()
    );

    {
        let _dt = hold_the_datetime_prefs();
        let utc = TimeZonePref::ALL
            .iter()
            .position(|zone| *zone == TimeZonePref::Utc)
            .expect("UTC is offered");
        pick(cx, |v| v.time_zone_select.clone(), utc);
        assert_eq!(stored(cx, |s| s.time_zone()), TimeZonePref::Utc);
        pick(cx, |v| v.date_format_select.clone(), 1);
        assert_eq!(stored(cx, |s| s.date_format()), DATE_FORMATS[1].id);
        set_datetime_prefs(TimeZonePref::Local, DEFAULT_DATE_FORMAT);
    }
    let tree = JsonView::ALL
        .iter()
        .position(|view| *view == JsonView::Tree)
        .expect("the tree is offered");
    pick(cx, |v| v.json_view_select.clone(), tree);
    assert_eq!(stored(cx, |s| s.json_view()), JsonView::Tree);
    if let Some(Some(font)) = cx.read(|cx| view.read(cx).ui_font_values.get(1).cloned()) {
        pick(cx, |v| v.ui_font_select.clone(), 1);
        assert_eq!(stored(cx, |s| s.ui_font_family()), Some(font));
    }
    cx.update(|cx| apply_fonts(cx, None, None));
    // Last: a language builds the page again.
    pick(cx, |v| v.locale_select.clone(), 1);
    assert_eq!(stored(cx, |s| s.locale().to_string()), LOCALES[1].0);
}

#[test]
fn parse_font_rem_px_accepts_whole_pixels_in_range() {
    assert_eq!(parse_font_rem_px("14"), Some(14.0));
    assert_eq!(parse_font_rem_px(" 12 "), Some(12.0));
    assert_eq!(parse_font_rem_px("20"), Some(20.0));
    assert_eq!(parse_font_rem_px("2"), None);
    assert_eq!(parse_font_rem_px("21"), None);
    assert_eq!(parse_font_rem_px("12.5"), None);
    assert_eq!(parse_font_rem_px(""), None);
    assert_eq!(parse_font_rem_px("abc"), None);
}

#[test]
fn clamp_font_rem_px_rounds_numeric_and_falls_back() {
    assert_eq!(clamp_font_rem_px("14", 16.0), 14.0);
    assert_eq!(clamp_font_rem_px("25", 16.0), 20.0);
    assert_eq!(clamp_font_rem_px("11", 16.0), 12.0);
    assert_eq!(clamp_font_rem_px("12.6", 16.0), 13.0);
    assert_eq!(clamp_font_rem_px("", 16.0), 16.0);
    assert_eq!(clamp_font_rem_px("abc", 16.0), 16.0);
}

#[test]
fn parse_editor_font_size_px_accepts_whole_pixels_in_range() {
    assert_eq!(parse_editor_font_size_px("13"), Some(13.0));
    assert_eq!(parse_editor_font_size_px(" 10 "), Some(10.0));
    assert_eq!(parse_editor_font_size_px("28"), Some(28.0));
    assert_eq!(parse_editor_font_size_px("9"), None);
    assert_eq!(parse_editor_font_size_px("29"), None);
    assert_eq!(parse_editor_font_size_px("13.5"), None);
    assert_eq!(parse_editor_font_size_px(""), None);
    assert_eq!(parse_editor_font_size_px("abc"), None);
}

#[test]
fn clamp_editor_font_size_px_rounds_numeric_and_falls_back() {
    assert_eq!(clamp_editor_font_size_px("16", 13.0), 16.0);
    assert_eq!(clamp_editor_font_size_px("40", 13.0), 28.0);
    assert_eq!(clamp_editor_font_size_px("6", 13.0), 10.0);
    assert_eq!(clamp_editor_font_size_px("15.6", 13.0), 16.0);
    assert_eq!(clamp_editor_font_size_px("", 13.0), 13.0);
    assert_eq!(clamp_editor_font_size_px("abc", 13.0), 13.0);
}

#[gpui::test]
fn row_density_selector_updates_store_and_emits_event(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, view) = open_settings(cx);
    let events: Rc<RefCell<Vec<RowDensity>>> = Rc::default();
    let recorder = events.clone();
    let _sub = cx.update(|cx| {
        let store = cx.global::<ZedisGlobalStore>().state();
        cx.subscribe(&store, move |_, event: &GlobalEvent, _| {
            if let GlobalEvent::RowDensityChanged(density) = event {
                recorder.borrow_mut().push(*density);
            }
        })
    });

    assert_eq!(stored(cx, |s| s.row_density()), RowDensity::Comfortable);
    let compact = RowDensity::ALL
        .iter()
        .position(|d| *d == RowDensity::Compact)
        .expect("Compact option");
    cx.update(|cx| {
        view.read(cx)
            .row_density_select
            .clone()
            .update(cx, |_, cx| cx.emit(ZedisSelectEvent::Change(compact)));
    });
    cx.run_until_parked();
    assert_eq!(stored(cx, |s| s.row_density()), RowDensity::Compact);
    assert_eq!(events.borrow().as_slice(), &[RowDensity::Compact]);

    let persisted = reload_persisted_app_state(cx);
    assert_eq!(persisted.row_density(), RowDensity::Compact);

    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        cx.update(|cx| Theme::change(mode, None, cx));
        cx.update_window(handle, |_, window, cx| {
            window.set_rem_size(px(18.));
            window.render_frame(cx);
            let target_id = ElementId::from("setting-row-row_density");
            let row_parts: Vec<_> = window
                .elements()
                .into_iter()
                .filter(|element| element.path().contains(&target_id))
                .collect();
            assert!(!row_parts.is_empty());
            for part in row_parts {
                assert!(part.visible());
                assert!(part.bounds().right() <= px(700.));
            }
            window.set_rem_size(px(14.));
        })
        .expect("settings window open");
    }
}

#[gpui::test]
fn theme_selector_applies_mode_and_persists_selection(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, view) = open_settings(cx);
    let pick = |cx: &mut TestAppContext, index: usize| {
        cx.update(|cx| {
            view.read(cx)
                .theme_select
                .clone()
                .update(cx, |_, cx| cx.emit(ZedisSelectEvent::Change(index)));
        });
        cx.run_until_parked();
    };

    let light_ix = cx
        .read(|cx| {
            view.read(cx)
                .theme_choices
                .iter()
                .position(|c| matches!(c, ThemeChoice::Light))
        })
        .expect("Light option");
    let dark_ix = cx
        .read(|cx| {
            view.read(cx)
                .theme_choices
                .iter()
                .position(|c| matches!(c, ThemeChoice::Dark))
        })
        .expect("Dark option");
    let system_ix = cx
        .read(|cx| {
            view.read(cx)
                .theme_choices
                .iter()
                .position(|c| matches!(c, ThemeChoice::System))
        })
        .expect("System option");

    pick(cx, light_ix);
    assert_eq!(stored(cx, |s| s.theme()), Some(ThemeMode::Light));
    assert_eq!(stored(cx, |s| s.theme_name()), None);
    assert!(!cx.read(|cx| Theme::global(cx).mode.is_dark()));

    pick(cx, dark_ix);
    assert_eq!(stored(cx, |s| s.theme()), Some(ThemeMode::Dark));
    assert_eq!(stored(cx, |s| s.theme_name()), None);
    assert!(cx.read(|cx| Theme::global(cx).mode.is_dark()));

    if let Some(named_ix) = cx.read(|cx| {
        view.read(cx)
            .theme_choices
            .iter()
            .position(|c| matches!(c, ThemeChoice::Named(_)))
    }) {
        let expected_name = cx.read(|cx| match &view.read(cx).theme_choices[named_ix] {
            ThemeChoice::Named(name) => name.clone(),
            _ => String::new(),
        });
        pick(cx, named_ix);
        assert_eq!(stored(cx, |s| s.theme_name()), Some(expected_name));
    }

    pick(cx, system_ix);
    assert_eq!(stored(cx, |s| s.theme()), None);
    assert_eq!(stored(cx, |s| s.theme_name()), None);

    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        cx.update(|cx| Theme::change(mode, None, cx));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let target_id = ElementId::from("setting-row-theme");
            let row_parts: Vec<_> = window
                .elements()
                .into_iter()
                .filter(|element| element.path().contains(&target_id))
                .collect();
            assert!(!row_parts.is_empty());
            assert!(row_parts.iter().all(|part| part.visible()));
        })
        .expect("settings window open");
    }
}

#[gpui::test]
fn section_nav_buttons_support_keyboard_tab_and_enter(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, view) = open_settings(cx);
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let appearance = window.find("section_appearance");
        let system = window.find("section_system");
        assert!(appearance.label().is_some_and(|l| !l.is_empty()));
        assert!(system.label().is_some_and(|l| !l.is_empty()));

        for _ in 0..24 {
            if window.find("section_system").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find("section_system").focused(), Some(true));
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).section, SettingsSection::System);
        assert_eq!(window.find("section_system").focused(), Some(true));
    })
    .expect("settings window open");
}

#[gpui::test]
fn switching_to_zh_tw_and_ko_rebuilds_and_renders_localized_settings(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, view) = open_settings(cx);
    cx.run_until_parked();

    for (code, expected_save) in [("zh-TW", "儲存"), ("ko", "저장")] {
        let ix = locale_to_index(code);
        assert_eq!(index_to_locale(ix), code);

        cx.update(|cx| {
            view.read(cx)
                .locale_select
                .clone()
                .update(cx, |_, cx| cx.emit(ZedisSelectEvent::Change(ix)));
        });
        cx.run_until_parked();
        assert_eq!(stored(cx, |s| s.locale().to_string()), code);
        assert_eq!(t!("common.save", locale = code), expected_save);

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            cx.update(|cx| Theme::change(mode, None, cx));
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(view.read(cx).built_in, code);
                let appearance = window.find("section_appearance");
                let system = window.find("section_system");
                assert!(appearance.visible());
                assert!(system.visible());
                assert!(appearance.label().is_some_and(|l| !l.is_empty()));
                assert!(system.label().is_some_and(|l| !l.is_empty()));
            })
            .expect("settings window open");
        }
    }
}

#[gpui::test]
fn press_enter_commits_and_validates_fields_inside_dialog_without_closing(cx: &mut TestAppContext) {
    use gpui::div;

    struct BlankHost;
    impl Render for BlankHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    init_ui(cx);
    let _proxy = hold_the_proxy();
    let host_handle: gpui::AnyWindowHandle = cx
        .open_window(size(px(900.), px(700.)), |window, cx| {
            let host = cx.new(|_| BlankHost);
            Root::new(host, window, cx)
        })
        .into();
    cx.run_until_parked();

    let mut dialog_view: Option<Entity<ZedisSettingEditor>> = None;
    cx.update_window(host_handle, |_, window, cx| {
        let view = cx.new(|cx| ZedisSettingEditor::new(window, cx));
        dialog_view = Some(view.clone());
        ZedisDialog::new(i18n_settings(cx, "title"))
            .w(px(SETTINGS_DIALOG_WIDTH))
            .child(move || div().w_full().h(px(480.)).child(view.clone()))
            .open(window, cx);
    })
    .expect("settings dialog opens");
    cx.run_until_parked();
    let view = dialog_view.expect("settings view");

    // Font size (NumberInput): out-of-range input + Enter clamps, saves, and keeps dialog open.
    cx.update_window(host_handle, |_, window, cx| {
        window.render_frame(cx);
        let font_input = view.read(cx).font_size_state.clone();
        font_input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_value("25", window, cx);
        });
        window.press("enter", cx);
    })
    .expect("font size enter");
    cx.run_until_parked();
    assert!(
        cx.update_window(host_handle, |_, window, cx| window.has_active_dialog(cx))
            .expect("window open"),
        "PressEnter inside settings dialog must not close the modal"
    );
    assert_eq!(shown(cx, &view, |v| v.font_size_state.clone()), "20");
    assert_eq!(stored(cx, |s| s.font_rem_px()), Some(20.));

    // KeyBehavior: scan count & search cap commit and clamp on Enter.
    cx.update_window(host_handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.section = SettingsSection::KeyBehavior;
            cx.notify();
        });
        window.render_frame(cx);
        let scan_count = view.read(cx).key_scan_count_state.clone();
        scan_count.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_value("1", window, cx);
        });
        window.press("enter", cx);
    })
    .expect("scan count enter");
    cx.run_until_parked();
    assert!(
        cx.update_window(host_handle, |_, window, cx| window.has_active_dialog(cx))
            .expect("window open")
    );
    assert_eq!(
        shown(cx, &view, |v| v.key_scan_count_state.clone()),
        MIN_KEY_SCAN_COUNT.to_string()
    );
    assert_eq!(stored(cx, |s| s.key_scan_count()), MIN_KEY_SCAN_COUNT);

    cx.update_window(host_handle, |_, window, cx| {
        window.render_frame(cx);
        let scan_cap = view.read(cx).value_search_scan_cap_state.clone();
        scan_cap.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_value("2222", window, cx);
        });
        window.press("enter", cx);
    })
    .expect("scan cap enter");
    cx.run_until_parked();
    assert_eq!(stored(cx, |s| s.value_search_scan_cap()), 2222);

    // System: HTTP proxy validates on Enter (rejects invalid and restores, saves valid).
    cx.update_window(host_handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.section = SettingsSection::System;
            cx.notify();
        });
        window.render_frame(cx);
        let proxy = view.read(cx).http_proxy_state.clone();
        proxy.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_value("http:/", window, cx);
        });
        window.press("enter", cx);
    })
    .expect("invalid proxy enter");
    cx.run_until_parked();
    assert_eq!(stored(cx, |s| s.http_proxy()), "");
    assert_eq!(shown(cx, &view, |v| v.http_proxy_state.clone()), "");

    cx.update_window(host_handle, |_, window, cx| {
        window.render_frame(cx);
        let proxy = view.read(cx).http_proxy_state.clone();
        proxy.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_value("http://127.0.0.1:8080", window, cx);
        });
        window.press("enter", cx);
    })
    .expect("valid proxy enter");
    cx.run_until_parked();
    assert!(
        cx.update_window(host_handle, |_, window, cx| window.has_active_dialog(cx))
            .expect("window open")
    );
    assert_eq!(stored(cx, |s| s.http_proxy()), "http://127.0.0.1:8080");

    // Verify open_settings_dialog itself blocks Enter close too.
    cx.update_window(host_handle, |_, window, cx| {
        window.close_dialog(cx);
        open_settings_dialog(window, cx);
    })
    .expect("open_settings_dialog");
    cx.run_until_parked();
    cx.update_window(host_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        window.press("enter", cx);
        assert!(
            window.has_active_dialog(cx),
            "open_settings_dialog must stay open on Enter"
        );
    })
    .expect("settings dialog stays open on enter");
}

#[gpui::test]
fn unblurred_edits_persist_on_change_and_invalid_values_snap_back(cx: &mut TestAppContext) {
    init_ui(cx);
    let _proxy = hold_the_proxy();
    let (handle, view) = open_settings(cx);

    // Unblurred edits on AI + proxy fields persist in store via InputEvent::Change.
    cx.update_window(handle, |_, window, cx| {
        let (base_url, api_key, model, proxy) = {
            let v = view.read(cx);
            (
                v.ai_base_url_state.clone(),
                v.ai_api_key_state.clone(),
                v.ai_model_state.clone(),
                v.http_proxy_state.clone(),
            )
        };
        base_url.update(cx, |s, cx| {
            s.set_value("https://unblurred.example/v1", window, cx);
            cx.emit(InputEvent::Change);
        });
        api_key.update(cx, |s, cx| {
            s.set_value("sk-unblurred", window, cx);
            cx.emit(InputEvent::Change);
        });
        model.update(cx, |s, cx| {
            s.set_value("claude-sonnet", window, cx);
            cx.emit(InputEvent::Change);
        });
        proxy.update(cx, |s, cx| {
            s.set_value("http://127.0.0.1:8899", window, cx);
            cx.emit(InputEvent::Change);
        });
    })
    .expect("emit change without blur");
    cx.run_until_parked();
    assert_eq!(
        stored(cx, |s| (s.ai_base_url(), s.ai_api_key(), s.ai_model(), s.http_proxy())),
        (
            "https://unblurred.example/v1".to_string(),
            "sk-unblurred".to_string(),
            "claude-sonnet".to_string(),
            "http://127.0.0.1:8899".to_string(),
        )
    );

    // Rejected invalid values snap input text back to the effective saved value.
    let saved_expand = stored(cx, |s| s.auto_expand_threshold());
    enter(cx, handle, &view, |v| v.auto_expand_threshold_state.clone(), "50");
    assert_eq!(
        shown(cx, &view, |v| v.auto_expand_threshold_state.clone()),
        saved_expand.to_string()
    );

    let saved_truncate = stored(cx, |s| s.max_truncate_length());
    enter(cx, handle, &view, |v| v.max_truncate_length_state.clone(), "abc");
    assert_eq!(
        shown(cx, &view, |v| v.max_truncate_length_state.clone()),
        saved_truncate.to_string()
    );

    let saved_scan = stored(cx, |s| s.key_scan_count());
    enter(cx, handle, &view, |v| v.key_scan_count_state.clone(), "not-a-number");
    assert_eq!(
        shown(cx, &view, |v| v.key_scan_count_state.clone()),
        saved_scan.to_string()
    );

    let saved_timeout = stored(cx, |s| s.redis_connection_timeout());
    enter(
        cx,
        handle,
        &view,
        |v| v.redis_connection_timeout_state.clone(),
        "bad-dur",
    );
    assert_eq!(
        shown(cx, &view, |v| v.redis_connection_timeout_state.clone()),
        saved_timeout
    );
    assert_eq!(stored(cx, |s| s.redis_connection_timeout()), saved_timeout);

    enter(cx, handle, &view, |v| v.http_proxy_state.clone(), "http:/");
    assert_eq!(
        shown(cx, &view, |v| v.http_proxy_state.clone()),
        "http://127.0.0.1:8899"
    );
    assert_eq!(stored(cx, |s| s.http_proxy()), "http://127.0.0.1:8899");
}

#[gpui::test]
fn restore_session_on_startup_switch_toggles_and_persists_in_light_and_dark(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, view) = open_settings(cx);
    cx.run_until_parked();

    // Navigate via the Tabs section nav button and confirm default state (`true`).
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("section_tabs", cx);
    })
    .expect("click section_tabs");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.section), SettingsSection::Tabs);
    assert!(stored(cx, |s| s.restore_session_on_startup()));

    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        cx.update(|cx| Theme::change(mode, None, cx));
        cx.update_window(handle, |_, window, cx| {
            window.set_rem_size(px(18.));
            window.render_frame(cx);
            let switch = window.find("restore-session-on-startup");
            assert!(switch.visible());
            assert!(switch.bounds().right() <= px(700.));
            let row_parts: Vec<_> = window
                .elements()
                .into_iter()
                .filter(|element| {
                    element
                        .path()
                        .contains(&ElementId::from("setting-row-restore_session_on_startup"))
                })
                .collect();
            assert!(!row_parts.is_empty());
            assert!(
                row_parts
                    .iter()
                    .all(|part| part.visible() && part.bounds().right() <= px(700.))
            );
            window.set_rem_size(px(14.));
        })
        .expect("render tabs section in light/dark");
    }

    // Turn off: updates view, store, and persisted state.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("restore-session-on-startup").checked(), Some(true));
        window.click("restore-session-on-startup", cx);
    })
    .expect("toggle restore-session-on-startup off");
    cx.run_until_parked();

    assert!(!view.read_with(cx, |v, _| v.restore_session_on_startup));
    assert!(!stored(cx, |s| s.restore_session_on_startup()));
    let persisted = reload_persisted_app_state(cx);
    assert!(!persisted.restore_session_on_startup());

    // Turn back on: updates view, store, and persisted state.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("restore-session-on-startup").checked(), Some(false));
        window.click("restore-session-on-startup", cx);
    })
    .expect("toggle restore-session-on-startup on");
    cx.run_until_parked();

    assert!(view.read_with(cx, |v, _| v.restore_session_on_startup));
    assert!(stored(cx, |s| s.restore_session_on_startup()));
    let persisted = reload_persisted_app_state(cx);
    assert!(persisted.restore_session_on_startup());
}
