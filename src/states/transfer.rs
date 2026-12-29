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

//! Headless, GPUI-free key transfer domain types, sink/checkpoint/timer seams,
//! and batch execution runners shared across desktop migrations and browser
//! key export/copy/import dialogs.

use crate::connection::{DumpEntry, DumpHeader, ReadableEntry, ServerDb};
use crate::error::Error;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

mod runner;
mod sinks;
#[cfg(all(test, not(target_family = "wasm")))]
mod tests;

#[cfg(not(target_family = "wasm"))]
pub use runner::apply_follow_event;
#[cfg(any(test, target_family = "wasm"))]
pub use runner::preview_readable_entries_conflicts;
pub use runner::{
    BinaryExportSpec, BinaryImportSpec, CopyTransferSpec, ReadableExportSpec, ReadableImportSpec,
    run_binary_export_transfer, run_binary_import_transfer, run_binary_import_transfer_at, run_copy_transfer,
    run_readable_export_transfer, run_readable_import_transfer,
};
#[cfg(not(target_family = "wasm"))]
pub use sinks::{DesktopFileBinarySink, DesktopFileBinarySource, DesktopFileReadableSink, SyncCheckpoint};
#[cfg(any(test, target_family = "wasm"))]
pub use sinks::{
    MemoryBinaryOutput, MemoryBinarySink, MemoryBinarySource, MemoryReadableOutput, MemoryReadableSink, NoopCheckpoint,
};

/// Number of keys read, dumped, restored, or imported per batch round trip.
pub const TRANSFER_BATCH_SIZE: usize = 64;

pub(crate) type Result<T, E = Error> = std::result::Result<T, E>;

/// Optional throughput cap (keys/s) so a bulk export, import, or copy does
/// not saturate a shared or production server.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationThrottle {
    #[default]
    Unlimited,
    Rate1000,
    Rate200,
    Rate50,
}

impl MigrationThrottle {
    pub const ALL: [MigrationThrottle; 4] = [
        MigrationThrottle::Unlimited,
        MigrationThrottle::Rate1000,
        MigrationThrottle::Rate200,
        MigrationThrottle::Rate50,
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&t| t == self).unwrap_or(0)
    }

    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or(MigrationThrottle::Unlimited)
    }

    pub fn keys_per_sec(self) -> u32 {
        match self {
            Self::Unlimited => 0,
            Self::Rate1000 => 1000,
            Self::Rate200 => 200,
            Self::Rate50 => 50,
        }
    }
}

/// Text/structured formats shared between desktop file exports and browser downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadableExportFormat {
    Json,
    Csv,
    CommandScript,
}

impl ReadableExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Csv => "csv",
            Self::CommandScript => "redis",
        }
    }
}

/// Output format for export jobs. `Binary` is the framed DUMP/RESTORE
/// bundle (machine migration, re-importable); `Json` / `Csv` / `CommandScript`
/// are the human-readable value exports for eyes and downstream tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    #[default]
    Binary,
    Json,
    Csv,
    CommandScript,
}

impl ExportFormat {
    /// Position in the format radio group.
    pub fn index(self) -> usize {
        match self {
            ExportFormat::Binary => 0,
            ExportFormat::Json => 1,
            ExportFormat::Csv => 2,
            ExportFormat::CommandScript => 3,
        }
    }

    pub fn from_index(index: usize) -> Self {
        match index {
            1 => ExportFormat::Json,
            2 => ExportFormat::Csv,
            3 => ExportFormat::CommandScript,
            _ => ExportFormat::Binary,
        }
    }

    /// Suggested file extension.
    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Binary => "zedis-dump",
            ExportFormat::Json => "json",
            ExportFormat::Csv => "csv",
            ExportFormat::CommandScript => "redis",
        }
    }

    pub fn readable(self) -> Option<ReadableExportFormat> {
        match self {
            ExportFormat::Binary => None,
            ExportFormat::Json => Some(ReadableExportFormat::Json),
            ExportFormat::Csv => Some(ReadableExportFormat::Csv),
            ExportFormat::CommandScript => Some(ReadableExportFormat::CommandScript),
        }
    }
}

/// Source of keys for an Export or Copy job: an explicit key list (selection /
/// loaded tree) or a streaming `SCAN` over one or more glob patterns and
/// optional Redis types.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeySource {
    Keys {
        keys: Vec<String>,
    },
    Patterns {
        patterns: Vec<String>,
        /// Optional Redis key types (e.g. `"string"`, `"hash"`, `"list"`,
        /// `"set"`, `"zset"`, `"stream"`, `"ReJSON-RL"`). Empty means all types.
        #[serde(default)]
        types: Vec<String>,
    },
}

impl Default for KeySource {
    fn default() -> Self {
        Self::Keys { keys: Vec::new() }
    }
}

impl KeySource {
    pub fn keys(keys: Vec<String>) -> Self {
        Self::Keys { keys }
    }

    pub fn patterns(patterns: Vec<String>, types: Vec<String>) -> Self {
        Self::Patterns { patterns, types }
    }

    pub fn is_patterns(&self) -> bool {
        matches!(self, Self::Patterns { .. })
    }

    /// Total known keys up front (`0` when streaming over patterns).
    pub fn known_total(&self) -> u64 {
        match self {
            Self::Keys { keys } => keys.len() as u64,
            Self::Patterns { .. } => 0,
        }
    }

    /// Parses comma- or whitespace-separated glob patterns from a text input.
    /// Defaults to `["*"]` when the input is blank.
    pub fn parse_patterns_input(input: &str) -> Vec<String> {
        let parsed: Vec<String> = input
            .split(|c: char| c == ',' || c.is_whitespace())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if parsed.is_empty() {
            vec!["*".to_string()]
        } else {
            parsed
        }
    }
}

/// Persisted batch cursor for resuming an interrupted Export or Copy job.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MigrationResumeCursor {
    /// For `KeySource::Keys`: offset into `keys` already processed.
    pub completed_offset: usize,
    /// For `KeySource::Patterns`: active pattern index in `patterns`.
    pub pattern_index: usize,
    /// For `KeySource::Patterns`: active type index in `types`.
    pub type_index: usize,
    /// For `KeySource::Patterns`: per-master SCAN cursors (`empty` means start
    /// from cursor 0 on `(pattern_index, type_index)`).
    pub node_cursors: Vec<u64>,
    /// Total keys processed across completed batches.
    pub processed_count: usize,
    /// Exact flushed byte offset of a desktop export file (`None` when
    /// starting fresh or for server-to-server copy).
    pub file_offset: Option<u64>,
    /// Running IEEE CRC32 of the flushed `.zedis-dump` prefix before `file_offset`.
    pub file_crc32: Option<u32>,
    /// Whether at least one JSON array item was written before `file_offset`.
    pub json_has_entries: bool,
}

/// Flushed file-position state exposed by export sinks for checkpoints.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SinkResumeState {
    pub file_offset: Option<u64>,
    pub file_crc32: Option<u32>,
    pub json_has_entries: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogStatus {
    Ok,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub key: String,
    pub bytes: u64,
    pub status: LogStatus,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationProgress {
    pub keys_total: u64,
    pub keys_done: u64,
    pub keys_skipped: u64,
    pub keys_failed: u64,
    pub bytes_done: u64,
}

impl MigrationProgress {
    pub fn apply_batch(&mut self, batch: &TransferBatchUpdate) {
        if let Some(total) = batch.keys_total {
            self.keys_total = total;
        }
        self.keys_done += batch.keys_done;
        self.keys_skipped += batch.keys_skipped;
        self.keys_failed += batch.keys_failed;
        self.bytes_done += batch.bytes_done;
    }
}

/// Incremental batch delta emitted by transfer runners over a progress channel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransferBatchUpdate {
    pub keys_total: Option<u64>,
    pub reset_keys_done: bool,
    pub chunks_processed: usize,
    pub keys_done: u64,
    pub keys_skipped: u64,
    pub keys_failed: u64,
    pub bytes_done: u64,
    pub log_lines: Vec<LogLine>,
    pub copied_keys: Vec<String>,
}

/// Shared throttle, pause, and cancellation control flags for one transfer run.
#[derive(Clone, Default)]
pub struct TransferControl {
    pub throttle: MigrationThrottle,
    pub paused: Arc<AtomicBool>,
    pub cancel: Arc<AtomicBool>,
}

/// Summary returned when a transfer runner finishes or stops early.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransferOutcome {
    pub progress: MigrationProgress,
    pub cancelled: bool,
    pub stopped_early: bool,
}

/// Target-agnostic timer seam for throttling and pause polling.
pub trait TransferTimer: Send + Sync {
    fn sleep(&self, duration: Duration) -> BoxFuture<'_, ()>;
}

/// Seam recording durable resume cursors after each finished source batch.
pub trait CheckpointSink: Send {
    fn on_checkpoint(&mut self, cursor: MigrationResumeCursor);
}

/// Per-batch write result returned by a [`ReadableExportSink`].
#[derive(Debug, Clone, Default)]
pub struct ReadableBatchWrite {
    pub entry_bytes: Vec<u64>,
    pub accepted_entries: usize,
    pub stopped_early: bool,
}

/// Destination seam for readable JSON / CSV / Redis-script exports.
pub trait ReadableExportSink: Send {
    type Output: Send + 'static;

    fn write_batch<'a>(&'a mut self, entries: &'a [ReadableEntry]) -> BoxFuture<'a, Result<ReadableBatchWrite>>;

    fn resume_state(&self) -> SinkResumeState {
        SinkResumeState::default()
    }

    fn finish(self) -> BoxFuture<'static, Result<Self::Output>>;
}

/// Per-batch write result returned by a [`BinaryDumpSink`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BinaryBatchWrite {
    pub accepted_entries: usize,
    pub stopped_early: bool,
}

/// Destination seam for framed `.zedis-dump` binary exports.
pub trait BinaryDumpSink: Send {
    type Output: Send + 'static;

    fn write_batch<'a>(&'a mut self, entries: &'a [DumpEntry]) -> BoxFuture<'a, Result<BinaryBatchWrite>>;

    fn resume_state(&self) -> SinkResumeState {
        SinkResumeState::default()
    }

    fn finish(self) -> BoxFuture<'static, Result<Self::Output>>;
}

/// Source seam for framed `.zedis-dump` binary imports.
pub trait BinaryDumpSource: Send {
    fn header(&self) -> &DumpHeader;

    fn read_batch(&mut self, max_entries: usize) -> BoxFuture<'_, Result<(Vec<DumpEntry>, bool)>>;
}

/// Parameters specifying the source database for a transfer run.
#[derive(Debug, Clone)]
pub struct TransferSourceDb {
    pub at: ServerDb,
    pub source: KeySource,
}
