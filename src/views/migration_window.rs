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

//! Modal-style window for export / import / server-to-server copy jobs.
//!
//! Supports explicit key lists and streaming `SCAN` by multi-pattern + type
//! filter, resumable job checkpoints in `zedis-db`, conflict strategy
//! selection (Skip / Overwrite / Abort), dry-run conflict preview, post-copy
//! verification with one-click jump to Compare, and best-effort live sync
//! follow mode via keyspace notifications.

use super::export::{
    CopyPreset, CopyTargetOption, DialogAnswer, ExportSource, build_copy_target_select, confirm_target_write_if_needed,
    dialog_answer, dirs_default_directory, file_dialog_failed_message, find_copy_target_index,
    is_target_server_readonly, load_writable_copy_targets, log_file_dialog_failure,
};
use crate::connection::{
    ConflictMode, ConflictPreview, CopyVerificationReport, SERVER_TYPE_CLUSTER, get_server, preview_import_conflicts,
    preview_pattern_conflicts,
};
use crate::helpers::{apply_font_fallbacks, humanize_keystroke, with_app_identity};
use crate::states::{
    ExportFormat, KeySource, LogStatus, MigrationCheckpoint, MigrationEvent, MigrationJob, MigrationPhase,
    MigrationState, MigrationThrottle, ZedisGlobalStore, i18n_common, i18n_copy, i18n_migration,
    load_migration_checkpoints,
};
use gpui::{
    App, Bounds, Entity, FocusHandle, Focusable, KeyDownEvent, SharedString, Subscription, Task, TitlebarOptions,
    Window, WindowBounds, WindowOptions, div, prelude::*, px, rems, size,
};
use gpui_kit::TestSupportExt;
use gpui_kit::component::{
    ActiveTheme, Disableable, Root, Selectable, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    radio::RadioGroup,
    scroll::ScrollableElement,
    v_flex,
};
use humansize::{DECIMAL, format_size};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tracing::error;
use zedis_ui::{ZedisDialog, ZedisSelect, ZedisSelectEvent};

mod ops;
mod render;
mod sections;
#[cfg(test)]
mod tests;

use render::phase_label;
use sections::JobLook;

const WINDOW_WIDTH: f32 = 760.0;
const WINDOW_HEIGHT: f32 = 680.0;
const PREVIEW_SAMPLE_LIMIT: usize = 40;
pub(super) const PATTERN_PREVIEW_MAX_KEYS: usize = 500;
pub(super) const VERIFY_MISMATCH_DISPLAY_LIMIT: usize = 15;

/// Selectable Redis key types for pattern-based export / copy.
pub(super) const PATTERN_KEY_TYPES: [(&str, &str); 7] = [
    ("string", "string"),
    ("hash", "hash"),
    ("list", "list"),
    ("set", "set"),
    ("zset", "zset"),
    ("stream", "stream"),
    ("ReJSON-RL", "json"),
];

/// Where an export goes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Destination {
    File,
    /// Another server / db, straight through DUMP / RESTORE.
    Server,
}

/// Whether Export / Copy operates on the pre-loaded key list or streams via `SCAN`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum KeySourceMode {
    #[default]
    LoadedKeys,
    ScanPatterns,
}

impl KeySourceMode {
    pub(super) fn index(self) -> usize {
        match self {
            Self::LoadedKeys => 0,
            Self::ScanPatterns => 1,
        }
    }

    pub(super) fn from_index(index: usize) -> Self {
        if index == 1 {
            Self::ScanPatterns
        } else {
            Self::LoadedKeys
        }
    }
}

/// The newest log lines the progress panel shows.
const LOG_LINES_SHOWN: usize = 200;

/// What kind of job the window was opened for.
#[derive(Clone)]
pub enum MigrationWindowMode {
    Export {
        server_id: SharedString,
        server_name: SharedString,
        db: usize,
        keys: Vec<SharedString>,
        source: ExportSource,
        preset: Option<CopyPreset>,
    },
    Import {
        server_id: SharedString,
        server_name: SharedString,
        db: usize,
    },
}

pub struct ZedisMigrationWindow {
    focus_handle: FocusHandle,
    mode: MigrationWindowMode,
    state: Entity<MigrationState>,
    /// Path the user picked in the save/open dialog. `None` until they choose.
    chosen_path: Option<PathBuf>,
    /// Import / Copy: what to do when the destination already has the key.
    conflict_mode: ConflictMode,
    /// Export only: binary DUMP bundle (re-importable) vs readable JSON/CSV.
    export_format: ExportFormat,
    /// Export / Copy: whether to use the handed-in key list or scan by patterns.
    pub(super) source_mode: KeySourceMode,
    /// Export only: optional key-prefix filter narrowing the handed-in key
    /// list before the job starts. Empty = export everything.
    prefix_input_state: Entity<InputState>,
    /// Pattern mode: comma- or whitespace-separated glob patterns.
    pub(super) patterns_input_state: Entity<InputState>,
    /// Pattern mode: selected Redis key types (empty = all types).
    pub(super) selected_types: Vec<SharedString>,
    /// Export only: a file, or another server / db.
    destination: Destination,
    /// Export to a server: writable configured servers (`!readonly`).
    pub(super) targets: Vec<CopyTargetOption>,
    target_select: Entity<ZedisSelect>,
    target_server_id: Option<SharedString>,
    target_db_input: Entity<InputState>,
    /// Import / Copy: last dry-run result (if any).
    preview: Option<ConflictPreview>,
    preview_running: bool,
    preview_error: Option<SharedString>,
    /// The save / open dialog failed to open. Shown while Status stays Idle.
    pick_error: Option<SharedString>,
    preview_cancel: Arc<AtomicBool>,
    /// Optional throughput rate cap (keys/s).
    throttle: MigrationThrottle,
    /// Copy only: post-copy verification result.
    verify_report: Option<CopyVerificationReport>,
    verify_running: bool,
    verify_error: Option<SharedString>,
    verify_cancel: Arc<AtomicBool>,
    /// Persisted unfinished migration checkpoints loaded from `JobManager`.
    pub(super) unfinished_jobs: Vec<MigrationCheckpoint>,
    /// Patterns of the last pattern-based copy job, enabling live follow mode.
    pub(super) last_copy_patterns: Option<Vec<SharedString>>,
    /// Best-effort live follow state after a pattern copy completes.
    pub(super) following: bool,
    pub(super) follow_synced_count: u64,
    pub(super) follow_last_key: Option<SharedString>,
    pub(super) follow_needs_enable: bool,
    pub(super) follow_disconnected: bool,
    follow_task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl ZedisMigrationWindow {
    pub fn new(mode: MigrationWindowMode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let state = cx.new(|_| MigrationState::new());
        let prefix_input_state = cx.new(|cx| {
            InputState::new(window, cx)
                .clean_on_escape()
                .placeholder(i18n_migration(cx, "prefix_filter_placeholder"))
        });
        let patterns_input_state = cx.new(|cx| {
            InputState::new(window, cx)
                .clean_on_escape()
                .default_value("*")
                .placeholder(i18n_migration(cx, "patterns_placeholder"))
        });
        let targets = load_writable_copy_targets(cx);
        let (source_id, source_db, preset) = match &mode {
            MigrationWindowMode::Export {
                server_id, db, preset, ..
            } => (server_id.clone(), *db, preset.clone()),
            MigrationWindowMode::Import { server_id, db, .. } => (server_id.clone(), *db, None),
        };
        let target_server_id = if let Some(preset) = preset.as_ref() {
            (!is_target_server_readonly(preset.target_id.as_str())).then(|| preset.target_id.clone())
        } else {
            targets
                .iter()
                .find(|t| t.id == source_id)
                .or_else(|| targets.first())
                .map(|t| t.id.clone())
        };
        let target_select = build_copy_target_select(
            "migration-target-select",
            &targets,
            target_server_id.as_ref(),
            targets.is_empty(),
            window,
            cx,
        );
        let is_cluster = get_server(source_id.as_str())
            .ok()
            .and_then(|s| s.server_type)
            .is_some_and(|t| t == SERVER_TYPE_CLUSTER);
        let default_target_db = if target_server_id.as_ref() == Some(&source_id) && !is_cluster {
            if source_db == 0 { 1 } else { 0 }
        } else {
            source_db
        };
        let target_db = preset
            .as_ref()
            .map(|preset| preset.target_db)
            .unwrap_or(default_target_db);
        let target_db_input = cx.new(|cx| InputState::new(window, cx).default_value(target_db.to_string()));
        let destination = if preset.is_some() {
            Destination::Server
        } else {
            Destination::File
        };
        let conflict_mode = preset.as_ref().map(|preset| preset.conflict).unwrap_or_default();
        let unfinished_jobs = load_migration_checkpoints();

        let mut subs = Vec::new();
        subs.push(cx.subscribe(&state, |view, _state, event: &MigrationEvent, cx| {
            if matches!(event, MigrationEvent::PhaseChanged) {
                view.unfinished_jobs = load_migration_checkpoints();
                let is_running = matches!(
                    view.state.read(cx).phase(),
                    MigrationPhase::Running | MigrationPhase::Paused
                );
                let disabled = is_running || view.targets.is_empty();
                view.target_select.update(cx, |select, cx| {
                    if select.is_disabled() != disabled {
                        select.set_disabled(disabled, cx);
                    }
                });
            }
            cx.notify();
        }));
        subs.push(
            cx.subscribe(&target_select, |view, _state, event: &ZedisSelectEvent, cx| {
                let ZedisSelectEvent::Change(index) = event;
                if let Some(target) = view.targets.get(*index) {
                    view.target_server_id = Some(target.id.clone());
                    view.drop_preview();
                    cx.notify();
                }
            }),
        );
        subs.push(
            cx.subscribe_in(&target_db_input, window, |view, _state, event, _window, cx| {
                if let InputEvent::Change = event {
                    view.drop_preview();
                    cx.notify();
                }
            }),
        );
        subs.push(
            cx.subscribe_in(&prefix_input_state, window, |view, _state, event, _window, cx| {
                if let InputEvent::Change = event {
                    view.drop_preview();
                    cx.notify();
                }
            }),
        );
        subs.push(
            cx.subscribe_in(&patterns_input_state, window, |view, _state, event, _window, cx| {
                if let InputEvent::Change = event {
                    view.drop_preview();
                    cx.notify();
                }
            }),
        );
        Self {
            focus_handle,
            mode,
            state,
            chosen_path: None,
            conflict_mode,
            export_format: ExportFormat::Binary,
            source_mode: KeySourceMode::LoadedKeys,
            prefix_input_state,
            patterns_input_state,
            selected_types: Vec::new(),
            destination,
            targets,
            target_select,
            target_server_id,
            target_db_input,
            preview: None,
            preview_running: false,
            preview_error: None,
            pick_error: None,
            preview_cancel: Arc::new(AtomicBool::new(false)),
            throttle: MigrationThrottle::Unlimited,
            verify_report: None,
            verify_running: false,
            verify_error: None,
            verify_cancel: Arc::new(AtomicBool::new(false)),
            unfinished_jobs,
            last_copy_patterns: None,
            following: false,
            follow_synced_count: 0,
            follow_last_key: None,
            follow_needs_enable: false,
            follow_disconnected: false,
            follow_task: None,
            _subs: subs,
        }
    }

    fn title_label(&self, cx: &App) -> SharedString {
        match self.mode {
            MigrationWindowMode::Export { .. } if self.destination == Destination::Server => {
                i18n_migration(cx, "copy_title")
            }
            MigrationWindowMode::Export { .. } => i18n_migration(cx, "export_title"),
            MigrationWindowMode::Import { .. } => i18n_migration(cx, "import_title"),
        }
    }

    fn is_copy(&self) -> bool {
        matches!(self.mode, MigrationWindowMode::Export { .. }) && self.destination == Destination::Server
    }

    fn target_db(&self, cx: &App) -> usize {
        self.target_db_input.read(cx).value().trim().parse().unwrap_or(0)
    }

    /// The picked target is the source itself — a copy would be a no-op
    /// at best and a self-overwrite at worst.
    fn target_is_source(&self, cx: &App) -> bool {
        let MigrationWindowMode::Export { server_id, db, .. } = &self.mode else {
            return false;
        };
        self.target_server_id.as_ref() == Some(server_id) && self.target_db(cx) == *db
    }

    /// "Destination: server / db" for a copy, once a target is picked.
    fn destination_summary(&self, cx: &App) -> Option<SharedString> {
        if !self.is_copy() {
            return None;
        }
        let target_id = self.target_server_id.as_ref()?;
        let name = get_server(target_id)
            .map(|s| s.name)
            .unwrap_or_else(|_| target_id.to_string());
        Some(
            i18n_migration(cx, "destination_summary")
                .replace("{server}", &name)
                .replace("{db}", &self.target_db(cx).to_string())
                .into(),
        )
    }

    pub(super) fn active_key_source(&self, cx: &App) -> KeySource {
        match self.source_mode {
            KeySourceMode::LoadedKeys => KeySource::Keys {
                keys: self
                    .filtered_export_keys(cx)
                    .into_iter()
                    .map(|k| k.to_string())
                    .collect(),
            },
            KeySourceMode::ScanPatterns => {
                let raw = self.patterns_input_state.read(cx).value();
                let patterns = KeySource::parse_patterns_input(raw.as_ref());
                KeySource::Patterns {
                    patterns,
                    types: self.selected_types.iter().map(|t| t.to_string()).collect(),
                }
            }
        }
    }

    pub(super) fn set_source_mode(&mut self, mode: KeySourceMode, cx: &mut Context<Self>) {
        if self.source_mode == mode {
            return;
        }
        self.source_mode = mode;
        self.drop_preview();
        cx.notify();
    }

    pub(super) fn toggle_pattern_type(&mut self, redis_type: &str, cx: &mut Context<Self>) {
        let ty = SharedString::from(redis_type.to_string());
        if let Some(pos) = self.selected_types.iter().position(|t| t == &ty) {
            self.selected_types.remove(pos);
        } else {
            self.selected_types.push(ty);
        }
        self.drop_preview();
        cx.notify();
    }

    pub(super) fn clear_pattern_types(&mut self, cx: &mut Context<Self>) {
        if !self.selected_types.is_empty() {
            self.selected_types.clear();
            self.drop_preview();
            cx.notify();
        }
    }

    /// Gate server-to-server copy against read-only refusal and high-risk
    /// confirmation before launching [`Self::run_copy`].
    fn start_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target_id) = self.target_server_id.clone() else {
            return;
        };
        if self.target_is_source(cx) || window.has_active_dialog(cx) {
            return;
        }
        if let KeySource::Keys { keys } = self.active_key_source(cx)
            && keys.is_empty()
        {
            return;
        }
        let target_db = self.target_db(cx);
        let summary = self.destination_summary(cx);
        let view = cx.entity().downgrade();
        confirm_target_write_if_needed(
            target_id.as_str(),
            target_db,
            summary.as_deref(),
            window,
            cx,
            move |_token, _window, cx| {
                if let Some(view) = view.upgrade() {
                    view.update(cx, |this, cx| this.run_copy(cx));
                }
            },
        );
    }

    /// Execute the server-to-server copy of the active key source.
    fn run_copy(&mut self, cx: &mut Context<Self>) {
        let (server_id, db) = match &self.mode {
            MigrationWindowMode::Export { server_id, db, .. } => (server_id.clone(), *db),
            _ => return,
        };
        let Some(target_id) = self.target_server_id.clone() else {
            return;
        };
        if self.target_is_source(cx) || is_target_server_readonly(target_id.as_str()) {
            return;
        }
        let source = self.active_key_source(cx);
        if let KeySource::Keys { keys } = &source
            && keys.is_empty()
        {
            return;
        }
        self.stop_follow(cx);
        self.last_copy_patterns = match &source {
            KeySource::Patterns { patterns, .. } => Some(patterns.iter().cloned().map(SharedString::from).collect()),
            KeySource::Keys { .. } => None,
        };
        // Cancel any in-flight preview or verification so it doesn't fight the worker.
        self.preview_cancel.store(true, Ordering::Release);
        self.preview_running = false;
        self.verify_cancel.store(true, Ordering::Release);
        self.verify_running = false;
        self.verify_report = None;
        self.verify_error = None;
        let job = MigrationJob::Copy {
            source_id: server_id,
            source_db: db,
            target_id,
            target_db: self.target_db(cx),
            source,
            conflict: self.conflict_mode,
            throttle: self.throttle,
            resume: None,
        };
        self.state.update(cx, |s, cx| s.start(job, cx));
    }

    fn set_destination(&mut self, destination: Destination, window: &mut Window, cx: &mut Context<Self>) {
        if self.destination == destination {
            return;
        }
        self.destination = destination;
        window.set_window_title(&self.title_label(cx));
        self.drop_preview();
        cx.notify();
    }

    fn drop_preview(&mut self) {
        self.preview_cancel.store(true, Ordering::Release);
        self.preview_running = false;
        self.preview = None;
        self.preview_error = None;
        self.verify_cancel.store(true, Ordering::Release);
        self.verify_running = false;
        self.verify_report = None;
        self.verify_error = None;
    }

    fn source_summary(&self, cx: &App) -> SharedString {
        match &self.mode {
            MigrationWindowMode::Export {
                server_name,
                db,
                keys,
                source,
                ..
            } => {
                let template = i18n_migration(cx, "source_summary");
                let mut summary = template
                    .replace("{server}", server_name)
                    .replace("{db}", &db.to_string())
                    .replace("{count}", &keys.len().to_string());
                if *source == ExportSource::Loaded {
                    summary.push_str(" · ");
                    summary.push_str(&i18n_migration(cx, "loaded_subset_note"));
                }
                summary.into()
            }
            MigrationWindowMode::Import { server_name, db, .. } => {
                let template = i18n_migration(cx, "destination_summary");
                template
                    .replace("{server}", server_name)
                    .replace("{db}", &db.to_string())
                    .into()
            }
        }
    }

    fn suggested_filename(&self) -> String {
        let stamp = jiff::Timestamp::now().strftime("%Y%m%d-%H%M%S");
        match &self.mode {
            MigrationWindowMode::Export { server_name, db, .. } => {
                let safe_name: String = server_name
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                format!("zedis-{safe_name}-db{db}-{stamp}.{}", self.export_format.extension())
            }
            MigrationWindowMode::Import { .. } => format!("zedis-{stamp}.zedis-dump"),
        }
    }

    /// The export key list after the prefix filter (export mode only;
    /// empty filter passes everything through).
    fn filtered_export_keys(&self, cx: &App) -> Vec<SharedString> {
        self.export_keys(cx).cloned().collect()
    }

    fn export_keys<'a>(&'a self, cx: &App) -> impl Iterator<Item = &'a SharedString> + use<'a> {
        let keys: &[SharedString] = match &self.mode {
            MigrationWindowMode::Export { keys, .. } => keys,
            _ => &[],
        };
        let prefix = self.prefix_input_state.read(cx).value().trim().to_string();
        keys.iter().filter(move |key| key.starts_with(prefix.as_str()))
    }

    /// The native file dialog did not open. Status stays Idle; the sentence
    /// is what the window shows, and the raw error goes to the log.
    fn note_file_dialog_error(&mut self, detail: &str, cx: &mut Context<Self>) {
        log_file_dialog_failure(detail);
        self.pick_error = Some(file_dialog_failed_message(cx, detail));
        cx.notify();
    }

    fn handle_pick_and_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.mode {
            MigrationWindowMode::Export { .. } if self.destination == Destination::Server => {
                self.start_copy(window, cx);
            }
            MigrationWindowMode::Export { .. } => {
                let suggested = self.suggested_filename();
                let directory = dirs_default_directory();
                let receiver = cx.prompt_for_new_path(&directory, Some(&suggested));
                cx.spawn(async move |this, cx| {
                    let result = receiver.await;
                    let _ = this.update(cx, move |view, cx| match dialog_answer(result) {
                        DialogAnswer::Chosen(path) => {
                            view.pick_error = None;
                            view.chosen_path = Some(path.clone());
                            view.start_with_path(path, cx);
                        }
                        DialogAnswer::Cancelled => view.pick_error = None,
                        DialogAnswer::Failed(detail) => view.note_file_dialog_error(&detail, cx),
                    });
                })
                .detach();
            }
            MigrationWindowMode::Import { .. } => {
                let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: None,
                });
                cx.spawn(async move |this, cx| {
                    let result = receiver.await;
                    let _ = this.update(cx, move |view, cx| match dialog_answer(result) {
                        DialogAnswer::Chosen(paths) => {
                            if let Some(path) = paths.into_iter().next() {
                                view.pick_error = None;
                                view.chosen_path = Some(path);
                                view.preview = None;
                                view.preview_error = None;
                                cx.notify();
                            }
                        }
                        DialogAnswer::Cancelled => view.pick_error = None,
                        DialogAnswer::Failed(detail) => view.note_file_dialog_error(&detail, cx),
                    });
                })
                .detach();
            }
        }
    }

    fn start_with_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let throttle = self.throttle;
        let source = self.active_key_source(cx);
        let job = match &self.mode {
            MigrationWindowMode::Export { server_id, db, .. } => MigrationJob::Export {
                server_id: server_id.clone(),
                db: *db,
                source,
                output_path: path,
                format: self.export_format,
                throttle,
                resume: None,
            },
            MigrationWindowMode::Import { server_id, db, .. } => MigrationJob::Import {
                server_id: server_id.clone(),
                db: *db,
                input_path: path,
                conflict: self.conflict_mode,
                throttle,
            },
        };
        self.state.update(cx, |s, cx| s.start(job, cx));
    }

    fn handle_start_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.chosen_path.clone() else {
            return;
        };
        let MigrationWindowMode::Import { server_id, db, .. } = &self.mode else {
            return;
        };
        if window.has_active_dialog(cx) {
            return;
        }
        let server_id = server_id.to_string();
        let db = *db;
        let path_display = path.display().to_string();
        let view = cx.entity().downgrade();
        confirm_target_write_if_needed(
            &server_id,
            db,
            Some(path_display.as_str()),
            window,
            cx,
            move |_token, _window, cx| {
                if let Some(view) = view.upgrade() {
                    let path = path.clone();
                    view.update(cx, |this, cx| {
                        this.preview_cancel.store(true, Ordering::Release);
                        this.preview_running = false;
                        this.start_with_path(path, cx);
                    });
                }
            },
        );
    }

    fn handle_preview(&mut self, cx: &mut Context<Self>) {
        if self.is_copy() {
            self.preview_copy(cx);
            return;
        }
        let MigrationWindowMode::Import { server_id, db, .. } = &self.mode else {
            return;
        };
        let Some(path) = self.chosen_path.clone() else {
            return;
        };
        if self.preview_running {
            return;
        }
        let server_id = server_id.to_string();
        let db = *db;
        self.preview_cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.preview_cancel.clone();
        self.preview_running = true;
        self.preview_error = None;
        self.preview = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    preview_import_conflicts(&server_id, db, path, PREVIEW_SAMPLE_LIMIT, &cancel).await
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.preview_running = false;
                match result {
                    Ok(preview) => {
                        view.preview = Some(preview);
                        view.preview_error = None;
                    }
                    Err(e) => {
                        error!(error = %e, "import conflict preview failed");
                        view.preview = None;
                        view.preview_error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_conflict_mode(&mut self, mode: ConflictMode, cx: &mut Context<Self>) {
        if self.conflict_mode == mode {
            return;
        }
        self.conflict_mode = mode;
        cx.notify();
    }

    fn handle_cancel(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| s.cancel(cx));
    }

    fn handle_toggle_pause(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| s.toggle_pause(cx));
    }

    fn has_active_work(&self, cx: &App) -> bool {
        let is_running = matches!(
            self.state.read(cx).phase(),
            MigrationPhase::Running | MigrationPhase::Paused
        );
        is_running || self.preview_running || self.verify_running || self.following
    }

    fn cancel_active_work(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.state.read(cx).phase(),
            MigrationPhase::Running | MigrationPhase::Paused
        ) {
            self.handle_cancel(cx);
        }
        if self.preview_running {
            self.preview_cancel.store(true, Ordering::Release);
            self.preview_running = false;
        }
        if self.verify_running {
            self.verify_cancel.store(true, Ordering::Release);
            self.verify_running = false;
        }
        if self.following {
            self.stop_follow(cx);
        }
    }

    pub(super) fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_active_work(cx) {
            window.remove_window();
            return;
        }
        if window.has_active_dialog(cx) {
            return;
        }
        let view = cx.entity().downgrade();
        ZedisDialog::new_alert(
            i18n_migration(cx, "close_running_title"),
            i18n_migration(cx, "close_running_body"),
        )
        .danger()
        .ok_text(i18n_migration(cx, "close_running_confirm"))
        .cancel_text(i18n_common(cx, "cancel"))
        .ok_shortcut(humanize_keystroke("secondary-enter"))
        .on_ok(move |_, window, cx| {
            if let Some(view) = view.upgrade() {
                view.update(cx, |this, cx| this.cancel_active_work(cx));
            }
            window.close_dialog(cx);
            window.remove_window();
            false
        })
        .open(window, cx);
    }

    fn handle_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request_close(window, cx);
    }

    fn handle_reveal(&self, cx: &mut App) {
        if let Some(path) = &self.chosen_path {
            cx.reveal_path(path);
        }
    }
}

fn open_migration_window(mode: MigrationWindowMode, title: SharedString, cx: &mut App) {
    let window_size = size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT));
    let options = with_app_identity(WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, window_size, cx))),
        titlebar: Some(TitlebarOptions {
            title: Some(title),
            ..Default::default()
        }),
        is_resizable: true,
        focus: true,
        ..Default::default()
    });
    cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| ZedisMigrationWindow::new(mode.clone(), window, cx));
        cx.new(|cx| apply_font_fallbacks(Root::new(view, window, cx)))
    })
    .detach_and_log_err(cx);
}

/// Opens an export window for the given selection. Each call creates a fresh window
/// — no de-duplication, since each invocation captures different selected keys.
pub fn open_migration_export_window(
    server_id: SharedString,
    server_name: SharedString,
    db: usize,
    keys: Vec<SharedString>,
    source: ExportSource,
    cx: &mut App,
) {
    let title = i18n_migration(cx, "export_title");
    open_migration_window(
        MigrationWindowMode::Export {
            server_id,
            server_name,
            db,
            keys,
            source,
            preset: None,
        },
        title,
        cx,
    );
}

/// Opens the export window already set to copy `keys` to `preset`'s
/// server / db — for a caller that knows the target, like the compare
/// window handing over what the target lacks.
pub fn open_migration_copy_window(
    server_id: SharedString,
    server_name: SharedString,
    db: usize,
    keys: Vec<SharedString>,
    preset: CopyPreset,
    cx: &mut App,
) {
    let title = i18n_migration(cx, "copy_title");
    open_migration_window(
        MigrationWindowMode::Export {
            server_id,
            server_name,
            db,
            keys,
            source: ExportSource::Selection,
            preset: Some(preset),
        },
        title,
        cx,
    );
}

/// Opens an import window targeting the given server / db.
pub fn open_migration_import_window(server_id: SharedString, server_name: SharedString, db: usize, cx: &mut App) {
    let title = i18n_migration(cx, "import_title");
    open_migration_window(
        MigrationWindowMode::Import {
            server_id,
            server_name,
            db,
        },
        title,
        cx,
    );
}
