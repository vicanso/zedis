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

//! A page's key export and server-to-server copy: the keys' values read
//! through the bridge and either written into one binary `.zedis-dump`, JSON,
//! CSV, or `.redis` command document in the tab and downloaded, or copied
//! straight to another server / db via `DUMP` and `RESTORE` (with type-aware
//! re-creation when the target does not read the source's RDB payload version).
//!
//! The desktop exports through the migration window (`migration_window.rs`).
//! What the file destination downloads here is the same `.zedis-dump` archive
//! or `ReadableDocument` the desktop writes, held in memory, so it stops at
//! [`MAX_EXPORT_BYTES`] rather than at whatever the tab can take.

use super::export::{
    CopyPreset, CopyTargetOption, ExportSource, build_copy_target_select, confirm_target_write_if_needed,
    export_filename_with, export_to_file_global, is_target_server_readonly, load_writable_copy_targets, open_file,
};
use crate::connection::{
    ConflictMode, ConflictPreview, DumpHeader, ImportFormat, ReadableEntry, ServerDb, get_server,
    parse_readable_entries, preview_dump_bytes_conflicts, preview_key_conflicts, server_summary, sniff_import_format,
};
use crate::error::Error;
use crate::helpers::channel::{self, recv_coalesced};
use crate::helpers::{PickFailure, PickedFile};
use crate::states::i18n_copy;
use crate::states::transfer::{
    BinaryExportSpec, BinaryImportSpec, CopyTransferSpec, KeySource, MemoryBinarySink, MemoryBinarySource,
    MemoryReadableSink, MigrationProgress, MigrationResumeCursor, MigrationThrottle, NoopCheckpoint,
    ReadableExportFormat, ReadableExportSpec, TransferBatchUpdate, TransferControl, run_binary_export_transfer,
    run_binary_import_transfer, run_copy_transfer, run_readable_export_transfer,
};
use crate::states::{ExecutorTimer, PaceDecision, PacedNotifier, ZedisGlobalStore, i18n_common, i18n_migration};
use gpui::{AnyElement, App, Entity, SharedString, Subscription, Task, Window, prelude::*, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    dialog::DialogFooter,
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    progress::Progress,
    radio::RadioGroup,
    scroll::ScrollableElement,
    v_flex,
};
use humansize::{DECIMAL, format_size};
use rust_i18n::t;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use zedis_ui::{ZedisDialog, ZedisSelect, ZedisSelectEvent};

mod import;
mod render;

pub(crate) use import::open_key_import_dialog;

/// The most a download is built up to: the tab holds it whole, and twice
/// over while the browser takes it.
const MAX_EXPORT_BYTES: usize = 64_000_000;
/// Maximum sample conflicting keys shown in the dry-run preview.
const PREVIEW_SAMPLE_LIMIT: usize = 40;

/// Where the keys go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Destination {
    File,
    Server,
}

/// What a page exports to when downloading a file: binary `.zedis-dump` or the
/// readable forms.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Binary,
    Json,
    Csv,
    CommandScript,
}

impl Format {
    fn extension(self) -> &'static str {
        match self {
            Format::Binary => "zedis-dump",
            Format::Json => "json",
            Format::Csv => "csv",
            Format::CommandScript => "redis",
        }
    }

    fn readable(self) -> Option<ReadableExportFormat> {
        match self {
            Format::Binary => None,
            Format::Json => Some(ReadableExportFormat::Json),
            Format::Csv => Some(ReadableExportFormat::Csv),
            Format::CommandScript => Some(ReadableExportFormat::CommandScript),
        }
    }
}

enum Phase {
    Idle,
    RunningFile {
        format: Format,
        done: usize,
        total: usize,
    },
    FinishedFile {
        exported: usize,
        bytes: usize,
        /// The document reached [`MAX_EXPORT_BYTES`] before the last key.
        stopped_early: bool,
    },
    RunningCopy {
        done: usize,
        total: usize,
        written: u64,
        skipped: u64,
        failed: u64,
        bytes: u64,
    },
    FinishedCopy {
        written: u64,
        skipped: u64,
        failed: u64,
        bytes: u64,
        cancelled: bool,
    },
    Failed(SharedString),
}

pub struct ZedisKeyExport {
    server_id: SharedString,
    server_name: SharedString,
    db: usize,
    keys: Vec<SharedString>,
    source: ExportSource,
    destination: Destination,
    prefix_input_state: Entity<InputState>,
    targets: Vec<CopyTargetOption>,
    target_select: Entity<ZedisSelect>,
    target_server_id: Option<SharedString>,
    target_db_input: Entity<InputState>,
    conflict_mode: ConflictMode,
    preview: Option<ConflictPreview>,
    preview_running: bool,
    preview_error: Option<SharedString>,
    cancel: Arc<AtomicBool>,
    phase: Phase,
    pacer: PacedNotifier,
    _progress_task: Option<Task<()>>,
    /// The export or copy under way; dropped with the dialog, which stops it.
    _task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

struct KeyExportOptions {
    server_id: SharedString,
    server_name: SharedString,
    db: usize,
    keys: Vec<SharedString>,
    source: ExportSource,
    preset: Option<CopyPreset>,
}

impl ZedisKeyExport {
    fn new(options: KeyExportOptions, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let KeyExportOptions {
            server_id,
            server_name,
            db,
            keys,
            source,
            preset,
        } = options;
        let prefix_input_state = cx.new(|cx| {
            InputState::new(window, cx)
                .clean_on_escape()
                .placeholder(i18n_migration(cx, "prefix_filter_placeholder"))
        });
        let targets = load_writable_copy_targets(cx);
        let target_server_id = if let Some(preset) = preset.as_ref() {
            (!is_target_server_readonly(preset.target_id.as_str())).then(|| preset.target_id.clone())
        } else {
            targets
                .iter()
                .find(|t| t.id != server_id)
                .or_else(|| targets.first())
                .map(|t| t.id.clone())
        };
        let target_select = build_copy_target_select(
            "key-export-target-select",
            &targets,
            target_server_id.as_ref(),
            targets.is_empty(),
            window,
            cx,
        );
        let target_db = preset.as_ref().map(|preset| preset.target_db).unwrap_or(db);
        let target_db_input = cx.new(|cx| InputState::new(window, cx).default_value(target_db.to_string()));
        let destination = if preset.is_some() {
            Destination::Server
        } else {
            Destination::File
        };
        let conflict_mode = preset.as_ref().map(|preset| preset.conflict).unwrap_or_default();

        let mut subs = Vec::new();
        subs.push(
            cx.subscribe(&target_select, |view, _state, event: &ZedisSelectEvent, cx| {
                if view.is_running() {
                    return;
                }
                let ZedisSelectEvent::Change(index) = event;
                if let Some(target) = view.targets.get(*index) {
                    view.target_server_id = Some(target.id.clone());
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
            cx.subscribe_in(&target_db_input, window, |view, _state, event, _window, cx| {
                if let InputEvent::Change = event {
                    view.drop_preview();
                    cx.notify();
                }
            }),
        );

        Self {
            server_id,
            server_name,
            db,
            keys,
            source,
            destination,
            prefix_input_state,
            targets,
            target_select,
            target_server_id,
            target_db_input,
            conflict_mode,
            preview: None,
            preview_running: false,
            preview_error: None,
            cancel: Arc::new(AtomicBool::new(false)),
            phase: Phase::Idle,
            pacer: PacedNotifier::default(),
            _progress_task: None,
            _task: None,
            _subs: subs,
        }
    }

    fn is_running(&self) -> bool {
        matches!(self.phase, Phase::RunningFile { .. } | Phase::RunningCopy { .. })
    }

    fn target_db(&self, cx: &App) -> usize {
        self.target_db_input.read(cx).value().trim().parse().unwrap_or(0)
    }

    fn target_is_source(&self, cx: &App) -> bool {
        self.target_server_id.as_ref() == Some(&self.server_id) && self.target_db(cx) == self.db
    }

    fn export_keys<'a>(&'a self, cx: &App) -> impl Iterator<Item = &'a SharedString> + use<'a> {
        let prefix = self.prefix_input_state.read(cx).value().trim().to_string();
        self.keys.iter().filter(move |key| key.starts_with(prefix.as_str()))
    }

    fn filtered_keys(&self, cx: &App) -> Vec<String> {
        self.export_keys(cx).map(ToString::to_string).collect()
    }

    fn drop_preview(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.preview_running = false;
        self.preview = None;
        self.preview_error = None;
    }

    fn set_destination(&mut self, destination: Destination, cx: &mut Context<Self>) {
        if self.destination == destination || self.is_running() {
            return;
        }
        self.destination = destination;
        self.drop_preview();
        self.phase = Phase::Idle;
        cx.notify();
    }

    fn on_paced_notify(&mut self, cx: &mut Context<Self>) {
        self.pacer.flush_now();
        cx.notify();
    }

    fn start_file_export(&mut self, format: Format, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        let keys = self.filtered_keys(cx);
        if keys.is_empty() {
            return;
        }
        self.drop_preview();
        self._progress_task = None;
        self.pacer.reset();
        let total = keys.len();
        let at = ServerDb::new(self.server_id.as_str(), self.db);
        let server_name = self.server_name.to_string();
        let file_name = export_filename_with(&format!("{}-db{}", self.server_name, self.db), format.extension());
        let success = i18n_migration(cx, "export_title");
        let failure = i18n_migration(cx, "phase_failed");
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.phase = Phase::RunningFile { format, done: 0, total };
        cx.notify();

        let (tx, rx) = channel::unbounded::<TransferBatchUpdate>();
        self._progress_task = Some(cx.spawn(async move |this, cx| {
            let mut updates = Vec::new();
            let mut done = 0usize;
            while recv_coalesced(&rx, &mut updates).await {
                for update in &updates {
                    done += update.chunks_processed;
                }
                if this
                    .update(cx, |view, cx| {
                        view.phase = Phase::RunningFile { format, done, total };
                        if matches!(view.pacer.tick(cx, Self::on_paced_notify), PaceDecision::NotifyNow) {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));

        let timer = ExecutorTimer(cx.background_executor().clone());
        let bg_task = cx.background_spawn(async move {
            let result = run_file_export_bytes(format, at, server_name, keys, cancel, &timer, &tx).await;
            drop(tx);
            result
        });

        self._task = Some(cx.spawn(async move |this, cx| {
            let result = bg_task.await;
            if let Ok(Some(progress_task)) = this.update(cx, |view, _| view._progress_task.take()) {
                progress_task.await;
            }
            let _ = this.update(cx, |view, cx| {
                view.pacer.flush_now();
                match result {
                    Ok(output) => {
                        let bytes = output.bytes.len();
                        export_to_file_global(cx, output.bytes, &file_name, success, failure);
                        view.phase = Phase::FinishedFile {
                            exported: output.exported,
                            bytes,
                            stopped_early: output.stopped_early,
                        };
                    }
                    Err(e) => {
                        view.phase = Phase::Failed(e.to_string().into());
                    }
                }
                let disabled = view.targets.is_empty();
                view.target_select
                    .update(cx, |select, cx| select.set_disabled(disabled, cx));
                cx.notify();
            });
        }));
    }

    fn preview_copy(&mut self, cx: &mut Context<Self>) {
        let Some(target_id) = self.target_server_id.clone() else {
            return;
        };
        if self.is_running() || self.preview_running || self.target_is_source(cx) {
            return;
        }
        let keys = self.filtered_keys(cx);
        if keys.is_empty() {
            return;
        }
        let target_id = target_id.to_string();
        let target_db = self.target_db(cx);
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let superseded = cancel.clone();
        self.preview_running = true;
        self.preview_error = None;
        self.preview = None;
        cx.notify();

        self._task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    preview_key_conflicts(&target_id, target_db, &keys, PREVIEW_SAMPLE_LIMIT, &cancel).await
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if superseded.load(Ordering::Acquire) && !result.as_ref().is_ok_and(|p| p.cancelled) {
                    return;
                }
                view.preview_running = false;
                match result {
                    Ok(preview) => {
                        view.preview = Some(preview);
                        view.preview_error = None;
                    }
                    Err(e) => {
                        view.preview = None;
                        view.preview_error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        }));
    }

    fn start_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target_id) = self.target_server_id.clone() else {
            return;
        };
        if self.is_running() || self.target_is_source(cx) || window.has_active_dialog(cx) {
            return;
        }
        if self.filtered_keys(cx).is_empty() {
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
            move |token, _window, cx| {
                if let Some(view) = view.upgrade() {
                    let token = token.clone();
                    view.update(cx, |this, cx| this.run_copy(token, cx));
                }
            },
        );
    }

    fn run_copy(&mut self, confirm_token: Option<String>, cx: &mut Context<Self>) {
        let Some(target_id) = self.target_server_id.clone() else {
            return;
        };
        if self.is_running() || self.target_is_source(cx) || is_target_server_readonly(target_id.as_str()) {
            return;
        }
        let keys = self.filtered_keys(cx);
        if keys.is_empty() {
            return;
        }
        self.drop_preview();
        self._progress_task = None;
        self.pacer.reset();
        self.target_select
            .update(cx, |select, cx| select.set_disabled(true, cx));
        let total = keys.len();
        let src = ServerDb::new(self.server_id.as_str(), self.db);
        let mut dst = ServerDb::new(target_id.as_str(), self.target_db(cx));
        if let Some(token) = confirm_token {
            dst = dst.confirmed(token);
        }
        let conflict = self.conflict_mode;
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        self.phase = Phase::RunningCopy {
            done: 0,
            total,
            written: 0,
            skipped: 0,
            failed: 0,
            bytes: 0,
        };
        cx.notify();

        let (tx, rx) = channel::unbounded::<TransferBatchUpdate>();
        self._progress_task = Some(cx.spawn(async move |this, cx| {
            let mut updates = Vec::new();
            let mut done = 0usize;
            let mut progress = MigrationProgress::default();
            while recv_coalesced(&rx, &mut updates).await {
                for update in &updates {
                    done += update.chunks_processed;
                    progress.apply_batch(update);
                }
                if this
                    .update(cx, |view, cx| {
                        view.phase = Phase::RunningCopy {
                            done,
                            total,
                            written: progress.keys_done,
                            skipped: progress.keys_skipped,
                            failed: progress.keys_failed,
                            bytes: progress.bytes_done,
                        };
                        if matches!(view.pacer.tick(cx, Self::on_paced_notify), PaceDecision::NotifyNow) {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));

        let timer = ExecutorTimer(cx.background_executor().clone());
        let bg_task = cx.background_spawn(async move {
            let mut cp = NoopCheckpoint;
            let result = run_copy_transfer(
                CopyTransferSpec {
                    source: src,
                    target: dst,
                    key_source: KeySource::keys(keys),
                    initial_cursor: MigrationResumeCursor::default(),
                    conflict,
                },
                TransferControl {
                    throttle: MigrationThrottle::Unlimited,
                    paused: Arc::new(AtomicBool::new(false)),
                    cancel,
                },
                &timer,
                &mut cp,
                Some(&tx),
            )
            .await;
            drop(tx);
            result
        });

        self._task = Some(cx.spawn(async move |this, cx| {
            let result = bg_task.await;
            if let Ok(Some(progress_task)) = this.update(cx, |view, _| view._progress_task.take()) {
                progress_task.await;
            }
            let _ = this.update(cx, |view, cx| {
                view.pacer.flush_now();
                match result {
                    Ok(outcome) => {
                        view.phase = Phase::FinishedCopy {
                            written: outcome.progress.keys_done,
                            skipped: outcome.progress.keys_skipped,
                            failed: outcome.progress.keys_failed,
                            bytes: outcome.progress.bytes_done,
                            cancelled: outcome.cancelled,
                        };
                    }
                    Err(e) => {
                        view.phase = Phase::Failed(e.to_string().into());
                    }
                }
                let disabled = view.targets.is_empty();
                view.target_select
                    .update(cx, |select, cx| select.set_disabled(disabled, cx));
                cx.notify();
            });
        }));
    }

    /// "Source: server / db / N keys", and whether that is the database or
    /// what the tree has scanned so far.
    fn summary(&self, cx: &App) -> SharedString {
        let mut summary = i18n_migration(cx, "source_summary")
            .replace("{server}", &self.server_name)
            .replace("{db}", &self.db.to_string())
            .replace("{count}", &self.keys.len().to_string());
        if self.source == ExportSource::Loaded {
            summary.push_str(" · ");
            summary.push_str(&i18n_migration(cx, "loaded_subset_note"));
        }
        summary.into()
    }

    fn destination_summary(&self, cx: &App) -> Option<SharedString> {
        if self.destination != Destination::Server {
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

    fn preview_summary(&self, cx: &App) -> SharedString {
        if self.preview_running {
            i18n_migration(cx, "preview_copy_running")
        } else if let Some(err) = &self.preview_error {
            format!("{}: {err}", i18n_migration(cx, "preview_failed")).into()
        } else if let Some(p) = &self.preview {
            if p.cancelled {
                i18n_migration(cx, "preview_cancelled")
            } else {
                i18n_migration(cx, "preview_copy_summary")
                    .replace("{total}", &p.total.to_string())
                    .replace("{conflicts}", &p.conflicting.to_string())
                    .replace("{free}", &p.free.to_string())
                    .into()
            }
        } else {
            i18n_migration(cx, "preview_copy_idle")
        }
    }

    fn preview_sample(&self) -> Vec<SharedString> {
        self.preview
            .as_ref()
            .map(|p| p.sample_keys.iter().map(|k| SharedString::from(k.clone())).collect())
            .unwrap_or_default()
    }

    fn export_button(&self, format: Format, filtered_count: usize, cx: &mut Context<Self>) -> Button {
        let (id, label) = match format {
            Format::Binary => ("key-export-binary", i18n_migration(cx, "format_binary")),
            Format::Json => ("key-export-json", i18n_common(cx, "export_json")),
            Format::Csv => ("key-export-csv", i18n_common(cx, "export_csv")),
            Format::CommandScript => ("key-export-redis", i18n_migration(cx, "format_redis_commands")),
        };
        let running_this = matches!(self.phase, Phase::RunningFile { format: running, .. } if running == format);
        Button::new(id)
            .small()
            .outline()
            // The spinner takes the icon's place; without one, loading shows
            // nothing at all.
            .icon(Icon::new(IconName::Download))
            .label(label)
            .loading(running_this)
            .disabled(self.is_running() || filtered_count == 0)
            .on_click(cx.listener(move |this, _, _window, cx| this.start_file_export(format, cx)))
    }
}

struct FileExportOutput {
    exported: usize,
    bytes: Vec<u8>,
    stopped_early: bool,
}

async fn run_file_export_bytes(
    format: Format,
    at: ServerDb,
    server_name: String,
    keys: Vec<String>,
    cancel: Arc<AtomicBool>,
    timer: &ExecutorTimer,
    tx: &channel::Sender<TransferBatchUpdate>,
) -> Result<FileExportOutput, Error> {
    let mut cp = NoopCheckpoint;
    let ctl = TransferControl {
        throttle: MigrationThrottle::Unlimited,
        paused: Arc::new(AtomicBool::new(false)),
        cancel,
    };
    if let Some(readable_format) = format.readable() {
        let sink = MemoryReadableSink::new(readable_format, MAX_EXPORT_BYTES);
        let (_outcome, output) = run_readable_export_transfer(
            ReadableExportSpec {
                source: at,
                key_source: KeySource::keys(keys),
                initial_cursor: MigrationResumeCursor::default(),
                sink,
            },
            ctl,
            timer,
            &mut cp,
            Some(tx),
        )
        .await?;
        Ok(FileExportOutput {
            exported: output.exported,
            bytes: output.text.into_bytes(),
            stopped_early: output.stopped_early,
        })
    } else {
        let redis_version = server_summary(&at).await.map(|s| s.version).unwrap_or_default();
        let header = DumpHeader {
            format_version: 1,
            source_server_name: server_name,
            source_redis_version: redis_version,
            source_db: at.db() as u32,
            key_count: keys.len() as u64,
            created_at_ms: jiff::Timestamp::now().as_millisecond(),
        };
        let sink = MemoryBinarySink::new(&header, MAX_EXPORT_BYTES)?;
        let (_outcome, output) = run_binary_export_transfer(
            BinaryExportSpec {
                source: at,
                key_source: KeySource::keys(keys),
                initial_cursor: MigrationResumeCursor::default(),
                sink,
            },
            ctl,
            timer,
            &mut cp,
            Some(tx),
        )
        .await?;
        Ok(FileExportOutput {
            exported: output.exported,
            bytes: output.bytes,
            stopped_early: output.stopped_early,
        })
    }
}

fn sample_block(sample_lines: Vec<SharedString>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let long = sample_lines.len() > 5;
    let block = v_flex()
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius)
        .px_2()
        .py_1()
        .children(sample_lines.into_iter().enumerate().map(|(ix, k)| {
            Label::new(k)
                .id(("export-sample", ix))
                .text_xs()
                .text_color(theme.danger_foreground)
        }));
    if long {
        block.h(px(100.)).overflow_y_scrollbar().into_any_element()
    } else {
        block.into_any_element()
    }
}

fn dialog_close_footer(id: &'static str, close_label: SharedString) -> impl Fn() -> AnyElement + 'static {
    move || {
        DialogFooter::new()
            .child(
                Button::new(id)
                    .outline()
                    .label(close_label.clone())
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
            .into_any_element()
    }
}

/// Open the export over the page. Closing it stops an export under way.
pub(crate) fn open_key_export_dialog(
    server_id: SharedString,
    server_name: SharedString,
    db: usize,
    keys: Vec<SharedString>,
    source: ExportSource,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| {
        ZedisKeyExport::new(
            KeyExportOptions {
                server_id,
                server_name,
                db,
                keys,
                source,
                preset: None,
            },
            window,
            cx,
        )
    });
    ZedisDialog::new(i18n_migration(cx, "export_title"))
        .w(px(580.))
        .footer_child(dialog_close_footer("key-export-close", i18n_common(cx, "close")))
        .child(move || view.clone())
        .open(window, cx);
}

/// Open the export dialog already set to copy `keys` to `preset`'s server / db.
pub(crate) fn open_key_copy_dialog(
    server_id: SharedString,
    server_name: SharedString,
    db: usize,
    keys: Vec<SharedString>,
    preset: CopyPreset,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| {
        ZedisKeyExport::new(
            KeyExportOptions {
                server_id,
                server_name,
                db,
                keys,
                source: ExportSource::Selection,
                preset: Some(preset),
            },
            window,
            cx,
        )
    });
    ZedisDialog::new(i18n_migration(cx, "copy_title"))
        .w(px(580.))
        .footer_child(dialog_close_footer("key-copy-close", i18n_common(cx, "close")))
        .child(move || view.clone())
        .open(window, cx);
}

#[cfg(test)]
mod tests {
    use super::import::{ImportPhase, LoadedImportFile, ZedisKeyImport, parse_picked_import};
    use super::*;
    use crate::connection::{
        DumpEntry, DumpWriter, ReadableValue, RedisServer, ScriptedRespCarrier, TypeHint, get_servers,
        register_test_server, resp_bulk, set_servers_cache,
    };
    use crate::test_support::{hold_the_server_list, init_ui};
    use gpui::{AnyWindowHandle, AppContext, Background, Render, Role, TestAppContext, div, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::{TestQueryExt, TestWindowExt};

    struct Host;

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    struct RestoreServers(Vec<RedisServer>);

    impl Drop for RestoreServers {
        fn drop(&mut self) {
            set_servers_cache(std::mem::take(&mut self.0));
        }
    }

    fn setup_servers() -> RestoreServers {
        let prev = get_servers().unwrap_or_default();
        let server = |id: &str| RedisServer {
            id: id.into(),
            name: id.into(),
            host: "127.0.0.1".into(),
            port: 0,
            ..Default::default()
        };
        set_servers_cache(vec![server("kexp-a"), server("kexp-b")]);
        RestoreServers(prev)
    }

    fn open_host_window(cx: &mut TestAppContext) -> AnyWindowHandle {
        cx.open_window(size(px(900.), px(720.)), |window, cx| {
            let host = cx.new(|_| Host);
            Root::new(host, window, cx)
        })
        .into()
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

    fn primary_button_counts(window: &Window, cx: &App) -> (usize, usize) {
        let enabled_bg: Background = cx.theme().tokens.button_primary.into();
        let disabled_bg: Background = enabled_bg.opacity(0.5);
        let buttons = window.find_all_by_role(Role::Button);
        let quads = window.painted_quads();
        let scale = window.scale_factor();
        let mut enabled = 0usize;
        let mut disabled = 0usize;
        for btn in buttons {
            let bounds = btn.bounds().scale(scale);
            if quads.iter().any(|q| q.bounds == bounds && q.background == enabled_bg) {
                enabled += 1;
            } else if quads.iter().any(|q| q.bounds == bounds && q.background == disabled_bg) {
                disabled += 1;
            }
        }
        (enabled, disabled)
    }

    #[gpui::test]
    fn key_export_copy_and_import_dialogs_render_at_most_one_primary_cta(cx: &mut TestAppContext) {
        init_ui(cx);
        let _lock = hold_the_server_list();
        let _restore = setup_servers();
        let handle = open_host_window(cx);
        cx.run_until_parked();

        // 1. open_key_export_dialog starts in File mode (0 primary CTAs; Close is outline),
        //    then switching to Server/Copy mode activates one enabled primary CTA.
        frame(cx, handle, |window, cx| {
            open_key_export_dialog(
                "kexp-a".into(),
                "Server A".into(),
                0,
                vec!["user:1".into()],
                ExportSource::Selection,
                window,
                cx,
            );
        });
        frame(cx, handle, |window, cx| {
            assert!(window.has_active_dialog(cx));
            assert!(window.try_find("zedis-dialog-ok").is_none());
            assert!(window.try_find("key-export-close").is_some());
            assert!(window.find("key-export-binary").visible());
            assert!(window.find("key-export-json").visible());
            assert!(window.find("key-export-csv").visible());
            assert!(window.find("key-export-redis").visible());
            assert_eq!(primary_button_counts(window, cx), (0, 0));

            window
                .within("key-export-destination")
                .click(i18n_migration(cx, "destination_server"), cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(window.try_find("zedis-dialog-ok").is_none());
            assert_eq!(window.find("key-export-start-copy").disabled(), None);
            assert_eq!(primary_button_counts(window, cx), (1, 0));
            window.click("key-export-close", cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(!window.has_active_dialog(cx));
        });

        // 2. open_key_copy_dialog starts directly in Server/Copy mode with one enabled primary CTA.
        frame(cx, handle, |window, cx| {
            open_key_copy_dialog(
                "kexp-a".into(),
                "Server A".into(),
                0,
                vec!["user:1".into()],
                CopyPreset {
                    target_id: "kexp-b".into(),
                    target_db: 1,
                    conflict: ConflictMode::Skip,
                },
                window,
                cx,
            );
        });
        frame(cx, handle, |window, cx| {
            assert!(window.has_active_dialog(cx));
            assert!(window.try_find("zedis-dialog-ok").is_none());
            assert!(window.try_find("key-copy-close").is_some());
            assert_eq!(window.find("key-export-start-copy").disabled(), None);
            assert_eq!(primary_button_counts(window, cx), (1, 0));
            window.click("key-copy-close", cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(!window.has_active_dialog(cx));
        });

        // 3. open_key_import_dialog without a chosen file keeps key-import-start disabled
        //    and renders no zedis-dialog-ok button.
        frame(cx, handle, |window, cx| {
            open_key_import_dialog("kexp-a".into(), "Server A".into(), 0, window, cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(window.has_active_dialog(cx));
            assert!(window.try_find("zedis-dialog-ok").is_none());
            assert!(window.try_find("key-import-close").is_some());
            assert_eq!(window.find("key-import-start").disabled(), Some(true));
            assert_eq!(primary_button_counts(window, cx), (0, 1));
            window.click("key-import-close", cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(!window.has_active_dialog(cx));
        });

        // 4. Import dialog with a loaded file enables key-import-start as the sole primary CTA.
        frame(cx, handle, |window, cx| {
            let view = cx.new(|_| {
                let mut import = ZedisKeyImport::new("kexp-a".into(), "Server A".into(), 0);
                import.chosen_file = Some(LoadedImportFile::readable(
                    "keys.json",
                    vec![ReadableEntry {
                        key: "user:1".to_string(),
                        key_type: "string".to_string(),
                        pttl_ms: -1,
                        value: Some(ReadableValue::Text("v1".to_string())),
                        truncated: false,
                    }],
                ));
                import
            });
            ZedisDialog::new(i18n_migration(cx, "import_title"))
                .w(px(580.))
                .footer_child(dialog_close_footer("key-import-close", i18n_common(cx, "close")))
                .child(move || view.clone())
                .open(window, cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(window.has_active_dialog(cx));
            assert!(window.try_find("zedis-dialog-ok").is_none());
            assert_eq!(window.find("key-import-start").disabled(), None);
            assert_eq!(primary_button_counts(window, cx), (1, 0));
            window.click("key-import-close", cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(!window.has_active_dialog(cx));
        });
    }

    #[gpui::test]
    fn web_key_export_copy_and_import_run_through_shared_transfer_runner(cx: &mut TestAppContext) {
        init_ui(cx);
        let src_carrier = ScriptedRespCarrier::standalone("8.0.0");
        let dst_carrier = ScriptedRespCarrier::standalone("8.0.0");
        let src_guard = register_test_server(RedisServer::default(), src_carrier.clone());
        let dst_guard = register_test_server(RedisServer::default(), dst_carrier.clone());

        src_carrier.on_command(&["TYPE", "user:1"], b"+string\r\n");
        src_carrier.on_command(&["PTTL", "user:1"], b":-1\r\n");
        src_carrier.on_command(&["GET", "user:1"], resp_bulk(b"alice"));
        src_carrier.on_command(&["DUMP", "user:1"], resp_bulk(b"dump-alice"));
        dst_carrier.on_command(&["RESTORE", "user:1"], b"+OK\r\n");

        let _lock = hold_the_server_list();
        let _restore = setup_servers();
        let handle = open_host_window(cx);
        cx.run_until_parked();

        // Readable export + copy through ZedisKeyExport view entity.
        let mut captured_export: Option<Entity<ZedisKeyExport>> = None;
        frame(cx, handle, |window, cx| {
            let view = cx.new(|cx| {
                ZedisKeyExport::new(
                    KeyExportOptions {
                        server_id: src_guard.server_id().to_string().into(),
                        server_name: "Src".into(),
                        db: 0,
                        keys: vec!["user:1".into()],
                        source: ExportSource::Selection,
                        preset: None,
                    },
                    window,
                    cx,
                )
            });
            captured_export = Some(view.clone());
            view.update(cx, |v, cx| v.start_file_export(Format::Json, cx));
        });
        let export_view = captured_export.expect("export view created");
        export_view.read_with(cx, |v, _| {
            assert!(
                matches!(
                    v.phase,
                    Phase::FinishedFile {
                        exported: 1,
                        stopped_early: false,
                        ..
                    }
                ),
                "unexpected file export phase"
            );
        });

        // Binary `.zedis-dump` export through ZedisKeyExport view entity.
        export_view.update(cx, |v, cx| v.start_file_export(Format::Binary, cx));
        cx.run_until_parked();
        export_view.read_with(cx, |v, _| {
            assert!(
                matches!(
                    v.phase,
                    Phase::FinishedFile {
                        exported: 1,
                        stopped_early: false,
                        ..
                    }
                ),
                "unexpected binary file export phase"
            );
        });

        // Server-to-server copy through ZedisKeyExport view entity.
        export_view.update(cx, |v, cx| {
            v.set_destination(Destination::Server, cx);
            v.target_server_id = Some(dst_guard.server_id().to_string().into());
            v.run_copy(None, cx);
        });
        cx.run_until_parked();
        export_view.read_with(cx, |v, _| {
            assert!(
                matches!(
                    v.phase,
                    Phase::FinishedCopy {
                        written: 1,
                        skipped: 0,
                        failed: 0,
                        cancelled: false,
                        ..
                    }
                ),
                "unexpected copy phase"
            );
        });

        // Readable import through ZedisKeyImport view entity.
        dst_carrier.on_command(&["EXISTS", "imp:1"], b":0\r\n");
        dst_carrier.on_command(&["SET", "imp:1"], b"+OK\r\n");
        let import_view = cx.new(|_| {
            let mut import = ZedisKeyImport::new(dst_guard.server_id().to_string().into(), "Dst".into(), 0);
            import.chosen_file = Some(LoadedImportFile::readable(
                "imp.json",
                vec![ReadableEntry {
                    key: "imp:1".to_string(),
                    key_type: "string".to_string(),
                    pttl_ms: -1,
                    value: Some(ReadableValue::Text("v1".to_string())),
                    truncated: false,
                }],
            ));
            import
        });
        import_view.update(cx, |v, cx| v.run_import(None, cx));
        cx.run_until_parked();
        import_view.read_with(cx, |v, _| {
            assert!(
                matches!(
                    v.phase,
                    ImportPhase::Finished {
                        written: 1,
                        skipped: 0,
                        failed: 0,
                        cancelled: false,
                    }
                ),
                "unexpected import phase"
            );
        });

        // Binary `.zedis-dump` import through ZedisKeyImport view entity.
        let mut dump_writer = DumpWriter::new(
            Vec::new(),
            &DumpHeader {
                format_version: 1,
                source_server_name: "Src".into(),
                source_redis_version: "8.0.0".into(),
                source_db: 0,
                key_count: 1,
                created_at_ms: 0,
            },
        )
        .expect("dump writer");
        dump_writer
            .write_entry(&DumpEntry {
                key: b"imp:bin".to_vec(),
                pttl_ms: -1,
                type_hint: TypeHint::String,
                payload: b"bin-payload".to_vec(),
            })
            .expect("write dump entry");
        let dump_bytes = dump_writer.finish().expect("finish dump");
        let binary_payload = parse_picked_import(dump_bytes, MAX_EXPORT_BYTES).expect("parse picked binary dump");

        dst_carrier.on_command(&["RESTORE", "imp:bin"], b"+OK\r\n");
        let bin_import_view = cx.new(|_| {
            let mut import = ZedisKeyImport::new(dst_guard.server_id().to_string().into(), "Dst".into(), 0);
            import.chosen_file = Some(LoadedImportFile {
                name: "imp.zedis-dump".into(),
                payload: binary_payload,
            });
            import
        });
        bin_import_view.update(cx, |v, cx| v.run_import(None, cx));
        cx.run_until_parked();
        bin_import_view.read_with(cx, |v, _| {
            assert!(
                matches!(
                    v.phase,
                    ImportPhase::Finished {
                        written: 1,
                        skipped: 0,
                        failed: 0,
                        cancelled: false,
                    }
                ),
                "unexpected binary import phase"
            );
        });
    }

    #[gpui::test]
    fn key_export_and_import_exclude_readonly_and_confirm_prod_targets(cx: &mut gpui::TestAppContext) {
        use crate::connection::{RedisServer, get_servers, set_servers_cache};
        use crate::test_support::{hold_the_server_list, init_ui};
        use gpui::{AnyWindowHandle, px, size};
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt;

        struct RestoreServers(Vec<RedisServer>);
        impl Drop for RestoreServers {
            fn drop(&mut self) {
                set_servers_cache(std::mem::take(&mut self.0));
            }
        }

        init_ui(cx);
        let _lock = hold_the_server_list();
        let _restore = RestoreServers(get_servers().unwrap_or_default());
        set_servers_cache(vec![
            RedisServer {
                id: "ke-src".into(),
                name: "ke-src".into(),
                host: "127.0.0.1".into(),
                port: 0,
                ..Default::default()
            },
            RedisServer {
                id: "ke-ro".into(),
                name: "ke-ro".into(),
                host: "127.0.0.1".into(),
                port: 0,
                readonly: Some(true),
                ..Default::default()
            },
            RedisServer {
                id: "ke-prod".into(),
                name: "ke-prod".into(),
                group: Some("Core".into()),
                tag_color: Some("magenta".into()),
                write_lock: Some(true),
                host: "127.0.0.1".into(),
                port: 0,
                ..Default::default()
            },
        ]);

        let mut export_slot = None;
        let export_handle: AnyWindowHandle = cx
            .open_window(size(px(720.), px(620.)), |window, cx| {
                let view = cx.new(|cx| {
                    ZedisKeyExport::new(
                        KeyExportOptions {
                            server_id: "ke-src".into(),
                            server_name: "ke-src".into(),
                            db: 0,
                            keys: vec!["k1".into()],
                            source: ExportSource::Selection,
                            preset: Some(CopyPreset {
                                target_id: "ke-prod".into(),
                                target_db: 1,
                                conflict: ConflictMode::Skip,
                            }),
                        },
                        window,
                        cx,
                    )
                });
                export_slot = Some(view.clone());
                Root::new(view, window, cx)
            })
            .into();
        cx.run_until_parked();
        let export_view = export_slot.expect("key export view");

        cx.update_window(export_handle, |_, window, cx| {
            window.render_frame(cx);
            export_view.read_with(cx, |v, _| {
                let ids: Vec<&str> = v.targets.iter().map(|t| t.id.as_ref()).collect();
                assert!(!ids.contains(&"ke-ro"), "readonly target must be excluded: {ids:?}");
                let prod = v.targets.iter().find(|t| t.id == "ke-prod").expect("prod target");
                assert_eq!(prod.title.as_ref(), "Core / ke-prod [PROD]");
            });
            assert!(window.try_find("key-export-target-select").is_some());
            assert!(!window.has_active_dialog(cx));
            window.click("key-export-start-copy", cx);
        })
        .expect("click key-export-start-copy");
        cx.run_until_parked();

        cx.update_window(export_handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.has_active_dialog(cx),
                "copying to PROD server must require confirmation"
            );
            assert!(matches!(export_view.read(cx).phase, Phase::Idle));
        })
        .expect("export PROD confirmation open");

        let mut import_slot = None;
        let import_handle: AnyWindowHandle = cx
            .open_window(size(px(720.), px(620.)), |window, cx| {
                let view = cx.new(|_| {
                    let mut imp = ZedisKeyImport::new("ke-prod".into(), "ke-prod".into(), 0);
                    imp.chosen_file = Some(LoadedImportFile::readable(
                        "imp.json",
                        vec![ReadableEntry {
                            key: "k1".into(),
                            key_type: "string".into(),
                            pttl_ms: -1,
                            value: Some(ReadableValue::Text("v".into())),
                            truncated: false,
                        }],
                    ));
                    imp
                });
                import_slot = Some(view.clone());
                Root::new(view, window, cx)
            })
            .into();
        cx.run_until_parked();
        let import_view = import_slot.expect("key import view");

        cx.update_window(import_handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(!window.has_active_dialog(cx));
            window.click("key-import-start", cx);
        })
        .expect("click key-import-start");
        cx.run_until_parked();

        cx.update_window(import_handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.has_active_dialog(cx),
                "importing to PROD server must require confirmation"
            );
            assert!(matches!(import_view.read(cx).phase, ImportPhase::Idle));
        })
        .expect("import PROD confirmation open");
    }
}
