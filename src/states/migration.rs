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

//! State for desktop export / import / copy migration jobs.
//!
//! Spawns the portable [`crate::states::transfer`] runners on GPUI's background
//! executor, persists batch checkpoints to [`JobManager`] (`jobs` redb table),
//! and folds coalesced progress + log batches onto the foreground entity
//! using [`PacedNotifier`].

use crate::connection::{
    ConflictMode, DumpHeader, ImportFormat, ServerDb, detect_import_format, get_server, parse_readable_entries,
    server_summary,
};
use crate::db::{JobManager, StoredJobRecord};
use crate::error::Error;
use crate::helpers::channel::{self, recv_coalesced};
use crate::states::transfer::{
    BinaryExportSpec, BinaryImportSpec, CheckpointSink, CopyTransferSpec, DesktopFileBinarySink,
    DesktopFileBinarySource, DesktopFileReadableSink, ExportFormat, KeySource, LogLine, MigrationProgress,
    MigrationResumeCursor, MigrationThrottle, ReadableExportSpec, ReadableImportSpec, SyncCheckpoint,
    TransferBatchUpdate, TransferControl, TransferOutcome, run_binary_export_transfer, run_binary_import_transfer,
    run_copy_transfer, run_readable_export_transfer, run_readable_import_transfer,
};
use crate::states::{ExecutorTimer, PaceDecision, PacedNotifier};
use gpui::SharedString;
use gpui::prelude::*;
use gpui::{EventEmitter, Task};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tracing::{debug, error, info, warn};

const LOG_RING_CAPACITY: usize = 500;
const COPIED_KEYS_CAP: usize = 10_000;
const MIGRATION_JOB_KIND: &str = "migration";

type Result<T, E = Error> = std::result::Result<T, E>;

/// Phase of a migration job. UI renders different chrome based on this.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum MigrationPhase {
    #[default]
    Idle,
    Running,
    Paused,
    Finished,
    Failed(SharedString),
    Cancelled,
}

/// Serializable job specification stored inside a [`MigrationCheckpoint`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "job_type", rename_all = "snake_case")]
pub enum MigrationCheckpointJob {
    Export {
        server_id: String,
        db: usize,
        source: KeySource,
        output_path: PathBuf,
        format: ExportFormat,
        throttle: MigrationThrottle,
    },
    Copy {
        source_id: String,
        source_db: usize,
        target_id: String,
        target_db: usize,
        source: KeySource,
        conflict: ConflictMode,
        throttle: MigrationThrottle,
    },
}

impl Default for MigrationCheckpointJob {
    fn default() -> Self {
        Self::Export {
            server_id: String::new(),
            db: 0,
            source: KeySource::default(),
            output_path: PathBuf::new(),
            format: ExportFormat::Binary,
            throttle: MigrationThrottle::Unlimited,
        }
    }
}

/// Complete persisted checkpoint for a migration job in `JOBS_TABLE`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MigrationCheckpoint {
    pub id: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub summary: String,
    pub job: MigrationCheckpointJob,
    pub cursor: MigrationResumeCursor,
}

impl MigrationCheckpoint {
    pub fn into_migration_job(self) -> MigrationJob {
        let resume = Some((self.id, self.cursor));
        match self.job {
            MigrationCheckpointJob::Export {
                server_id,
                db,
                source,
                output_path,
                format,
                throttle,
            } => MigrationJob::Export {
                server_id: server_id.into(),
                db,
                source,
                output_path,
                format,
                throttle,
                resume,
            },
            MigrationCheckpointJob::Copy {
                source_id,
                source_db,
                target_id,
                target_db,
                source,
                conflict,
                throttle,
            } => MigrationJob::Copy {
                source_id: source_id.into(),
                source_db,
                target_id: target_id.into(),
                target_db,
                source,
                conflict,
                throttle,
                resume,
            },
        }
    }
}

pub fn load_migration_checkpoints() -> Vec<MigrationCheckpoint> {
    let records = JobManager::list_by_kind(MIGRATION_JOB_KIND);
    let mut out = Vec::with_capacity(records.len());
    for record in records {
        match serde_json::from_str::<MigrationCheckpoint>(&record.payload_json) {
            Ok(mut cp) => {
                cp.id = record.id;
                cp.created_at = record.created_at;
                cp.updated_at = record.updated_at;
                if cp.summary.is_empty() {
                    cp.summary = record.summary;
                }
                out.push(cp);
            }
            Err(e) => {
                warn!(id = %record.id, error = %e, "unreadable migration checkpoint payload, skipped");
            }
        }
    }
    out
}

pub fn save_migration_checkpoint(cp: &MigrationCheckpoint) {
    let Ok(payload_json) = serde_json::to_string(cp) else {
        return;
    };
    let record = StoredJobRecord {
        id: cp.id.clone(),
        kind: MIGRATION_JOB_KIND.to_string(),
        created_at: cp.created_at,
        updated_at: cp.updated_at,
        summary: cp.summary.clone(),
        payload_json,
    };
    let _ = JobManager::upsert(&record);
}

pub fn delete_migration_checkpoint(id: &str) {
    let _ = JobManager::delete(id);
}

/// Events the view subscribes to. The view re-renders on any of them, but
/// distinct variants make it easy to add finer-grained subscribers later.
#[derive(Debug, Clone)]
pub enum MigrationEvent {
    Progress,
    PhaseChanged,
    LogAppended,
}

/// Job specification handed to `start`.
#[derive(Debug, Clone)]
pub enum MigrationJob {
    Export {
        server_id: SharedString,
        db: usize,
        source: KeySource,
        output_path: PathBuf,
        format: ExportFormat,
        throttle: MigrationThrottle,
        resume: Option<(String, MigrationResumeCursor)>,
    },
    Import {
        server_id: SharedString,
        db: usize,
        input_path: PathBuf,
        conflict: ConflictMode,
        throttle: MigrationThrottle,
    },
    /// Straight from one server / db to another: `DUMP` on the source,
    /// `RESTORE` on the target, no file in between.
    Copy {
        source_id: SharedString,
        source_db: usize,
        target_id: SharedString,
        target_db: usize,
        source: KeySource,
        conflict: ConflictMode,
        throttle: MigrationThrottle,
        resume: Option<(String, MigrationResumeCursor)>,
    },
}

#[derive(Default)]
pub struct MigrationState {
    phase: MigrationPhase,
    progress: MigrationProgress,
    log: VecDeque<LogLine>,
    copied_keys: Vec<SharedString>,
    cancel: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    pacer: PacedNotifier,
    pending_progress_emit: bool,
    pending_log_emit: bool,
    worker: Option<Task<()>>,
    drainer: Option<Task<()>>,
}

impl MigrationState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn phase(&self) -> &MigrationPhase {
        &self.phase
    }

    pub fn progress(&self) -> &MigrationProgress {
        &self.progress
    }

    pub fn log(&self) -> &VecDeque<LogLine> {
        &self.log
    }

    pub fn copied_keys(&self) -> &[SharedString] {
        &self.copied_keys
    }

    pub fn is_paused(&self) -> bool {
        matches!(self.phase, MigrationPhase::Paused)
    }

    /// Toggles pause/resume while a job is active.
    pub fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        match self.phase {
            MigrationPhase::Running => {
                self.paused.store(true, Ordering::Release);
                self.set_phase(MigrationPhase::Paused, cx);
            }
            MigrationPhase::Paused => {
                self.paused.store(false, Ordering::Release);
                self.set_phase(MigrationPhase::Running, cx);
            }
            _ => {}
        }
    }

    /// Cancels the current job. The worker checks the flag between batches.
    pub fn cancel(&mut self, _cx: &mut Context<Self>) {
        if !matches!(self.phase, MigrationPhase::Running | MigrationPhase::Paused) {
            return;
        }
        self.paused.store(false, Ordering::Release);
        self.cancel.store(true, Ordering::Release);
    }

    /// Starts a new job. If one is already running, it is cancelled first.
    pub fn start(&mut self, job: MigrationJob, cx: &mut Context<Self>) {
        self.worker = None;
        self.drainer = None;
        self.cancel = Arc::new(AtomicBool::new(false));
        self.paused = Arc::new(AtomicBool::new(false));
        self.pacer.reset();
        self.pending_progress_emit = false;
        self.pending_log_emit = false;
        self.progress = MigrationProgress::default();
        self.log.clear();
        self.copied_keys.clear();

        // Seed known total / resumed processed count immediately for responsive UI.
        match &job {
            MigrationJob::Export { source, resume, .. } | MigrationJob::Copy { source, resume, .. } => {
                self.progress.keys_total = source.known_total();
                self.progress.keys_done = resume.as_ref().map(|(_, c)| c.processed_count as u64).unwrap_or(0);
            }
            MigrationJob::Import { .. } => {}
        }
        self.set_phase(MigrationPhase::Running, cx);

        let ctl = TransferControl {
            throttle: match &job {
                MigrationJob::Export { throttle, .. }
                | MigrationJob::Import { throttle, .. }
                | MigrationJob::Copy { throttle, .. } => *throttle,
            },
            paused: self.paused.clone(),
            cancel: self.cancel.clone(),
        };
        let (tx, rx) = channel::unbounded::<TransferBatchUpdate>();
        let timer = ExecutorTimer(cx.background_executor().clone());

        // Create and save any resumable checkpoint up front, returning its id so the
        // worker deletes it once finished cleanly.
        let mut checkpoint = match &job {
            MigrationJob::Export {
                server_id,
                db,
                source,
                output_path,
                format,
                throttle,
                resume,
            } => {
                let cp = new_checkpoint(
                    MigrationCheckpointJob::Export {
                        server_id: server_id.to_string(),
                        db: *db,
                        source: source.clone(),
                        output_path: output_path.clone(),
                        format: *format,
                        throttle: *throttle,
                    },
                    resume.clone(),
                );
                save_migration_checkpoint(&cp);
                Some(cp)
            }
            MigrationJob::Copy {
                source_id,
                source_db,
                target_id,
                target_db,
                source,
                conflict,
                throttle,
                resume,
            } => {
                let cp = new_checkpoint(
                    MigrationCheckpointJob::Copy {
                        source_id: source_id.to_string(),
                        source_db: *source_db,
                        target_id: target_id.to_string(),
                        target_db: *target_db,
                        source: source.clone(),
                        conflict: *conflict,
                        throttle: *throttle,
                    },
                    resume.clone(),
                );
                save_migration_checkpoint(&cp);
                Some(cp)
            }
            MigrationJob::Import { .. } => None,
        };
        let job_id = checkpoint.as_ref().map(|cp| cp.id.clone());

        self.drainer = Some(cx.spawn(async move |handle, cx| {
            let mut updates = Vec::new();
            while recv_coalesced(&rx, &mut updates).await {
                if handle
                    .update(cx, |state, cx| state.apply_updates(&updates, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));

        let bg_task = cx.background_spawn(async move {
            let mut cp_sink = SyncCheckpoint(move |cursor| {
                if let Some(cp) = checkpoint.as_mut() {
                    update_checkpoint(cp, cursor);
                }
            });
            let result = execute_job(job, ctl, &timer, &mut cp_sink, &tx).await;
            drop(tx);
            (result, job_id)
        });

        self.worker = Some(cx.spawn(async move |handle, cx| {
            let (result, job_id) = bg_task.await;
            // Ensure the drainer observes channel closure and finishes before terminal phase.
            if let Ok(task) = handle.update(cx, |state, _| state.drainer.take())
                && let Some(task) = task
            {
                task.await;
            }
            let _ = handle.update(cx, |state, cx| {
                state.pacer.flush_now();
                state.flush_pending_events(cx);
                match result {
                    Ok(outcome) => {
                        if !outcome.cancelled
                            && let Some(id) = &job_id
                        {
                            delete_migration_checkpoint(id);
                        }
                        let phase = if outcome.cancelled {
                            MigrationPhase::Cancelled
                        } else {
                            MigrationPhase::Finished
                        };
                        state.set_phase(phase, cx);
                    }
                    Err(e) => {
                        error!(error = %e, "migration job failed");
                        state.set_phase(MigrationPhase::Failed(e.to_string().into()), cx);
                    }
                }
            });
        }));
    }

    fn apply_updates(&mut self, updates: &[TransferBatchUpdate], cx: &mut Context<Self>) {
        let mut added_logs = false;
        for update in updates {
            if update.reset_keys_done {
                self.progress.keys_done = 0;
            }
            self.progress.apply_batch(update);
            if !update.copied_keys.is_empty() {
                self.record_copied_keys(&update.copied_keys);
            }
            if !update.log_lines.is_empty() {
                added_logs = true;
                for line in &update.log_lines {
                    if self.log.len() >= LOG_RING_CAPACITY {
                        self.log.pop_front();
                    }
                    self.log.push_back(line.clone());
                }
            }
        }
        self.pending_progress_emit = true;
        self.pending_log_emit |= added_logs;
        if matches!(self.pacer.tick(cx, Self::on_paced_flush), PaceDecision::NotifyNow) {
            self.flush_pending_events(cx);
        }
    }

    fn on_paced_flush(&mut self, cx: &mut Context<Self>) {
        self.pacer.flush_now();
        self.flush_pending_events(cx);
    }

    fn flush_pending_events(&mut self, cx: &mut Context<Self>) {
        let mut emitted = false;
        if self.pending_progress_emit {
            self.pending_progress_emit = false;
            cx.emit(MigrationEvent::Progress);
            emitted = true;
        }
        if self.pending_log_emit {
            self.pending_log_emit = false;
            cx.emit(MigrationEvent::LogAppended);
            emitted = true;
        }
        if emitted {
            cx.notify();
        }
    }

    fn set_phase(&mut self, phase: MigrationPhase, cx: &mut Context<Self>) {
        self.phase = phase;
        cx.emit(MigrationEvent::PhaseChanged);
        cx.notify();
    }

    #[cfg(test)]
    pub fn set_phase_for_test(&mut self, phase: MigrationPhase, cx: &mut Context<Self>) {
        self.set_phase(phase, cx);
    }

    #[cfg(test)]
    pub fn set_copied_keys_for_test(&mut self, keys: Vec<SharedString>, cx: &mut Context<Self>) {
        self.copied_keys = keys;
        cx.notify();
    }

    fn record_copied_keys(&mut self, keys: &[String]) {
        for key in keys {
            if self.copied_keys.len() >= COPIED_KEYS_CAP {
                break;
            }
            self.copied_keys.push(SharedString::from(key.clone()));
        }
    }
}

impl EventEmitter<MigrationEvent> for MigrationState {}

fn new_checkpoint(job: MigrationCheckpointJob, resume: Option<(String, MigrationResumeCursor)>) -> MigrationCheckpoint {
    let now = jiff::Timestamp::now().as_second();
    let summary = match &job {
        MigrationCheckpointJob::Export {
            server_id,
            db,
            source,
            output_path,
            ..
        } => {
            let src_name = get_server(server_id.as_str())
                .map(|s| s.name)
                .unwrap_or_else(|_| server_id.clone());
            let scope = match source {
                KeySource::Keys { keys } => format!("{} keys", keys.len()),
                KeySource::Patterns { patterns, .. } => patterns.join(", "),
            };
            format!("Export {src_name}/db{db} ({scope}) → {}", output_path.display())
        }
        MigrationCheckpointJob::Copy {
            source_id,
            source_db,
            target_id,
            target_db,
            source,
            ..
        } => {
            let src_name = get_server(source_id.as_str())
                .map(|s| s.name)
                .unwrap_or_else(|_| source_id.clone());
            let dst_name = get_server(target_id.as_str())
                .map(|s| s.name)
                .unwrap_or_else(|_| target_id.clone());
            let scope = match source {
                KeySource::Keys { keys } => format!("{} keys", keys.len()),
                KeySource::Patterns { patterns, .. } => patterns.join(", "),
            };
            format!("Copy {src_name}/db{source_db} → {dst_name}/db{target_db} ({scope})")
        }
    };
    let (id, cursor) = match resume {
        Some((id, cursor)) => (id, cursor),
        None => (
            format!("mig-{}", jiff::Timestamp::now().as_nanosecond()),
            MigrationResumeCursor::default(),
        ),
    };
    MigrationCheckpoint {
        id,
        created_at: now,
        updated_at: now,
        summary,
        job,
        cursor,
    }
}

fn update_checkpoint(cp: &mut MigrationCheckpoint, cursor: MigrationResumeCursor) {
    cp.updated_at = jiff::Timestamp::now().as_second();
    cp.cursor = cursor;
    save_migration_checkpoint(cp);
}

async fn reset_unresumable_export_cursor(
    initial_cursor: &mut MigrationResumeCursor,
    cp_sink: &mut SyncCheckpoint<impl FnMut(MigrationResumeCursor) + Send>,
    tx: &channel::Sender<TransferBatchUpdate>,
) {
    *initial_cursor = MigrationResumeCursor::default();
    cp_sink.on_checkpoint(MigrationResumeCursor::default());
    let _ = tx
        .send(TransferBatchUpdate {
            reset_keys_done: true,
            ..Default::default()
        })
        .await;
}

async fn execute_job(
    job: MigrationJob,
    ctl: TransferControl,
    timer: &ExecutorTimer,
    cp_sink: &mut SyncCheckpoint<impl FnMut(MigrationResumeCursor) + Send>,
    tx: &channel::Sender<TransferBatchUpdate>,
) -> Result<TransferOutcome> {
    match job {
        MigrationJob::Export {
            server_id,
            db,
            source,
            output_path,
            format,
            resume,
            ..
        } => {
            let mut initial_cursor = resume.map(|(_, c)| c).unwrap_or_default();
            let had_resume_cursor = initial_cursor != MigrationResumeCursor::default();
            let at = ServerDb::new(server_id.as_str(), db);
            if let Some(readable_format) = format.readable() {
                let (sink, resumed) =
                    DesktopFileReadableSink::open_with_resume(output_path, readable_format, Some(&initial_cursor))
                        .await?;
                if had_resume_cursor && !resumed {
                    reset_unresumable_export_cursor(&mut initial_cursor, cp_sink, tx).await;
                }
                let (outcome, ()) = run_readable_export_transfer(
                    ReadableExportSpec {
                        source: at,
                        key_source: source,
                        initial_cursor,
                        sink,
                    },
                    ctl,
                    timer,
                    cp_sink,
                    Some(tx),
                )
                .await?;
                info!(server = %server_id, db, format = ?format, "readable export finished");
                Ok(outcome)
            } else {
                let server_name = get_server(server_id.as_str())
                    .map(|s| s.name)
                    .unwrap_or_else(|_| server_id.to_string());
                let redis_version = server_summary(&at).await?.version;
                let header = DumpHeader {
                    format_version: 1,
                    source_server_name: server_name,
                    source_redis_version: redis_version,
                    source_db: db as u32,
                    key_count: source.known_total(),
                    created_at_ms: jiff::Timestamp::now().as_millisecond(),
                };
                let (sink, resumed) =
                    DesktopFileBinarySink::open_with_resume(output_path.clone(), header, Some(&initial_cursor)).await?;
                if had_resume_cursor && !resumed {
                    reset_unresumable_export_cursor(&mut initial_cursor, cp_sink, tx).await;
                }
                let (outcome, ()) = run_binary_export_transfer(
                    BinaryExportSpec {
                        source: at,
                        key_source: source,
                        initial_cursor,
                        sink,
                    },
                    ctl,
                    timer,
                    cp_sink,
                    Some(tx),
                )
                .await?;
                debug!(path = %output_path.display(), "export finished");
                info!(server = %server_id, db, "export finished");
                Ok(outcome)
            }
        }
        MigrationJob::Import {
            server_id,
            db,
            input_path,
            conflict,
            ..
        } => {
            let path_for_sniff = input_path.clone();
            let format = smol::unblock(move || detect_import_format(&path_for_sniff)).await?;
            let target = ServerDb::new(server_id.as_str(), db);
            match format {
                ImportFormat::Binary => {
                    let source = DesktopFileBinarySource::open(input_path).await?;
                    run_binary_import_transfer(
                        BinaryImportSpec {
                            target,
                            source,
                            conflict,
                        },
                        ctl,
                        timer,
                        Some(tx),
                    )
                    .await
                }
                ImportFormat::Json | ImportFormat::Csv => {
                    let entries = smol::unblock(move || -> Result<_> {
                        let text = fs::read_to_string(&input_path)?;
                        Ok(parse_readable_entries(&text, format)?)
                    })
                    .await?;
                    run_readable_import_transfer(
                        ReadableImportSpec {
                            target,
                            entries,
                            conflict,
                        },
                        ctl,
                        timer,
                        Some(tx),
                    )
                    .await
                }
            }
        }
        MigrationJob::Copy {
            source_id,
            source_db,
            target_id,
            target_db,
            source,
            conflict,
            resume,
            ..
        } => {
            let initial_cursor = resume.map(|(_, c)| c).unwrap_or_default();
            let outcome = run_copy_transfer(
                CopyTransferSpec {
                    source: ServerDb::new(source_id.as_str(), source_db),
                    target: ServerDb::new(target_id.as_str(), target_db),
                    key_source: source,
                    initial_cursor,
                    conflict,
                },
                ctl,
                timer,
                cp_sink,
                Some(tx),
            )
            .await?;
            info!(source = %source_id, source_db, target = %target_id, target_db, "copy finished");
            Ok(outcome)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::{RedisServer, ScriptedRespCarrier, register_test_server, resp_bulk};
    use crate::test_support::init_ui;
    use gpui::{AppContext, TestAppContext};
    use std::time::Duration;
    use web_time::Instant;

    #[gpui::test]
    fn missing_output_file_resets_resume_cursor_and_progress_keys_done(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.executor().allow_parking();

        let carrier = ScriptedRespCarrier::standalone("8.0.0");
        let keys: Vec<String> = (0..70).map(|i| format!("mig:{i:02}")).collect();
        for key in &keys {
            carrier.on_command(&["TYPE", key], b"+string\r\n");
            carrier.on_command(&["PTTL", key], b":-1\r\n");
            carrier.on_command(&["GET", key], resp_bulk(format!("val-{key}").as_bytes()));
        }
        let guard = register_test_server(RedisServer::default(), carrier);
        let server_id: SharedString = guard.server_id().to_string().into();

        let stamp = jiff::Timestamp::now().as_nanosecond();
        let out_path = std::env::temp_dir().join(format!("zedis-mig-missing-{}-{stamp}.json", std::process::id()));
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _cleanup = Cleanup(out_path.clone());

        let state = cx.new(|_| MigrationState::new());
        let cp_id = format!("mig-missing-test-{stamp}");
        state.update(cx, |state, cx| {
            state.start(
                MigrationJob::Export {
                    server_id,
                    db: 0,
                    source: KeySource::keys(keys.clone()),
                    output_path: out_path.clone(),
                    format: ExportFormat::Json,
                    throttle: MigrationThrottle::Unlimited,
                    resume: Some((
                        cp_id.clone(),
                        MigrationResumeCursor {
                            completed_offset: 64,
                            processed_count: 64,
                            file_offset: Some(1024),
                            json_has_entries: true,
                            ..Default::default()
                        },
                    )),
                },
                cx,
            );
        });

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            let done = state.read_with(cx, |s, _| matches!(s.phase(), MigrationPhase::Finished));
            if done || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        delete_migration_checkpoint(&cp_id);

        state.read_with(cx, |s, _| {
            assert_eq!(s.phase(), &MigrationPhase::Finished);
            assert_eq!(s.progress().keys_done, 70, "progress resets cleanly instead of 64+70");
        });
        let text = std::fs::read_to_string(&out_path).expect("recreated json file exists");
        let entries = parse_readable_entries(&text, ImportFormat::Json).expect("valid exported json");
        assert_eq!(entries.len(), 70);
        assert_eq!(entries[0].key, "mig:00");
        assert_eq!(entries[69].key, "mig:69");
    }
}
