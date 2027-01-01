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
use crate::audit::{Audit, BatchedAudit, Event, Origin};
use crate::store::{AuditBackend, AuditEntry, AuditPage, AuditQuery, StoreFuture};
use serde_json::value::RawValue;
use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::Notify;
use uuid::Uuid;

fn scratch_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("zedis-audit-chain-{prefix}-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

#[test]
fn canonical_hash_is_order_independent_and_strips_chain_fields_only_at_root() {
    let a: Value = serde_json::from_str(
        r#"{"ts":"2026-10-18T00:00:00.000Z","account":"alice","event":"tool","arguments":{"z":1,"a":2,"hash":"keep-me"},"seq":99,"hash":"ignore"}"#,
    )
    .expect("json a");
    let b: Value = serde_json::from_str(
        r#"{"event":"tool","arguments":{"a":2,"hash":"keep-me","z":1},"account":"alice","ts":"2026-10-18T00:00:00.000Z"}"#,
    )
    .expect("json b");

    let ca = canonical_json_without_chain_fields(&a);
    let cb = canonical_json_without_chain_fields(&b);
    assert_eq!(ca, cb);
    assert!(ca.contains(r#""hash":"keep-me""#), "nested argument fields stay hashed");
}

#[test]
fn file_audit_writes_valid_chain_and_resumes_across_restarts() {
    let dir = scratch_dir("resume");
    let path = dir.join("audit.log");

    {
        let audit = Audit::open(&path, false).expect("open 1");
        audit.record("alice", &Origin::default(), Event::Login { remember: false });
        audit.record("bob", &Origin::default(), Event::Logout);
    }

    // Reopen existing log after simulated restart.
    {
        let audit = Audit::open(&path, false).expect("open 2");
        audit.record("carol", &Origin::default(), Event::LoginFailed);
    }

    let summary = verify_file(&path).expect("chain verifies across restart");
    assert_eq!(summary.legacy, 0);
    assert_eq!(summary.chained, 3);
    assert_eq!(summary.last_seq, Some(3));

    let text = std::fs::read_to_string(&path).expect("read");
    let rows: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).expect("json")).collect();
    assert_eq!(rows[0]["seq"], 1);
    assert_eq!(rows[0]["prev_hash"], GENESIS_HASH);
    assert_eq!(rows[1]["seq"], 2);
    assert_eq!(rows[1]["prev_hash"], rows[0]["hash"]);
    assert_eq!(rows[2]["seq"], 3);
    assert_eq!(rows[2]["prev_hash"], rows[1]["hash"]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn verifier_accepts_legacy_prefix_and_reordered_keys() {
    let dir = scratch_dir("legacy-prefix");
    let path = dir.join("audit.log");
    {
        let mut f = File::create(&path).expect("create");
        writeln!(
            f,
            r#"{{"ts":"2026-01-01T00:00:00.000Z","account":"old","event":"login","remember":false}}"#
        )
        .expect("legacy 1");
        writeln!(
            f,
            r#"{{"ts":"2026-01-01T00:01:00.000Z","account":"old","event":"logout"}}"#
        )
        .expect("legacy 2");
    }

    let audit = Audit::open(&path, false).expect("open on legacy file");
    audit.record("alice", &Origin::default(), Event::Login { remember: true });
    audit.record("alice", &Origin::default(), Event::Logout);

    // Reorder JSON keys in line 3 while keeping exact field values.
    let raw = std::fs::read_to_string(&path).expect("read");
    let mut lines: Vec<String> = raw.lines().map(str::to_string).collect();
    let v3: Value = serde_json::from_str(&lines[2]).expect("v3");
    lines[2] = format!(
        r#"{{"hash":{},"prev_hash":{},"seq":{},"remember":true,"event":"login","account":"alice","ts":{}}}"#,
        v3["hash"], v3["prev_hash"], v3["seq"], v3["ts"]
    );
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).expect("rewrite");

    let summary = verify_file(&path).expect("legacy + reordered chain verifies");
    assert_eq!(summary.legacy, 2);
    assert_eq!(summary.chained, 2);
    assert_eq!(summary.last_seq, Some(2));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn verifier_detects_modified_deleted_swapped_stripped_and_head_truncated_logs() {
    let dir = scratch_dir("tamper");
    let path = dir.join("audit.log");
    {
        let audit = Audit::open(&path, false).expect("open");
        audit.record("alice", &Origin::default(), Event::Login { remember: false });
        audit.record("bob", &Origin::default(), Event::Logout);
        audit.record("carol", &Origin::default(), Event::LoginFailed);
    }
    let original: Vec<String> = std::fs::read_to_string(&path)
        .expect("read")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(original.len(), 3);

    let check = |lines: &[String]| -> ChainVerifyError {
        let mut v = ChainVerifier::new();
        for l in lines {
            if let Err(e) = v.feed_line(l) {
                return e;
            }
        }
        panic!("expected tamper detection failure for {lines:?}");
    };

    // 1. Modified field on row 2
    let mut modified = original.clone();
    modified[1] = modified[1].replace("\"bob\"", "\"mallory\"");
    let err = check(&modified);
    assert_eq!(err.line, 2);
    assert_eq!(err.seq, Some(2));
    assert!(err.message.contains("hash mismatch"), "{err}");

    // 2. Deleted middle row
    let deleted = vec![original[0].clone(), original[2].clone()];
    let err = check(&deleted);
    assert_eq!(err.line, 2);
    assert_eq!(err.seq, Some(3));
    assert!(err.message.contains("sequence mismatch"), "{err}");

    // 3. Swapped rows 2 and 3
    let swapped = vec![original[0].clone(), original[2].clone(), original[1].clone()];
    let err = check(&swapped);
    assert_eq!(err.line, 2);
    assert_eq!(err.seq, Some(3));
    assert!(err.message.contains("sequence mismatch"), "{err}");

    // 4. Stripped chain fields mid-log (line 2)
    let mut stripped = original.clone();
    let mut v2: Map<String, Value> = serde_json::from_str(&stripped[1]).expect("v2");
    v2.remove("seq");
    v2.remove("prev_hash");
    v2.remove("hash");
    stripped[1] = serde_json::to_string(&Value::Object(v2)).expect("serialize");
    let err = check(&stripped);
    assert_eq!(err.line, 2);
    assert!(
        err.message.contains("unchained audit line after chain started"),
        "{err}"
    );

    // 5. Truncated chain head (seq 1 removed)
    let truncated = vec![original[1].clone(), original[2].clone()];
    let err = check(&truncated);
    assert_eq!(err.line, 1);
    assert_eq!(err.seq, Some(2));
    assert!(err.message.contains("expected first chained seq 1"), "{err}");

    let _ = std::fs::remove_dir_all(&dir);
}

struct MemAuditBackend {
    entries: Mutex<Vec<AuditEntry>>,
    written: Arc<Notify>,
}

impl MemAuditBackend {
    fn new() -> Self {
        Self {
            entries: Mutex::default(),
            written: Arc::new(Notify::new()),
        }
    }

    fn snapshot(&self) -> Vec<String> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|e| String::from_utf8_lossy(&e.line).into_owned())
            .collect()
    }
}

impl AuditBackend for MemAuditBackend {
    fn write_batch(&self, batch: Vec<AuditEntry>) -> StoreFuture<()> {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.extend(batch);
        self.written.notify_waiters();
        Box::pin(async { Ok(()) })
    }

    fn query(&self, query: AuditQuery) -> StoreFuture<AuditPage> {
        let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let limit = query.limit();
        let lines = entries
            .iter()
            .rev()
            .take(limit)
            .filter_map(|e| RawValue::from_string(String::from_utf8_lossy(&e.line).into_owned()).ok())
            .collect();
        Box::pin(async move {
            Ok(AuditPage {
                lines,
                ..AuditPage::default()
            })
        })
    }

    fn prune(&self, _before_ms: i64) -> StoreFuture<u64> {
        Box::pin(async { Ok(0) })
    }
}

#[tokio::test]
async fn batched_audit_chains_entries_and_resumes_seed_across_restarts() {
    let backend = Arc::new(MemAuditBackend::new());

    {
        let batched = Arc::new(BatchedAudit::start(backend.clone()));
        let audit = Audit::to(batched, false);
        audit.record("alice", &Origin::default(), Event::Login { remember: false });
        audit.record("bob", &Origin::default(), Event::Logout);
        for _ in 0..40 {
            if backend.snapshot().len() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(backend.snapshot().len(), 2);
    }

    // Second BatchedAudit instance simulates bridge restart against the same backend.
    {
        let batched = Arc::new(BatchedAudit::start(backend.clone()));
        let audit = Audit::to(batched, false);
        audit.record("carol", &Origin::default(), Event::LoginFailed);
        for _ in 0..40 {
            if backend.snapshot().len() >= 3 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(backend.snapshot().len(), 3);
    }

    let mut verifier = ChainVerifier::new();
    for line in backend.snapshot() {
        verifier.feed_line(&line).expect("batched store chain entry");
    }
    let summary = verifier.finish();
    assert_eq!(summary.chained, 3);
    assert_eq!(summary.last_seq, Some(3));
}
