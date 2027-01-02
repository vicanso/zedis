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
use crate::connection::{DifferingKey, KeyDifference, RedisServer, get_servers, set_servers_cache};
use crate::states::{
    MigrationCheckpointJob, MigrationResumeCursor, delete_migration_checkpoint, save_migration_checkpoint,
};
use crate::test_support::{hold_the_server_list, init_ui};
use gpui::{AnyWindowHandle, ElementId, TestAppContext};
use gpui_kit::test::{TestQueryExt, TestWindowExt};

/// The process's server list as it was, put back when the test ends,
/// whether it passes or not.
struct Restore(Vec<RedisServer>);

impl Drop for Restore {
    fn drop(&mut self) {
        set_servers_cache(std::mem::take(&mut self.0));
    }
}

struct CleanupCheckpoint(String);

impl Drop for CleanupCheckpoint {
    fn drop(&mut self) {
        delete_migration_checkpoint(&self.0);
    }
}

fn own_servers() -> Restore {
    let restore = Restore(get_servers().unwrap_or_default());
    let server = |id: &str| RedisServer {
        id: id.into(),
        name: id.into(),
        host: "127.0.0.1".into(),
        port: 0,
        ..Default::default()
    };
    set_servers_cache(vec![server("migtest-b"), server("migtest-a")]);
    restore
}

fn export_mode(preset: Option<CopyPreset>) -> MigrationWindowMode {
    MigrationWindowMode::Export {
        server_id: "migtest-a".into(),
        server_name: "migtest-a".into(),
        db: 0,
        keys: vec!["user:1".into(), "user:2".into(), "order:1".into()],
        source: ExportSource::Selection,
        preset,
    }
}

fn open(cx: &mut TestAppContext, mode: MigrationWindowMode) -> (AnyWindowHandle, Entity<ZedisMigrationWindow>) {
    let mut view = None;
    let handle = cx.open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
        let migration = cx.new(|cx| ZedisMigrationWindow::new(mode, window, cx));
        view = Some(migration.clone());
        Root::new(migration, window, cx)
    });
    cx.run_until_parked();
    (handle.into(), view.expect("the window built the view"))
}

fn frame<T>(cx: &mut TestAppContext, handle: AnyWindowHandle, act: impl FnOnce(&mut Window, &mut App) -> T) -> T {
    let out = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx)
        })
        .expect("the window is open");
    cx.run_until_parked();
    out
}

fn type_into(cx: &mut TestAppContext, handle: AnyWindowHandle, input: &Entity<InputState>, text: &str) {
    frame(cx, handle, |window, cx| {
        input.update(cx, |state, cx| state.set_value(text, window, cx));
    });
}

fn label(window: &Window, id: &'static str) -> Option<String> {
    window.find(id).label().map(str::to_string)
}

fn radios(window: &Window, group: &'static str) -> usize {
    let group = ElementId::from(group);
    window
        .elements()
        .iter()
        .filter(|element| element.path().contains(&group))
        .count()
}

#[gpui::test]
fn an_export_goes_to_a_file_or_to_another_server(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let _restore = own_servers();
    let (handle, view) = open(cx, export_mode(None));

    frame(cx, handle, |window, cx| {
        assert_eq!(radios(window, "migration-destination"), 2);
        assert_eq!(radios(window, "migration-export-format"), 4);
        assert_eq!(radios(window, "migration-copy-conflict"), 0);
        assert_eq!(radios(window, "migration-conflict-mode"), 0);
        assert_eq!(
            window
                .within("migration-destination")
                .find(i18n_migration(cx, "destination_file"))
                .checked(),
            Some(true)
        );
        assert_eq!(
            window
                .within("migration-export-format")
                .find(i18n_migration(cx, "format_binary"))
                .checked(),
            Some(true)
        );
        for absent in [
            "migration-target-select",
            "migration-preview",
            "migration-pick",
            "migration-cancel",
            "migration-reveal",
        ] {
            assert!(window.try_find(absent).is_none(), "{absent}");
        }
        assert!(window.try_find("migration-close").is_some());
        assert_eq!(window.find("migration-start").disabled(), None);
        assert_eq!(
            label(window, "migration-start").as_deref(),
            Some(i18n_migration(cx, "save_and_export").as_ref())
        );
        window.within("migration-export-format").click("CSV", cx);
    });
    assert_eq!(view.read_with(cx, |view, _| view.export_format.index()), 2);

    let prefix = view.read_with(cx, |view, _| view.prefix_input_state.clone());
    type_into(cx, handle, &prefix, "zzz");
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("migration-start").disabled(), Some(true), "no key passes");
    });
    type_into(cx, handle, &prefix, "order");
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("migration-start").disabled(), None, "one key passes");
        window
            .within("migration-destination")
            .click(i18n_migration(cx, "destination_server"), cx);
    });

    view.read_with(cx, |view, cx| {
        assert_eq!(view.title_label(cx), i18n_migration(cx, "copy_title"));
        assert_eq!(view.target_server_id.as_deref(), Some("migtest-a"));
        assert_eq!(view.target_db(cx), 1);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(radios(window, "migration-export-format"), 0, "a copy has no format");
        assert_eq!(radios(window, "migration-copy-conflict"), 3);
        assert_eq!(
            window
                .within("migration-copy-conflict")
                .find(i18n_migration(cx, "conflict_skip"))
                .checked(),
            Some(true)
        );
        assert!(window.try_find("migration-target-select").is_some());
        assert_eq!(window.find("migration-preview").disabled(), None);
        assert_eq!(window.find("migration-start").disabled(), None);
        assert_eq!(
            label(window, "migration-start").as_deref(),
            Some(i18n_migration(cx, "start_copy").as_ref())
        );
    });
    let target_db = view.read_with(cx, |view, _| view.target_db_input.clone());
    type_into(cx, handle, &target_db, "0");
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("migration-preview").disabled(), Some(true), "onto itself");
        assert_eq!(window.find("migration-start").disabled(), Some(true), "onto itself");
    });
    type_into(cx, handle, &target_db, "1");
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("migration-preview").disabled(), None, "another database");
        assert_eq!(window.find("migration-start").disabled(), None, "another database");
        window
            .within("migration-copy-conflict")
            .click(i18n_migration(cx, "conflict_abort"), cx);
    });
    assert_eq!(view.read_with(cx, |view, _| view.conflict_mode.index()), 2);

    let cancel = Arc::new(AtomicBool::new(false));
    view.update(cx, |view, cx| {
        view.preview_cancel = cancel.clone();
        view.preview_running = true;
        cx.notify();
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("migration-preview").is_none());
        assert!(window.try_find("migration-start").is_none());
        window.click("migration-cancel", cx);
    });
    assert!(cancel.load(Ordering::Acquire), "Cancel stops the dry run");

    view.update(cx, |view, cx| {
        view.preview_running = false;
        cx.notify();
    });
    frame(cx, handle, |window, cx| {
        window
            .within("migration-destination")
            .click(i18n_migration(cx, "destination_file"), cx)
    });
    frame(cx, handle, |window, _| {
        assert_eq!(
            window.within("migration-export-format").find("CSV").checked(),
            Some(true)
        );
        assert_eq!(radios(window, "migration-copy-conflict"), 0);
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(view.title_label(cx), i18n_migration(cx, "export_title"));
    });
}

#[gpui::test]
fn a_copy_handed_its_target_opens_on_it(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let _restore = own_servers();
    let preset = CopyPreset {
        target_id: "migtest-b".into(),
        target_db: 3,
        conflict: ConflictMode::from_index(1),
    };
    let (handle, view) = open(cx, export_mode(Some(preset)));
    frame(cx, handle, |window, cx| {
        assert_eq!(
            window
                .within("migration-destination")
                .find(i18n_migration(cx, "destination_server"))
                .checked(),
            Some(true)
        );
        assert_eq!(
            window
                .within("migration-copy-conflict")
                .find(i18n_migration(cx, "conflict_overwrite"))
                .checked(),
            Some(true)
        );
        assert_eq!(radios(window, "migration-export-format"), 0);
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(view.target_server_id.as_deref(), Some("migtest-b"));
        assert_eq!(view.target_db(cx), 3);
    });
}

#[gpui::test]
fn an_import_asks_for_its_file_before_it_previews_or_starts(cx: &mut TestAppContext) {
    init_ui(cx);
    let mode = MigrationWindowMode::Import {
        server_id: "migtest-a".into(),
        server_name: "migtest-a".into(),
        db: 0,
    };
    let (handle, view) = open(cx, mode);
    frame(cx, handle, |window, cx| {
        assert_eq!(radios(window, "migration-destination"), 0);
        assert_eq!(radios(window, "migration-export-format"), 0);
        assert_eq!(radios(window, "migration-copy-conflict"), 0);
        assert_eq!(radios(window, "migration-conflict-mode"), 3);
        for absent in ["migration-cancel", "migration-reveal"] {
            assert!(window.try_find(absent).is_none(), "{absent}");
        }
        assert_eq!(
            window
                .within("migration-conflict-mode")
                .find(i18n_migration(cx, "conflict_skip"))
                .checked(),
            Some(true)
        );
        assert_eq!(window.find("migration-pick").disabled(), None);
        assert_eq!(
            label(window, "migration-pick").as_deref(),
            Some(i18n_migration(cx, "pick_file").as_ref())
        );
        assert_eq!(window.find("migration-preview").disabled(), Some(true));
        assert_eq!(window.find("migration-start").disabled(), Some(true));
        window
            .within("migration-conflict-mode")
            .click(i18n_migration(cx, "conflict_overwrite"), cx);
    });
    assert_eq!(view.read_with(cx, |view, _| view.conflict_mode.index()), 1);

    view.update(cx, |view, cx| {
        view.chosen_path = Some(PathBuf::from("keys.zedis-dump"));
        cx.notify();
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(
            label(window, "migration-pick").as_deref(),
            Some(i18n_migration(cx, "pick_file_again").as_ref())
        );
        assert_eq!(window.find("migration-preview").disabled(), None);
        assert_eq!(window.find("migration-start").disabled(), None);
        window.press("escape", cx);
    });
    assert!(cx.update_window(handle, |_, _, _| ()).is_err(), "Esc closes the window");
}

#[gpui::test]
fn throttle_pause_and_verify_controls_follow_job_state(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let _restore = own_servers();
    let preset = CopyPreset {
        target_id: "migtest-b".into(),
        target_db: 1,
        conflict: ConflictMode::Skip,
    };
    let (handle, view) = open(cx, export_mode(Some(preset)));

    frame(cx, handle, |window, cx| {
        assert_eq!(radios(window, "migration-throttle"), 4);
        assert!(window.try_find("migration-pause").is_none());
        assert!(window.try_find("migration-verify").is_some());
        assert_eq!(
            window.find("migration-verify").disabled(),
            Some(true),
            "verify requires at least one copied key first"
        );
        window.within("migration-throttle").click("200 keys/s", cx);
    });
    assert_eq!(view.read_with(cx, |view, _| view.throttle), MigrationThrottle::Rate200);

    let mig_state = view.read_with(cx, |view, _| view.state.clone());
    mig_state.update(cx, |s, cx| s.set_phase_for_test(MigrationPhase::Running, cx));

    frame(cx, handle, |window, cx| {
        assert!(window.try_find("migration-verify").is_none());
        assert_eq!(
            label(window, "migration-pause").as_deref(),
            Some(i18n_migration(cx, "pause").as_ref())
        );
        window.click("migration-pause", cx);
    });
    assert!(mig_state.read_with(cx, |s, _| s.is_paused()));

    frame(cx, handle, |window, cx| {
        assert_eq!(
            label(window, "migration-pause").as_deref(),
            Some(i18n_migration(cx, "resume").as_ref())
        );
        window.click("migration-pause", cx);
    });
    assert!(!mig_state.read_with(cx, |s, _| s.is_paused()));

    mig_state.update(cx, |s, cx| s.set_phase_for_test(MigrationPhase::Finished, cx));
    frame(cx, handle, |window, _| {
        assert!(window.try_find("migration-pause").is_none());
        assert_eq!(
            window.find("migration-verify").disabled(),
            Some(true),
            "verify remains disabled when zero keys were copied"
        );
    });

    mig_state.update(cx, |s, cx| s.set_copied_keys_for_test(vec!["user:1".into()], cx));
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("migration-verify").disabled(), None);
    });
}

#[gpui::test]
fn resuming_a_copy_puts_its_patterns_and_rate_back_on_the_form(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let _restore = own_servers();
    set_servers_cache(vec![
        RedisServer {
            id: "migtest-b".into(),
            name: "migtest-b".into(),
            host: "127.0.0.1".into(),
            port: 0,
            readonly: Some(true),
            ..Default::default()
        },
        RedisServer {
            id: "migtest-a".into(),
            name: "migtest-a".into(),
            host: "127.0.0.1".into(),
            port: 0,
            ..Default::default()
        },
    ]);
    let cp = MigrationCheckpoint {
        id: "mig-ui-resume-form".to_string(),
        created_at: 1_700_000_000,
        updated_at: 1_700_000_010,
        summary: "Copy migtest-a/db0 → migtest-b/db1 (zedis:fn:bulk2:*)".to_string(),
        job: MigrationCheckpointJob::Copy {
            source_id: "migtest-a".into(),
            source_db: 0,
            target_id: "migtest-b".into(),
            target_db: 1,
            source: KeySource::Patterns {
                patterns: vec!["zedis:fn:bulk2:*".into()],
                types: vec!["string".into()],
            },
            conflict: ConflictMode::Skip,
            throttle: MigrationThrottle::Rate50,
        },
        cursor: MigrationResumeCursor {
            processed_count: 40,
            ..Default::default()
        },
    };
    save_migration_checkpoint(&cp);
    let _cleanup_cp = CleanupCheckpoint(cp.id.clone());
    let (handle, view) = open(cx, export_mode(None));
    // Don't park after this: resume also starts the job, and a missing
    // server would sit on the connect timeout. The form is written
    // before that start.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |view, cx| view.resume_checkpoint(0, window, cx));
        window.render_frame(cx);
        let (pattern, throttle, mode, types) = view.read_with(cx, |view, cx| {
            (
                view.patterns_input_state.read(cx).value().to_string(),
                view.throttle,
                view.source_mode,
                view.selected_types.clone(),
            )
        });
        assert_eq!(pattern, "zedis:fn:bulk2:*");
        assert_eq!(throttle, MigrationThrottle::Rate50);
        assert_eq!(mode, KeySourceMode::ScanPatterns);
        assert_eq!(types, vec![SharedString::from("string")]);
        assert_eq!(
            window.within("migration-throttle").find("50 keys/s").checked(),
            Some(true)
        );
    })
    .expect("resume form");
}

#[gpui::test]
fn a_failed_file_dialog_is_said_in_the_window(cx: &mut TestAppContext) {
    init_ui(cx);
    let (handle, view) = open(
        cx,
        MigrationWindowMode::Import {
            server_id: "migtest-a".into(),
            server_name: "migtest-a".into(),
            db: 0,
        },
    );
    view.update(cx, |view, cx| {
        view.note_file_dialog_error(
            "Couldn't open file picker due to missing xdg-desktop-portal implementation.",
            cx,
        );
    });
    frame(cx, handle, |_window, cx| {
        let text = view.read_with(cx, |view, _| view.pick_error.clone().unwrap_or_default());
        assert!(text.contains("Could not open the file dialog"), "{text}");
        assert!(text.contains("Couldn't open file picker"), "{text}");
    });
}

#[gpui::test]
fn pattern_mode_unfinished_jobs_and_verify_compare_jump_work(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let _restore = own_servers();

    let cp = MigrationCheckpoint {
        id: "mig-ui-test-cp".to_string(),
        created_at: 1_700_000_000,
        updated_at: 1_700_000_010,
        summary: "Copy migtest-a/db0 → migtest-b/db1 (user:*)".to_string(),
        job: MigrationCheckpointJob::Copy {
            source_id: "migtest-a".into(),
            source_db: 0,
            target_id: "migtest-b".into(),
            target_db: 1,
            source: KeySource::Patterns {
                patterns: vec!["user:*".into()],
                types: vec!["hash".into()],
            },
            conflict: ConflictMode::Skip,
            throttle: MigrationThrottle::Unlimited,
        },
        cursor: MigrationResumeCursor {
            processed_count: 128,
            ..Default::default()
        },
    };
    save_migration_checkpoint(&cp);
    let _cleanup_cp = CleanupCheckpoint(cp.id.clone());

    let preset = CopyPreset {
        target_id: "migtest-b".into(),
        target_db: 1,
        conflict: ConflictMode::Skip,
    };
    let (handle, view) = open(cx, export_mode(Some(preset)));

    frame(cx, handle, |window, cx| {
        assert_eq!(radios(window, "migration-source-mode"), 2);
        assert!(window.try_find("migration-discard-job-mig-ui-test-cp").is_some());
        window
            .within("migration-source-mode")
            .click(i18n_migration(cx, "source_mode_patterns"), cx);
    });
    assert_eq!(
        view.read_with(cx, |view, _| view.source_mode),
        KeySourceMode::ScanPatterns
    );

    let patterns_input = view.read_with(cx, |view, _| view.patterns_input_state.clone());
    type_into(cx, handle, &patterns_input, "user:*, session:*");
    frame(cx, handle, |window, cx| {
        window.click("migration-type-hash", cx);
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.active_key_source(cx),
            KeySource::Patterns {
                patterns: vec!["user:*".into(), "session:*".into()],
                types: vec!["hash".into()],
            }
        );
    });

    // Discard the unfinished job checkpoint and verify the banner disappears.
    frame(cx, handle, |window, cx| {
        window.click("migration-discard-job-mig-ui-test-cp", cx);
    });
    assert!(view.read_with(cx, |view, _| view.unfinished_jobs.is_empty()));

    // Populate a verification report with mismatches and confirm the Open in Compare button renders.
    view.update(cx, |view, cx| {
        view.verify_report = Some(CopyVerificationReport {
            checked: 3,
            matched: 1,
            missing_on_target: vec!["user:1".to_string()],
            differing: vec![DifferingKey {
                key: "user:2".to_string(),
                key_type: "string".to_string(),
                difference: KeyDifference::Value,
            }],
            missing_keys: vec!["user:1".to_string()],
            differing_keys: vec!["user:2".to_string()],
            cancelled: false,
        });
        cx.notify();
    });
    frame(cx, handle, |window, _| {
        assert!(window.try_find("migration-open-compare-user:1").is_some());
        assert!(window.try_find("migration-open-compare-user:2").is_some());
    });
}

#[gpui::test]
fn escape_clears_filter_inputs_and_guards_active_work(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let _restore = own_servers();
    let (handle, view) = open(cx, export_mode(None));

    // Focused clean_on_escape inputs clear text on first Escape without closing the window.
    frame(cx, handle, |window, cx| {
        let prefix = view.read(cx).prefix_input_state.clone();
        prefix.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_value("order:", window, cx);
        });
        window.press("escape", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(view.read(cx).prefix_input_state.read(cx).value(), "");
        window
            .within("migration-source-mode")
            .click(i18n_migration(cx, "source_mode_patterns"), cx);
    });
    frame(cx, handle, |window, cx| {
        let patterns = view.read(cx).patterns_input_state.clone();
        patterns.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_value("user:*", window, cx);
        });
        window.press("escape", cx);
    });
    frame(cx, handle, |_window, cx| {
        assert_eq!(view.read(cx).patterns_input_state.read(cx).value(), "");
    });

    // Each active state (job running/paused, preview_running, verify_running, following)
    // must ask for confirmation on Escape instead of silently closing.
    let mig_state = view.read_with(cx, |v, _| v.state.clone());
    mig_state.update(cx, |s, cx| s.set_phase_for_test(MigrationPhase::Running, cx));
    frame(cx, handle, |window, cx| {
        window.press("escape", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(window.has_active_dialog(cx), "running job must prompt on Escape");
        // Return answers Cancel on the danger dialog, leaving the job running.
        window.press("enter", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(!window.has_active_dialog(cx));
        assert!(matches!(view.read(cx).state.read(cx).phase(), MigrationPhase::Running));
    });
    mig_state.update(cx, |s, cx| s.set_phase_for_test(MigrationPhase::Idle, cx));

    let preview_cancel = Arc::new(AtomicBool::new(false));
    view.update(cx, |v, cx| {
        v.preview_cancel = preview_cancel.clone();
        v.preview_running = true;
        cx.notify();
    });
    frame(cx, handle, |window, cx| window.press("escape", cx));
    frame(cx, handle, |window, cx| {
        assert!(window.has_active_dialog(cx), "preview_running must prompt on Escape");
        assert!(!preview_cancel.load(Ordering::Acquire));
        window.press("escape", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(!window.has_active_dialog(cx));
        assert!(view.read(cx).preview_running);
    });
    view.update(cx, |v, cx| {
        v.preview_running = false;
        cx.notify();
    });

    let verify_cancel = Arc::new(AtomicBool::new(false));
    view.update(cx, |v, cx| {
        v.verify_cancel = verify_cancel.clone();
        v.verify_running = true;
        cx.notify();
    });
    frame(cx, handle, |window, cx| window.press("escape", cx));
    frame(cx, handle, |window, cx| {
        assert!(window.has_active_dialog(cx), "verify_running must prompt on Escape");
        assert!(!verify_cancel.load(Ordering::Acquire));
        window.press("enter", cx);
    });
    view.update(cx, |v, cx| {
        v.verify_running = false;
        v.following = true;
        cx.notify();
    });
    frame(cx, handle, |window, cx| window.press("escape", cx));
    frame(cx, handle, |window, cx| {
        assert!(window.has_active_dialog(cx), "following must prompt on Escape");
        assert!(view.read(cx).following);
        window.click("zedis-dialog-ok", cx);
    });
    assert!(
        cx.update_window(handle, |_, _, _| ()).is_err(),
        "confirming Stop & close closes Migration window"
    );
}

#[gpui::test]
fn writable_target_selector_excludes_readonly_and_confirms_prod_copy(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let _restore = own_servers();
    set_servers_cache(vec![
        RedisServer {
            id: "migtest-a".into(),
            name: "migtest-a".into(),
            host: "127.0.0.1".into(),
            port: 0,
            ..Default::default()
        },
        RedisServer {
            id: "mig-ro".into(),
            name: "mig-ro".into(),
            host: "127.0.0.1".into(),
            port: 0,
            readonly: Some(true),
            ..Default::default()
        },
        RedisServer {
            id: "mig-prod".into(),
            name: "mig-prod".into(),
            group: Some("Primary".into()),
            tag_color: Some("magenta".into()),
            write_lock: Some(true),
            host: "127.0.0.1".into(),
            port: 0,
            ..Default::default()
        },
    ]);

    let preset = CopyPreset {
        target_id: "mig-prod".into(),
        target_db: 2,
        conflict: ConflictMode::Skip,
    };
    let (handle, view) = open(cx, export_mode(Some(preset)));

    view.read_with(cx, |view, _| {
        let ids: Vec<&str> = view.targets.iter().map(|t| t.id.as_ref()).collect();
        assert!(!ids.contains(&"mig-ro"), "readonly target must be excluded: {ids:?}");
        assert!(ids.contains(&"mig-prod"));
        let prod = view.targets.iter().find(|t| t.id == "mig-prod").expect("prod target");
        assert_eq!(prod.title.as_ref(), "Primary / mig-prod [PROD]");
    });

    frame(cx, handle, |window, cx| {
        assert!(!window.has_active_dialog(cx));
        window.click("migration-start", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(window.has_active_dialog(cx), "PROD copy must open write confirm");
        assert_eq!(
            *view.read(cx).state.read(cx).phase(),
            MigrationPhase::Idle,
            "copy job must not start before PROD confirm"
        );
    });
}

#[gpui::test]
fn scroll_viewport_pins_header_and_footer_and_pattern_edits_drop_preview(cx: &mut TestAppContext) {
    init_ui(cx);
    let _list = hold_the_server_list();
    let _restore = own_servers();
    let preset = CopyPreset {
        target_id: "migtest-b".into(),
        target_db: 1,
        conflict: ConflictMode::Skip,
    };
    let mut view = None;
    let handle = cx.open_window(size(px(WINDOW_WIDTH), px(420.)), |window, cx| {
        let migration = cx.new(|cx| ZedisMigrationWindow::new(export_mode(Some(preset)), window, cx));
        view = Some(migration.clone());
        Root::new(migration, window, cx)
    });
    cx.run_until_parked();
    let handle: AnyWindowHandle = handle.into();
    let view = view.expect("migration view");

    frame(cx, handle, |window, _| {
        let header = window.find("migration-header").bounds();
        let viewport = window.find("migration-config-viewport").bounds();
        let footer = window.find("migration-footer").bounds();
        let close_btn = window.find("migration-close").bounds();
        assert!(header.bottom() <= viewport.top() + px(1.0));
        assert!(viewport.bottom() <= footer.top() + px(1.0));
        assert!(close_btn.bottom() <= px(420.5));
    });

    view.update(cx, |v, cx| {
        v.set_source_mode(KeySourceMode::ScanPatterns, cx);
        v.preview = Some(ConflictPreview {
            total: 3,
            conflicting: 1,
            free: 2,
            sample_keys: vec!["user:1".into()],
            cancelled: false,
        });
        cx.notify();
    });
    cx.run_until_parked();

    frame(cx, handle, |window, cx| {
        let patterns = view.read(cx).patterns_input_state.clone();
        patterns.update(cx, |input, cx| input.replace_all("session:*", window, cx));
    });
    assert!(
        view.read_with(cx, |v, _| v.preview.is_none()),
        "editing pattern must drop stale preview"
    );

    view.update(cx, |v, cx| {
        v.preview = Some(ConflictPreview {
            total: 1,
            conflicting: 0,
            free: 1,
            sample_keys: Vec::new(),
            cancelled: false,
        });
        v.toggle_pattern_type("hash", cx);
    });
    assert!(
        view.read_with(cx, |v, _| v.preview.is_none()),
        "toggling type filter must drop stale preview"
    );
}
