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

//! Tamper-evident SHA-256 hash chain for emitted audit lines and the
//! `zedis-bridge verify-audit` verification command.
//!
//! Each chained JSON line carries:
//! - `"seq"`: 1-based monotonic sequence number
//! - `"prev_hash"`: 64-char hex SHA-256 hash of the previous chained line
//!   (`"0".repeat(64)` for `seq == 1`)
//! - `"hash"`: `sha256_hex(format!("{seq}:{prev_hash}:{canonical_json}"))`
//!   where `canonical_json` serializes the line's JSON object with sorted keys
//!   recursively and top-level `seq` / `prev_hash` / `hash` omitted.

use crate::auth::hex;
use crate::flag;
use crate::redis_store::{RedisStore, is_redis_url};
use crate::sql::{STORE_ENV, SqlStore, redacted};
use crate::store::{AuditEntry, AuditPage};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use zedis_connection::{disable_keychain, install_crypto_provider};

/// Genesis `prev_hash` for `seq == 1` (`64` ASCII `'0'` characters).
pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

const TAIL_WINDOW_BYTES: u64 = 64 * 1024;
const VERIFY_PAGE_SIZE: usize = 500;

/// Mutable sequence/hash state held under the audit writer lock (or single writer task).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChainState {
    seq: u64,
    last_hash: String,
}

impl Default for ChainState {
    fn default() -> Self {
        Self::genesis()
    }
}

impl ChainState {
    pub(crate) fn genesis() -> Self {
        Self {
            seq: 0,
            last_hash: GENESIS_HASH.to_string(),
        }
    }

    pub(crate) fn from_parts(seq: u64, last_hash: String) -> Self {
        Self { seq, last_hash }
    }

    /// Resumes from the newest stored line in an [`AuditPage`], if chained.
    pub(crate) fn from_latest_page(page: &AuditPage) -> Self {
        page.lines
            .first()
            .and_then(|raw| serde_json::from_str::<Value>(raw.get()).ok())
            .and_then(|val| extract_seq_and_hash(&val))
            .map_or_else(Self::genesis, |(seq, hash)| Self::from_parts(seq, hash))
    }

    /// Resumes by reading the last non-empty JSON line at the tail of `path`.
    pub(crate) fn resume_from_file(path: &Path) -> io::Result<Self> {
        let Some(last_line) = read_last_non_empty_line(path)? else {
            return Ok(Self::genesis());
        };
        let Ok(value) = serde_json::from_str::<Value>(&last_line) else {
            return Ok(Self::genesis());
        };
        Ok(extract_seq_and_hash(&value).map_or_else(Self::genesis, |(seq, hash)| Self::from_parts(seq, hash)))
    }

    /// Stamps `"seq"`, `"prev_hash"`, and `"hash"` onto a JSON audit line buffer
    /// and advances the chain state.
    pub(crate) fn stamp_json_bytes(&mut self, bytes: &[u8]) -> io::Result<Vec<u8>> {
        let mut value: Value = serde_json::from_slice(bytes).map_err(io::Error::other)?;
        let Some(obj) = value.as_object_mut() else {
            return Err(io::Error::other("audit line must be a JSON object"));
        };
        let next_seq = self
            .seq
            .checked_add(1)
            .ok_or_else(|| io::Error::other("audit sequence overflow"))?;
        let prev_hash = self.last_hash.clone();
        strip_chain_fields(obj);
        let canonical = canonical_json_without_chain_fields(&value);
        let hash = compute_chain_hash(next_seq, &prev_hash, &canonical);
        if let Some(obj) = value.as_object_mut() {
            obj.insert("seq".to_string(), Value::Number(next_seq.into()));
            obj.insert("prev_hash".to_string(), Value::String(prev_hash));
            obj.insert("hash".to_string(), Value::String(hash.clone()));
        }

        let out = serde_json::to_vec(&value).map_err(io::Error::other)?;
        self.seq = next_seq;
        self.last_hash = hash;
        Ok(out)
    }

    /// Stamps chain fields onto an [`AuditEntry`] before writing to a backend.
    pub(crate) fn stamp_entry(&mut self, entry: &mut AuditEntry) {
        match self.stamp_json_bytes(&entry.line) {
            Ok(stamped) => entry.line = stamped,
            Err(e) => tracing::error!(error = %e, "failed to hash-chain audit entry"),
        }
    }
}

/// File handle + hash chain kept together under [`crate::audit::LocalAuditLog`]'s
/// mutex so file append order and chain sequence never diverge.
pub(crate) struct LocalChainWriter {
    file: File,
    chain: ChainState,
}

impl LocalChainWriter {
    pub(crate) fn open(path: &Path, file: File) -> io::Result<Self> {
        let chain = ChainState::resume_from_file(path)?;
        Ok(Self { file, chain })
    }

    pub(crate) fn append_line(&mut self, raw_line: &[u8]) -> io::Result<()> {
        let mut line = self.chain.stamp_json_bytes(raw_line)?;
        line.push(b'\n');
        self.file.write_all(&line)
    }
}

fn read_last_non_empty_line(path: &Path) -> io::Result<Option<String>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok(None);
    }
    let mut window = TAIL_WINDOW_BYTES.min(len);
    loop {
        let start = len.saturating_sub(window);
        let mut buf = vec![0u8; usize::try_from(len - start).unwrap_or(usize::MAX)];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut buf)?;

        let text = String::from_utf8_lossy(&buf);
        let mut non_empty = text.lines().rev().map(str::trim).filter(|l| !l.is_empty());
        if let Some(last) = non_empty.next() {
            // If we did not start at byte 0 and the tail buffer had no newline
            // before `last`, `last` may be truncated at the front; grow the window.
            let candidate_complete = start == 0 || text.contains('\n');
            if candidate_complete {
                return Ok(Some(last.to_string()));
            }
        }
        if start == 0 {
            return Ok(None);
        }
        window = window.saturating_mul(2).min(len);
    }
}

fn extract_seq_and_hash(value: &Value) -> Option<(u64, String)> {
    let obj = value.as_object()?;
    let seq = obj.get("seq")?.as_u64().filter(|&s| s >= 1)?;
    let prev = obj.get("prev_hash")?.as_str().filter(|h| is_hex64(h))?;
    let _ = prev;
    let hash = obj.get("hash")?.as_str().filter(|h| is_hex64(h))?;
    Some((seq, hash.to_string()))
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn strip_chain_fields(obj: &mut Map<String, Value>) {
    obj.remove("seq");
    obj.remove("prev_hash");
    obj.remove("hash");
}

/// Canonical compact JSON with recursively sorted object keys and top-level
/// chain fields (`seq`, `prev_hash`, `hash`) excluded.
pub(crate) fn canonical_json_without_chain_fields(value: &Value) -> String {
    let mut out = String::new();
    write_canonical_value(value, true, &mut out);
    out
}

fn write_canonical_value(value: &Value, is_root: bool, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => {
            if let Ok(escaped) = serde_json::to_string(s) {
                out.push_str(&escaped);
            }
        }
        Value::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_canonical_value(item, false, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut sorted: BTreeMap<&str, &Value> = BTreeMap::new();
            for (k, v) in map {
                if is_root && matches!(k.as_str(), "seq" | "prev_hash" | "hash") {
                    continue;
                }
                sorted.insert(k.as_str(), v);
            }
            out.push('{');
            for (idx, (k, v)) in sorted.into_iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                if let Ok(escaped_key) = serde_json::to_string(k) {
                    out.push_str(&escaped_key);
                }
                out.push(':');
                write_canonical_value(v, false, out);
            }
            out.push('}');
        }
    }
}

pub(crate) fn compute_chain_hash(seq: u64, prev_hash: &str, canonical_json: &str) -> String {
    let input = format!("{seq}:{prev_hash}:{canonical_json}");
    hex(&Sha256::digest(input.as_bytes()))
}

/// Summary returned by [`ChainVerifier::finish`] and `verify-audit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifySummary {
    pub legacy: u64,
    pub chained: u64,
    pub last_seq: Option<u64>,
    pub last_hash: Option<String>,
}

/// Detailed verification error naming line/row number, sequence, and cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainVerifyError {
    pub line: u64,
    pub seq: Option<u64>,
    pub message: String,
}

impl fmt::Display for ChainVerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.seq {
            Some(seq) => write!(f, "line {} (seq {seq}): {}", self.line, self.message),
            None => write!(f, "line {}: {}", self.line, self.message),
        }
    }
}

impl std::error::Error for ChainVerifyError {}

/// Streaming verifier for tamper-evident audit logs.
///
/// Permits an optional leading prefix of legacy pre-chain JSON lines, then
/// enforces strict hash-chain continuity (`seq == 1` + genesis `prev_hash`,
/// monotonic `seq + 1`, `prev_hash == prior.hash`, recomputed SHA-256 match,
/// and no unchained lines after chaining begins).
#[derive(Debug, Clone)]
pub struct ChainVerifier {
    line_no: u64,
    legacy: u64,
    chained: u64,
    seen_chain: bool,
    last_seq: u64,
    last_hash: String,
}

impl Default for ChainVerifier {
    fn default() -> Self {
        Self::new()
    }
}

impl ChainVerifier {
    pub fn new() -> Self {
        Self {
            line_no: 0,
            legacy: 0,
            chained: 0,
            seen_chain: false,
            last_seq: 0,
            last_hash: GENESIS_HASH.to_string(),
        }
    }

    pub fn feed_line(&mut self, raw_line: &str) -> Result<(), ChainVerifyError> {
        self.line_no += 1;
        let line_no = self.line_no;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let err = |seq: Option<u64>, message: String| ChainVerifyError {
            line: line_no,
            seq,
            message,
        };
        let value: Value = serde_json::from_str(trimmed).map_err(|e| err(None, format!("invalid JSON: {e}")))?;
        let Some(obj) = value.as_object() else {
            return Err(err(None, "audit line must be a JSON object".to_string()));
        };

        let has_seq = obj.contains_key("seq");
        let has_prev = obj.contains_key("prev_hash");
        let has_hash = obj.contains_key("hash");
        if !has_seq && !has_prev && !has_hash {
            if self.seen_chain {
                return Err(err(
                    None,
                    format!(
                        "unchained audit line after chain started (expected seq {})",
                        self.last_seq + 1
                    ),
                ));
            }
            self.legacy += 1;
            return Ok(());
        }
        if !(has_seq && has_prev && has_hash) {
            return Err(err(
                obj.get("seq").and_then(Value::as_u64),
                "incomplete chain fields: expected seq, prev_hash, and hash".to_string(),
            ));
        }

        let seq = obj
            .get("seq")
            .and_then(Value::as_u64)
            .filter(|&s| s >= 1)
            .ok_or_else(|| err(None, "invalid `seq`: expected positive integer".to_string()))?;
        let prev_hash = obj
            .get("prev_hash")
            .and_then(Value::as_str)
            .filter(|h| is_hex64(h))
            .ok_or_else(|| {
                err(
                    Some(seq),
                    "invalid `prev_hash`: expected 64 lowercase hex chars".to_string(),
                )
            })?;
        let hash = obj
            .get("hash")
            .and_then(Value::as_str)
            .filter(|h| is_hex64(h))
            .ok_or_else(|| err(Some(seq), "invalid `hash`: expected 64 lowercase hex chars".to_string()))?;

        if !self.seen_chain {
            if seq != 1 {
                return Err(err(
                    Some(seq),
                    format!("chain head discrepancy: expected first chained seq 1, got {seq}"),
                ));
            }
            if prev_hash != GENESIS_HASH {
                return Err(err(
                    Some(seq),
                    format!("genesis prev_hash mismatch: expected {GENESIS_HASH}, got {prev_hash}"),
                ));
            }
        } else {
            let expected_seq = self.last_seq + 1;
            if seq != expected_seq {
                return Err(err(
                    Some(seq),
                    format!("sequence mismatch: expected seq {expected_seq}, got {seq}"),
                ));
            }
            if prev_hash != self.last_hash {
                return Err(err(
                    Some(seq),
                    format!("prev_hash mismatch: expected {}, got {prev_hash}", self.last_hash),
                ));
            }
        }

        let canonical = canonical_json_without_chain_fields(&value);
        let recomputed = compute_chain_hash(seq, prev_hash, &canonical);
        if hash != recomputed {
            return Err(err(
                Some(seq),
                format!("hash mismatch: expected {recomputed}, got {hash}"),
            ));
        }

        self.seen_chain = true;
        self.chained += 1;
        self.last_seq = seq;
        self.last_hash = hash.to_string();
        Ok(())
    }

    pub fn finish(&self) -> VerifySummary {
        VerifySummary {
            legacy: self.legacy,
            chained: self.chained,
            last_seq: self.seen_chain.then_some(self.last_seq),
            last_hash: self.seen_chain.then(|| self.last_hash.clone()),
        }
    }
}

/// Streams an audit JSONL file line-by-line without loading it into memory.
pub fn verify_file(path: &Path) -> Result<VerifySummary, Box<dyn std::error::Error>> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut verifier = ChainVerifier::new();
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        verifier.feed_line(&line)?;
    }
    Ok(verifier.finish())
}

async fn verify_sql_store(url: &str) -> Result<VerifySummary, Box<dyn std::error::Error>> {
    let store = SqlStore::connect_without_migrate(url).await?;
    let mut verifier = ChainVerifier::new();
    if !store.table_exists("audit").await? {
        return Ok(verifier.finish());
    }
    let mut after_id: i64 = -1;
    let limit = i64::try_from(VERIFY_PAGE_SIZE).unwrap_or(500);
    loop {
        let rows = store.audit_page_asc(after_id, limit).await?;
        if rows.is_empty() {
            break;
        }
        let fetched = rows.len();
        for (id, line) in rows {
            after_id = id;
            verifier.feed_line(&line)?;
        }
        if fetched < VERIFY_PAGE_SIZE {
            break;
        }
    }
    Ok(verifier.finish())
}

async fn verify_redis_store(url: &str) -> Result<VerifySummary, Box<dyn std::error::Error>> {
    let store = RedisStore::connect_without_init(url).await?;
    let mut verifier = ChainVerifier::new();
    let mut start: isize = 0;
    let step = VERIFY_PAGE_SIZE as isize;
    loop {
        let stop = start + step - 1;
        let lines = store.audit_range_asc(start, stop).await?;
        let fetched = lines.len();
        for line in lines {
            verifier.feed_line(&line)?;
        }
        if fetched < VERIFY_PAGE_SIZE {
            break;
        }
        start += step;
    }
    Ok(verifier.finish())
}

fn print_help() {
    println!("zedis-bridge verify-audit [--file <path> | --store <url>]");
    println!();
    println!("Streams audit lines from --file or --store ({STORE_ENV}) oldest-to-newest");
    println!("and verifies the tamper-evident SHA-256 hash chain.");
    println!();
    println!("Allows an optional leading prefix of legacy unchained lines, then strictly");
    println!("checks sequential seq (starting at 1 with genesis prev_hash), prev_hash linking,");
    println!("and canonical SHA-256 digests. Exits non-zero on any tampering or gap.");
}

/// Entrypoint for `zedis-bridge verify-audit`.
pub(crate) async fn run_cli() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        print_help();
        return Ok(());
    }
    install_crypto_provider();
    disable_keychain();

    let file = flag("--file").map(PathBuf::from);
    let explicit_store = flag("--store");
    if file.is_some() && explicit_store.is_some() {
        return Err("pass either --file <path> or --store <url>, not both".into());
    }
    let summary = if let Some(path) = file {
        let summary = verify_file(&path)?;
        println!(
            "Audit verified ({}): {} chained entries, {} legacy entries",
            path.display(),
            summary.chained,
            summary.legacy
        );
        summary
    } else if let Some(url) = explicit_store.or_else(|| std::env::var(STORE_ENV).ok().filter(|v| !v.trim().is_empty()))
    {
        let summary = if is_redis_url(&url) {
            verify_redis_store(&url).await?
        } else {
            verify_sql_store(&url).await?
        };
        println!(
            "Audit verified ({}): {} chained entries, {} legacy entries",
            redacted(&url),
            summary.chained,
            summary.legacy
        );
        summary
    } else {
        return Err(format!("verify-audit requires --file <path> or --store <url> / {STORE_ENV}").into());
    };
    if let (Some(seq), Some(hash)) = (summary.last_seq, summary.last_hash) {
        println!("Latest chain head: seq={seq} hash={hash}");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
