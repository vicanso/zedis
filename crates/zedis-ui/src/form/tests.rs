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

//! Unit and GPUI UI integration tests for [`ZedisForm`].

use super::{
    ZedisForm, ZedisFormField, ZedisFormFieldType, ZedisFormOptions, format_validation_errors_with_labels,
    submitted_value,
};
use gpui::{
    AppContext, Context, ElementId, Entity, Render, SharedString, TestAppContext, VisualTestContext, Window, div,
    point, prelude::*, px, size,
};
use gpui_kit::component::{Root, WindowExt};
use gpui_kit::test::TestWindowExt;
use indexmap::IndexMap;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

struct TestDialogHost;

impl Render for TestDialogHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}

fn format_validation_errors(errors: &IndexMap<SharedString, SharedString>) -> SharedString {
    format_validation_errors_with_labels(errors, &IndexMap::new())
}

#[test]
fn only_a_verbatim_field_keeps_its_surrounding_whitespace() {
    // A setting or a number is trimmed, as it always was.
    assert_eq!(submitted_value("  6379 \n", false), "6379");
    // A value is data: an indented YAML line and its final newline stay.
    assert_eq!(submitted_value("  a: 1\n", true), "  a: 1\n");
    assert_eq!(submitted_value("name ", true), "name ");
}

#[gpui::test]
fn read_only_form_keeps_text_full_contrast_and_snaps_back_edits(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_reduce_motion(true);
    });

    let submitted = Rc::new(Cell::new(false));
    let submitted_flag = submitted.clone();
    let form_holder: Rc<RefCell<Option<Entity<ZedisForm>>>> = Rc::new(RefCell::new(None));
    let holder_for_window = form_holder.clone();

    let handle = cx.open_window(size(px(700.), px(500.)), |window, cx| {
        let fields = vec![
            ZedisFormField::new("name", "Name")
                .default_value("alpha")
                .field_type(ZedisFormFieldType::Input),
            ZedisFormField::new("notes", "Notes")
                .default_value("line 1")
                .field_type(ZedisFormFieldType::AutoGrow(2, 4)),
            ZedisFormField::new("payload", "Payload")
                .default_value("{\"ok\":true}")
                .field_type(ZedisFormFieldType::Editor),
            ZedisFormField::new("flag", "Flag")
                .default_value("true")
                .field_type(ZedisFormFieldType::Checkbox),
            ZedisFormField::new("kind", "Kind")
                .default_value("0")
                .options(vec!["One".into(), "Two".into()])
                .field_type(ZedisFormFieldType::Select),
        ];
        let opts = ZedisFormOptions::new(fields).read_only().on_submit(move |_, _, _| {
            submitted_flag.set(true);
            true
        });
        let form = cx.new(|cx| ZedisForm::new("ro-form", opts, window, cx));
        *holder_for_window.borrow_mut() = Some(form.clone());
        Root::new(form, window, cx)
    });
    cx.run_until_parked();

    let form = form_holder.borrow().as_ref().expect("form initialized").clone();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        // Single-line input stays full-contrast (not disabled) while checkbox and select disable.
        let parent = Arc::new(ElementId::from("ro-form"));
        let name_id = ElementId::NamedChild(parent.clone(), "field-name".into());
        assert_eq!(window.find(name_id.clone()).disabled(), None);
        assert_eq!(
            window
                .find(ElementId::NamedChild(parent.clone(), "field-flag".into()))
                .disabled(),
            Some(true)
        );
        assert_eq!(
            window
                .find(ElementId::NamedChild(parent, "field-kind".into()))
                .disabled(),
            Some(true)
        );

        // Attempt user edits and form submission; both must be rejected.
        window.click(name_id, cx);
        window.input("mutated", cx);
        window.press("backspace", cx);
        form.update(cx, |f, cx| f.submit(window, cx));
    })
    .expect("window open");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, _window, cx| {
        assert_eq!(form.read(cx).get_field_value("name", cx), "alpha");
        assert_eq!(form.read(cx).get_field_value("notes", cx), "line 1");
        assert_eq!(form.read(cx).get_field_value("payload", cx), "{\"ok\":true}");
        assert!(!submitted.get(), "read_only form must ignore submit");
    })
    .expect("window open");
}

#[test]
fn formats_validation_errors_as_plain_text_bullets() {
    let mut errors = IndexMap::new();
    errors.insert(SharedString::from("port"), SharedString::from("Invalid port"));
    errors.insert(SharedString::from("host"), SharedString::from("Required"));
    errors.insert(SharedString::from("database"), SharedString::from("Out of range"));

    let formatted = format_validation_errors(&errors);
    assert_eq!(
        formatted,
        "• port: Invalid port\n• host: Required\n• database: Out of range"
    );

    errors.shift_remove(&SharedString::from("host"));
    assert_eq!(
        format_validation_errors(&errors),
        "• port: Invalid port\n• database: Out of range"
    );
}

#[gpui::test]
fn validation_alert_exposes_error_text_in_accessibility_tree(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_reduce_motion(true);
    });

    let form_holder: Rc<RefCell<Option<Entity<ZedisForm>>>> = Rc::new(RefCell::new(None));
    let holder_for_window = form_holder.clone();

    let handle = cx.open_window(size(px(700.), px(500.)), |window, cx| {
        let fields = vec![
            ZedisFormField::new("host", "Host")
                .required()
                .field_type(ZedisFormFieldType::Input),
        ];
        let opts = ZedisFormOptions::new(fields).on_submit(|_, _, _| true);
        let form = cx.new(|cx| ZedisForm::new("a11y-form", opts, window, cx));
        *holder_for_window.borrow_mut() = Some(form.clone());
        Root::new(form, window, cx)
    });
    cx.run_until_parked();

    let form = form_holder.borrow().as_ref().expect("form initialized").clone();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        form.update(cx, |f, cx| f.submit(window, cx));
    })
    .expect("window open");
    cx.run_until_parked();

    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.simulate_accessibility_activation();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let tree = window.debug_a11y_tree_json().expect("accessibility tree");
        assert!(
            tree.contains("• Host: Required"),
            "expected localized field label in alert error text, got: {tree}"
        );
    });
}

#[gpui::test]
fn multi_tab_submit_switches_to_and_focuses_exact_errored_field_and_pins_alert(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_reduce_motion(true);
    });

    let handle = cx.open_window(size(px(800.), px(700.)), |window, cx| {
        let host = cx.new(|_| TestDialogHost);
        Root::new(host, window, cx)
    });
    cx.run_until_parked();

    let field = |name: &str| ElementId::NamedChild(Arc::new("dialog-form".into()), format!("field-{name}").into());
    let dialog_btn = |name: &str| ElementId::NamedChild(Arc::new("dialog-form".into()), name.into());

    cx.update_window(handle.into(), |_, window, cx| {
        let fields = vec![
            ZedisFormField::new("name", "Name").default_value("Prod").tab_index(0),
            ZedisFormField::new("extra_a", "Extra A").tab_index(1),
            ZedisFormField::new("extra_b", "Extra B").tab_index(1),
            ZedisFormField::new("extra_c", "Extra C").tab_index(1),
            ZedisFormField::new("extra_d", "Extra D").tab_index(1),
            ZedisFormField::new("target_err", "Target Error")
                .required()
                .tab_index(1),
        ];
        ZedisFormOptions::new(fields)
            .title("Multi-tab Error Test")
            .tabs(vec!["General".into(), "Second".into()])
            .required_error_msg("Field required")
            .dialog_max_height(px(360.0))
            .on_dialog_submit(|_, _, _| true)
            .open_dialog(window, cx);
    })
    .expect("window open");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        // Submit from tab 0 when the second tab's 5th field is invalid.
        window.click(dialog_btn("confirm"), cx);
    })
    .expect("click confirm");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        // Must switch to tab 1 and focus `target_err` directly (not `extra_a`).
        assert!(window.find(field("target_err")).focused() == Some(true));
        assert_ne!(window.find(field("extra_a")).focused(), Some(true));
        // Alert must be pinned in the dialog content above fields and immediately visible.
        let alert = window.find(dialog_btn("alert"));
        assert!(alert.visible(), "error alert must be immediately visible");
        assert!(
            alert.bounds().bottom() <= window.find(field("extra_a")).bounds().top() + px(24.0),
            "error alert must sit above the scrolling fields"
        );
    })
    .expect("check focus and alert visibility");
}

#[gpui::test]
fn enabled_when_checked_disables_subfields_and_skips_validation_until_checked(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_reduce_motion(true);
    });

    let form_holder: Rc<RefCell<Option<Entity<ZedisForm>>>> = Rc::new(RefCell::new(None));
    let holder_for_window = form_holder.clone();
    let submitted = Rc::new(Cell::new(0usize));
    let submitted_count = submitted.clone();

    let handle = cx.open_window(size(px(700.), px(500.)), |window, cx| {
        let fields = vec![
            ZedisFormField::new("tls", "TLS")
                .default_value("false")
                .placeholder("Enable TLS")
                .field_type(ZedisFormFieldType::Checkbox),
            ZedisFormField::new("insecure", "Insecure")
                .default_value("false")
                .placeholder("Skip verify")
                .enabled_when_checked("tls")
                .field_type(ZedisFormFieldType::Checkbox),
            ZedisFormField::new("sni", "SNI").required().enabled_when_checked("tls"),
        ];
        let opts = ZedisFormOptions::new(fields).on_submit(move |_, _, _| {
            submitted_count.set(submitted_count.get() + 1);
            true
        });
        let form = cx.new(|cx| ZedisForm::new("toggle-form", opts, window, cx));
        *holder_for_window.borrow_mut() = Some(form.clone());
        Root::new(form, window, cx)
    });
    cx.run_until_parked();

    let field = |name: &str| ElementId::NamedChild(Arc::new("toggle-form".into()), format!("field-{name}").into());
    let form = form_holder.borrow().as_ref().expect("form initialized").clone();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(field("insecure")).disabled(), Some(true));
        // Disabled text input refuses focus and typing while toggle is unchecked.
        window.click(field("sni"), cx);
        window.input("blocked", cx);
        assert_ne!(window.find(field("sni")).focused(), Some(true));
        assert_eq!(window.find(field("sni")).value(), Some(""));
        // Submitting while `tls` is unchecked skips `sni`'s `.required()` check.
        assert!(form.update(cx, |f, cx| f.try_get_values(cx)).is_some());

        // Check `tls`: both subfields become enabled and `sni` is now validated.
        window.click(field("tls"), cx);
    })
    .expect("toggle tls on");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(field("insecure")).disabled(), None);
        assert!(form.update(cx, |f, cx| f.try_get_values(cx)).is_none());
        window.click(field("sni"), cx);
        window.input("redis.example", cx);
        assert_eq!(window.find(field("sni")).value(), Some("redis.example"));
    })
    .expect("subfields enabled and required validated");
}

#[gpui::test]
fn dialog_backdrop_click_respects_tabs_and_dirty_state(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_reduce_motion(true);
    });

    let handle = cx.open_window(size(px(900.), px(700.)), |window, cx| {
        let host = cx.new(|_| TestDialogHost);
        Root::new(host, window, cx)
    });
    cx.run_until_parked();

    let field = |name: &str| ElementId::NamedChild(Arc::new("dialog-form".into()), format!("field-{name}").into());

    // 1) Clean single-tab form closes on backdrop click.
    cx.update_window(handle.into(), |_, window, cx| {
        ZedisFormOptions::new(vec![ZedisFormField::new("group", "Group")])
            .title("Single clean")
            .open_dialog(window, cx);
    })
    .expect("open clean single-tab dialog");
    cx.run_until_parked();

    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.simulate_click(point(px(20.0), px(120.0)), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert!(
            !window.has_active_dialog(cx),
            "clean single-tab dialog closes on backdrop"
        );
    })
    .expect("single-tab dialog closed");

    // 2) Edited (dirty) single-tab form ignores backdrop click.
    cx.update_window(handle.into(), |_, window, cx| {
        ZedisFormOptions::new(vec![ZedisFormField::new("group", "Group").focus()])
            .title("Single dirty")
            .open_dialog(window, cx);
    })
    .expect("open single-tab dialog");
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(field("group"), cx);
        window.input("Team B", cx);
    })
    .expect("type into single-tab dialog");
    cx.run_until_parked();

    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.simulate_click(point(px(20.0), px(120.0)), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert!(window.has_active_dialog(cx), "dirty dialog must stay open on backdrop");
        window.close_dialog(cx);
    })
    .expect("dirty dialog stayed open");
    cx.run_until_parked();

    // 3) Multi-tab form ignores backdrop click even before edits.
    cx.update_window(handle.into(), |_, window, cx| {
        ZedisFormOptions::new(vec![ZedisFormField::new("name", "Name").tab_index(0)])
            .title("Multi-tab")
            .tabs(vec!["One".into(), "Two".into()])
            .open_dialog(window, cx);
    })
    .expect("open multi-tab dialog");
    cx.run_until_parked();

    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.simulate_click(point(px(20.0), px(120.0)), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        assert!(
            window.has_active_dialog(cx),
            "multi-tab dialog must stay open on backdrop"
        );
    })
    .expect("multi-tab dialog stayed open");
}
