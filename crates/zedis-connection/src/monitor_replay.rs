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

//! Read-only MONITOR stream replay runner.
//!
//! Parses captured `MONITOR` lines, filters out writes, blocking commands,
//! subscriptions, and secret-revealing operations, and replays the safe
//! read-only subset with configurable pacing (`1x`, `2x`, or `Max`).

#[cfg(target_family = "wasm")]
use crate::bridge::BridgeQuery as _;
use crate::error::Error;
use crate::read_only::{is_read_only_command, reveals_secrets};
use crate::server_db::ServerDb;
use redis::{Value, cmd};
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use zedis_core::benchmark::{
    BenchmarkRawOutcome, BenchmarkSummary, Instant, ThroughputPoint, percentile_sorted, summarize_benchmark,
};

type Result<T, E = Error> = std::result::Result<T, E>;

/// Pacing mode for replaying captured MONITOR read-only commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MonitorReplaySpeed {
    /// Paced replay preserving recorded inter-arrival deltas (capped at `MAX_REPLAY_IDLE_GAP_MS`).
    RealTime1x,
    /// Double-speed paced replay (`0.5x` recorded inter-arrival deltas).
    Fast2x,
    /// Immediate back-to-back execution with no artificial delay.
    #[default]
    MaxSpeed,
}

impl MonitorReplaySpeed {
    pub const ALL: [MonitorReplaySpeed; 3] = [
        MonitorReplaySpeed::RealTime1x,
        MonitorReplaySpeed::Fast2x,
        MonitorReplaySpeed::MaxSpeed,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            MonitorReplaySpeed::RealTime1x => "1x",
            MonitorReplaySpeed::Fast2x => "2x",
            MonitorReplaySpeed::MaxSpeed => "Max",
        }
    }
}

/// Upper bound on any single inter-command pause while replaying a captured
/// MONITOR stream so long idle gaps do not stall the replay task.
pub const MAX_REPLAY_IDLE_GAP_MS: u64 = 2_000;
const REPLAY_FALLBACK_STEP_DELAY_1X_MS: u64 = 1;
const REPLAY_FALLBACK_STEP_DELAY_2X_US: u64 = 500;
const REPLAY_CANCEL_SLICE_MS: u64 = 50;

/// Computes the pacing delay before replaying the next MONITOR entry.
pub fn replay_step_delay(speed: MonitorReplaySpeed, prev_ts_ms: Option<u64>, curr_ts_ms: Option<u64>) -> Duration {
    match speed {
        MonitorReplaySpeed::MaxSpeed => Duration::ZERO,
        MonitorReplaySpeed::RealTime1x => {
            if let (Some(prev), Some(curr)) = (prev_ts_ms, curr_ts_ms) {
                Duration::from_millis(curr.saturating_sub(prev).min(MAX_REPLAY_IDLE_GAP_MS))
            } else {
                Duration::from_millis(REPLAY_FALLBACK_STEP_DELAY_1X_MS)
            }
        }
        MonitorReplaySpeed::Fast2x => {
            if let (Some(prev), Some(curr)) = (prev_ts_ms, curr_ts_ms) {
                let delta_ms = curr.saturating_sub(prev).min(MAX_REPLAY_IDLE_GAP_MS);
                Duration::from_micros(delta_ms * 500)
            } else {
                Duration::from_micros(REPLAY_FALLBACK_STEP_DELAY_2X_US)
            }
        }
    }
}

/// A single parsed MONITOR command candidate for read-only replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorReplayEntry {
    pub timestamp_ms: Option<u64>,
    pub command: String,
    pub args: Vec<String>,
}

/// Final report for a MONITOR read-only replay run.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MonitorReplayReport {
    pub summary: BenchmarkSummary,
    pub replayed_count: usize,
    pub skipped_write_count: usize,
    pub error_count: usize,
}

const NON_REPLAYABLE_COMMANDS: &[&str] = &[
    "BLPOP",
    "BRPOP",
    "BZPOPMIN",
    "BZPOPMAX",
    "BLMOVE",
    "BLMPOP",
    "BZMPOP",
    "BRPOPLPUSH",
    "SUBSCRIBE",
    "PSUBSCRIBE",
    "SSUBSCRIBE",
    "UNSUBSCRIBE",
    "PUNSUBSCRIBE",
    "SUNSUBSCRIBE",
    "MONITOR",
    "SYNC",
    "PSYNC",
    "AUTH",
    "HELLO",
    "SELECT",
    "QUIT",
    "RESET",
    "MULTI",
    "EXEC",
    "DISCARD",
    "WATCH",
    "UNWATCH",
    "CLIENT",
    "WAIT",
    "WAITOF",
    "ASKING",
    "READONLY",
    "READWRITE",
];

/// Parses Redis `MONITOR` `sdscatrepr` double-quoted tokens (preserving spaces,
/// empty `""` arguments, escaped quotes/backslashes, and `\xHH` bytes).
fn parse_monitor_quoted_tokens(cmd_part: &str) -> Option<Vec<String>> {
    let bytes = cmd_part.as_bytes();
    let mut i = 0usize;
    let mut tokens = Vec::new();

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] != b'"' {
            return None;
        }
        i += 1;
        let mut buf: Vec<u8> = Vec::new();
        let mut closed = false;
        while i < bytes.len() {
            match bytes[i] {
                b'"' => {
                    closed = true;
                    i += 1;
                    break;
                }
                b'\\' => {
                    i += 1;
                    if i >= bytes.len() {
                        return None;
                    }
                    match bytes[i] {
                        b'\\' => buf.push(b'\\'),
                        b'"' => buf.push(b'"'),
                        b'n' => buf.push(b'\n'),
                        b'r' => buf.push(b'\r'),
                        b't' => buf.push(b'\t'),
                        b'a' => buf.push(0x07),
                        b'b' => buf.push(0x08),
                        b'x' if i + 2 < bytes.len() => {
                            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
                            let byte = u8::from_str_radix(hex, 16).ok()?;
                            buf.push(byte);
                            i += 2;
                        }
                        other => buf.push(other),
                    }
                }
                other => buf.push(other),
            }
            i += 1;
        }
        if !closed {
            return None;
        }
        tokens.push(String::from_utf8_lossy(&buf).into_owned());
    }

    if tokens.is_empty() { None } else { Some(tokens) }
}

/// Parses a raw MONITOR line (either full `+1339518083.107412 [0 127.0.0.1:60866] "GET" "foo"`
/// or a command-and-arguments string `"GET" "foo"` / `GET foo`) into a [`MonitorReplayEntry`].
pub fn parse_monitor_replay_entry(raw: &str) -> Option<MonitorReplayEntry> {
    let line = raw.trim();
    if line.is_empty() {
        return None;
    }
    let stripped = line.strip_prefix('+').unwrap_or(line);
    let (timestamp_ms, cmd_part) = if let Some((ts_part, rest)) = stripped.split_once('[')
        && let Some(end) = rest.find("] \"")
    {
        let ts_ms = ts_part
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|secs| (secs * 1000.0).round() as u64);
        (ts_ms, rest[end + 1..].trim())
    } else {
        (None, line)
    };

    let tokens = if cmd_part.trim_start().starts_with('"') {
        parse_monitor_quoted_tokens(cmd_part)
    } else {
        None
    }
    .or_else(|| shlex::split(cmd_part))
    .unwrap_or_else(|| cmd_part.split_whitespace().map(str::to_string).collect());
    let (first, rest) = tokens.split_first()?;
    let command = first.trim().to_ascii_uppercase();
    if command.is_empty() {
        return None;
    }
    Some(MonitorReplayEntry {
        timestamp_ms,
        command,
        args: rest.to_vec(),
    })
}

fn is_safe_replay_command(cmd_upper: &str, args: &[String]) -> bool {
    if NON_REPLAYABLE_COMMANDS.contains(&cmd_upper) {
        return false;
    }
    if matches!(cmd_upper, "XREAD" | "XREADGROUP") && args.iter().any(|a| a.eq_ignore_ascii_case("BLOCK")) {
        return false;
    }
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    is_read_only_command(cmd_upper, &arg_refs) && !reveals_secrets(cmd_upper, &arg_refs)
}

/// Partitions raw MONITOR command entries into verified read-only
/// [`MonitorReplayEntry`] items (with timestamps) and the count of skipped
/// write, blocking, subscribing, or unsafe commands.
pub fn partition_replay_entries(entries: &[String]) -> (Vec<MonitorReplayEntry>, usize) {
    let mut read_only = Vec::new();
    let mut skipped_write_count = 0usize;

    for raw in entries {
        if raw.trim().is_empty() {
            continue;
        }
        let Some(entry) = parse_monitor_replay_entry(raw) else {
            skipped_write_count += 1;
            continue;
        };
        if is_safe_replay_command(&entry.command, &entry.args) {
            read_only.push(entry);
        } else {
            skipped_write_count += 1;
        }
    }

    (read_only, skipped_write_count)
}

/// Partitions raw MONITOR command entries into verified read-only `(command, args)` pairs
/// and the count of skipped write, blocking, subscribing, or unsafe commands.
pub fn partition_replay_commands(entries: &[String]) -> (Vec<(String, Vec<String>)>, usize) {
    let (entries, skipped_write_count) = partition_replay_entries(entries);
    let commands = entries.into_iter().map(|entry| (entry.command, entry.args)).collect();
    (commands, skipped_write_count)
}

#[cfg(not(target_family = "wasm"))]
async fn replay_delay(delay: Duration) {
    if !delay.is_zero() {
        smol::Timer::after(delay).await;
    }
}

#[cfg(target_family = "wasm")]
async fn replay_delay(_delay: Duration) {}

/// Sequentially replays only the verified read-only commands from `entries`
/// against `at`, using a caller-supplied async sleeper for portable `1x`/`2x` pacing
/// across both desktop and wasm, and recording latencies into a [`BenchmarkSummary`].
pub async fn run_monitor_replay_paced<F, Fut>(
    at: &ServerDb,
    entries: &[String],
    speed: MonitorReplaySpeed,
    cancel: Arc<AtomicBool>,
    mut sleep: F,
) -> Result<MonitorReplayReport>
where
    F: FnMut(Duration) -> Fut,
    Fut: Future<Output = ()>,
{
    let (read_only_entries, skipped_write_count) = partition_replay_entries(entries);
    if read_only_entries.is_empty() {
        let summary = summarize_benchmark(BenchmarkRawOutcome {
            latencies_us: Vec::new(),
            total_ops: 0,
            errors: 0,
            elapsed_ms: 0,
            timeline: Vec::new(),
        });
        return Ok(MonitorReplayReport {
            summary,
            replayed_count: 0,
            skipped_write_count,
            error_count: 0,
        });
    }

    let mut conn = match at.connection().await {
        Ok(conn) => conn,
        Err(_) if at.db() != 0 => ServerDb::new(at.server_id(), 0).connection().await?,
        Err(err) => return Err(err),
    };
    let mut latencies_us = Vec::with_capacity(read_only_entries.len());
    let mut replayed_count = 0usize;
    let mut error_count = 0usize;
    let mut prev_ts_ms: Option<u64> = None;
    let start = Instant::now();

    for (idx, entry) in read_only_entries.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let step_delay = if idx > 0 {
            replay_step_delay(speed, prev_ts_ms, entry.timestamp_ms)
        } else {
            Duration::ZERO
        };
        prev_ts_ms = entry.timestamp_ms.or(prev_ts_ms);
        if !step_delay.is_zero() {
            let mut remaining = step_delay;
            let slice = Duration::from_millis(REPLAY_CANCEL_SLICE_MS);
            while !remaining.is_zero() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let wait = remaining.min(slice);
                sleep(wait).await;
                remaining = remaining.saturating_sub(wait);
            }
            if cancel.load(Ordering::Relaxed) {
                break;
            }
        }

        let cmd_name = entry.command.as_str();
        let mut command = cmd(cmd_name);
        for arg in &entry.args {
            command.arg(arg.as_str());
        }

        let step_start = Instant::now();
        let res: std::result::Result<Value, _> = command.query_async(&mut conn).await;
        let step_us = (step_start.elapsed().as_micros() as u64).max(1);
        replayed_count += 1;
        match res {
            Ok(_) => {
                latencies_us.push(step_us);
            }
            Err(_) => {
                error_count += 1;
            }
        }
    }

    let elapsed_ms = (start.elapsed().as_millis() as u64).max(1);
    let mut sorted_copy = latencies_us.clone();
    sorted_copy.sort_unstable();
    let timeline = if replayed_count > 0 {
        vec![ThroughputPoint {
            elapsed_ms,
            ops_per_sec: (replayed_count as f64) * 1000.0 / (elapsed_ms as f64),
            p99_us: percentile_sorted(&sorted_copy, 0.99),
        }]
    } else {
        Vec::new()
    };

    let summary = summarize_benchmark(BenchmarkRawOutcome {
        latencies_us,
        total_ops: replayed_count as u64,
        errors: error_count as u64,
        elapsed_ms,
        timeline,
    });

    Ok(MonitorReplayReport {
        summary,
        replayed_count,
        skipped_write_count,
        error_count,
    })
}

/// Sequentially replays only the verified read-only commands from `entries`
/// against `at`, recording each command's latency into a [`BenchmarkSummary`].
pub async fn run_monitor_replay(
    at: &ServerDb,
    entries: &[String],
    speed: MonitorReplaySpeed,
    cancel: Arc<AtomicBool>,
) -> Result<MonitorReplayReport> {
    run_monitor_replay_paced(at, entries, speed, cancel, replay_delay).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partition_replay_commands_keeps_reads_and_skips_writes_and_blocking() {
        let entries = vec![
            r#"+1700000000.123456 [0 127.0.0.1:50000] "GET" "user:1""#.to_string(),
            r#"+1700000000.124000 [0 127.0.0.1:50000] "SET" "user:1" "alice""#.to_string(),
            r#""HGETALL" "profile:1""#.to_string(),
            r#"BLPOP queue:jobs 0"#.to_string(),
            r#"SUBSCRIBE notifications"#.to_string(),
            r#"MONITOR"#.to_string(),
            r#"XREAD BLOCK 1000 STREAMS mystream $"#.to_string(),
            r#"XREAD COUNT 5 STREAMS mystream 0-0"#.to_string(),
            r#"DEL user:1"#.to_string(),
        ];

        let (read_only, skipped) = partition_replay_commands(&entries);
        assert_eq!(skipped, 6);
        assert_eq!(
            read_only,
            vec![
                ("GET".to_string(), vec!["user:1".to_string()]),
                ("HGETALL".to_string(), vec!["profile:1".to_string()]),
                (
                    "XREAD".to_string(),
                    vec![
                        "COUNT".to_string(),
                        "5".to_string(),
                        "STREAMS".to_string(),
                        "mystream".to_string(),
                        "0-0".to_string()
                    ]
                ),
            ]
        );
    }

    #[test]
    fn parse_monitor_replay_entry_preserves_spaces_empty_and_escaped_args() {
        let entry = parse_monitor_replay_entry(
            r#"+1700000000.500000 [3 [::1]:60866] "HMGET" "hash key" "" "a\"b\\c" "\x41\x42""#,
        )
        .expect("parse monitor line");
        assert_eq!(entry.timestamp_ms, Some(1_700_000_000_500));
        assert_eq!(entry.command, "HMGET");
        assert_eq!(
            entry.args,
            vec![
                "hash key".to_string(),
                String::new(),
                "a\"b\\c".to_string(),
                "AB".to_string(),
            ]
        );
    }

    #[test]
    fn replay_step_delay_respects_speed_timestamps_cap_and_fallback() {
        assert_eq!(
            replay_step_delay(MonitorReplaySpeed::MaxSpeed, Some(1_000), Some(1_500)),
            Duration::ZERO
        );
        assert_eq!(
            replay_step_delay(MonitorReplaySpeed::RealTime1x, Some(1_000), Some(1_400)),
            Duration::from_millis(400)
        );
        assert_eq!(
            replay_step_delay(MonitorReplaySpeed::Fast2x, Some(1_000), Some(1_400)),
            Duration::from_millis(200)
        );
        assert_eq!(
            replay_step_delay(MonitorReplaySpeed::RealTime1x, Some(1_000), Some(10_000)),
            Duration::from_millis(MAX_REPLAY_IDLE_GAP_MS)
        );
        assert_eq!(
            replay_step_delay(MonitorReplaySpeed::Fast2x, Some(1_000), Some(10_000)),
            Duration::from_millis(MAX_REPLAY_IDLE_GAP_MS / 2)
        );
        assert_eq!(
            replay_step_delay(MonitorReplaySpeed::RealTime1x, None, Some(1_500)),
            Duration::from_millis(1)
        );
        assert_eq!(
            replay_step_delay(MonitorReplaySpeed::Fast2x, Some(1_500), None),
            Duration::from_micros(500)
        );
    }
}
