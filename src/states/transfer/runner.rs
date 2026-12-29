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

//! Headless batch transfer runners over [`ServerDb`] with injected timer,
//! checkpoint, and sink seams. Zero `gpui` types, zero `unsafe`.

use super::*;
use crate::connection::{
    ConflictMode, DumpEntry, ReadLimits, ReadableEntry, ReadableWriteStatus, RestoreStatus, ServerDb, dump_keys_chunk,
    is_foreign_payload, read_readable_chunk, restore_keys_chunk, restore_or_recreate_chunk, scan_pattern_batch,
    ttl_left, write_readable_chunk,
};
#[cfg(any(test, target_family = "wasm"))]
use crate::connection::{ConflictPreview, preview_key_conflicts};
#[cfg(not(target_family = "wasm"))]
use crate::connection::{copy_keys_batch, delete_keys};
use crate::error::Error;
use crate::helpers::pacing;
use ahash::AHashSet;
use async_channel::Sender;
use futures::future::BoxFuture;
use std::sync::atomic::Ordering;
use std::time::Duration;
use web_time::Instant;

enum BatchStep {
    Continue,
    StopEarly,
}

/// Parameters for a server-to-server copy transfer.
pub struct CopyTransferSpec {
    pub source: ServerDb,
    pub target: ServerDb,
    pub key_source: KeySource,
    pub initial_cursor: MigrationResumeCursor,
    pub conflict: ConflictMode,
}

/// Parameters for a readable (JSON / CSV / Redis script) export transfer.
pub struct ReadableExportSpec<S: ReadableExportSink> {
    pub source: ServerDb,
    pub key_source: KeySource,
    pub initial_cursor: MigrationResumeCursor,
    pub sink: S,
}

/// Parameters for a readable JSON / CSV import transfer.
pub struct ReadableImportSpec {
    pub target: ServerDb,
    pub entries: Vec<ReadableEntry>,
    pub conflict: ConflictMode,
}

/// Parameters for a framed `.zedis-dump` binary export transfer.
pub struct BinaryExportSpec<S: BinaryDumpSink> {
    pub source: ServerDb,
    pub key_source: KeySource,
    pub initial_cursor: MigrationResumeCursor,
    pub sink: S,
}

/// Parameters for a framed `.zedis-dump` binary import transfer.
pub struct BinaryImportSpec<S: BinaryDumpSource> {
    pub target: ServerDb,
    pub source: S,
    pub conflict: ConflictMode,
}

async fn emit_initial_total(
    progress_tx: Option<&Sender<TransferBatchUpdate>>,
    keys_total: u64,
    only_if_positive: bool,
) {
    if (!only_if_positive || keys_total > 0)
        && let Some(tx) = progress_tx
    {
        let _ = tx
            .send(TransferBatchUpdate {
                keys_total: Some(keys_total),
                ..Default::default()
            })
            .await;
    }
}

async fn emit_update(
    progress: &mut MigrationProgress,
    tx: Option<&Sender<TransferBatchUpdate>>,
    update: TransferBatchUpdate,
) {
    progress.apply_batch(&update);
    if let Some(tx) = tx {
        let _ = tx.send(update).await;
    }
}

/// Enforces optional rate limiting and waits while `ctl.paused` is true
/// (waking promptly if `ctl.cancel` is raised).
pub(crate) async fn pace_and_wait_if_paused(
    ctl: &TransferControl,
    batch_keys: usize,
    batch_started_at: Instant,
    timer: &dyn TransferTimer,
) {
    let rate = ctl.throttle.keys_per_sec();
    if rate > 0 && batch_keys > 0 && !ctl.cancel.load(Ordering::Acquire) {
        let target_dur = Duration::from_secs_f64(batch_keys as f64 / rate as f64);
        let elapsed = batch_started_at.elapsed();
        if let Some(rem) = target_dur.checked_sub(elapsed) {
            timer.sleep(rem).await;
        }
    }
    while ctl.paused.load(Ordering::Acquire) && !ctl.cancel.load(Ordering::Acquire) {
        timer.sleep(pacing::TRANSFER_PAUSE_POLL).await;
    }
}

trait TransferLoopState {
    fn sink_resume_state(&self) -> SinkResumeState;
}

/// Streams key batches from `source` starting at `initial_cursor` into
/// `process_batch`, persisting updated resume cursors via `checkpoint`.
async fn for_each_source_batch<State, F>(
    at: &ServerDb,
    source: &KeySource,
    initial_cursor: MigrationResumeCursor,
    cancel: &AtomicBool,
    checkpoint: &mut dyn CheckpointSink,
    state: &mut State,
    mut process_batch: F,
) -> Result<()>
where
    State: TransferLoopState,
    F: for<'a> FnMut(&'a mut State, Vec<String>) -> BoxFuture<'a, Result<BatchStep>>,
{
    match source {
        KeySource::Keys { keys } => {
            let mut offset = initial_cursor.completed_offset.min(keys.len());
            let mut processed = initial_cursor.processed_count;
            for chunk in keys[offset..].chunks(TRANSFER_BATCH_SIZE) {
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                let batch = chunk.to_vec();
                let batch_len = batch.len();
                let step = process_batch(state, batch).await?;
                if matches!(step, BatchStep::StopEarly) {
                    break;
                }
                offset += batch_len;
                processed += batch_len;
                let sink_state = state.sink_resume_state();
                checkpoint.on_checkpoint(MigrationResumeCursor {
                    completed_offset: offset,
                    processed_count: processed,
                    file_offset: sink_state.file_offset,
                    file_crc32: sink_state.file_crc32,
                    json_has_entries: sink_state.json_has_entries,
                    ..Default::default()
                });
            }
        }
        KeySource::Patterns { patterns, types } => {
            let pat_list: Vec<String> = if patterns.is_empty() {
                vec!["*".to_string()]
            } else {
                patterns.clone()
            };
            let type_list: Vec<Option<String>> = if types.is_empty() {
                vec![None]
            } else {
                types.iter().cloned().map(Some).collect()
            };
            let mut processed = initial_cursor.processed_count;
            let mut seen: AHashSet<String> = AHashSet::new();
            let start_pat = initial_cursor.pattern_index.min(pat_list.len());

            for (pat_ix, pattern) in pat_list.iter().enumerate().skip(start_pat) {
                let start_ty = if pat_ix == initial_cursor.pattern_index {
                    initial_cursor.type_index.min(type_list.len())
                } else {
                    0
                };
                for (ty_ix, key_type) in type_list.iter().enumerate().skip(start_ty) {
                    let mut cursors: Option<Vec<u64>> = if pat_ix == initial_cursor.pattern_index
                        && ty_ix == initial_cursor.type_index
                        && !initial_cursor.node_cursors.is_empty()
                    {
                        Some(initial_cursor.node_cursors.clone())
                    } else {
                        None
                    };
                    loop {
                        if cancel.load(Ordering::Acquire) {
                            return Ok(());
                        }
                        let (scanned, next_cursors, done) =
                            scan_pattern_batch(at, pattern.as_str(), key_type.as_deref(), cursors, TRANSFER_BATCH_SIZE)
                                .await?;
                        let batch: Vec<String> = scanned.into_iter().filter(|k| seen.insert(k.clone())).collect();
                        let mut stop_early = false;
                        if !batch.is_empty() {
                            let batch_len = batch.len();
                            let step = process_batch(state, batch).await?;
                            if matches!(step, BatchStep::StopEarly) {
                                stop_early = true;
                            } else {
                                processed += batch_len;
                            }
                        }
                        if stop_early {
                            return Ok(());
                        }
                        let (cp_pat_ix, cp_ty_ix, cp_cursors) = if done {
                            if ty_ix + 1 < type_list.len() {
                                (pat_ix, ty_ix + 1, Vec::new())
                            } else {
                                (pat_ix + 1, 0, Vec::new())
                            }
                        } else {
                            (pat_ix, ty_ix, next_cursors.clone())
                        };
                        let sink_state = state.sink_resume_state();
                        checkpoint.on_checkpoint(MigrationResumeCursor {
                            completed_offset: 0,
                            pattern_index: cp_pat_ix,
                            type_index: cp_ty_ix,
                            node_cursors: cp_cursors,
                            processed_count: processed,
                            file_offset: sink_state.file_offset,
                            file_crc32: sink_state.file_crc32,
                            json_has_entries: sink_state.json_has_entries,
                        });
                        if done {
                            break;
                        }
                        cursors = Some(next_cursors);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Evaluates `restore_or_recreate_chunk` (server-to-server copy) or
/// `restore_keys_chunk` (binary file import) and folds outcomes into one batch update.
async fn restore_dump_entries(
    src: Option<&ServerDb>,
    at: &ServerDb,
    entries: &[DumpEntry],
    conflict: ConflictMode,
    chunks_processed: usize,
) -> Result<TransferBatchUpdate> {
    let statuses = match src {
        Some(src) => restore_or_recreate_chunk(src, at, entries, conflict).await?,
        None => restore_keys_chunk(at, entries, conflict).await?,
    };
    let mut update = TransferBatchUpdate {
        chunks_processed,
        log_lines: Vec::with_capacity(entries.len()),
        ..Default::default()
    };
    for (entry, status) in entries.iter().zip(statuses.iter()) {
        let key = String::from_utf8_lossy(&entry.key).into_owned();
        let size = entry.payload.len() as u64;
        match status {
            RestoreStatus::Written => {
                update.keys_done += 1;
                update.bytes_done += size;
                update.log_lines.push(LogLine {
                    key,
                    bytes: size,
                    status: LogStatus::Ok,
                    message: None,
                });
            }
            RestoreStatus::Recreated => {
                update.keys_done += 1;
                update.bytes_done += size;
                update.log_lines.push(LogLine {
                    key,
                    bytes: size,
                    status: LogStatus::Ok,
                    message: Some("re-created by type: the target does not read this server's DUMP payloads".into()),
                });
            }
            RestoreStatus::Skipped => {
                update.keys_skipped += 1;
                update.log_lines.push(LogLine {
                    key,
                    bytes: size,
                    status: LogStatus::Skipped,
                    message: Some("already exists".into()),
                });
            }
            RestoreStatus::Failed(msg) => {
                update.keys_failed += 1;
                let message = if src.is_none() && is_foreign_payload(msg) {
                    format!(
                        "{msg} — the file was written by a server whose DUMP payloads this one cannot read \
                         (Redis and Valkey number their RDB versions apart); export as JSON to move keys between them"
                    )
                } else {
                    msg.clone()
                };
                update.log_lines.push(LogLine {
                    key,
                    bytes: size,
                    status: LogStatus::Failed,
                    message: Some(message),
                });
            }
        }
    }
    Ok(update)
}

/// Executes a resumable server-to-server copy transfer via `DUMP` +
/// `RESTORE` (with [`Logical copy`] fallback across incompatible flavors).
pub async fn run_copy_transfer(
    spec: CopyTransferSpec,
    ctl: TransferControl,
    timer: &dyn TransferTimer,
    checkpoint: &mut dyn CheckpointSink,
    progress_tx: Option<&Sender<TransferBatchUpdate>>,
) -> Result<TransferOutcome> {
    let mut progress = MigrationProgress {
        keys_total: spec.key_source.known_total(),
        keys_done: spec.initial_cursor.processed_count as u64,
        ..Default::default()
    };
    emit_initial_total(progress_tx, progress.keys_total, true).await;

    struct CopyLoop<'a> {
        src: &'a ServerDb,
        dst: &'a ServerDb,
        conflict: ConflictMode,
        ctl: &'a TransferControl,
        timer: &'a dyn TransferTimer,
        progress: &'a mut MigrationProgress,
        progress_tx: Option<&'a Sender<TransferBatchUpdate>>,
    }

    impl TransferLoopState for CopyLoop<'_> {
        fn sink_resume_state(&self) -> SinkResumeState {
            SinkResumeState::default()
        }
    }

    let mut loop_state = CopyLoop {
        src: &spec.source,
        dst: &spec.target,
        conflict: spec.conflict,
        ctl: &ctl,
        timer,
        progress: &mut progress,
        progress_tx,
    };

    for_each_source_batch(
        &spec.source,
        &spec.key_source,
        spec.initial_cursor,
        &ctl.cancel,
        checkpoint,
        &mut loop_state,
        |state, chunk| {
            Box::pin(async move {
                let batch_started_at = Instant::now();
                let entries = dump_keys_chunk(state.src, &chunk).await?;
                let dumped: AHashSet<&[u8]> = entries.iter().map(|e| e.key.as_slice()).collect();
                let missing: Vec<LogLine> = chunk
                    .iter()
                    .filter(|key| !dumped.contains(key.as_bytes()))
                    .map(|key| LogLine {
                        key: key.clone(),
                        bytes: 0,
                        status: LogStatus::Skipped,
                        message: Some("missing".into()),
                    })
                    .collect();

                let mut update =
                    restore_dump_entries(Some(state.src), state.dst, &entries, state.conflict, chunk.len()).await?;
                update.copied_keys = chunk.clone();
                if !missing.is_empty() {
                    update.keys_skipped += missing.len() as u64;
                    update.log_lines.extend(missing);
                }
                emit_update(state.progress, state.progress_tx, update).await;
                pace_and_wait_if_paused(state.ctl, chunk.len(), batch_started_at, state.timer).await;
                Ok(BatchStep::Continue)
            })
        },
    )
    .await?;

    Ok(TransferOutcome {
        progress,
        cancelled: ctl.cancel.load(Ordering::Acquire),
        stopped_early: false,
    })
}

/// Executes a readable JSON / CSV / Redis-script export transfer into `spec.sink`.
pub async fn run_readable_export_transfer<S: ReadableExportSink>(
    spec: ReadableExportSpec<S>,
    ctl: TransferControl,
    timer: &dyn TransferTimer,
    checkpoint: &mut dyn CheckpointSink,
    progress_tx: Option<&Sender<TransferBatchUpdate>>,
) -> Result<(TransferOutcome, S::Output)> {
    let mut progress = MigrationProgress {
        keys_total: spec.key_source.known_total(),
        keys_done: spec.initial_cursor.processed_count as u64,
        ..Default::default()
    };
    emit_initial_total(progress_tx, progress.keys_total, true).await;

    struct ReadableLoop<'a, S: ReadableExportSink> {
        src: &'a ServerDb,
        sink: Option<S>,
        stopped_early: bool,
        ctl: &'a TransferControl,
        timer: &'a dyn TransferTimer,
        progress: &'a mut MigrationProgress,
        progress_tx: Option<&'a Sender<TransferBatchUpdate>>,
    }

    impl<S: ReadableExportSink> TransferLoopState for ReadableLoop<'_, S> {
        fn sink_resume_state(&self) -> SinkResumeState {
            self.sink
                .as_ref()
                .map_or_else(SinkResumeState::default, S::resume_state)
        }
    }

    let mut loop_state = ReadableLoop {
        src: &spec.source,
        sink: Some(spec.sink),
        stopped_early: false,
        ctl: &ctl,
        timer,
        progress: &mut progress,
        progress_tx,
    };

    for_each_source_batch(
        &spec.source,
        &spec.key_source,
        spec.initial_cursor,
        &ctl.cancel,
        checkpoint,
        &mut loop_state,
        |state, chunk| {
            Box::pin(async move {
                let batch_started_at = Instant::now();
                let entries = read_readable_chunk(state.src, &chunk, ReadLimits::default()).await?;
                let sink = state.sink.as_mut().ok_or_else(|| Error::Invalid {
                    message: "readable export sink missing".to_string(),
                })?;
                let written = sink.write_batch(&entries).await?;
                let mut log_lines = Vec::with_capacity(chunk.len());
                let mut done = 0u64;
                let mut bytes_done = 0u64;
                let mut skipped = 0u64;

                for (ix, entry) in entries.iter().take(written.accepted_entries).enumerate() {
                    let bytes = written.entry_bytes.get(ix).copied().unwrap_or(0);
                    bytes_done += bytes;
                    if entry.value.is_some() {
                        done += 1;
                        log_lines.push(LogLine {
                            key: entry.key.clone(),
                            bytes,
                            status: LogStatus::Ok,
                            message: entry.truncated.then(|| "truncated".to_string()),
                        });
                    } else {
                        skipped += 1;
                        log_lines.push(LogLine {
                            key: entry.key.clone(),
                            bytes,
                            status: LogStatus::Skipped,
                            message: Some(entry.key_type.clone()),
                        });
                    }
                }
                let fetched: AHashSet<&str> = entries.iter().map(|e| e.key.as_str()).collect();
                for key in chunk.iter().filter(|k| !fetched.contains(k.as_str())) {
                    skipped += 1;
                    log_lines.push(LogLine {
                        key: key.clone(),
                        bytes: 0,
                        status: LogStatus::Skipped,
                        message: Some("missing".into()),
                    });
                }

                let update = TransferBatchUpdate {
                    chunks_processed: chunk.len(),
                    keys_done: done,
                    keys_skipped: skipped,
                    bytes_done,
                    log_lines,
                    ..Default::default()
                };
                emit_update(state.progress, state.progress_tx, update).await;

                if written.stopped_early {
                    state.stopped_early = true;
                    return Ok(BatchStep::StopEarly);
                }
                pace_and_wait_if_paused(state.ctl, chunk.len(), batch_started_at, state.timer).await;
                Ok(BatchStep::Continue)
            })
        },
    )
    .await?;

    let stopped_early = loop_state.stopped_early;
    let sink = loop_state.sink.take().ok_or_else(|| Error::Invalid {
        message: "readable export sink missing".to_string(),
    })?;
    let output = sink.finish().await?;

    Ok((
        TransferOutcome {
            progress,
            cancelled: ctl.cancel.load(Ordering::Acquire),
            stopped_early,
        },
        output,
    ))
}

/// Executes a readable JSON / CSV import transfer into `spec.target`.
pub async fn run_readable_import_transfer(
    spec: ReadableImportSpec,
    ctl: TransferControl,
    timer: &dyn TransferTimer,
    progress_tx: Option<&Sender<TransferBatchUpdate>>,
) -> Result<TransferOutcome> {
    let mut progress = MigrationProgress {
        keys_total: spec.entries.len() as u64,
        ..Default::default()
    };
    emit_initial_total(progress_tx, progress.keys_total, false).await;

    for chunk in spec.entries.chunks(TRANSFER_BATCH_SIZE) {
        if ctl.cancel.load(Ordering::Acquire) {
            break;
        }
        let batch_started_at = Instant::now();
        let statuses = write_readable_chunk(&spec.target, chunk, spec.conflict).await?;
        let mut update = TransferBatchUpdate {
            chunks_processed: chunk.len(),
            log_lines: Vec::with_capacity(chunk.len()),
            ..Default::default()
        };
        for (entry, status) in chunk.iter().zip(statuses) {
            let size = entry.approx_bytes();
            let (log_status, message) = match status {
                ReadableWriteStatus::Written => {
                    update.keys_done += 1;
                    update.bytes_done += size;
                    (LogStatus::Ok, None)
                }
                ReadableWriteStatus::SkippedExists => {
                    update.keys_skipped += 1;
                    (LogStatus::Skipped, Some("already exists".to_string()))
                }
                ReadableWriteStatus::SkippedTruncated => {
                    update.keys_skipped += 1;
                    (LogStatus::Skipped, Some("truncated in the export".to_string()))
                }
                ReadableWriteStatus::SkippedUnsupported => {
                    update.keys_skipped += 1;
                    (LogStatus::Skipped, Some(entry.key_type.clone()))
                }
                ReadableWriteStatus::SkippedEmpty => {
                    update.keys_skipped += 1;
                    (LogStatus::Skipped, Some("empty".to_string()))
                }
                ReadableWriteStatus::Failed(msg) => {
                    update.keys_failed += 1;
                    (LogStatus::Failed, Some(msg))
                }
            };
            update.log_lines.push(LogLine {
                key: entry.key.clone(),
                bytes: size,
                status: log_status,
                message,
            });
        }
        emit_update(&mut progress, progress_tx, update).await;
        pace_and_wait_if_paused(&ctl, chunk.len(), batch_started_at, timer).await;
    }

    Ok(TransferOutcome {
        progress,
        cancelled: ctl.cancel.load(Ordering::Acquire),
        stopped_early: false,
    })
}

/// Executes a framed `.zedis-dump` binary export transfer into `spec.sink`.
pub async fn run_binary_export_transfer<S: BinaryDumpSink>(
    spec: BinaryExportSpec<S>,
    ctl: TransferControl,
    timer: &dyn TransferTimer,
    checkpoint: &mut dyn CheckpointSink,
    progress_tx: Option<&Sender<TransferBatchUpdate>>,
) -> Result<(TransferOutcome, S::Output)> {
    let mut progress = MigrationProgress {
        keys_total: spec.key_source.known_total(),
        keys_done: spec.initial_cursor.processed_count as u64,
        ..Default::default()
    };
    emit_initial_total(progress_tx, progress.keys_total, true).await;

    struct BinaryLoop<'a, S: BinaryDumpSink> {
        src: &'a ServerDb,
        sink: Option<S>,
        stopped_early: bool,
        ctl: &'a TransferControl,
        timer: &'a dyn TransferTimer,
        progress: &'a mut MigrationProgress,
        progress_tx: Option<&'a Sender<TransferBatchUpdate>>,
    }

    impl<S: BinaryDumpSink> TransferLoopState for BinaryLoop<'_, S> {
        fn sink_resume_state(&self) -> SinkResumeState {
            self.sink
                .as_ref()
                .map_or_else(SinkResumeState::default, S::resume_state)
        }
    }

    let mut loop_state = BinaryLoop {
        src: &spec.source,
        sink: Some(spec.sink),
        stopped_early: false,
        ctl: &ctl,
        timer,
        progress: &mut progress,
        progress_tx,
    };

    for_each_source_batch(
        &spec.source,
        &spec.key_source,
        spec.initial_cursor,
        &ctl.cancel,
        checkpoint,
        &mut loop_state,
        |state, chunk| {
            Box::pin(async move {
                let batch_started_at = Instant::now();
                let entries = dump_keys_chunk(state.src, &chunk).await?;

                let sink = state.sink.as_mut().ok_or_else(|| Error::Invalid {
                    message: "binary export sink missing".to_string(),
                })?;
                let written = sink.write_batch(&entries).await?;
                let accepted = &entries[..written.accepted_entries];
                let dumped_count = accepted.len();
                let bytes_in_chunk: u64 = accepted.iter().map(|e| e.payload.len() as u64).sum();

                let mut log_lines: Vec<LogLine> = accepted
                    .iter()
                    .map(|entry| LogLine {
                        key: String::from_utf8_lossy(&entry.key).into_owned(),
                        bytes: entry.payload.len() as u64,
                        status: LogStatus::Ok,
                        message: None,
                    })
                    .collect();
                let skipped = chunk.len().saturating_sub(entries.len());
                if skipped > 0 {
                    let dumped_set: AHashSet<&[u8]> = entries.iter().map(|e| e.key.as_slice()).collect();
                    for key in chunk.iter().filter(|k| !dumped_set.contains(k.as_str().as_bytes())) {
                        log_lines.push(LogLine {
                            key: key.clone(),
                            bytes: 0,
                            status: LogStatus::Skipped,
                            message: Some("missing".into()),
                        });
                    }
                }
                let chunks_processed = if written.stopped_early {
                    dumped_count + skipped
                } else {
                    chunk.len()
                };

                emit_update(
                    state.progress,
                    state.progress_tx,
                    TransferBatchUpdate {
                        chunks_processed,
                        keys_done: dumped_count as u64,
                        keys_skipped: skipped as u64,
                        bytes_done: bytes_in_chunk,
                        log_lines,
                        ..Default::default()
                    },
                )
                .await;
                if written.stopped_early {
                    state.stopped_early = true;
                    return Ok(BatchStep::StopEarly);
                }
                pace_and_wait_if_paused(state.ctl, chunk.len(), batch_started_at, state.timer).await;
                Ok(BatchStep::Continue)
            })
        },
    )
    .await?;

    let stopped_early = loop_state.stopped_early;
    let sink = loop_state.sink.take().ok_or_else(|| Error::Invalid {
        message: "binary export sink missing".to_string(),
    })?;
    let output = sink.finish().await?;

    Ok((
        TransferOutcome {
            progress,
            cancelled: ctl.cancel.load(Ordering::Acquire),
            stopped_early,
        },
        output,
    ))
}

/// Executes a framed `.zedis-dump` binary import transfer using the current wall clock.
pub async fn run_binary_import_transfer<S: BinaryDumpSource>(
    spec: BinaryImportSpec<S>,
    ctl: TransferControl,
    timer: &dyn TransferTimer,
    progress_tx: Option<&Sender<TransferBatchUpdate>>,
) -> Result<TransferOutcome> {
    run_binary_import_transfer_at(spec, ctl, timer, progress_tx, None).await
}

/// Same as [`run_binary_import_transfer`] with an optional pinned `now_ms` for
/// deterministic TTL-expiry testing.
pub async fn run_binary_import_transfer_at<S: BinaryDumpSource>(
    mut spec: BinaryImportSpec<S>,
    ctl: TransferControl,
    timer: &dyn TransferTimer,
    progress_tx: Option<&Sender<TransferBatchUpdate>>,
    fixed_now_ms: Option<i64>,
) -> Result<TransferOutcome> {
    let header_total = spec.source.header().key_count;
    let dumped_at_ms = spec.source.header().created_at_ms;
    let mut progress = MigrationProgress {
        keys_total: header_total,
        ..Default::default()
    };
    emit_initial_total(progress_tx, header_total, false).await;

    loop {
        if ctl.cancel.load(Ordering::Acquire) {
            break;
        }
        let batch_started_at = Instant::now();
        let (mut batch, eof) = spec.source.read_batch(TRANSFER_BATCH_SIZE).await?;
        if batch.is_empty() {
            break;
        }
        let batch_len = batch.len();
        let now_ms = fixed_now_ms.unwrap_or_else(|| jiff::Timestamp::now().as_millisecond());
        let mut expired = Vec::new();
        batch.retain_mut(|entry| match ttl_left(entry.pttl_ms, dumped_at_ms, now_ms) {
            Some(left) => {
                entry.pttl_ms = left;
                true
            }
            None => {
                expired.push(LogLine {
                    key: String::from_utf8_lossy(&entry.key).into_owned(),
                    bytes: 0,
                    status: LogStatus::Skipped,
                    message: Some("expired".into()),
                });
                false
            }
        });
        if !expired.is_empty() {
            emit_update(
                &mut progress,
                progress_tx,
                TransferBatchUpdate {
                    keys_skipped: expired.len() as u64,
                    log_lines: expired,
                    ..Default::default()
                },
            )
            .await;
        }
        let update = restore_dump_entries(None, &spec.target, &batch, spec.conflict, batch_len).await?;
        emit_update(&mut progress, progress_tx, update).await;
        pace_and_wait_if_paused(&ctl, batch_len, batch_started_at, timer).await;
        if eof {
            break;
        }
    }

    Ok(TransferOutcome {
        progress,
        cancelled: ctl.cancel.load(Ordering::Acquire),
        stopped_early: false,
    })
}

/// Checks destination conflicts for parsed readable import entries.
#[cfg(any(test, target_family = "wasm"))]
pub async fn preview_readable_entries_conflicts(
    at: &ServerDb,
    entries: &[ReadableEntry],
    sample_limit: usize,
    cancel: &AtomicBool,
) -> Result<ConflictPreview> {
    let keys: Vec<String> = entries.iter().map(|entry| entry.key.clone()).collect();
    Ok(preview_key_conflicts(at.server_id(), at.db(), &keys, sample_limit, cancel).await?)
}

/// Replicates one live keyspace event (`"del"`/`"expired"`/`"evicted"` vs mutation)
/// from `source_at` to `target_at`.
#[cfg(not(target_family = "wasm"))]
pub async fn apply_follow_event(source_at: &ServerDb, target_at: &ServerDb, key: String, event: &str) -> Result<()> {
    if matches!(event, "del" | "expired" | "evicted") {
        delete_keys(target_at, vec![key]).await?;
    } else {
        copy_keys_batch(
            source_at,
            target_at,
            std::slice::from_ref(&key),
            ConflictMode::Overwrite,
        )
        .await?;
    }
    Ok(())
}
