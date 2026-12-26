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

//! Writes for the module and special key types whose viewers were read-only.
//!
//! Availability is *probed*, never inferred from a brand or a version — the
//! caller checks `ServerCommand::TsAdd` and friends before offering any of
//! this, so a server without RedisTimeSeries simply never shows the buttons.
//!
//! Grouped in one module because they share a shape: a small typed request
//! from a dialog, one command, and a reply the panel reports.

#[cfg(target_family = "wasm")]
use crate::bridge::BridgeQuery as _;
use crate::error::Error;
use crate::floors;
use crate::reply;
use crate::server_db::ServerDb;
use redis::{Cmd, RedisError, Value, cmd};

type Result<T, E = Error> = std::result::Result<T, E>;

// ── TimeSeries ───────────────────────────────────────────────────────────

/// Policies `TS.CREATE … DUPLICATE_POLICY` accepts.
pub const TS_DUPLICATE_POLICIES: &[&str] = &["block", "first", "last", "min", "max", "sum"];

/// Parameters for `TS.CREATE key [RETENTION ms] [DUPLICATE_POLICY policy] [LABELS k v …]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TsCreate {
    /// Retention in milliseconds; `None` or `Some(0)` keeps samples indefinitely.
    pub retention_ms: Option<i64>,
    pub duplicate_policy: Option<String>,
    pub labels: Vec<(String, String)>,
}

/// `TS.CREATE key [RETENTION ms] [DUPLICATE_POLICY policy] [LABELS …]`.
pub async fn ts_create(at: &ServerDb, key: &str, spec: &TsCreate) -> Result<()> {
    let mut command = cmd("TS.CREATE");
    command.arg(key);
    if let Some(retention) = spec.retention_ms.filter(|r| *r >= 0) {
        command.arg("RETENTION").arg(retention);
    }
    if let Some(policy) = spec.duplicate_policy.as_deref().filter(|p| !p.is_empty()) {
        command.arg("DUPLICATE_POLICY").arg(policy);
    }
    if !spec.labels.is_empty() {
        command.arg("LABELS");
        for (name, value) in &spec.labels {
            command.arg(name).arg(value);
        }
    }
    Ok(command.query_async(&mut at.connection().await?).await?)
}

fn build_ts_add_cmd(key: &str, timestamp: Option<i64>, value: f64, supports_nan: bool) -> Result<Cmd> {
    if value.is_nan() && !supports_nan {
        return Err(Error::Invalid {
            message: "TimeSeries NaN samples require Redis 8.6 or later".to_string(),
        });
    }
    let mut command = cmd("TS.ADD");
    command.arg(key);
    match timestamp {
        Some(ts) => command.arg(ts),
        None => command.arg("*"),
    };
    if value.is_nan() {
        command.arg("NaN");
    } else {
        command.arg(value);
    }
    Ok(command)
}

/// `TS.ADD key timestamp value` — append or backfill one sample.
///
/// `timestamp` is `None` for "now" (`*`). A sample older than the series'
/// retention, or a duplicate the policy rejects, comes back as an error the
/// caller surfaces; there is nothing sensible to do about it here.
/// `NaN` samples require Redis 8.6+ ([`floors::TS_NAN_AGGREGATORS`]).
pub async fn ts_add(at: &ServerDb, key: &str, timestamp: Option<i64>, value: f64) -> Result<i64> {
    if value.is_nan() {
        let client = at.client().await?;
        let command = build_ts_add_cmd(key, timestamp, value, client.supports(floors::TS_NAN_AGGREGATORS))?;
        let mut conn = client.connection();
        return Ok(command.query_async(&mut conn).await?);
    }
    let command = build_ts_add_cmd(key, timestamp, value, false)?;
    Ok(command.query_async(&mut at.connection().await?).await?)
}

/// One `TS.ALTER` change set. Every field is optional and an omitted one is
/// left alone — `TS.ALTER` only touches what it is given, and sending
/// `LABELS` with nothing after it would *clear* them, which is why an empty
/// label list and "don't change the labels" are different states here.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TsAlter {
    /// Retention in milliseconds; `0` means keep forever.
    pub retention_ms: Option<i64>,
    /// Replaces the whole label set when present. `Some(vec![])` clears it.
    pub labels: Option<Vec<(String, String)>>,
}

impl TsAlter {
    /// Whether this would send anything at all.
    pub fn is_empty(&self) -> bool {
        self.retention_ms.is_none() && self.labels.is_none()
    }
}

/// `TS.ALTER key [RETENTION ms] [LABELS ...]`.
pub async fn ts_alter(at: &ServerDb, key: &str, alter: &TsAlter) -> Result<()> {
    if alter.is_empty() {
        return Ok(());
    }
    let mut command = cmd("TS.ALTER");
    command.arg(key);
    if let Some(retention) = alter.retention_ms {
        command.arg("RETENTION").arg(retention);
    }
    if let Some(labels) = &alter.labels {
        command.arg("LABELS");
        for (name, value) in labels {
            command.arg(name).arg(value);
        }
    }
    Ok(command.query_async(&mut at.connection().await?).await?)
}

/// `TS.CREATERULE source destination AGGREGATION aggregator bucketDuration`.
///
/// The destination series must already exist — RedisTimeSeries does not
/// create it, and the error when it is missing says only "TSDB: the key does
/// not exist", so the dialog says it up front instead.
pub async fn ts_create_rule(
    at: &ServerDb,
    source: &str,
    destination: &str,
    aggregation: &str,
    bucket_ms: i64,
) -> Result<()> {
    Ok(cmd("TS.CREATERULE")
        .arg(source)
        .arg(destination)
        .arg("AGGREGATION")
        .arg(aggregation)
        .arg(bucket_ms)
        .query_async(&mut at.connection().await?)
        .await?)
}

/// `TS.DELETERULE source destination`.
pub async fn ts_delete_rule(at: &ServerDb, source: &str, destination: &str) -> Result<()> {
    Ok(cmd("TS.DELETERULE")
        .arg(source)
        .arg(destination)
        .query_async(&mut at.connection().await?)
        .await?)
}

const BASE_AGGREGATORS_LEN: usize = 13;

/// The aggregators `TS.CREATERULE` / `TS.RANGE` / `TS.MRANGE` accept, in the
/// order the pickers list them. Kept here next to the command so the two
/// never drift. `"countnan"` and `"countall"` require Redis 8.6+
/// (`floors::TS_NAN_AGGREGATORS`).
pub const TS_AGGREGATORS: &[&str] = &[
    "avg", "sum", "min", "max", "range", "count", "first", "last", "std.p", "std.s", "var.p", "var.s", "twa",
    "countnan", "countall",
];

/// Returns the aggregator slice supported by the server (`TS_AGGREGATORS` when
/// `supports_nan` clears `floors::TS_NAN_AGGREGATORS`, or the base 13 otherwise).
pub fn ts_aggregators(supports_nan: bool) -> &'static [&'static str] {
    if supports_nan {
        TS_AGGREGATORS
    } else {
        &TS_AGGREGATORS[..BASE_AGGREGATORS_LEN]
    }
}

/// A compaction rule out of a series: `TS.INFO` reports them as
/// `[destination, bucket, aggregator]` triples.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TsRule {
    pub destination: String,
    pub bucket_ms: i64,
    pub aggregator: String,
}

/// `TS.INFO`, best effort — a field the server did not send stays 0 / empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TsInfo {
    pub total_samples: i64,
    pub memory_usage: i64,
    pub first_ts: i64,
    pub last_ts: i64,
    pub retention_ms: i64,
    pub chunk_count: i64,
    pub labels: Vec<(String, String)>,
    pub rules: Vec<TsRule>,
    /// The series this one is a compaction *of*, when it is one. A
    /// destination series is written by its rule, not by hand.
    pub source_key: Option<String>,
}

/// A series as its viewer shows it: the metadata and one window of samples.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TsWindow {
    pub info: TsInfo,
    pub samples: Vec<(i64, f64)>,
    /// `(timestamp_ms, min, max)` per bucket when Redis 8.8+ multi-aggregator
    /// `TS.RANGE` (`avg,min,max,countnan`) ran; empty on unaggregated windows
    /// or older servers.
    pub band_min_max: Vec<(i64, f64, f64)>,
    /// Number of `NaN` samples observed in the window (from raw samples or
    /// Redis 8.8+ `countnan` buckets).
    pub nan_count: usize,
}

/// The `TS.RANGE` a window asks for: `(from, to, bucket_ms)`, or `None` when
/// the series has nothing to plot. A `bucket_ms` of 1 means "send no
/// aggregation at all" — the span is already short enough that one bucket per
/// millisecond would not reduce anything.
fn window_bounds(first_ts: i64, last_ts: i64, window_ms: Option<i64>, target_points: i64) -> Option<(i64, i64, i64)> {
    if last_ts <= 0 {
        return None;
    }
    let to = last_ts;
    let from = match window_ms {
        Some(window) => (to - window).max(first_ts),
        None => first_ts,
    }
    .min(to);
    Some((from, to, ((to - from).max(1) / target_points.max(1)).max(1)))
}

/// Leniently decode a `TS.RANGE` sample list (`[[ts, val], …]`), accepting RESP2
/// bulk/simple strings (including `"NaN"`, `"nan"`, `"-nan"`, `"inf"`) and
/// RESP3 `Double`s (including `f64::NAN`). Unreadable entries are skipped rather
/// than failing the whole query.
fn parse_ts_samples(value: &Value) -> Vec<(i64, f64)> {
    let Value::Array(items) = reply::unwrap_attribute(value) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let Value::Array(pair) = reply::unwrap_attribute(item) else {
                return None;
            };
            let ts = reply::int(pair.first()?)?;
            let sample = reply::float(pair.get(1)?)?;
            Some((ts, sample))
        })
        .collect()
}

#[derive(Default)]
struct TsMultiRange {
    samples: Vec<(i64, f64)>,
    band_min_max: Vec<(i64, f64, f64)>,
    nan_count: usize,
}

/// Parse a Redis 8.8+ multi-aggregator `TS.RANGE` reply.
/// Accepts `[ts, avg, min, max, countnan]`, `[ts, avg, min, max]`, or `[ts, val]`.
fn parse_ts_multi_range(value: &Value) -> TsMultiRange {
    let Value::Array(items) = reply::unwrap_attribute(value) else {
        return TsMultiRange::default();
    };
    let mut samples = Vec::with_capacity(items.len());
    let mut band_min_max = Vec::with_capacity(items.len());
    let mut nan_count = 0usize;
    for item in items {
        let Value::Array(row) = reply::unwrap_attribute(item) else {
            continue;
        };
        let Some(ts) = row.first().and_then(reply::int) else {
            continue;
        };
        match row.len() {
            5.. => {
                let Some(avg) = row.get(1).and_then(reply::float) else {
                    continue;
                };
                let Some(min) = row.get(2).and_then(reply::float) else {
                    continue;
                };
                let Some(max) = row.get(3).and_then(reply::float) else {
                    continue;
                };
                samples.push((ts, avg));
                band_min_max.push((ts, min, max));
                if let Some(nans) = row.get(4).and_then(reply::float)
                    && nans.is_finite()
                    && nans > 0.0
                {
                    nan_count = nan_count.saturating_add(nans.round() as usize);
                }
            }
            4 => {
                let Some(avg) = row.get(1).and_then(reply::float) else {
                    continue;
                };
                let Some(min) = row.get(2).and_then(reply::float) else {
                    continue;
                };
                let Some(max) = row.get(3).and_then(reply::float) else {
                    continue;
                };
                samples.push((ts, avg));
                band_min_max.push((ts, min, max));
                if avg.is_nan() {
                    nan_count += 1;
                }
            }
            2 | 3 => {
                let Some(val) = row.get(1).and_then(reply::float) else {
                    continue;
                };
                samples.push((ts, val));
                if val.is_nan() {
                    nan_count += 1;
                }
            }
            _ => {}
        }
    }
    TsMultiRange {
        samples,
        band_min_max,
        nan_count,
    }
}

fn should_fallback_multi_agg(err: &RedisError) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    if msg.contains("does not exist") || msg.contains("no such key") || msg.contains("noperm") {
        return false;
    }
    msg.contains("syntax")
        || msg.contains("aggregation")
        || msg.contains("argument")
        || msg.contains("invalid")
        || msg.contains("unknown")
        || msg.contains("not supported")
}

/// `TS.INFO` plus a `TS.RANGE` over the last `window_ms` of the series (all of
/// it for `None`), bucketed with a server-side `avg` (or Redis 8.8+ multi-aggregator
/// `avg,min,max,countnan`) so that about `target_points` come back however dense
/// the series is. An empty series is its info and no samples, not an error.
///
/// The aggregation is aligned to the window's start (`ALIGN from`;
/// RedisTimeSeries 1.6+, and `ALIGN` sits immediately before `AGGREGATION`).
/// Without it buckets align to timestamp 0, and a
/// series holding one backfilled sample next to live ones spans decades — so
/// the bucket is billions of milliseconds wide and the first sample comes
/// back stamped `0`, i.e. *outside* the window that was asked for, plotted at
/// 1970. The samples a window returns have to lie inside that window.
pub async fn ts_window(at: &ServerDb, key: &str, window_ms: Option<i64>, target_points: i64) -> Result<TsWindow> {
    let mut conn = at.connection().await?;
    let info_raw: Value = cmd("TS.INFO").arg(key).query_async(&mut conn).await?;
    let info = parse_ts_info(&info_raw);
    let bounds = (info.total_samples > 0)
        .then(|| window_bounds(info.first_ts, info.last_ts, window_ms, target_points))
        .flatten();
    let Some((from, to, bucket)) = bounds else {
        return Ok(TsWindow {
            info,
            ..Default::default()
        });
    };
    if bucket <= 1 {
        let raw: Value = cmd("TS.RANGE")
            .arg(key)
            .arg(from)
            .arg(to)
            .query_async(&mut conn)
            .await?;
        let samples = parse_ts_samples(&raw);
        let nan_count = samples.iter().filter(|(_, v)| v.is_nan()).count();
        return Ok(TsWindow {
            info,
            samples,
            band_min_max: Vec::new(),
            nan_count,
        });
    }

    let supports_multi = at
        .client()
        .await
        .is_ok_and(|client| client.supports(floors::TS_MULTI_AGGREGATION));
    if supports_multi {
        let multi_raw: std::result::Result<Value, RedisError> = cmd("TS.RANGE")
            .arg(key)
            .arg(from)
            .arg(to)
            .arg("ALIGN")
            .arg(from)
            .arg("AGGREGATION")
            .arg("avg,min,max,countnan")
            .arg(bucket)
            .query_async(&mut conn)
            .await;
        match multi_raw {
            Ok(raw) => {
                let parsed = parse_ts_multi_range(&raw);
                return Ok(TsWindow {
                    info,
                    samples: parsed.samples,
                    band_min_max: parsed.band_min_max,
                    nan_count: parsed.nan_count,
                });
            }
            Err(err) if should_fallback_multi_agg(&err) => {
                // Server rejected multi-aggregator syntax; fall back to single "avg".
            }
            Err(err) => return Err(err.into()),
        }
    }

    let raw: Value = cmd("TS.RANGE")
        .arg(key)
        .arg(from)
        .arg(to)
        .arg("ALIGN")
        .arg(from)
        .arg("AGGREGATION")
        .arg("avg")
        .arg(bucket)
        .query_async(&mut conn)
        .await?;
    let samples = parse_ts_samples(&raw);
    let nan_count = samples.iter().filter(|(_, v)| v.is_nan()).count();
    Ok(TsWindow {
        info,
        samples,
        band_min_max: Vec::new(),
        nan_count,
    })
}

/// The fields of a `TS.INFO` reply, RESP3 map or RESP2 flat array alike.
/// Lenient where [`reply::pairs`] is strict: a field that cannot be read is
/// skipped, because one odd entry must not blank the whole panel.
fn ts_info_fields(value: &Value) -> Vec<(String, &Value)> {
    match value {
        Value::Map(pairs) => pairs
            .iter()
            .filter_map(|(k, v)| reply::text_lossy(k).map(|name| (name, v)))
            .collect(),
        Value::Array(items) => items
            .chunks(2)
            .filter_map(|chunk| Some((reply::text_lossy(chunk.first()?)?, chunk.get(1)?)))
            .collect(),
        _ => Vec::new(),
    }
}

/// Read a `TS.INFO` reply, best effort.
fn parse_ts_info(value: &Value) -> TsInfo {
    let fields = ts_info_fields(value);
    let find = |name: &str| fields.iter().find(|(k, _)| k == name).map(|(_, v)| *v);
    let number = |name: &str| find(name).and_then(reply::int).unwrap_or(0);
    let mut info = TsInfo {
        total_samples: number("totalSamples"),
        memory_usage: number("memoryUsage"),
        first_ts: number("firstTimestamp"),
        last_ts: number("lastTimestamp"),
        retention_ms: number("retentionTime"),
        chunk_count: number("chunkCount"),
        source_key: find("sourceKey").and_then(reply::text_lossy).filter(|s| !s.is_empty()),
        ..Default::default()
    };
    // Labels: `[[name, value], …]`, or a map under RESP3.
    match find("labels") {
        Some(Value::Array(items)) => {
            for item in items {
                if let Value::Array(kv) = item
                    && let (Some(k), Some(v)) = (
                        kv.first().and_then(reply::text_lossy),
                        kv.get(1).and_then(reply::text_lossy),
                    )
                {
                    info.labels.push((k, v));
                }
            }
        }
        Some(map @ Value::Map(_)) => {
            for (k, v) in reply::pairs(map).unwrap_or_default() {
                if let Some(v) = reply::text_lossy(&v) {
                    info.labels.push((k, v));
                }
            }
        }
        _ => {}
    }
    // Rules: `[[destination, bucket, aggregator], …]`, or RESP3's map from
    // destination to `[bucket, aggregator, …]`.
    match find("rules") {
        Some(Value::Array(items)) => {
            for item in items {
                if let Value::Array(f) = item
                    && let (Some(destination), Some(bucket_ms), Some(aggregator)) = (
                        f.first().and_then(reply::text_lossy),
                        f.get(1).and_then(reply::int),
                        f.get(2).and_then(reply::text_lossy),
                    )
                {
                    info.rules.push(TsRule {
                        destination,
                        bucket_ms,
                        aggregator,
                    });
                }
            }
        }
        Some(map @ Value::Map(_)) => {
            for (destination, v) in reply::pairs(map).unwrap_or_default() {
                if let Value::Array(f) = v
                    && let (Some(bucket_ms), Some(aggregator)) =
                        (f.first().and_then(reply::int), f.get(1).and_then(reply::text_lossy))
                {
                    info.rules.push(TsRule {
                        destination,
                        bucket_ms,
                        aggregator,
                    });
                }
            }
        }
        _ => {}
    }
    info
}

/// One series returned by `TS.MRANGE`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TsSeries {
    pub key: String,
    /// Labels, when the query asked for them (`WITHLABELS`).
    pub labels: Vec<(String, String)>,
    /// `(timestamp_ms, value)`, oldest first.
    pub samples: Vec<(i64, f64)>,
}

/// A multi-series query.
///
/// `filters` are RedisTimeSeries label matchers (`env=prod`, `host!=a`,
/// `region=(eu,us)`) and at least one of them must be a positive `k=v` —
/// the server rejects a query that only excludes, because it would have to
/// scan every series to answer. The panel says so rather than passing the
/// refusal through.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TsMRange {
    /// Milliseconds; `None` for the open end (`-` / `+`).
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
    pub filters: Vec<String>,
    /// `(aggregator, bucket_ms)` — downsampling, which is what makes a
    /// multi-series chart readable at all beyond a few thousand points.
    pub aggregation: Option<(String, i64)>,
    /// Samples per series. RedisTimeSeries has no default cap, and a panel
    /// that asks for a year of raw samples across fifty series is a hang.
    pub count: Option<u64>,
}

/// Whether `filters` contains at least one positive `k=v` matcher, which is
/// what RedisTimeSeries requires. Pure so the dialog can check as you type.
pub fn has_positive_matcher(filters: &[String]) -> bool {
    filters.iter().any(|f| {
        let Some((name, value)) = f.split_once('=') else {
            return false;
        };
        // `k!=v` splits at the same `=`, leaving a name ending in `!`.
        !name.ends_with('!') && !name.trim().is_empty() && !value.trim().is_empty()
    })
}

/// `TS.MRANGE from to [AGGREGATION agg bucket] [COUNT n] WITHLABELS FILTER …`
pub async fn ts_mrange(at: &ServerDb, query: &TsMRange) -> Result<Vec<TsSeries>> {
    if !has_positive_matcher(&query.filters) {
        return Err(Error::Invalid {
            message: "at least one label filter must be a positive match (label=value)".to_string(),
        });
    }
    let mut command = cmd("TS.MRANGE");
    match query.from_ms {
        Some(from) => command.arg(from),
        None => command.arg("-"),
    };
    match query.to_ms {
        Some(to) => command.arg(to),
        None => command.arg("+"),
    };
    if let Some(count) = query.count {
        command.arg("COUNT").arg(count);
    }
    if let Some((aggregator, bucket_ms)) = &query.aggregation {
        command.arg("AGGREGATION").arg(aggregator).arg(*bucket_ms);
    }
    command.arg("WITHLABELS").arg("FILTER");
    for filter in &query.filters {
        command.arg(filter.as_str());
    }
    let raw: Value = command.query_async(&mut at.connection().await?).await?;
    Ok(parse_mrange(&raw))
}

/// `[[key, [[label, value] …], [[ts, value] …]] …]` (RESP2) or
/// `{ key => [labels_map, metadata_map?, [[ts, value] …]] }` (RESP3).
///
/// Anything that does not have that shape is skipped rather than defaulted:
/// a series drawn at the wrong key or a sample at timestamp 0 would be worse
/// than one missing from the chart.
fn parse_mrange(value: &Value) -> Vec<TsSeries> {
    let text_of = |v: &Value| reply::text_lossy(v).or_else(|| reply::text(v));
    let parse_entry = |key: String, rest: &[Value]| -> TsSeries {
        let labels = match rest.first().map(reply::unwrap_attribute) {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|item| {
                    let Value::Array(pair) = reply::unwrap_attribute(item) else {
                        return None;
                    };
                    Some((text_of(pair.first()?)?, text_of(pair.get(1)?)?))
                })
                .collect(),
            Some(map @ Value::Map(_)) => reply::pairs(map)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(k, v)| Some((k, text_of(&v)?)))
                .collect(),
            _ => Vec::new(),
        };
        // RESP3 `TS.MRANGE` emits an aggregator metadata map before the samples array.
        let samples_field = match rest.get(1).map(reply::unwrap_attribute) {
            Some(Value::Map(_)) => rest.get(2),
            other => other,
        };
        let samples = samples_field.map(parse_ts_samples).unwrap_or_default();
        TsSeries { key, labels, samples }
    };

    match reply::unwrap_attribute(value) {
        Value::Array(entries) => entries
            .iter()
            .filter_map(|entry| {
                let Value::Array(fields) = reply::unwrap_attribute(entry) else {
                    return None;
                };
                let key = text_of(fields.first()?)?;
                Some(parse_entry(key, fields.get(1..).unwrap_or_default()))
            })
            .collect(),
        Value::Map(entries) => entries
            .iter()
            .filter_map(|(k, v)| {
                let key = text_of(k)?;
                let Value::Array(fields) = reply::unwrap_attribute(v) else {
                    return None;
                };
                Some(parse_entry(key, fields))
            })
            .collect(),
        _ => Vec::new(),
    }
}

// ── Geo ──────────────────────────────────────────────────────────────────

// ── HyperLogLog / Bitmap ─────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::{
        TS_AGGREGATORS, TsAlter, TsSeries, build_ts_add_cmd, has_positive_matcher, parse_mrange, parse_ts_multi_range,
        parse_ts_samples, ts_add, ts_aggregators, window_bounds,
    };
    use crate::config::RedisServer;
    use crate::error::Error;
    use crate::server_db::ServerDb;
    use crate::{ScriptedRespCarrier, register_test_server};
    use futures::executor::block_on;
    use redis::{Arg, Cmd, Value};

    #[test]
    fn ts_info_is_read_from_both_protocols_and_survives_an_odd_field() {
        use super::{TsRule, parse_ts_info};
        let b = |s: &str| Value::BulkString(s.as_bytes().to_vec());
        let resp2 = Value::Array(vec![
            b("totalSamples"),
            Value::Int(42),
            Value::Nil, // a field name that cannot be read: skipped, not fatal
            Value::Int(1),
            b("firstTimestamp"),
            Value::Int(1000),
            b("lastTimestamp"),
            Value::Int(9000),
            b("retentionTime"),
            b("60000"),
            b("labels"),
            Value::Array(vec![Value::Array(vec![b("region"), b("eu")])]),
            b("rules"),
            Value::Array(vec![Value::Array(vec![b("series:1m"), Value::Int(60_000), b("AVG")])]),
            b("sourceKey"),
            Value::Nil,
        ]);
        let info = parse_ts_info(&resp2);
        assert_eq!(
            (info.total_samples, info.first_ts, info.last_ts, info.retention_ms),
            (42, 1000, 9000, 60_000)
        );
        assert_eq!(info.labels, vec![("region".to_string(), "eu".to_string())]);
        assert_eq!(
            info.rules,
            vec![TsRule {
                destination: "series:1m".to_string(),
                bucket_ms: 60_000,
                aggregator: "AVG".to_string()
            }]
        );
        assert_eq!(info.source_key, None);

        // RESP3: maps all the way down.
        let resp3 = Value::Map(vec![
            (b("totalSamples"), Value::Int(1)),
            (b("labels"), Value::Map(vec![(b("region"), b("eu"))])),
            (
                b("rules"),
                Value::Map(vec![(b("series:1m"), Value::Array(vec![Value::Int(60_000), b("AVG")]))]),
            ),
            (b("sourceKey"), b("series")),
        ]);
        let info = parse_ts_info(&resp3);
        assert_eq!(info.labels, vec![("region".to_string(), "eu".to_string())]);
        assert_eq!(info.rules[0].bucket_ms, 60_000);
        assert_eq!(info.source_key.as_deref(), Some("series"));
        // Not a TS.INFO at all: everything at its default.
        assert_eq!(parse_ts_info(&Value::Nil).total_samples, 0);
    }

    #[test]
    fn an_alter_with_nothing_set_sends_nothing() {
        assert!(TsAlter::default().is_empty());
        assert!(
            !TsAlter {
                retention_ms: Some(0),
                ..Default::default()
            }
            .is_empty()
        );
        // Clearing the labels is a change, not an absence of one — the
        // distinction `Option<Vec<_>>` exists for.
        assert!(
            !TsAlter {
                labels: Some(Vec::new()),
                ..Default::default()
            }
            .is_empty()
        );
    }

    #[test]
    fn a_query_that_only_excludes_is_refused_before_it_is_sent() {
        assert!(has_positive_matcher(&["env=prod".to_string()]));
        assert!(has_positive_matcher(&[
            "host!=a".to_string(),
            "region=(eu,us)".to_string()
        ]));
        // Only negatives, only an empty value, or no matcher at all: the
        // server would refuse each of these.
        assert!(!has_positive_matcher(&["host!=a".to_string()]));
        assert!(!has_positive_matcher(&["env=".to_string()]));
        assert!(!has_positive_matcher(&["env".to_string()]));
        assert!(!has_positive_matcher(&[]));
    }

    fn bulk(text: &str) -> Value {
        Value::BulkString(text.as_bytes().to_vec())
    }

    #[test]
    fn mrange_parses_key_labels_and_samples() {
        let reply = Value::Array(vec![Value::Array(vec![
            bulk("cpu:1"),
            Value::Array(vec![Value::Array(vec![bulk("host"), bulk("a")])]),
            Value::Array(vec![
                Value::Array(vec![Value::Int(1000), bulk("1.5")]),
                Value::Array(vec![Value::Int(2000), bulk("2")]),
            ]),
        ])]);
        assert_eq!(
            parse_mrange(&reply),
            vec![TsSeries {
                key: "cpu:1".to_string(),
                labels: vec![("host".to_string(), "a".to_string())],
                samples: vec![(1000, 1.5), (2000, 2.0)],
            }]
        );
    }

    #[test]
    fn mrange_handles_nan_strings_resp3_doubles_and_metadata_map() {
        let reply = Value::Array(vec![Value::Array(vec![
            bulk("cpu:nan"),
            Value::Map(vec![(bulk("host"), bulk("b"))]),
            Value::Map(vec![(bulk("aggregators"), Value::Array(vec![bulk("avg")]))]),
            Value::Array(vec![
                Value::Array(vec![Value::Int(1000), bulk("NaN")]),
                Value::Array(vec![Value::Int(2000), Value::SimpleString("nan".to_string())]),
                Value::Array(vec![Value::Int(3000), Value::Double(f64::NAN)]),
                Value::Array(vec![Value::Int(4000), Value::Double(4.25)]),
            ]),
        ])]);
        let parsed = parse_mrange(&reply);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].key, "cpu:nan");
        assert_eq!(parsed[0].labels, vec![("host".to_string(), "b".to_string())]);
        assert_eq!(parsed[0].samples.len(), 4);
        assert!(parsed[0].samples[0].1.is_nan());
        assert!(parsed[0].samples[1].1.is_nan());
        assert!(parsed[0].samples[2].1.is_nan());
        assert_eq!(parsed[0].samples[3], (4000, 4.25));

        // RESP3 top-level Value::Map: { key => [labels_map, metadata_map, samples_array] }.
        let resp3_map = Value::Map(vec![(
            bulk("cpu:resp3"),
            Value::Array(vec![
                Value::Map(vec![(bulk("env"), bulk("prod"))]),
                Value::Map(vec![(bulk("aggregators"), Value::Array(vec![bulk("avg")]))]),
                Value::Array(vec![
                    Value::Array(vec![Value::Int(1000), Value::Double(f64::NAN)]),
                    Value::Array(vec![Value::Int(2000), Value::Double(7.5)]),
                ]),
            ]),
        )]);
        let parsed_map = parse_mrange(&resp3_map);
        assert_eq!(parsed_map.len(), 1);
        assert_eq!(parsed_map[0].key, "cpu:resp3");
        assert_eq!(parsed_map[0].labels, vec![("env".to_string(), "prod".to_string())]);
        assert_eq!(parsed_map[0].samples.len(), 2);
        assert!(parsed_map[0].samples[0].1.is_nan());
        assert_eq!(parsed_map[0].samples[1], (2000, 7.5));
    }

    #[test]
    fn parse_ts_samples_accepts_resp2_nan_inf_and_resp3_doubles() {
        let reply = Value::Array(vec![
            Value::Array(vec![Value::Int(100), bulk("NaN")]),
            Value::Array(vec![Value::Int(200), Value::SimpleString("nan".to_string())]),
            Value::Array(vec![Value::Int(300), bulk("-nan")]),
            Value::Array(vec![Value::Int(400), bulk("inf")]),
            Value::Array(vec![Value::Int(500), Value::Double(f64::NAN)]),
            Value::Array(vec![Value::Int(600), Value::Double(12.5)]),
            Value::Array(vec![Value::Int(700), bulk("not_a_float")]),
        ]);
        let samples = parse_ts_samples(&reply);
        assert_eq!(samples.len(), 6);
        assert!(samples[0].1.is_nan());
        assert!(samples[1].1.is_nan());
        assert!(samples[2].1.is_nan());
        assert!(samples[3].1.is_infinite() && samples[3].1.is_sign_positive());
        assert!(samples[4].1.is_nan());
        assert_eq!(samples[5], (600, 12.5));
    }

    #[test]
    fn parse_ts_multi_range_decodes_band_and_nan_counts() {
        let resp2 = Value::Array(vec![
            Value::Array(vec![
                Value::Int(1000),
                Value::SimpleString("20".to_string()),
                Value::SimpleString("10".to_string()),
                Value::SimpleString("30".to_string()),
                Value::SimpleString("1".to_string()),
            ]),
            Value::Array(vec![
                Value::Int(2000),
                Value::SimpleString("NaN".to_string()),
                Value::SimpleString("NaN".to_string()),
                Value::SimpleString("NaN".to_string()),
                Value::SimpleString("2".to_string()),
            ]),
        ]);
        let parsed = parse_ts_multi_range(&resp2);
        assert_eq!(parsed.samples.len(), 2);
        assert_eq!(parsed.samples[0], (1000, 20.0));
        assert!(parsed.samples[1].1.is_nan());
        assert_eq!(parsed.band_min_max.len(), 2);
        assert_eq!(parsed.band_min_max[0], (1000, 10.0, 30.0));
        assert!(parsed.band_min_max[1].1.is_nan() && parsed.band_min_max[1].2.is_nan());
        assert_eq!(parsed.nan_count, 3);

        // 4-column [ts, avg, min, max] shape (without countnan column) + RESP3 Doubles.
        let resp3 = Value::Array(vec![Value::Array(vec![
            Value::Int(5000),
            Value::Double(15.0),
            Value::Double(5.0),
            Value::Double(25.0),
        ])]);
        let parsed3 = parse_ts_multi_range(&resp3);
        assert_eq!(parsed3.samples, vec![(5000, 15.0)]);
        assert_eq!(parsed3.band_min_max, vec![(5000, 5.0, 25.0)]);
        assert_eq!(parsed3.nan_count, 0);
    }

    #[test]
    fn ts_aggregators_gates_nan_aggregators() {
        let base = ts_aggregators(false);
        assert_eq!(base.len(), 13);
        assert!(!base.contains(&"countnan"));
        assert!(!base.contains(&"countall"));

        let full = ts_aggregators(true);
        assert_eq!(full, TS_AGGREGATORS);
        assert_eq!(&full[13..], &["countnan", "countall"]);
    }

    #[test]
    fn malformed_entries_are_skipped_rather_than_defaulted() {
        let reply = Value::Array(vec![
            // No key at all.
            Value::Array(vec![]),
            // A sample whose value is not a number, next to a good one.
            Value::Array(vec![
                bulk("cpu:2"),
                Value::Nil,
                Value::Array(vec![
                    Value::Array(vec![Value::Int(1), bulk("oops")]),
                    Value::Array(vec![Value::Int(2), bulk("3.5")]),
                ]),
            ]),
        ]);
        let series = parse_mrange(&reply);
        assert_eq!(series.len(), 1, "the keyless entry is dropped");
        assert_eq!(series[0].key, "cpu:2");
        assert!(series[0].labels.is_empty(), "a nil label block is no labels");
        assert_eq!(
            series[0].samples,
            vec![(2, 3.5)],
            "the unparsable sample is skipped, not zeroed"
        );
    }

    #[test]
    fn a_window_buckets_to_about_the_points_asked_for_and_starts_where_it_says() {
        // A dense minute, 240 points wanted: 250ms buckets.
        assert_eq!(window_bounds(0, 60_000, None, 240), Some((0, 60_000, 250)));
        // A window narrower than the series starts `window_ms` before the end.
        assert_eq!(window_bounds(0, 60_000, Some(10_000), 100), Some((50_000, 60_000, 100)));
        // …but never before the first sample.
        assert_eq!(
            window_bounds(55_000, 60_000, Some(10_000), 100),
            Some((55_000, 60_000, 50))
        );

        // The shape the redis-stack suite caught: one sample backfilled at
        // ts 1000 beside a live one. The span is decades, so the bucket is
        // billions of milliseconds — which is exactly why the range has to
        // carry `ALIGN from`. Epoch-aligned, the 1000 sample would come back
        // stamped 0, outside the window.
        let live = 1_758_000_000_000;
        let (from, to, bucket) = window_bounds(1000, live, None, 240).expect("two samples");
        assert_eq!((from, to), (1000, live));
        assert!(bucket > 7_000_000_000, "a decades-wide span buckets coarsely: {bucket}");
        assert!(
            from % bucket != 0,
            "the window start is not on an epoch-aligned boundary, which is what makes ALIGN matter"
        );

        // A span too short to reduce: no aggregation clause at all.
        assert_eq!(window_bounds(1000, 1001, None, 240), Some((1000, 1001, 1)));
        assert_eq!(window_bounds(1000, 1000, None, 240), Some((1000, 1000, 1)));
        // `target_points` of 0 must not divide by zero.
        assert_eq!(window_bounds(0, 60_000, None, 0), Some((0, 60_000, 60_000)));
        // Nothing ever written: no range to ask for.
        assert_eq!(window_bounds(0, 0, None, 240), None);
    }

    fn cmd_words(command: &Cmd) -> Vec<String> {
        command
            .args_iter()
            .map(|arg| match arg {
                Arg::Simple(bytes) => String::from_utf8_lossy(bytes).into_owned(),
                _ => String::new(),
            })
            .collect()
    }

    #[test]
    fn ts_add_gates_nan_samples_on_redis_8_6_floor() {
        let err = build_ts_add_cmd("ts:k", Some(1000), f64::NAN, false).expect_err("NaN blocked below 8.6");
        assert!(matches!(err, Error::Invalid { .. }));
        assert!(err.to_string().contains("Redis 8.6"), "{err}");

        let nan_cmd = build_ts_add_cmd("ts:k", None, f64::NAN, true).expect("NaN allowed on 8.6+");
        assert_eq!(cmd_words(&nan_cmd), ["TS.ADD", "ts:k", "*", "NaN"]);

        let finite_cmd = build_ts_add_cmd("ts:k", Some(1000), 12.5, false).expect("finite allowed below 8.6");
        assert_eq!(cmd_words(&finite_cmd), ["TS.ADD", "ts:k", "1000", "12.5"]);

        // Full async path via ScriptedRespCarrier: Redis 8.0 rejects NaN before sending TS.ADD.
        let carrier_80 = ScriptedRespCarrier::standalone("8.0.0");
        let guard_80 = register_test_server(RedisServer::default(), carrier_80.clone());
        let at_80 = ServerDb::new(guard_80.server_id(), 0);
        let nan_err =
            block_on(ts_add(&at_80, "ts:k", Some(1000), f64::NAN)).expect_err("ts_add NaN must fail on Redis 8.0");
        assert!(matches!(nan_err, Error::Invalid { .. }), "{nan_err}");
        assert!(
            carrier_80
                .recorded_commands()
                .iter()
                .all(|args| args.first().map(String::as_str) != Some("TS.ADD")),
            "TS.ADD must not be sent when NaN is gated"
        );

        carrier_80.enqueue_reply(&["TS.ADD", "ts:k"], b":1000\r\n");
        let ts_finite = block_on(ts_add(&at_80, "ts:k", Some(1000), 12.5)).expect("finite sample succeeds on 8.0");
        assert_eq!(ts_finite, 1000);

        // Redis 8.6 allows NaN and sends "NaN" on the wire.
        let carrier_86 = ScriptedRespCarrier::standalone("8.6.0");
        let guard_86 = register_test_server(RedisServer::default(), carrier_86.clone());
        let at_86 = ServerDb::new(guard_86.server_id(), 0);
        carrier_86.enqueue_reply(&["TS.ADD", "ts:k"], b":2000\r\n");
        let ts_nan = block_on(ts_add(&at_86, "ts:k", Some(2000), f64::NAN)).expect("NaN sample succeeds on 8.6");
        assert_eq!(ts_nan, 2000);
        assert!(
            carrier_86
                .recorded_commands()
                .iter()
                .any(|args| args == &["TS.ADD", "ts:k", "2000", "NaN"]),
            "expected TS.ADD ts:k 2000 NaN in {:?}",
            carrier_86.recorded_commands()
        );
    }
}
