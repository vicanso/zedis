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

//! Headless unit tests exercising [`super::runner`] and [`super::sinks`] over
//! [`ScriptedRespCarrier`] and in-memory sinks/timers.

use super::*;
use crate::connection::{
    ConflictMode, DumpHeader, DumpReader, ImportFormat, RedisServer, ScriptedRespCarrier, TestServerGuard,
    parse_readable_entries, preview_dump_bytes_conflicts, register_test_server, resp_array, resp_bulk,
};
use futures::executor::block_on;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use web_time::Instant;

#[derive(Default)]
struct MemoryCheckpointSink {
    cursors: Vec<MigrationResumeCursor>,
}

impl CheckpointSink for MemoryCheckpointSink {
    fn on_checkpoint(&mut self, cursor: MigrationResumeCursor) {
        self.cursors.push(cursor);
    }
}

struct InstantRecordingTimer {
    sleeps: Mutex<Vec<Duration>>,
    on_sleep: Option<Box<dyn Fn(usize, Duration) + Send + Sync>>,
}

impl InstantRecordingTimer {
    fn new() -> Self {
        Self {
            sleeps: Mutex::new(Vec::new()),
            on_sleep: None,
        }
    }

    fn with_hook(hook: impl Fn(usize, Duration) + Send + Sync + 'static) -> Self {
        Self {
            sleeps: Mutex::new(Vec::new()),
            on_sleep: Some(Box::new(hook)),
        }
    }

    fn recorded(&self) -> Vec<Duration> {
        self.sleeps.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl TransferTimer for InstantRecordingTimer {
    fn sleep(&self, duration: Duration) -> BoxFuture<'_, ()> {
        let count = {
            let mut guard = self.sleeps.lock().unwrap_or_else(PoisonError::into_inner);
            guard.push(duration);
            guard.len()
        };
        if let Some(hook) = &self.on_sleep {
            hook(count, duration);
        }
        Box::pin(async {})
    }
}

fn new_carrier_pair() -> (
    Arc<ScriptedRespCarrier>,
    TestServerGuard,
    Arc<ScriptedRespCarrier>,
    TestServerGuard,
) {
    let src_carrier = ScriptedRespCarrier::standalone("8.0.0");
    let dst_carrier = ScriptedRespCarrier::standalone("8.0.0");
    let src_guard = register_test_server(RedisServer::default(), src_carrier.clone());
    let dst_guard = register_test_server(RedisServer::default(), dst_carrier.clone());
    (src_carrier, src_guard, dst_carrier, dst_guard)
}

#[test]
fn copy_handles_written_recreated_skipped_and_missing_keys() {
    let (src_carrier, src_guard, dst_carrier, dst_guard) = new_carrier_pair();

    // k1: plain DUMP/RESTORE Written
    src_carrier.on_command(&["PTTL", "k1"], b":-1\r\n");
    src_carrier.on_command(&["TYPE", "k1"], b"+string\r\n");
    src_carrier.on_command(&["DUMP", "k1"], resp_bulk(b"payload-1"));
    dst_carrier.on_command(&["RESTORE", "k1"], b"+OK\r\n");

    // k2: foreign payload triggers logical copy (re-created by type from source)
    src_carrier.on_command(&["PTTL", "k2"], b":5000\r\n");
    src_carrier.on_command(&["TYPE", "k2"], b"+string\r\n");
    src_carrier.on_command(&["DUMP", "k2"], resp_bulk(b"foreign-payload"));
    src_carrier.on_command(&["GET", "k2"], resp_bulk(b"logical-val"));
    dst_carrier.on_command(
        &["RESTORE", "k2"],
        b"-ERR DUMP payload version or checksum are wrong\r\n",
    );
    dst_carrier.on_command(&["SET", "k2"], b"+OK\r\n");
    dst_carrier.on_command(&["PEXPIRE", "k2"], b":1\r\n");

    // k3: BUSYKEY skipped when ConflictMode::Skip
    src_carrier.on_command(&["PTTL", "k3"], b":-1\r\n");
    src_carrier.on_command(&["TYPE", "k3"], b"+string\r\n");
    src_carrier.on_command(&["DUMP", "k3"], resp_bulk(b"payload-3"));
    dst_carrier.on_command(&["RESTORE", "k3"], b"-BUSYKEY Target key name already exists.\r\n");

    // k4: vanished on source (DUMP -> nil)
    src_carrier.on_command(&["DUMP", "k4"], b"$-1\r\n");

    let timer = InstantRecordingTimer::new();
    let mut cp = MemoryCheckpointSink::default();
    let (tx, rx) = crate::helpers::channel::unbounded();

    let outcome = block_on(run_copy_transfer(
        CopyTransferSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            target: ServerDb::new(dst_guard.server_id(), 0),
            key_source: KeySource::keys(vec!["k1".into(), "k2".into(), "k3".into(), "k4".into()]),
            initial_cursor: MigrationResumeCursor::default(),
            conflict: ConflictMode::Skip,
        },
        TransferControl::default(),
        &timer,
        &mut cp,
        Some(&tx),
    ))
    .expect("copy succeeds");
    drop(tx);

    assert!(!outcome.cancelled);
    assert_eq!(outcome.progress.keys_total, 4);
    assert_eq!(outcome.progress.keys_done, 2);
    assert_eq!(outcome.progress.keys_skipped, 2);
    assert_eq!(outcome.progress.keys_failed, 0);
    assert_eq!(cp.cursors.len(), 1);
    assert_eq!(cp.cursors[0].completed_offset, 4);

    let mut batches = Vec::new();
    while let Ok(u) = rx.try_recv() {
        batches.push(u);
    }
    let logs: Vec<&LogLine> = batches.iter().flat_map(|b| b.log_lines.iter()).collect();
    assert!(logs.iter().any(|l| l.key == "k2"
        && l.status == LogStatus::Ok
        && l.message.as_deref().is_some_and(|m| m.contains("re-created"))));
    assert!(
        logs.iter()
            .any(|l| l.key == "k3" && l.status == LogStatus::Skipped && l.message.as_deref() == Some("already exists"))
    );
    assert!(
        logs.iter()
            .any(|l| l.key == "k4" && l.status == LogStatus::Skipped && l.message.as_deref() == Some("missing"))
    );
}

#[test]
fn pattern_copy_cancels_at_checkpoint_and_resumes_without_duplicates() {
    let (src_carrier, src_guard, dst_carrier, dst_guard) = new_carrier_pair();

    // First SCAN page returns cursor "42" and ["p:1", "p:2"]; second SCAN page returns cursor "0" and ["p:3"].
    src_carrier.enqueue_reply(
        &["SCAN", "0"],
        resp_array(&[
            resp_bulk(b"42").as_slice(),
            resp_array(&[resp_bulk(b"p:1").as_slice(), resp_bulk(b"p:2").as_slice()]).as_slice(),
        ]),
    );
    src_carrier.enqueue_reply(
        &["SCAN", "42"],
        resp_array(&[
            resp_bulk(b"0").as_slice(),
            resp_array(&[resp_bulk(b"p:2").as_slice(), resp_bulk(b"p:3").as_slice()]).as_slice(),
        ]),
    );
    for key in ["p:1", "p:2", "p:3"] {
        src_carrier.on_command(&["PTTL", key], b":-1\r\n");
        src_carrier.on_command(&["TYPE", key], b"+string\r\n");
        src_carrier.on_command(&["DUMP", key], resp_bulk(b"payload"));
        dst_carrier.on_command(&["RESTORE", key], b"+OK\r\n");
    }

    // Cancel after the first batch completes by hooking checkpoint save on pattern scan.
    let ctl = TransferControl::default();
    let cancel_after_first = ctl.cancel.clone();
    struct CancellingCheckpoint {
        recorded: Vec<MigrationResumeCursor>,
        cancel: Arc<AtomicBool>,
    }
    impl CheckpointSink for CancellingCheckpoint {
        fn on_checkpoint(&mut self, cursor: MigrationResumeCursor) {
            self.recorded.push(cursor);
            self.cancel.store(true, Ordering::Release);
        }
    }
    let mut cp = CancellingCheckpoint {
        recorded: Vec::new(),
        cancel: cancel_after_first,
    };
    let timer = InstantRecordingTimer::new();

    let first_outcome = block_on(run_copy_transfer(
        CopyTransferSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            target: ServerDb::new(dst_guard.server_id(), 0),
            key_source: KeySource::patterns(vec!["p:*".into()], Vec::new()),
            initial_cursor: MigrationResumeCursor::default(),
            conflict: ConflictMode::Skip,
        },
        ctl,
        &timer,
        &mut cp,
        None,
    ))
    .expect("first run succeeds");

    assert!(first_outcome.cancelled);
    assert_eq!(first_outcome.progress.keys_done, 2);
    assert_eq!(cp.recorded.len(), 1);
    let resume_cursor = cp.recorded[0].clone();
    assert_eq!(resume_cursor.node_cursors, vec![42]);
    assert_eq!(resume_cursor.processed_count, 2);

    // Resume from checkpoint: should scan cursor 42 once and restore p:2/p:3 cleanly without re-running p:1.
    let mut resume_cp = MemoryCheckpointSink::default();
    let second_outcome = block_on(run_copy_transfer(
        CopyTransferSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            target: ServerDb::new(dst_guard.server_id(), 0),
            key_source: KeySource::patterns(vec!["p:*".into()], Vec::new()),
            initial_cursor: resume_cursor,
            conflict: ConflictMode::Skip,
        },
        TransferControl::default(),
        &timer,
        &mut resume_cp,
        None,
    ))
    .expect("resume succeeds");

    assert!(!second_outcome.cancelled);
    assert_eq!(second_outcome.progress.keys_done, 4); // 2 resumed + 2 written on resume page
    let dst_restores: Vec<String> = dst_carrier
        .recorded_commands()
        .into_iter()
        .filter(|args| args.first().map(String::as_str) == Some("RESTORE"))
        .filter_map(|args| args.get(1).cloned())
        .collect();
    assert_eq!(dst_restores, vec!["p:1", "p:2", "p:2", "p:3"]);
    assert!(!dst_restores[2..].contains(&"p:1".to_string()));
}

#[test]
fn readable_json_round_trip_and_memory_cap_stop_early() {
    let (src_carrier, src_guard, dst_carrier, dst_guard) = new_carrier_pair();

    // s1: string, r1: module (value None), s2: string
    src_carrier.on_command(&["TYPE", "s1"], b"+string\r\n");
    src_carrier.on_command(&["PTTL", "s1"], b":-1\r\n");
    src_carrier.on_command(&["GET", "s1"], resp_bulk(b"hello"));

    src_carrier.on_command(&["TYPE", "r1"], b"+ReJSON-RL\r\n");
    src_carrier.on_command(&["PTTL", "r1"], b":-1\r\n");

    src_carrier.on_command(&["TYPE", "s2"], b"+string\r\n");
    src_carrier.on_command(&["PTTL", "s2"], b":10000\r\n");
    src_carrier.on_command(&["GET", "s2"], resp_bulk(b"world"));

    let timer = InstantRecordingTimer::new();
    let mut cp = NoopCheckpoint;

    let (export_outcome, output) = block_on(run_readable_export_transfer(
        ReadableExportSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            key_source: KeySource::keys(vec!["s1".into(), "r1".into(), "s2".into()]),
            initial_cursor: MigrationResumeCursor::default(),
            sink: MemoryReadableSink::new(ReadableExportFormat::Json, 64_000_000),
        },
        TransferControl::default(),
        &timer,
        &mut cp,
        None,
    ))
    .expect("readable export succeeds");

    assert!(!export_outcome.stopped_early);
    assert_eq!(export_outcome.progress.keys_done, 2);
    assert_eq!(export_outcome.progress.keys_skipped, 1);
    assert_eq!(output.exported, 3);

    // Import exported JSON back into destination where s1 already exists (Skip).
    let mut entries = parse_readable_entries(&output.text, ImportFormat::Json).expect("parse exported json");
    assert_eq!(entries.len(), 3);
    // Add one truncated entry to verify SkippedTruncated handling too.
    entries.push(ReadableEntry {
        key: "trunc:1".to_string(),
        key_type: "list".to_string(),
        pttl_ms: -1,
        value: Some(crate::connection::ReadableValue::List(vec!["a".into()])),
        truncated: true,
    });

    dst_carrier.on_command(&["EXISTS", "s1"], b":1\r\n");
    dst_carrier.on_command(&["EXISTS", "s2"], b":0\r\n");
    dst_carrier.on_command(&["SET", "s2"], b"+OK\r\n");
    dst_carrier.on_command(&["PEXPIRE", "s2"], b":1\r\n");

    let import_outcome = block_on(run_readable_import_transfer(
        ReadableImportSpec {
            target: ServerDb::new(dst_guard.server_id(), 0),
            entries,
            conflict: ConflictMode::Skip,
        },
        TransferControl::default(),
        &timer,
        None,
    ))
    .expect("readable import succeeds");

    assert_eq!(import_outcome.progress.keys_total, 4);
    assert_eq!(import_outcome.progress.keys_done, 1); // s2
    assert_eq!(import_outcome.progress.keys_skipped, 3); // s1 exists, r1 unsupported, trunc:1 truncated

    // Capped export stops early once max_bytes is reached and still produces valid JSON.
    let (capped_outcome, capped_out) = block_on(run_readable_export_transfer(
        ReadableExportSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            key_source: KeySource::keys(vec!["s1".into(), "r1".into(), "s2".into()]),
            initial_cursor: MigrationResumeCursor::default(),
            sink: MemoryReadableSink::new(ReadableExportFormat::Json, 90),
        },
        TransferControl::default(),
        &timer,
        &mut cp,
        None,
    ))
    .expect("capped export succeeds");
    assert!(capped_outcome.stopped_early);
    assert!(capped_out.stopped_early);
    assert_eq!(capped_out.exported, 1);
    let parsed: serde_json::Value = serde_json::from_str(&capped_out.text).expect("valid closing json array");
    assert_eq!(parsed.as_array().map(Vec::len), Some(1));
}

#[test]
fn binary_dump_and_import_skips_expired_keys_using_ttl_left() {
    let (src_carrier, src_guard, dst_carrier, dst_guard) = new_carrier_pair();

    // k-live: persistent TTL (-1)
    src_carrier.on_command(&["PTTL", "k-live"], b":-1\r\n");
    src_carrier.on_command(&["TYPE", "k-live"], b"+string\r\n");
    src_carrier.on_command(&["DUMP", "k-live"], resp_bulk(b"live-dump"));

    // k-exp: 500ms left when dumped at t = 1_000_000 -> expired by t = 1_002_000
    src_carrier.on_command(&["PTTL", "k-exp"], b":500\r\n");
    src_carrier.on_command(&["TYPE", "k-exp"], b"+string\r\n");
    src_carrier.on_command(&["DUMP", "k-exp"], resp_bulk(b"exp-dump"));

    let header = DumpHeader {
        format_version: 1,
        source_server_name: "src".to_string(),
        source_redis_version: "8.0.0".to_string(),
        source_db: 0,
        key_count: 2,
        created_at_ms: 1_000_000,
    };
    let timer = InstantRecordingTimer::new();
    let mut cp = MemoryCheckpointSink::default();

    let (export_outcome, archive_output) = block_on(run_binary_export_transfer(
        BinaryExportSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            key_source: KeySource::keys(vec!["k-live".into(), "k-exp".into()]),
            initial_cursor: MigrationResumeCursor::default(),
            sink: MemoryBinarySink::new(&header, 64_000_000).expect("sink"),
        },
        TransferControl::default(),
        &timer,
        &mut cp,
        None,
    ))
    .expect("binary export succeeds");
    assert_eq!(export_outcome.progress.keys_done, 2);
    assert!(!export_outcome.stopped_early);
    assert_eq!(archive_output.exported, 2);

    dst_carrier.on_command(&["RESTORE", "k-live"], b"+OK\r\n");
    let import_outcome = block_on(run_binary_import_transfer_at(
        BinaryImportSpec {
            target: ServerDb::new(dst_guard.server_id(), 0),
            source: MemoryBinarySource::open(archive_output.bytes, 64_000_000).expect("open archive"),
            conflict: ConflictMode::Skip,
        },
        TransferControl::default(),
        &timer,
        None,
        Some(1_002_000),
    ))
    .expect("binary import succeeds");

    assert_eq!(import_outcome.progress.keys_total, 2);
    assert_eq!(import_outcome.progress.keys_done, 1);
    assert_eq!(import_outcome.progress.keys_skipped, 1);

    let restored_keys: Vec<String> = dst_carrier
        .recorded_commands()
        .into_iter()
        .filter(|args| args.first().map(String::as_str) == Some("RESTORE"))
        .filter_map(|args| args.get(1).cloned())
        .collect();
    assert_eq!(restored_keys, vec!["k-live"]);
}

#[test]
fn memory_binary_sink_and_source_round_trip_preview_and_enforce_byte_cap() {
    let (src_carrier, src_guard, dst_carrier, dst_guard) = new_carrier_pair();

    for (key, payload) in [("b1", vec![0x10; 48]), ("b2", vec![0x20; 48]), ("b3", vec![0x30; 48])] {
        src_carrier.on_command(&["PTTL", key], b":-1\r\n");
        src_carrier.on_command(&["TYPE", key], b"+string\r\n");
        src_carrier.on_command(&["DUMP", key], resp_bulk(&payload));
    }

    let header = DumpHeader {
        format_version: 1,
        source_server_name: "web-src".to_string(),
        source_redis_version: "8.0.0".to_string(),
        source_db: 0,
        key_count: 3,
        created_at_ms: 0,
    };
    let timer = InstantRecordingTimer::new();
    let mut cp = NoopCheckpoint;

    // 1. Full in-memory binary export -> conflict preview -> import round-trip.
    let (full_outcome, full_out) = block_on(run_binary_export_transfer(
        BinaryExportSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            key_source: KeySource::keys(vec!["b1".into(), "b2".into(), "b3".into()]),
            initial_cursor: MigrationResumeCursor::default(),
            sink: MemoryBinarySink::new(&header, 64_000_000).expect("full sink"),
        },
        TransferControl::default(),
        &timer,
        &mut cp,
        None,
    ))
    .expect("full binary export");
    assert!(!full_outcome.stopped_early);
    assert_eq!(full_out.exported, 3);
    let (_, counted) = MemoryBinarySource::validate_and_count(&full_out.bytes, 64_000_000).expect("validate archive");
    assert_eq!(counted, 3);

    dst_carrier.on_command(&["EXISTS", "b1"], b":1\r\n");
    dst_carrier.on_command(&["EXISTS", "b2"], b":0\r\n");
    dst_carrier.on_command(&["EXISTS", "b3"], b":0\r\n");
    let cancel = AtomicBool::new(false);
    let preview = block_on(preview_dump_bytes_conflicts(
        &ServerDb::new(dst_guard.server_id(), 0),
        &full_out.bytes,
        10,
        &cancel,
    ))
    .expect("preview dump bytes conflicts");
    assert_eq!(preview.total, 3);
    assert_eq!(preview.conflicting, 1);
    assert_eq!(preview.free, 2);
    assert_eq!(preview.sample_keys, vec!["b1"]);

    // b1: BUSYKEY -> skipped; b2: RESTORE ok; b3: single-key error -> recorded as failed without aborting b2.
    dst_carrier.on_command(&["RESTORE", "b1"], b"-BUSYKEY Target key name already exists.\r\n");
    dst_carrier.on_command(&["RESTORE", "b2"], b"+OK\r\n");
    dst_carrier.on_command(&["RESTORE", "b3"], b"-ERR payload exceeds limit\r\n");

    let import_outcome = block_on(run_binary_import_transfer(
        BinaryImportSpec {
            target: ServerDb::new(dst_guard.server_id(), 0),
            source: MemoryBinarySource::open(full_out.bytes.clone(), 64_000_000).expect("open full archive"),
            conflict: ConflictMode::Skip,
        },
        TransferControl::default(),
        &timer,
        None,
    ))
    .expect("binary import");
    assert_eq!(import_outcome.progress.keys_done, 1);
    assert_eq!(import_outcome.progress.keys_skipped, 1);
    assert_eq!(import_outcome.progress.keys_failed, 1);

    // 2. MemoryBinarySource enforces max_bytes cap.
    assert!(MemoryBinarySource::open(full_out.bytes.clone(), full_out.bytes.len() - 1).is_err());
    assert!(MemoryBinarySource::validate_and_count(&full_out.bytes, full_out.bytes.len() - 1).is_err());

    // 3. Capped MemoryBinarySink stops early before exceeding max_bytes and still writes a valid CRC footer.
    let cap_for_one_entry = full_out.bytes.len() - 48;
    let (capped_outcome, capped_out) = block_on(run_binary_export_transfer(
        BinaryExportSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            key_source: KeySource::keys(vec!["b1".into(), "b2".into(), "b3".into()]),
            initial_cursor: MigrationResumeCursor::default(),
            sink: MemoryBinarySink::new(&header, cap_for_one_entry).expect("capped sink"),
        },
        TransferControl::default(),
        &timer,
        &mut cp,
        None,
    ))
    .expect("capped binary export");
    assert!(capped_outcome.stopped_early);
    assert!(capped_out.stopped_early);
    assert!(capped_out.bytes.len() <= cap_for_one_entry);
    assert!(capped_out.exported >= 1 && capped_out.exported < 3);

    let mut capped_reader = DumpReader::open(Cursor::new(&capped_out.bytes)).expect("capped archive valid");
    let mut read_back = 0usize;
    while capped_reader.read_entry().expect("valid entry").is_some() {
        read_back += 1;
    }
    assert!(capped_reader.is_finished());
    assert_eq!(read_back, capped_out.exported);
}

#[test]
fn throttle_and_pause_poll_timer_without_real_waiting() {
    let ctl = TransferControl {
        throttle: MigrationThrottle::Rate50,
        paused: Arc::new(AtomicBool::new(true)),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let paused_flag = ctl.paused.clone();
    let timer = InstantRecordingTimer::with_hook(move |count, _| {
        // First sleep is the throttle wait, second is the first pause poll -> unpause.
        if count >= 2 {
            paused_flag.store(false, Ordering::Release);
        }
    });
    let started = Instant::now();
    block_on(super::runner::pace_and_wait_if_paused(&ctl, 50, started, &timer));

    let sleeps = timer.recorded();
    assert_eq!(sleeps.len(), 2);
    // Rate50 for 50 keys -> ~1s minus tiny sub-ms elapsed; pause poll -> TRANSFER_PAUSE_POLL.
    assert!(sleeps[0] >= Duration::from_millis(900));
    assert_eq!(sleeps[1], crate::helpers::pacing::TRANSFER_PAUSE_POLL);
}

#[test]
fn follow_event_routes_deletes_and_mutations() {
    let (src_carrier, src_guard, dst_carrier, dst_guard) = new_carrier_pair();
    let src = ServerDb::new(src_guard.server_id(), 0);
    let dst = ServerDb::new(dst_guard.server_id(), 0);

    src_carrier.on_command(&["PTTL", "k1"], b":-1\r\n");
    src_carrier.on_command(&["TYPE", "k1"], b"+string\r\n");
    src_carrier.on_command(&["DUMP", "k1"], resp_bulk(b"payload"));
    dst_carrier.on_command(&["RESTORE", "k1"], b"+OK\r\n");
    dst_carrier.on_command(&["UNLINK", "k2"], b":1\r\n");
    dst_carrier.on_command(&["DEL", "k2"], b":1\r\n");

    block_on(apply_follow_event(&src, &dst, "k1".to_string(), "set")).expect("follow set");
    block_on(apply_follow_event(&src, &dst, "k2".to_string(), "expired")).expect("follow expired");

    let cmds = dst_carrier.recorded_commands();
    assert!(cmds.iter().any(
        |args| args.first().map(String::as_str) == Some("RESTORE") && args.get(1).map(String::as_str) == Some("k1")
    ));
    assert!(cmds.iter().any(|args| {
        matches!(args.first().map(String::as_str), Some("UNLINK") | Some("DEL"))
            && args.get(1).map(String::as_str) == Some("k2")
    }));
}

struct TempFileGuard(std::path::PathBuf);

impl TempFileGuard {
    fn new(prefix: &str, ext: &str) -> Self {
        let stamp = jiff::Timestamp::now().as_nanosecond();
        let path = std::env::temp_dir().join(format!("zedis-{prefix}-{}-{stamp}.{ext}", std::process::id()));
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[derive(Default)]
struct CancelAfterBatchCheckpoint {
    recorded: Vec<MigrationResumeCursor>,
    cancel_after_count: usize,
    cancel: Arc<AtomicBool>,
}

impl CheckpointSink for CancelAfterBatchCheckpoint {
    fn on_checkpoint(&mut self, cursor: MigrationResumeCursor) {
        self.recorded.push(cursor);
        if self.recorded.len() >= self.cancel_after_count {
            self.cancel.store(true, Ordering::Release);
        }
    }
}

#[test]
fn desktop_binary_file_export_pause_and_resume_round_trip() {
    let (src_carrier, src_guard, _, _) = new_carrier_pair();
    let keys: Vec<String> = (0..70).map(|i| format!("bin:{i:02}")).collect();
    for key in &keys {
        src_carrier.on_command(&["PTTL", key], b":-1\r\n");
        src_carrier.on_command(&["TYPE", key], b"+string\r\n");
        src_carrier.on_command(&["DUMP", key], resp_bulk(format!("payload-{key}").as_bytes()));
    }

    let file = TempFileGuard::new("bin-resume", "zedis-dump");
    let header = DumpHeader {
        format_version: 1,
        source_server_name: "src".to_string(),
        source_redis_version: "8.0.0".to_string(),
        source_db: 0,
        key_count: keys.len() as u64,
        created_at_ms: 1_700_000_000_000,
    };
    let timer = InstantRecordingTimer::new();

    let ctl = TransferControl::default();
    let mut cp = CancelAfterBatchCheckpoint {
        recorded: Vec::new(),
        cancel_after_count: 1,
        cancel: ctl.cancel.clone(),
    };
    let (sink, resumed) = block_on(DesktopFileBinarySink::open_with_resume(
        file.path().to_path_buf(),
        header.clone(),
        None,
    ))
    .expect("open fresh binary sink");
    assert!(!resumed);

    let (outcome1, ()) = block_on(run_binary_export_transfer(
        BinaryExportSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            key_source: KeySource::keys(keys.clone()),
            initial_cursor: MigrationResumeCursor::default(),
            sink,
        },
        ctl,
        &timer,
        &mut cp,
        None,
    ))
    .expect("first binary export batch succeeds");
    assert!(outcome1.cancelled);
    assert_eq!(outcome1.progress.keys_done, 64);
    let resume_cursor = cp.recorded.last().expect("checkpoint saved").clone();
    assert_eq!(resume_cursor.completed_offset, 64);
    assert!(resume_cursor.file_offset.is_some_and(|n| n > 0));
    assert!(resume_cursor.file_crc32.is_some());

    let (resumed_sink, resumed_flag) = block_on(DesktopFileBinarySink::open_with_resume(
        file.path().to_path_buf(),
        header,
        Some(&resume_cursor),
    ))
    .expect("reopen binary sink for resume");
    assert!(resumed_flag);

    let mut cp2 = MemoryCheckpointSink::default();
    let (outcome2, ()) = block_on(run_binary_export_transfer(
        BinaryExportSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            key_source: KeySource::keys(keys.clone()),
            initial_cursor: resume_cursor,
            sink: resumed_sink,
        },
        TransferControl::default(),
        &timer,
        &mut cp2,
        None,
    ))
    .expect("resumed binary export succeeds");
    assert!(!outcome2.cancelled);
    assert_eq!(outcome2.progress.keys_done, 70);

    let mut source = block_on(DesktopFileBinarySource::open(file.path().to_path_buf())).expect("open dump for verify");
    let mut loaded = Vec::new();
    loop {
        let (batch, eof) = block_on(source.read_batch(100)).expect("read verified dump batch");
        loaded.extend(batch);
        if eof {
            break;
        }
    }
    assert_eq!(loaded.len(), 70);
    for (idx, entry) in loaded.iter().enumerate() {
        let expected_key = format!("bin:{idx:02}");
        assert_eq!(entry.key, expected_key.as_bytes());
        assert_eq!(entry.payload, format!("payload-{expected_key}").as_bytes());
    }
}

#[test]
fn desktop_json_file_export_pause_and_resume_round_trip() {
    let (src_carrier, src_guard, _, _) = new_carrier_pair();
    let keys: Vec<String> = (0..70).map(|i| format!("json:{i:02}")).collect();
    for key in &keys {
        src_carrier.on_command(&["TYPE", key], b"+string\r\n");
        src_carrier.on_command(&["PTTL", key], b":-1\r\n");
        src_carrier.on_command(&["GET", key], resp_bulk(format!("val-{key}").as_bytes()));
    }

    let file = TempFileGuard::new("json-resume", "json");
    let timer = InstantRecordingTimer::new();

    let ctl = TransferControl::default();
    let mut cp = CancelAfterBatchCheckpoint {
        recorded: Vec::new(),
        cancel_after_count: 1,
        cancel: ctl.cancel.clone(),
    };
    let (sink, resumed) = block_on(DesktopFileReadableSink::open_with_resume(
        file.path().to_path_buf(),
        ReadableExportFormat::Json,
        None,
    ))
    .expect("open fresh json sink");
    assert!(!resumed);

    let (outcome1, ()) = block_on(run_readable_export_transfer(
        ReadableExportSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            key_source: KeySource::keys(keys.clone()),
            initial_cursor: MigrationResumeCursor::default(),
            sink,
        },
        ctl,
        &timer,
        &mut cp,
        None,
    ))
    .expect("first json export batch succeeds");
    assert!(outcome1.cancelled);
    assert_eq!(outcome1.progress.keys_done, 64);
    let resume_cursor = cp.recorded.last().expect("checkpoint saved").clone();
    assert_eq!(resume_cursor.completed_offset, 64);
    assert!(resume_cursor.file_offset.is_some_and(|n| n > 1));
    assert!(resume_cursor.json_has_entries);

    let (resumed_sink, resumed_flag) = block_on(DesktopFileReadableSink::open_with_resume(
        file.path().to_path_buf(),
        ReadableExportFormat::Json,
        Some(&resume_cursor),
    ))
    .expect("reopen json sink for resume");
    assert!(resumed_flag);

    let mut cp2 = MemoryCheckpointSink::default();
    let (outcome2, ()) = block_on(run_readable_export_transfer(
        ReadableExportSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            key_source: KeySource::keys(keys.clone()),
            initial_cursor: resume_cursor,
            sink: resumed_sink,
        },
        TransferControl::default(),
        &timer,
        &mut cp2,
        None,
    ))
    .expect("resumed json export succeeds");
    assert!(!outcome2.cancelled);
    assert_eq!(outcome2.progress.keys_done, 70);

    let text = std::fs::read_to_string(file.path()).expect("read exported json");
    let json: serde_json::Value = serde_json::from_str(&text).expect("valid json array");
    assert_eq!(json.as_array().map(Vec::len), Some(70));
    let entries = parse_readable_entries(&text, ImportFormat::Json).expect("parse readable entries");
    assert_eq!(entries.len(), 70);
    for (idx, entry) in entries.iter().enumerate() {
        assert_eq!(entry.key, format!("json:{idx:02}"));
    }
}

#[test]
fn missing_truncated_or_legacy_export_file_resumes_from_scratch() {
    let header = DumpHeader {
        format_version: 1,
        source_server_name: "src".to_string(),
        source_redis_version: "8.0.0".to_string(),
        source_db: 0,
        key_count: 10,
        created_at_ms: 1_700_000_000_000,
    };

    // Missing output file on disk -> recreated from scratch with resumed = false.
    let missing_bin = TempFileGuard::new("missing-bin", "zedis-dump");
    let missing_cursor = MigrationResumeCursor {
        completed_offset: 64,
        processed_count: 64,
        file_offset: Some(512),
        file_crc32: Some(0x1234_5678),
        ..Default::default()
    };
    let (_sink, resumed) = block_on(DesktopFileBinarySink::open_with_resume(
        missing_bin.path().to_path_buf(),
        header.clone(),
        Some(&missing_cursor),
    ))
    .expect("missing binary file falls back");
    assert!(!resumed);
    assert!(missing_bin.path().exists());

    // Legacy checkpoint (file_offset = None) against existing file -> recreated, resumed = false.
    let legacy_json = TempFileGuard::new("legacy-json", "json");
    std::fs::write(legacy_json.path(), b"[{\"stale\":1}\n]\n").expect("write stale json");
    let legacy_cursor = MigrationResumeCursor {
        completed_offset: 64,
        processed_count: 64,
        file_offset: None,
        ..Default::default()
    };
    let (sink, resumed_legacy) = block_on(DesktopFileReadableSink::open_with_resume(
        legacy_json.path().to_path_buf(),
        ReadableExportFormat::Json,
        Some(&legacy_cursor),
    ))
    .expect("legacy json cursor falls back");
    assert!(!resumed_legacy);
    block_on(sink.finish()).expect("finish empty recreated json");
    assert_eq!(std::fs::read_to_string(legacy_json.path()).expect("read"), "[\n]\n");

    // Truncated file (meta.len() < file_offset) -> recreated from scratch, resumed = false.
    let trunc_bin = TempFileGuard::new("trunc-bin", "zedis-dump");
    std::fs::write(trunc_bin.path(), b"ZDIS").expect("write short file");
    let (_sink, resumed_trunc) = block_on(DesktopFileBinarySink::open_with_resume(
        trunc_bin.path().to_path_buf(),
        header,
        Some(&missing_cursor),
    ))
    .expect("truncated binary file falls back");
    assert!(!resumed_trunc);
}

#[test]
fn finished_pattern_checkpoint_advances_type_and_pattern_indices() {
    let (src_carrier, src_guard, dst_carrier, dst_guard) = new_carrier_pair();

    // Two patterns x two types = 4 single-page finished rounds.
    src_carrier.enqueue_reply(
        &["SCAN", "0", "MATCH", "a:*", "COUNT", "64", "TYPE", "string"],
        resp_array(&[
            resp_bulk(b"0").as_slice(),
            resp_array(&[resp_bulk(b"a:s1").as_slice()]).as_slice(),
        ]),
    );
    src_carrier.enqueue_reply(
        &["SCAN", "0", "MATCH", "a:*", "COUNT", "64", "TYPE", "hash"],
        resp_array(&[
            resp_bulk(b"0").as_slice(),
            resp_array(&[resp_bulk(b"a:h1").as_slice()]).as_slice(),
        ]),
    );
    src_carrier.enqueue_reply(
        &["SCAN", "0", "MATCH", "b:*", "COUNT", "64", "TYPE", "string"],
        resp_array(&[
            resp_bulk(b"0").as_slice(),
            resp_array(&[resp_bulk(b"b:s1").as_slice()]).as_slice(),
        ]),
    );
    src_carrier.enqueue_reply(
        &["SCAN", "0", "MATCH", "b:*", "COUNT", "64", "TYPE", "hash"],
        resp_array(&[
            resp_bulk(b"0").as_slice(),
            resp_array(&[resp_bulk(b"b:h1").as_slice()]).as_slice(),
        ]),
    );
    for key in ["a:s1", "a:h1", "b:s1", "b:h1"] {
        src_carrier.on_command(&["PTTL", key], b":-1\r\n");
        src_carrier.on_command(&["TYPE", key], b"+string\r\n");
        src_carrier.on_command(&["DUMP", key], resp_bulk(b"payload"));
        dst_carrier.on_command(&["RESTORE", key], b"+OK\r\n");
    }

    let source_spec = KeySource::patterns(vec!["a:*".into(), "b:*".into()], vec!["string".into(), "hash".into()]);
    let timer = InstantRecordingTimer::new();

    // Cancel right after (pat=0, ty=0) finishes -> checkpoint must already point at (pat=0, ty=1).
    let ctl1 = TransferControl::default();
    let mut cp1 = CancelAfterBatchCheckpoint {
        recorded: Vec::new(),
        cancel_after_count: 1,
        cancel: ctl1.cancel.clone(),
    };
    let out1 = block_on(run_copy_transfer(
        CopyTransferSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            target: ServerDb::new(dst_guard.server_id(), 0),
            key_source: source_spec.clone(),
            initial_cursor: MigrationResumeCursor::default(),
            conflict: ConflictMode::Skip,
        },
        ctl1,
        &timer,
        &mut cp1,
        None,
    ))
    .expect("run 1");
    assert!(out1.cancelled);
    let cur1 = cp1.recorded.last().expect("cp1").clone();
    assert_eq!(cur1.pattern_index, 0);
    assert_eq!(cur1.type_index, 1);
    assert!(cur1.node_cursors.is_empty());

    // Resume and cancel right after (pat=0, ty=1) finishes -> checkpoint must point at (pat=1, ty=0).
    let ctl2 = TransferControl::default();
    let mut cp2 = CancelAfterBatchCheckpoint {
        recorded: Vec::new(),
        cancel_after_count: 1,
        cancel: ctl2.cancel.clone(),
    };
    let out2 = block_on(run_copy_transfer(
        CopyTransferSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            target: ServerDb::new(dst_guard.server_id(), 0),
            key_source: source_spec.clone(),
            initial_cursor: cur1,
            conflict: ConflictMode::Skip,
        },
        ctl2,
        &timer,
        &mut cp2,
        None,
    ))
    .expect("run 2");
    assert!(out2.cancelled);
    let cur2 = cp2.recorded.last().expect("cp2").clone();
    assert_eq!(cur2.pattern_index, 1);
    assert_eq!(cur2.type_index, 0);
    assert!(cur2.node_cursors.is_empty());

    // Finish remaining pattern b:* -> only 4 total SCANs and 4 RESTORE commands ever ran (zero duplicates).
    let mut cp3 = MemoryCheckpointSink::default();
    let out3 = block_on(run_copy_transfer(
        CopyTransferSpec {
            source: ServerDb::new(src_guard.server_id(), 0),
            target: ServerDb::new(dst_guard.server_id(), 0),
            key_source: source_spec,
            initial_cursor: cur2,
            conflict: ConflictMode::Skip,
        },
        TransferControl::default(),
        &timer,
        &mut cp3,
        None,
    ))
    .expect("run 3");
    assert!(!out3.cancelled);
    assert_eq!(out3.progress.keys_done, 4);
    let final_cur = cp3.cursors.last().expect("final cp");
    assert_eq!(final_cur.pattern_index, 2);
    assert_eq!(final_cur.type_index, 0);

    let scans: usize = src_carrier
        .recorded_commands()
        .iter()
        .filter(|args| args.first().map(String::as_str) == Some("SCAN"))
        .count();
    assert_eq!(scans, 4, "no finished (pattern, type) pair may be re-scanned");
    let restores: Vec<String> = dst_carrier
        .recorded_commands()
        .into_iter()
        .filter(|args| args.first().map(String::as_str) == Some("RESTORE"))
        .filter_map(|args| args.get(1).cloned())
        .collect();
    assert_eq!(restores, vec!["a:s1", "a:h1", "b:s1", "b:h1"]);
}
