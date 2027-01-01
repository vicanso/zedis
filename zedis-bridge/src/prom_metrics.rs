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

//! Operational Prometheus metrics (`text/plain; version=0.0.4`) for `zedis-bridge`.
//!
//! Tracks strictly bounded HTTP request counters & latency histograms (keyed by
//! Axum [`MatchedPath`] with unmatched requests folded to `"unmatched"`), auth
//! attempts, Redis command outcomes, MCP tool calls, live session/watch/client
//! gauges sampled at scrape time, and audit event/drop counters.

use crate::audit::Audit;
use crate::auth::{bearer_token, same};
use axum::extract::{MatchedPath, Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Instant;

/// Media type for Prometheus text exposition format `0.0.4`.
pub const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// `--metrics-token` for deployments configured via environment variable.
pub const TOKEN_ENV: &str = "ZEDIS_BRIDGE_METRICS_TOKEN";

/// `--metrics-public` (`1` / `true` / `yes`) for unauthenticated scraping.
pub const PUBLIC_ENV: &str = "ZEDIS_BRIDGE_METRICS_PUBLIC";

/// Cumulative latency buckets covering sub-ms health checks through 20s watch polls.
const DURATION_BUCKETS: [f64; 13] = [
    0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 25.0,
];
const DURATION_BUCKET_LABELS: [&str; 13] = [
    "0.001", "0.005", "0.01", "0.025", "0.05", "0.1", "0.25", "0.5", "1", "2.5", "5", "10", "25",
];

/// Bounded authentication outcome labels for `zedis_bridge_auth_attempts_total`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AuthOutcome {
    Ok,
    Failed,
    Throttled,
    NoAccount,
    ExternalOk,
    ExternalRejected,
    ExternalError,
}

impl AuthOutcome {
    const ALL: [Self; 7] = [
        Self::Ok,
        Self::Failed,
        Self::Throttled,
        Self::NoAccount,
        Self::ExternalOk,
        Self::ExternalRejected,
        Self::ExternalError,
    ];

    const fn index(self) -> usize {
        match self {
            Self::Ok => 0,
            Self::Failed => 1,
            Self::Throttled => 2,
            Self::NoAccount => 3,
            Self::ExternalOk => 4,
            Self::ExternalRejected => 5,
            Self::ExternalError => 6,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Throttled => "throttled",
            Self::NoAccount => "no_account",
            Self::ExternalOk => "external_ok",
            Self::ExternalRejected => "external_rejected",
            Self::ExternalError => "external_error",
        }
    }
}

/// Bounded Redis command execution outcome labels for `zedis_bridge_redis_commands_total`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RedisCommandOutcome {
    Ok,
    Error,
    ConfirmRequired,
    Denied,
}

impl RedisCommandOutcome {
    const ALL: [Self; 4] = [Self::Ok, Self::Error, Self::ConfirmRequired, Self::Denied];

    const fn index(self) -> usize {
        match self {
            Self::Ok => 0,
            Self::Error => 1,
            Self::ConfirmRequired => 2,
            Self::Denied => 3,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::ConfirmRequired => "confirm_required",
            Self::Denied => "denied",
        }
    }
}

/// Bounded MCP tool call outcome labels for `zedis_bridge_mcp_calls_total`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum McpOutcome {
    Ok,
    Error,
    RateLimited,
}

impl McpOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::RateLimited => "rate_limited",
        }
    }
}

/// Lightweight atomic counters embedded in [`Audit`] so every `Audit::record`
/// and serialization drop is counted automatically across handlers and startup.
#[derive(Clone, Default)]
pub(crate) struct AuditCounters {
    events: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
}

impl AuditCounters {
    pub(crate) fn record_event(&self) {
        self.events.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_dropped(&self) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn events(&self) -> u64 {
        self.events.load(Ordering::Relaxed)
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// Scrape authorization configuration for `GET /v1/metrics`.
///
/// Holds only the SHA-256 digest of `--metrics-token` and omits token material
/// from [`fmt::Debug`] so secrets are never logged or leaked.
#[derive(Clone, Default)]
pub struct MetricsAccess {
    pub public: bool,
    token_sha256: Option<[u8; 32]>,
}

impl fmt::Debug for MetricsAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MetricsAccess")
            .field("public", &self.public)
            .field("token_configured", &self.token_sha256.is_some())
            .finish()
    }
}

impl MetricsAccess {
    pub fn new(public: bool, token: Option<&str>) -> Self {
        let token_sha256 = token
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| Sha256::digest(t.as_bytes()).into());
        Self { public, token_sha256 }
    }

    /// Constant-time verification of `Authorization: Bearer <token>` via
    /// fixed-width SHA-256 digest equality.
    pub fn matches_bearer(&self, auth_header: Option<&str>) -> bool {
        let Some(expected) = &self.token_sha256 else {
            return false;
        };
        let Some(presented) = bearer_token(auth_header) else {
            return false;
        };
        let digest: [u8; 32] = Sha256::digest(presented.as_bytes()).into();
        same(&digest, expected)
    }
}

#[derive(Default)]
struct DurationHistogram {
    /// Non-cumulative slot counts (`0..DURATION_BUCKETS.len()` for bounded buckets,
    /// final slot for `> DURATION_BUCKETS.last()`). Prefix sums are computed at
    /// render time so cumulative monotonicity is guaranteed under concurrency.
    buckets: [AtomicU64; DURATION_BUCKETS.len() + 1],
    sum_ns: AtomicU64,
}

impl DurationHistogram {
    fn observe(&self, secs: f64) {
        let clamped = if secs.is_finite() && secs >= 0.0 { secs } else { 0.0 };
        let idx = DURATION_BUCKETS
            .iter()
            .position(|&bound| clamped <= bound)
            .unwrap_or(DURATION_BUCKETS.len());
        self.buckets[idx].fetch_add(1, Ordering::Relaxed);
        let ns = (clamped * 1_000_000_000.0).round();
        let ns_u64 = if ns >= u64::MAX as f64 { u64::MAX } else { ns as u64 };
        self.sum_ns.fetch_add(ns_u64, Ordering::Relaxed);
    }

    fn snapshot(&self) -> ([u64; DURATION_BUCKETS.len()], u64, f64) {
        let mut cumulative = [0u64; DURATION_BUCKETS.len()];
        let mut total = 0u64;
        for (i, slot) in self.buckets[..DURATION_BUCKETS.len()].iter().enumerate() {
            total += slot.load(Ordering::Relaxed);
            cumulative[i] = total;
        }
        total += self.buckets[DURATION_BUCKETS.len()].load(Ordering::Relaxed);
        let sum_secs = self.sum_ns.load(Ordering::Relaxed) as f64 / 1_000_000_000.0;
        (cumulative, total, sum_secs)
    }
}

#[derive(Default)]
struct RouteMetrics {
    requests: BTreeMap<(&'static str, u16), AtomicU64>,
    durations: BTreeMap<&'static str, DurationHistogram>,
}

#[derive(Default)]
struct HttpRegistry {
    by_route: BTreeMap<String, RouteMetrics>,
}

struct Inner {
    started_at: Instant,
    version: &'static str,
    store: String,
    http: RwLock<HttpRegistry>,
    auth_attempts: [AtomicU64; AuthOutcome::ALL.len()],
    redis_commands: [AtomicU64; RedisCommandOutcome::ALL.len()],
    mcp_calls: RwLock<BTreeMap<(&'static str, McpOutcome), AtomicU64>>,
}

/// Process-wide operational metrics collector cloned into [`crate::api::AppState`].
#[derive(Clone)]
pub struct PromMetrics(Arc<Inner>);

impl Default for PromMetrics {
    fn default() -> Self {
        Self::new("local")
    }
}

impl PromMetrics {
    pub fn new(store: impl Into<String>) -> Self {
        Self(Arc::new(Inner {
            started_at: Instant::now(),
            version: env!("CARGO_PKG_VERSION"),
            store: store.into(),
            http: RwLock::default(),
            auth_attempts: Default::default(),
            redis_commands: Default::default(),
            mcp_calls: RwLock::default(),
        }))
    }

    pub fn record_http(&self, method: &Method, route: &str, status: u16, duration_secs: f64) {
        let method = bounded_method(method);
        {
            let reg = self.0.http.read().unwrap_or_else(PoisonError::into_inner);
            if let Some(rm) = reg.by_route.get(route)
                && let Some(counter) = rm.requests.get(&(method, status))
                && let Some(hist) = rm.durations.get(method)
            {
                counter.fetch_add(1, Ordering::Relaxed);
                hist.observe(duration_secs);
                return;
            }
        }
        let mut reg = self.0.http.write().unwrap_or_else(PoisonError::into_inner);
        let rm = reg.by_route.entry(route.to_string()).or_default();
        rm.requests
            .entry((method, status))
            .or_default()
            .fetch_add(1, Ordering::Relaxed);
        rm.durations.entry(method).or_default().observe(duration_secs);
    }

    pub fn record_auth_attempt(&self, outcome: AuthOutcome) {
        self.0.auth_attempts[outcome.index()].fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_redis_command(&self, outcome: RedisCommandOutcome, count: u64) {
        if count > 0 {
            self.0.redis_commands[outcome.index()].fetch_add(count, Ordering::Relaxed);
        }
    }

    pub fn record_mcp_call(&self, tool: &'static str, outcome: McpOutcome) {
        {
            let calls = self.0.mcp_calls.read().unwrap_or_else(PoisonError::into_inner);
            if let Some(counter) = calls.get(&(tool, outcome)) {
                counter.fetch_add(1, Ordering::Relaxed);
                return;
            }
        }
        let mut calls = self.0.mcp_calls.write().unwrap_or_else(PoisonError::into_inner);
        calls
            .entry((tool, outcome))
            .or_default()
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Renders all metrics in Prometheus text exposition format `0.0.4`.
    pub fn render(
        &self,
        active_sessions: usize,
        active_watches: usize,
        online_clients: usize,
        audit: &Audit,
    ) -> String {
        let mut out = String::with_capacity(2048);

        self.write_info_and_uptime(&mut out);
        self.write_http_metrics(&mut out);
        self.write_auth_metrics(&mut out);
        self.write_redis_metrics(&mut out);
        self.write_mcp_metrics(&mut out);
        write_live_gauges(&mut out, active_sessions, active_watches, online_clients);
        write_audit_metrics(&mut out, audit);

        out
    }

    fn write_info_and_uptime(&self, out: &mut String) {
        out.push_str("# HELP zedis_bridge_info Bridge build version and storage backend.\n");
        out.push_str("# TYPE zedis_bridge_info gauge\n");
        out.push_str("zedis_bridge_info{version=\"");
        write_escaped_label(out, self.0.version);
        out.push_str("\",store=\"");
        write_escaped_label(out, &self.0.store);
        out.push_str("\"} 1\n");

        out.push_str("# HELP zedis_bridge_uptime_seconds Process uptime in seconds.\n");
        out.push_str("# TYPE zedis_bridge_uptime_seconds gauge\n");
        let _ = writeln!(
            out,
            "zedis_bridge_uptime_seconds {:.3}",
            self.0.started_at.elapsed().as_secs_f64()
        );
    }

    fn write_http_metrics(&self, out: &mut String) {
        let reg = self.0.http.read().unwrap_or_else(PoisonError::into_inner);

        out.push_str("# HELP zedis_bridge_http_requests_total Total HTTP requests handled by zedis-bridge.\n");
        out.push_str("# TYPE zedis_bridge_http_requests_total counter\n");
        for (route, rm) in &reg.by_route {
            for ((method, status), count) in &rm.requests {
                let value = count.load(Ordering::Relaxed);
                out.push_str("zedis_bridge_http_requests_total{method=\"");
                write_escaped_label(out, method);
                out.push_str("\",route=\"");
                write_escaped_label(out, route);
                let _ = writeln!(out, "\",status=\"{status}\"}} {value}");
            }
        }

        out.push_str("# HELP zedis_bridge_http_request_duration_seconds HTTP request duration in seconds.\n");
        out.push_str("# TYPE zedis_bridge_http_request_duration_seconds histogram\n");
        for (route, rm) in &reg.by_route {
            for (method, hist) in &rm.durations {
                let (cumulative, total, sum_secs) = hist.snapshot();
                for (bound, count) in DURATION_BUCKET_LABELS.iter().zip(cumulative) {
                    out.push_str("zedis_bridge_http_request_duration_seconds_bucket{method=\"");
                    write_escaped_label(out, method);
                    out.push_str("\",route=\"");
                    write_escaped_label(out, route);
                    let _ = writeln!(out, "\",le=\"{bound}\"}} {count}");
                }
                out.push_str("zedis_bridge_http_request_duration_seconds_bucket{method=\"");
                write_escaped_label(out, method);
                out.push_str("\",route=\"");
                write_escaped_label(out, route);
                let _ = writeln!(out, "\",le=\"+Inf\"}} {total}");

                out.push_str("zedis_bridge_http_request_duration_seconds_sum{method=\"");
                write_escaped_label(out, method);
                out.push_str("\",route=\"");
                write_escaped_label(out, route);
                let _ = writeln!(out, "\"}} {sum_secs:.6}");

                out.push_str("zedis_bridge_http_request_duration_seconds_count{method=\"");
                write_escaped_label(out, method);
                out.push_str("\",route=\"");
                write_escaped_label(out, route);
                let _ = writeln!(out, "\"}} {total}");
            }
        }
    }

    fn write_auth_metrics(&self, out: &mut String) {
        out.push_str("# HELP zedis_bridge_auth_attempts_total Authentication attempts by outcome.\n");
        out.push_str("# TYPE zedis_bridge_auth_attempts_total counter\n");
        for outcome in AuthOutcome::ALL {
            let value = self.0.auth_attempts[outcome.index()].load(Ordering::Relaxed);
            if value > 0 {
                let _ = writeln!(
                    out,
                    "zedis_bridge_auth_attempts_total{{outcome=\"{}\"}} {value}",
                    outcome.as_str()
                );
            }
        }
    }

    fn write_redis_metrics(&self, out: &mut String) {
        out.push_str("# HELP zedis_bridge_redis_commands_total Executed and gated Redis commands by outcome.\n");
        out.push_str("# TYPE zedis_bridge_redis_commands_total counter\n");
        for outcome in RedisCommandOutcome::ALL {
            let value = self.0.redis_commands[outcome.index()].load(Ordering::Relaxed);
            if value > 0 {
                let _ = writeln!(
                    out,
                    "zedis_bridge_redis_commands_total{{outcome=\"{}\"}} {value}",
                    outcome.as_str()
                );
            }
        }
    }

    fn write_mcp_metrics(&self, out: &mut String) {
        let calls = self.0.mcp_calls.read().unwrap_or_else(PoisonError::into_inner);
        out.push_str("# HELP zedis_bridge_mcp_calls_total MCP tool calls by tool name and outcome.\n");
        out.push_str("# TYPE zedis_bridge_mcp_calls_total counter\n");
        for ((tool, outcome), count) in &*calls {
            let value = count.load(Ordering::Relaxed);
            out.push_str("zedis_bridge_mcp_calls_total{tool=\"");
            write_escaped_label(out, tool);
            let _ = writeln!(out, "\",outcome=\"{}\"}} {value}", outcome.as_str());
        }
    }
}

fn write_live_gauges(out: &mut String, active_sessions: usize, active_watches: usize, online_clients: usize) {
    out.push_str("# HELP zedis_bridge_active_sessions Currently open dedicated Redis terminal sessions.\n");
    out.push_str("# TYPE zedis_bridge_active_sessions gauge\n");
    let _ = writeln!(out, "zedis_bridge_active_sessions {active_sessions}");

    out.push_str("# HELP zedis_bridge_active_watches Currently open Pub/Sub, keyspace, and MONITOR watches.\n");
    out.push_str("# TYPE zedis_bridge_active_watches gauge\n");
    let _ = writeln!(out, "zedis_bridge_active_watches {active_watches}");

    out.push_str("# HELP zedis_bridge_online_clients Distinct clients seen within the active online window.\n");
    out.push_str("# TYPE zedis_bridge_online_clients gauge\n");
    let _ = writeln!(out, "zedis_bridge_online_clients {online_clients}");
}

fn write_audit_metrics(out: &mut String, audit: &Audit) {
    let (events, dropped) = audit.metrics_counts();
    out.push_str("# HELP zedis_bridge_audit_events_total Total audit events recorded.\n");
    out.push_str("# TYPE zedis_bridge_audit_events_total counter\n");
    let _ = writeln!(out, "zedis_bridge_audit_events_total {events}");

    out.push_str(
        "# HELP zedis_bridge_audit_dropped_total Total audit events dropped before storage or webhook delivery.\n",
    );
    out.push_str("# TYPE zedis_bridge_audit_dropped_total counter\n");
    let _ = writeln!(out, "zedis_bridge_audit_dropped_total {dropped}");
}

/// Axum middleware recording bounded HTTP request counts and durations.
pub(crate) async fn track_http_metrics(State(metrics): State<PromMetrics>, request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or("unmatched", MatchedPath::as_str)
        .to_string();
    let started = Instant::now();
    let response = next.run(request).await;
    metrics.record_http(
        &method,
        &route,
        response.status().as_u16(),
        started.elapsed().as_secs_f64(),
    );
    response
}

fn bounded_method(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::PATCH => "PATCH",
        Method::DELETE => "DELETE",
        Method::HEAD => "HEAD",
        Method::OPTIONS => "OPTIONS",
        Method::TRACE => "TRACE",
        _ => "OTHER",
    }
}

/// Escapes `\`, `"`, and `\n` per Prometheus `0.0.4` label value rules.
pub(crate) fn write_escaped_label(out: &mut String, value: &str) {
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
}

#[cfg(test)]
mod tests;
