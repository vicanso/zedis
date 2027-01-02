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

//! `.zedis-dump` / JSON / CSV key import dialog for the browser target ([`ZedisKeyImport`]).

use super::*;

use crate::states::transfer::{
    MigrationProgress, MigrationThrottle, ReadableImportSpec, TransferBatchUpdate, TransferControl,
    preview_readable_entries_conflicts, run_readable_import_transfer,
};
use crate::states::{ExecutorTimer, PaceDecision, PacedNotifier};

#[derive(Clone)]
pub(super) enum LoadedImportPayload {
    Readable(Vec<ReadableEntry>),
    Binary { bytes: Vec<u8>, entry_count: usize },
}

#[derive(Clone)]
pub(super) struct LoadedImportFile {
    pub(super) name: SharedString,
    pub(super) payload: LoadedImportPayload,
}

impl LoadedImportFile {
    #[cfg(test)]
    pub(super) fn readable(name: impl Into<SharedString>, entries: Vec<ReadableEntry>) -> Self {
        Self {
            name: name.into(),
            payload: LoadedImportPayload::Readable(entries),
        }
    }

    pub(super) fn entry_count(&self) -> usize {
        match &self.payload {
            LoadedImportPayload::Readable(entries) => entries.len(),
            LoadedImportPayload::Binary { entry_count, .. } => *entry_count,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entry_count() == 0
    }
}

pub(super) enum ImportPhase {
    Idle,
    Running {
        done: usize,
        total: usize,
        written: u64,
        skipped: u64,
        failed: u64,
    },
    Finished {
        written: u64,
        skipped: u64,
        failed: u64,
        cancelled: bool,
    },
    Failed(SharedString),
}

pub struct ZedisKeyImport {
    server_id: SharedString,
    server_name: SharedString,
    db: usize,
    conflict_mode: ConflictMode,
    pub(super) chosen_file: Option<LoadedImportFile>,
    preview: Option<ConflictPreview>,
    preview_running: bool,
    preview_error: Option<SharedString>,
    cancel: Arc<AtomicBool>,
    pub(super) phase: ImportPhase,
    pacer: PacedNotifier,
    _progress_task: Option<Task<()>>,
    _task: Option<Task<()>>,
}

impl ZedisKeyImport {
    pub(super) fn new(server_id: SharedString, server_name: SharedString, db: usize) -> Self {
        Self {
            server_id,
            server_name,
            db,
            conflict_mode: ConflictMode::default(),
            chosen_file: None,
            preview: None,
            preview_running: false,
            preview_error: None,
            cancel: Arc::new(AtomicBool::new(false)),
            phase: ImportPhase::Idle,
            pacer: PacedNotifier::default(),
            _progress_task: None,
            _task: None,
        }
    }

    fn on_paced_notify(&mut self, cx: &mut Context<Self>) {
        self.pacer.flush_now();
        cx.notify();
    }

    fn is_running(&self) -> bool {
        matches!(self.phase, ImportPhase::Running { .. })
    }

    fn destination_summary(&self, cx: &App) -> SharedString {
        i18n_migration(cx, "destination_summary")
            .replace("{server}", &self.server_name)
            .replace("{db}", &self.db.to_string())
            .into()
    }

    fn drop_preview(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.preview_running = false;
        self.preview = None;
        self.preview_error = None;
    }

    fn pick_file(&mut self, cx: &mut Context<Self>) {
        if self.is_running() || self.preview_running {
            return;
        }
        let pick_task = open_file(cx, ".zedis-dump,.json,.csv", MAX_EXPORT_BYTES as u64);
        self._task = Some(cx.spawn(async move |this, cx| {
            let Some(picked) = pick_task.await else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                view.drop_preview();
                match picked {
                    Err(PickFailure::TooLarge { size }) => {
                        view.chosen_file = None;
                        view.phase = ImportPhase::Failed(
                            format!(
                                "{} (max {})",
                                format_size(size, DECIMAL),
                                format_size(MAX_EXPORT_BYTES as u64, DECIMAL)
                            )
                            .into(),
                        );
                    }
                    Err(PickFailure::Unreadable(msg)) => {
                        view.chosen_file = None;
                        view.phase = ImportPhase::Failed(msg.into());
                    }
                    Ok(PickedFile { name, bytes }) => match parse_picked_import(bytes, MAX_EXPORT_BYTES) {
                        Ok(payload) => {
                            view.chosen_file = Some(LoadedImportFile {
                                name: name.into(),
                                payload,
                            });
                            view.phase = ImportPhase::Idle;
                        }
                        Err(msg) => {
                            view.chosen_file = None;
                            view.phase = ImportPhase::Failed(msg.into());
                        }
                    },
                }
                cx.notify();
            });
        }));
    }

    fn preview_conflicts(&mut self, cx: &mut Context<Self>) {
        let Some(loaded) = &self.chosen_file else {
            return;
        };
        if self.is_running() || self.preview_running || loaded.is_empty() {
            return;
        }
        let payload = loaded.payload.clone();
        let at = ServerDb::new(self.server_id.as_str(), self.db);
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
                    match payload {
                        LoadedImportPayload::Readable(entries) => {
                            preview_readable_entries_conflicts(&at, &entries, PREVIEW_SAMPLE_LIMIT, &cancel).await
                        }
                        LoadedImportPayload::Binary { bytes, .. } => {
                            Ok(preview_dump_bytes_conflicts(&at, &bytes, PREVIEW_SAMPLE_LIMIT, &cancel).await?)
                        }
                    }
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

    pub(super) fn start_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(loaded) = &self.chosen_file else {
            return;
        };
        if self.is_running() || loaded.is_empty() || window.has_active_dialog(cx) {
            return;
        }
        let server_id = self.server_id.to_string();
        let db = self.db;
        let summary = loaded.name.to_string();
        let view = cx.entity().downgrade();
        confirm_target_write_if_needed(
            &server_id,
            db,
            Some(summary.as_str()),
            window,
            cx,
            move |token, _window, cx| {
                if let Some(view) = view.upgrade() {
                    let token = token.clone();
                    view.update(cx, |this, cx| this.run_import(token, cx));
                }
            },
        );
    }

    pub(super) fn run_import(&mut self, confirm_token: Option<String>, cx: &mut Context<Self>) {
        let Some(loaded) = &self.chosen_file else {
            return;
        };
        if self.is_running() || loaded.is_empty() || is_target_server_readonly(self.server_id.as_str()) {
            return;
        }
        let payload = loaded.payload.clone();
        let total = loaded.entry_count();
        self.drop_preview();
        self._progress_task = None;
        self.pacer.reset();
        let mut at = ServerDb::new(self.server_id.as_str(), self.db);
        if let Some(token) = confirm_token {
            at = at.confirmed(token);
        }
        let conflict = self.conflict_mode;
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        self.phase = ImportPhase::Running {
            done: 0,
            total,
            written: 0,
            skipped: 0,
            failed: 0,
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
                        view.phase = ImportPhase::Running {
                            done,
                            total,
                            written: progress.keys_done,
                            skipped: progress.keys_skipped,
                            failed: progress.keys_failed,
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
            let ctl = TransferControl {
                throttle: MigrationThrottle::Unlimited,
                paused: Arc::new(AtomicBool::new(false)),
                cancel,
            };
            let result = match payload {
                LoadedImportPayload::Readable(entries) => {
                    run_readable_import_transfer(
                        ReadableImportSpec {
                            target: at,
                            entries,
                            conflict,
                        },
                        ctl,
                        &timer,
                        Some(&tx),
                    )
                    .await
                }
                LoadedImportPayload::Binary { bytes, .. } => match MemoryBinarySource::open(bytes, MAX_EXPORT_BYTES) {
                    Ok(source) => {
                        run_binary_import_transfer(
                            BinaryImportSpec {
                                target: at,
                                source,
                                conflict,
                            },
                            ctl,
                            &timer,
                            Some(&tx),
                        )
                        .await
                    }
                    Err(err) => Err(err),
                },
            };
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
                        view.phase = ImportPhase::Finished {
                            written: outcome.progress.keys_done,
                            skipped: outcome.progress.keys_skipped,
                            failed: outcome.progress.keys_failed,
                            cancelled: outcome.cancelled,
                        };
                    }
                    Err(e) => {
                        view.phase = ImportPhase::Failed(e.to_string().into());
                    }
                }
                cx.notify();
            });
        }));
    }

    fn preview_summary(&self, cx: &App) -> SharedString {
        if self.preview_running {
            i18n_migration(cx, "preview_running")
        } else if let Some(err) = &self.preview_error {
            format!("{}: {err}", i18n_migration(cx, "preview_failed")).into()
        } else if let Some(p) = &self.preview {
            if p.cancelled {
                i18n_migration(cx, "preview_cancelled")
            } else {
                i18n_migration(cx, "preview_summary")
                    .replace("{total}", &p.total.to_string())
                    .replace("{conflicts}", &p.conflicting.to_string())
                    .replace("{free}", &p.free.to_string())
                    .into()
            }
        } else {
            i18n_migration(cx, "preview_idle")
        }
    }

    fn preview_sample(&self) -> Vec<SharedString> {
        self.preview
            .as_ref()
            .map(|p| p.sample_keys.iter().map(|k| SharedString::from(k.clone())).collect())
            .unwrap_or_default()
    }
}

pub(super) fn parse_picked_import(bytes: Vec<u8>, max_bytes: usize) -> Result<LoadedImportPayload, String> {
    if bytes.len() > max_bytes {
        return Err(format!(
            "{} (max {})",
            format_size(bytes.len() as u64, DECIMAL),
            format_size(max_bytes as u64, DECIMAL),
        ));
    }
    let format = sniff_import_format(&bytes).map_err(|e| e.to_string())?;
    match format {
        ImportFormat::Binary => {
            let (_header, entry_count) =
                MemoryBinarySource::validate_and_count(&bytes, max_bytes).map_err(|e| e.to_string())?;
            Ok(LoadedImportPayload::Binary { bytes, entry_count })
        }
        ImportFormat::Json | ImportFormat::Csv => {
            let text = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
            let entries = parse_readable_entries(text, format).map_err(|e| e.to_string())?;
            Ok(LoadedImportPayload::Readable(entries))
        }
    }
}

impl Render for ZedisKeyImport {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let danger = theme.danger;
        let is_running = self.is_running();
        let has_file = self.chosen_file.is_some();

        let conflict_labels = vec![
            i18n_migration(cx, "conflict_skip").to_string(),
            i18n_migration(cx, "conflict_overwrite").to_string(),
            i18n_migration(cx, "conflict_abort").to_string(),
        ];
        let file_label: SharedString = match &self.chosen_file {
            Some(loaded) => format!("{} ({})", loaded.name, loaded.entry_count()).into(),
            None => i18n_migration(cx, "no_file_chosen"),
        };
        let pick_label = if has_file {
            i18n_migration(cx, "pick_file_again")
        } else {
            i18n_migration(cx, "pick_file")
        };
        let sample_lines = self.preview_sample();

        let status = match &self.phase {
            ImportPhase::Idle => None,
            ImportPhase::Running {
                done,
                total,
                written,
                skipped,
                failed,
            } => {
                let share = if *total == 0 {
                    0.
                } else {
                    *done as f32 * 100. / *total as f32
                };
                let text = format!(
                    "{}: {done} / {total} · written {written}, skipped {skipped}, failed {failed}",
                    i18n_migration(cx, "phase_running"),
                );
                Some(
                    v_flex()
                        .gap_1()
                        .child(Progress::new("key-import-progress").value(share))
                        .child(Label::new(text).text_xs().text_color(muted))
                        .into_any_element(),
                )
            }
            ImportPhase::Finished {
                written,
                skipped,
                failed,
                cancelled,
            } => {
                let phase_name = if *cancelled {
                    i18n_migration(cx, "phase_cancelled")
                } else {
                    i18n_migration(cx, "phase_finished")
                };
                let text = format!("{phase_name}: {written} · skipped {skipped} · failed {failed}");
                Some(Label::new(text).text_sm().into_any_element())
            }
            ImportPhase::Failed(err) => Some(Label::new(err.clone()).text_xs().text_color(danger).into_any_element()),
        };

        let target_readonly = is_target_server_readonly(self.server_id.as_str());
        let mut action_row = h_flex().w_full().gap_2().justify_end();
        if is_running || self.preview_running {
            action_row = action_row.child(
                Button::new("key-import-cancel")
                    .small()
                    .danger()
                    .label(i18n_migration(cx, "cancel"))
                    .on_click(cx.listener(|this, _, _window, _cx| {
                        this.cancel.store(true, Ordering::Release);
                    })),
            );
        } else {
            action_row = action_row
                .child(
                    Button::new("key-import-pick")
                        .small()
                        .outline()
                        .label(pick_label)
                        .on_click(cx.listener(|this, _, _window, cx| this.pick_file(cx))),
                )
                .child(
                    Button::new("key-import-preview")
                        .small()
                        .outline()
                        .disabled(!has_file)
                        .label(i18n_migration(cx, "preview_conflicts"))
                        .on_click(cx.listener(|this, _, _window, cx| this.preview_conflicts(cx))),
                )
                .child(
                    Button::new("key-import-start")
                        .small()
                        .primary()
                        .disabled(!has_file || target_readonly)
                        .label(i18n_migration(cx, "start_import"))
                        .on_click(cx.listener(|this, _, window, cx| this.start_import(window, cx))),
                );
        }

        v_flex()
            .w_full()
            .gap_3()
            .child(Label::new(self.destination_summary(cx)).text_sm())
            .child(
                v_flex()
                    .gap_1()
                    .child(Label::new(i18n_migration(cx, "conflict_label")).text_sm())
                    .child(
                        Label::new(i18n_migration(cx, "conflict_hint"))
                            .text_xs()
                            .text_color(muted),
                    )
                    .child(
                        RadioGroup::horizontal("key-import-conflict")
                            .children(conflict_labels)
                            .selected_index(Some(self.conflict_mode.index()))
                            .disabled(is_running)
                            .on_click(cx.listener(|this, index, _window, cx| {
                                this.conflict_mode = ConflictMode::from_index(*index);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Label::new(i18n_migration(cx, "file_label")).text_sm())
                    .child(Label::new(file_label).text_xs().text_color(muted).text_ellipsis()),
            )
            .child(Label::new(self.preview_summary(cx)).text_xs().text_color(muted))
            .when(!sample_lines.is_empty(), |this| {
                this.child(
                    Label::new(i18n_migration(cx, "preview_sample_label"))
                        .text_xs()
                        .text_color(muted),
                )
                .child(sample_block(sample_lines, cx))
            })
            .children(status)
            .child(action_row)
    }
}

/// Open the `.zedis-dump` / JSON / CSV key import dialog over the page.
pub(crate) fn open_key_import_dialog(
    server_id: SharedString,
    server_name: SharedString,
    db: usize,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|_| ZedisKeyImport::new(server_id, server_name, db));
    ZedisDialog::new(i18n_migration(cx, "import_title"))
        .w(px(580.))
        .footer_child(dialog_close_footer("key-import-close", i18n_common(cx, "close")))
        .child(move || view.clone())
        .open(window, cx);
}
