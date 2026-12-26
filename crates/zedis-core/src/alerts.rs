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

//! Threshold alert rules and stateful sample evaluation.
//!
//! Pure data and logic (no GPUI, no i18n) so rules can be persisted in
//! `zedis-db` and unit-tested standalone. Alerts for a server are strictly
//! opt-in (off by default); callers check the per-server enable switch before
//! feeding samples to [`AlertEvaluator`].

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

/// Event identifier included in every alert webhook JSON payload.
pub const ALERT_WEBHOOK_EVENT: &str = "zedis.alert.triggered";

/// Validation errors for per-server alert webhook URLs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertWebhookUrlError {
    InvalidScheme,
    MissingHost,
    InvalidHost,
    InvalidPort,
    ContainsWhitespaceOrControl,
    BlockedMetadataEndpoint,
}

impl AlertWebhookUrlError {
    /// Localization key under `[metrics]` in `locales/*.toml`.
    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::InvalidScheme => "alerts_webhook_err_scheme",
            Self::MissingHost | Self::InvalidHost => "alerts_webhook_err_host",
            Self::InvalidPort => "alerts_webhook_err_port",
            Self::ContainsWhitespaceOrControl => "alerts_webhook_err_whitespace",
            Self::BlockedMetadataEndpoint => "alerts_webhook_err_metadata",
        }
    }
}

impl fmt::Display for AlertWebhookUrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidScheme => f.write_str("webhook URL must start with http:// or https://"),
            Self::MissingHost => f.write_str("webhook URL must include a host"),
            Self::InvalidHost => f.write_str("webhook URL host is invalid"),
            Self::InvalidPort => f.write_str("webhook URL port is invalid"),
            Self::ContainsWhitespaceOrControl => {
                f.write_str("webhook URL must not contain whitespace or control chars")
            }
            Self::BlockedMetadataEndpoint => f.write_str("webhook URL cannot target a cloud metadata endpoint"),
        }
    }
}

impl std::error::Error for AlertWebhookUrlError {}

fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_link_local() || ip == Ipv4Addr::new(100, 100, 100, 200)
}

fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    let seg = ip.segments();
    let is_aws_ec2_imds = seg[0] == 0xfd00 && seg[1] == 0x0ec2;
    let ipv4_embedded =
        (seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && (seg[5] == 0 || seg[5] == 0xffff))
            .then(|| Ipv4Addr::from((u32::from(seg[6]) << 16) | u32::from(seg[7])));
    is_aws_ec2_imds
        || ip.is_unicast_link_local()
        || ip.to_ipv4_mapped().is_some_and(is_blocked_ipv4)
        || ipv4_embedded.is_some_and(is_blocked_ipv4)
}

fn parse_ipv4_component(part: &str) -> Option<u32> {
    if part.is_empty() {
        return None;
    }
    if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
        (!hex.is_empty()).then(|| u32::from_str_radix(hex, 16).ok()).flatten()
    } else if part.len() > 1 && part.starts_with('0') {
        u32::from_str_radix(&part[1..], 8).ok()
    } else {
        part.parse::<u32>().ok()
    }
}

/// Detects decimal, octal, hex, or shorthand `inet_aton` IPv4 representations
/// such as `2852039166`, `0xa9fea9fe`, `169.254.43518`, `169.16689662`, or
/// `0251.0376.0251.0376`.
fn parse_obscured_ipv4(host: &str) -> Option<Ipv4Addr> {
    let parts: Vec<&str> = host.split('.').collect();
    match parts.as_slice() {
        [a] => parse_ipv4_component(a).map(Ipv4Addr::from),
        [a, b] => {
            let first = u8::try_from(parse_ipv4_component(a)?).ok()?;
            let rest = parse_ipv4_component(b)?;
            (rest <= 0x00ff_ffff).then(|| Ipv4Addr::from((u32::from(first) << 24) | rest))
        }
        [a, b, c] => {
            let first = u8::try_from(parse_ipv4_component(a)?).ok()?;
            let second = u8::try_from(parse_ipv4_component(b)?).ok()?;
            let rest = parse_ipv4_component(c)?;
            (rest <= 0xffff).then(|| Ipv4Addr::from((u32::from(first) << 24) | (u32::from(second) << 16) | rest))
        }
        [a, b, c, d] => {
            let octets = [
                u8::try_from(parse_ipv4_component(a)?).ok()?,
                u8::try_from(parse_ipv4_component(b)?).ok()?,
                u8::try_from(parse_ipv4_component(c)?).ok()?,
                u8::try_from(parse_ipv4_component(d)?).ok()?,
            ];
            Some(Ipv4Addr::from(octets))
        }
        _ => None,
    }
}

fn validate_port(port_str: &str) -> Result<(), AlertWebhookUrlError> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AlertWebhookUrlError::InvalidPort);
    }
    let port = port_str.parse::<u16>().map_err(|_| AlertWebhookUrlError::InvalidPort)?;
    if port == 0 {
        return Err(AlertWebhookUrlError::InvalidPort);
    }
    Ok(())
}

fn validate_hostname(host_norm: &str) -> Result<(), AlertWebhookUrlError> {
    let lower = host_norm.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "metadata" | "metadata.google.internal" | "metadata.goog" | "instance-data.ec2.internal"
    ) || lower.ends_with(".metadata.google.internal")
        || lower.ends_with(".metadata.goog")
        || lower.ends_with(".instance-data.ec2.internal")
    {
        return Err(AlertWebhookUrlError::BlockedMetadataEndpoint);
    }
    if let Ok(ip) = host_norm.parse::<Ipv4Addr>() {
        if is_blocked_ipv4(ip) {
            return Err(AlertWebhookUrlError::BlockedMetadataEndpoint);
        }
        return Ok(());
    }
    if let Some(ip) = parse_obscured_ipv4(host_norm) {
        if is_blocked_ipv4(ip) {
            return Err(AlertWebhookUrlError::BlockedMetadataEndpoint);
        }
        return Ok(());
    }
    if host_norm.starts_with('.') || host_norm.contains("..") {
        return Err(AlertWebhookUrlError::InvalidHost);
    }
    for label in host_norm.split('.') {
        if label.is_empty()
            || label.starts_with('-')
            || label.ends_with('-')
            || !label.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')
        {
            return Err(AlertWebhookUrlError::InvalidHost);
        }
    }
    Ok(())
}

/// Validate and normalize an optional alert webhook URL.
///
/// - Trimmed empty strings return `Ok(None)`.
/// - Requires `http://` or `https://` with a valid non-empty host.
/// - Rejects whitespace, control characters, URL userinfo (`user:pass@host`),
///   invalid ports, and cloud metadata endpoints such as `169.254.0.0/16`,
///   `100.100.100.200`, `fd00:ec2::254`, `fe80::/10`, `metadata`,
///   `metadata.goog`, and `metadata.google.internal`.
pub fn validate_alert_webhook_url(raw: &str) -> Result<Option<String>, AlertWebhookUrlError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        if raw.chars().any(|c| c.is_control() && !c.is_whitespace()) {
            return Err(AlertWebhookUrlError::ContainsWhitespaceOrControl);
        }
        return Ok(None);
    }
    if raw.chars().any(|c| c.is_control()) || trimmed.chars().any(|c| c.is_whitespace()) {
        return Err(AlertWebhookUrlError::ContainsWhitespaceOrControl);
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(AlertWebhookUrlError::InvalidScheme);
    };
    let scheme_lower = scheme.to_ascii_lowercase();
    if scheme_lower != "http" && scheme_lower != "https" {
        return Err(AlertWebhookUrlError::InvalidScheme);
    }

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err(AlertWebhookUrlError::MissingHost);
    }
    if authority.contains('\\') {
        return Err(AlertWebhookUrlError::InvalidHost);
    }
    let has_userinfo = authority.contains('@');
    let host_port = match authority.rsplit_once('@') {
        Some((_, hp)) => hp,
        None => authority,
    };
    if host_port.is_empty() {
        return Err(AlertWebhookUrlError::MissingHost);
    }

    if let Some(bracketed) = host_port.strip_prefix('[') {
        let Some((ip_part, after_bracket)) = bracketed.split_once(']') else {
            return Err(AlertWebhookUrlError::InvalidHost);
        };
        if ip_part.is_empty() {
            return Err(AlertWebhookUrlError::MissingHost);
        }
        if !after_bracket.is_empty() {
            let Some(port_str) = after_bracket.strip_prefix(':') else {
                return Err(AlertWebhookUrlError::InvalidHost);
            };
            validate_port(port_str)?;
        }
        let raw_ip = match ip_part.split_once('%') {
            Some((addr, zone)) if !zone.is_empty() => addr,
            Some(_) => return Err(AlertWebhookUrlError::InvalidHost),
            None => ip_part,
        };
        let ip = raw_ip
            .parse::<Ipv6Addr>()
            .map_err(|_| AlertWebhookUrlError::InvalidHost)?;
        if is_blocked_ipv6(ip) {
            return Err(AlertWebhookUrlError::BlockedMetadataEndpoint);
        }
    } else {
        if host_port.contains('[') || host_port.contains(']') {
            return Err(AlertWebhookUrlError::InvalidHost);
        }
        let host = match host_port.split_once(':') {
            Some((h, port_str)) => {
                if port_str.contains(':') {
                    return Err(AlertWebhookUrlError::InvalidHost);
                }
                validate_port(port_str)?;
                h
            }
            None => host_port,
        };
        if host.is_empty() {
            return Err(AlertWebhookUrlError::MissingHost);
        }
        if host.ends_with("..") {
            return Err(AlertWebhookUrlError::InvalidHost);
        }
        let host_norm = host.strip_suffix('.').unwrap_or(host);
        if host_norm.is_empty() {
            return Err(AlertWebhookUrlError::InvalidHost);
        }
        validate_hostname(host_norm)?;
    }

    if has_userinfo {
        return Err(AlertWebhookUrlError::InvalidHost);
    }

    Ok(Some(format!("{scheme_lower}://{rest}")))
}

/// Extract only the host portion of a webhook URL for safe logging (never logs
/// query strings, paths, or embedded credentials that may carry secrets).
pub fn webhook_host_label(raw: &str) -> String {
    let trimmed = raw.trim();
    let after_scheme = trimmed.split_once("://").map(|(_, r)| r).unwrap_or(trimmed);
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map(|(_, hp)| hp).unwrap_or(authority);
    if let Some(bracketed) = host_port.strip_prefix('[')
        && let Some((ip, _)) = bracketed.split_once(']')
    {
        return format!("[{ip}]");
    }
    host_port.split(':').next().unwrap_or("").to_string()
}

fn push_redaction_pair(pairs: &mut Vec<(String, String)>, needle: String, replacement: &str) {
    if !needle.is_empty() && !pairs.iter().any(|(existing, _)| existing == &needle) {
        pairs.push((needle, replacement.to_string()));
    }
}

fn build_authority_variants(authority: &str, host_port: &str, host: &str, scheme_lower: Option<&str>) -> Vec<String> {
    let mut authorities = Vec::new();
    for candidate in [authority, host_port] {
        if !candidate.is_empty() {
            authorities.push(candidate.to_string());
            authorities.push(candidate.to_ascii_lowercase());
        }
    }
    if let Some(s) = scheme_lower {
        let default_port_suffix = match s {
            "http" => Some(":80"),
            "https" => Some(":443"),
            _ => None,
        };
        if let Some(port_suffix) = default_port_suffix {
            for hp in [host_port, &host_port.to_ascii_lowercase()] {
                if let Some(stripped) = hp.strip_suffix(port_suffix) {
                    authorities.push(stripped.to_string());
                } else if !host.is_empty() && (!hp.contains(':') || hp == host) {
                    authorities.push(format!("{hp}{port_suffix}"));
                }
            }
        }
    }
    if !host.is_empty() {
        authorities.push(host.to_string());
        authorities.push(host.to_ascii_lowercase());
    }
    authorities.sort();
    authorities.dedup();
    authorities
}

fn collect_url_redaction_pairs(url: &str) -> Vec<(String, String)> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let (scheme_opt, after_scheme) = match trimmed.split_once("://") {
        Some((scheme, rest)) => (Some(scheme), rest),
        None => (None, trimmed),
    };
    let authority_end = after_scheme.find(['/', '?', '#']).unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    let suffix = &after_scheme[authority_end..];
    let (path_and_query, _) = suffix.split_once('#').unwrap_or((suffix, ""));
    let (path, query_opt) = match path_and_query.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_and_query, None),
    };

    let host = webhook_host_label(trimmed);
    let scheme_lower = scheme_opt.map(|s| s.to_ascii_lowercase());
    let redacted_full = match (&scheme_lower, host.is_empty()) {
        (Some(s), false) => format!("{s}://{host}/<redacted>"),
        (Some(s), true) => format!("{s}://<redacted>"),
        (None, false) => format!("{host}/<redacted>"),
        (None, true) => "<redacted>".to_string(),
    };
    let redacted_host_path = if host.is_empty() {
        "<redacted>".to_string()
    } else {
        format!("{host}/<redacted>")
    };

    let (userinfo_opt, host_port) = match authority.rsplit_once('@') {
        Some((ui, hp)) => (Some(ui), hp),
        None => (None, authority),
    };
    let authorities = build_authority_variants(authority, host_port, &host, scheme_lower.as_deref());

    let mut pairs = Vec::new();
    let has_non_root_path = !path.is_empty() && path != "/";
    let has_query = query_opt.is_some_and(|q| !q.is_empty());

    if let Some(scheme_raw) = scheme_opt {
        let schemes = if scheme_raw == scheme_lower.as_deref().unwrap_or("") {
            vec![scheme_raw.to_string()]
        } else {
            vec![scheme_raw.to_string(), scheme_raw.to_ascii_lowercase()]
        };
        for scheme in &schemes {
            for auth in &authorities {
                if !suffix.is_empty() {
                    push_redaction_pair(&mut pairs, format!("{scheme}://{auth}{suffix}"), &redacted_full);
                }
                if !path_and_query.is_empty() && path_and_query != suffix {
                    push_redaction_pair(&mut pairs, format!("{scheme}://{auth}{path_and_query}"), &redacted_full);
                }
                if has_non_root_path {
                    push_redaction_pair(&mut pairs, format!("{scheme}://{auth}{path}"), &redacted_full);
                } else if !has_query && suffix.is_empty() {
                    push_redaction_pair(&mut pairs, format!("{scheme}://{auth}"), &redacted_full);
                }
            }
        }
    }

    for auth in &authorities {
        if !suffix.is_empty() && suffix != "/" {
            push_redaction_pair(&mut pairs, format!("{auth}{suffix}"), &redacted_host_path);
        }
        if !path_and_query.is_empty() && path_and_query != "/" {
            push_redaction_pair(&mut pairs, format!("{auth}{path_and_query}"), &redacted_host_path);
        }
        if has_non_root_path {
            push_redaction_pair(&mut pairs, format!("{auth}{path}"), &redacted_host_path);
        }
    }

    for candidate in [suffix, path_and_query] {
        if !candidate.is_empty() && candidate != "/" && (candidate.starts_with('/') || candidate.starts_with('?')) {
            let repl = if candidate.starts_with('/') {
                "/<redacted>"
            } else {
                "?<redacted>"
            };
            push_redaction_pair(&mut pairs, candidate.to_string(), repl);
        }
    }
    if has_non_root_path {
        push_redaction_pair(&mut pairs, path.to_string(), "/<redacted>");
    }
    if let Some(query) = query_opt
        && !query.is_empty()
    {
        push_redaction_pair(&mut pairs, format!("?{query}"), "?<redacted>");
        if query.len() >= 4 || query.contains('=') {
            push_redaction_pair(&mut pairs, query.to_string(), "<redacted>");
        }
    }
    if let Some(userinfo) = userinfo_opt
        && !userinfo.is_empty()
    {
        push_redaction_pair(&mut pairs, format!("{userinfo}@"), "<redacted>@");
        if let Some((user, pass)) = userinfo.split_once(':')
            && !pass.is_empty()
            && pass.len() >= 4
        {
            push_redaction_pair(&mut pairs, format!("{user}:{pass}"), "<redacted>");
        }
    }

    // Match longest needles first so full URLs win over path/query substrings in a single pass.
    pairs.sort_by(|(a, _), (b, _)| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    pairs
}

/// Redact webhook URLs and their secret path/query/userinfo segments inside
/// `text` (e.g. `ureq` error messages or HTTP error body snippets) with
/// `<scheme>://<host>/<redacted>` or `/<redacted>`.
pub fn redact_webhook_url_in_text(url: &str, text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let pairs = collect_url_redaction_pairs(url);
    if pairs.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut idx = 0;
    while idx < text.len() {
        let rest = &text[idx..];
        if let Some((needle, repl)) = pairs.iter().find(|(needle, _)| rest.starts_with(needle.as_str())) {
            out.push_str(repl);
            idx += needle.len();
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            idx += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// JSON payload dispatched via HTTP POST when a threshold alert fires.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AlertWebhookPayload {
    pub event: &'static str,
    pub server_id: String,
    pub server_name: String,
    pub metric: AlertMetric,
    pub comparator: AlertComparator,
    pub threshold: f64,
    pub observed_value: f64,
    pub triggered_at_ms: i64,
    pub summary: String,
}

impl AlertWebhookPayload {
    /// Construct a payload with a default summary string derived from `alert`.
    pub fn new(server_id: impl Into<String>, server_name: impl Into<String>, alert: &TriggeredAlert) -> Self {
        let server_name = server_name.into();
        let summary = if alert.metric == AlertMetric::LinkOffline {
            format!("{server_name}: {}", alert.metric.as_str())
        } else {
            format!(
                "{server_name}: {} {} ({} {})",
                alert.metric.as_str(),
                alert.metric.format_value(alert.observed),
                alert.comparator.symbol(),
                alert.metric.format_value(alert.threshold)
            )
        };
        Self::from_triggered(server_id, server_name, alert, summary)
    }

    /// Construct a payload with a caller-supplied summary string.
    pub fn from_triggered(
        server_id: impl Into<String>,
        server_name: impl Into<String>,
        alert: &TriggeredAlert,
        summary: impl Into<String>,
    ) -> Self {
        Self {
            event: ALERT_WEBHOOK_EVENT,
            server_id: server_id.into(),
            server_name: server_name.into(),
            metric: alert.metric,
            comparator: alert.comparator,
            threshold: alert.threshold,
            observed_value: alert.observed,
            triggered_at_ms: alert.triggered_at_ms,
            summary: summary.into(),
        }
    }

    /// Override the payload summary string.
    pub fn with_summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = summary.into();
        self
    }
}

/// Metric inspected by an [`AlertRule`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AlertMetric {
    /// `used_memory / maxmemory * 100.0`. Evaluated only when `maxmemory > 0`.
    #[default]
    MemoryPercent,
    /// `blocked_clients` from `INFO clients`.
    BlockedClients,
    /// `connected_clients` from `INFO clients`.
    ConnectedClients,
    /// Heartbeat round-trip latency in milliseconds.
    LatencyMs,
    /// Rate of `evicted_keys` per second between consecutive samples.
    EvictedKeysPerSec,
    /// Maximum replica lag in megabytes (`lag_bytes / 1_048_576`).
    ReplicationLagMb,
    /// `instantaneous_ops_per_sec` from `INFO stats`.
    InstantaneousOps,
    /// `1.0` when the heartbeat marks the connection `Offline`, `0.0` otherwise.
    LinkOffline,
}

impl AlertMetric {
    /// Canonical display order for the alerts configuration dialog.
    pub const ALL: [AlertMetric; 8] = [
        AlertMetric::MemoryPercent,
        AlertMetric::BlockedClients,
        AlertMetric::ConnectedClients,
        AlertMetric::LatencyMs,
        AlertMetric::EvictedKeysPerSec,
        AlertMetric::ReplicationLagMb,
        AlertMetric::InstantaneousOps,
        AlertMetric::LinkOffline,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AlertMetric::MemoryPercent => "memory_percent",
            AlertMetric::BlockedClients => "blocked_clients",
            AlertMetric::ConnectedClients => "connected_clients",
            AlertMetric::LatencyMs => "latency_ms",
            AlertMetric::EvictedKeysPerSec => "evicted_keys_per_sec",
            AlertMetric::ReplicationLagMb => "replication_lag_mb",
            AlertMetric::InstantaneousOps => "instantaneous_ops",
            AlertMetric::LinkOffline => "link_offline",
        }
    }

    /// Unit suffix shown next to the threshold input and in alert messages.
    pub fn unit(self) -> &'static str {
        match self {
            AlertMetric::MemoryPercent => "%",
            AlertMetric::BlockedClients | AlertMetric::ConnectedClients => "",
            AlertMetric::LatencyMs => "ms",
            AlertMetric::EvictedKeysPerSec | AlertMetric::InstantaneousOps => "/s",
            AlertMetric::ReplicationLagMb => "MB",
            AlertMetric::LinkOffline => "",
        }
    }

    /// Whether this metric takes a user-editable numeric threshold.
    /// `LinkOffline` is a boolean condition (`Offline` vs `Connected`).
    pub fn has_threshold(self) -> bool {
        !matches!(self, AlertMetric::LinkOffline)
    }

    /// Format an observed or threshold number for display.
    pub fn format_value(self, value: f64) -> String {
        match self {
            AlertMetric::MemoryPercent | AlertMetric::EvictedKeysPerSec | AlertMetric::ReplicationLagMb => {
                format!("{value:.1}{}", self.unit())
            }
            AlertMetric::BlockedClients
            | AlertMetric::ConnectedClients
            | AlertMetric::LatencyMs
            | AlertMetric::InstantaneousOps => {
                format!("{}{}", value.round() as i64, self.unit())
            }
            AlertMetric::LinkOffline => "offline".to_string(),
        }
    }
}

/// How an observed metric value is compared against a rule's threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AlertComparator {
    /// Fires when `observed > threshold`.
    #[default]
    Above,
    /// Fires when `observed < threshold`.
    Below,
}

impl AlertComparator {
    pub fn symbol(self) -> &'static str {
        match self {
            AlertComparator::Above => ">",
            AlertComparator::Below => "<",
        }
    }

    pub fn matches(self, observed: f64, threshold: f64) -> bool {
        match self {
            AlertComparator::Above => observed > threshold,
            AlertComparator::Below => observed < threshold,
        }
    }
}

/// One threshold alert rule for a server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertRule {
    pub metric: AlertMetric,
    pub enabled: bool,
    pub comparator: AlertComparator,
    pub threshold: f64,
    /// How long (in seconds) the breach must hold continuously before firing.
    /// `0` fires on the first breaching sample.
    pub sustained_secs: u64,
    /// Minimum seconds between two notifications for the same metric.
    pub cooldown_secs: u64,
}

impl Default for AlertRule {
    fn default() -> Self {
        Self {
            metric: AlertMetric::MemoryPercent,
            enabled: true,
            comparator: AlertComparator::Above,
            threshold: 85.0,
            sustained_secs: 10,
            cooldown_secs: 300,
        }
    }
}

/// Default rule set for a server when the user enables alerts.
pub fn default_alert_rules() -> Vec<AlertRule> {
    vec![
        AlertRule {
            metric: AlertMetric::MemoryPercent,
            enabled: true,
            comparator: AlertComparator::Above,
            threshold: 85.0,
            sustained_secs: 10,
            cooldown_secs: 300,
        },
        AlertRule {
            metric: AlertMetric::BlockedClients,
            enabled: true,
            comparator: AlertComparator::Above,
            threshold: 10.0,
            sustained_secs: 10,
            cooldown_secs: 300,
        },
        AlertRule {
            metric: AlertMetric::ConnectedClients,
            enabled: false,
            comparator: AlertComparator::Above,
            threshold: 1000.0,
            sustained_secs: 10,
            cooldown_secs: 300,
        },
        AlertRule {
            metric: AlertMetric::LatencyMs,
            enabled: true,
            comparator: AlertComparator::Above,
            threshold: 200.0,
            sustained_secs: 10,
            cooldown_secs: 300,
        },
        AlertRule {
            metric: AlertMetric::EvictedKeysPerSec,
            enabled: true,
            comparator: AlertComparator::Above,
            threshold: 0.0,
            sustained_secs: 0,
            cooldown_secs: 300,
        },
        AlertRule {
            metric: AlertMetric::ReplicationLagMb,
            enabled: true,
            comparator: AlertComparator::Above,
            threshold: 10.0,
            sustained_secs: 10,
            cooldown_secs: 300,
        },
        AlertRule {
            metric: AlertMetric::InstantaneousOps,
            enabled: false,
            comparator: AlertComparator::Above,
            threshold: 50_000.0,
            sustained_secs: 10,
            cooldown_secs: 300,
        },
        AlertRule {
            metric: AlertMetric::LinkOffline,
            enabled: true,
            comparator: AlertComparator::Above,
            threshold: 0.5,
            sustained_secs: 0,
            cooldown_secs: 120,
        },
    ]
}

/// Merge persisted `stored` rules onto [`default_alert_rules`] in canonical
/// [`AlertMetric::ALL`] order so newly added metrics appear automatically and
/// missing rows never break the UI.
pub fn normalize_alert_rules(stored: &[AlertRule]) -> Vec<AlertRule> {
    let by_metric: HashMap<AlertMetric, &AlertRule> = stored.iter().map(|r| (r.metric, r)).collect();
    default_alert_rules()
        .into_iter()
        .map(|default_rule| {
            by_metric
                .get(&default_rule.metric)
                .map(|saved| (*saved).clone())
                .unwrap_or(default_rule)
        })
        .collect()
}

/// Point-in-time server observation fed into [`AlertEvaluator::evaluate`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AlertSample {
    pub timestamp_ms: i64,
    pub used_memory: u64,
    pub maxmemory: u64,
    pub connected_clients: u64,
    pub blocked_clients: u64,
    pub max_replica_lag_bytes: u64,
    pub evicted_keys: u64,
    pub instantaneous_ops_per_sec: u64,
    pub latency_ms: u64,
    pub link_offline: bool,
}

impl AlertSample {
    /// Extract the numeric value for `metric`, or `None` when the sample
    /// cannot answer it (e.g. `MemoryPercent` when `maxmemory == 0`, or
    /// `EvictedKeysPerSec` on the very first sample).
    pub fn value_for(&self, metric: AlertMetric, prev: Option<&AlertSample>) -> Option<f64> {
        if self.link_offline && metric != AlertMetric::LinkOffline {
            return None;
        }
        match metric {
            AlertMetric::MemoryPercent => {
                if self.maxmemory == 0 {
                    None
                } else {
                    Some((self.used_memory as f64 / self.maxmemory as f64) * 100.0)
                }
            }
            AlertMetric::BlockedClients => Some(self.blocked_clients as f64),
            AlertMetric::ConnectedClients => Some(self.connected_clients as f64),
            AlertMetric::LatencyMs => Some(self.latency_ms as f64),
            AlertMetric::EvictedKeysPerSec => {
                let prev = prev?;
                if prev.link_offline || self.timestamp_ms <= prev.timestamp_ms {
                    return None;
                }
                let delta_keys = self.evicted_keys.saturating_sub(prev.evicted_keys);
                let elapsed_secs = (self.timestamp_ms - prev.timestamp_ms) as f64 / 1000.0;
                if elapsed_secs <= 0.0 {
                    None
                } else {
                    Some(delta_keys as f64 / elapsed_secs)
                }
            }
            AlertMetric::ReplicationLagMb => Some(self.max_replica_lag_bytes as f64 / (1024.0 * 1024.0)),
            AlertMetric::InstantaneousOps => Some(self.instantaneous_ops_per_sec as f64),
            AlertMetric::LinkOffline => Some(if self.link_offline { 1.0 } else { 0.0 }),
        }
    }
}

/// An alert that crossed its threshold and sustained duration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriggeredAlert {
    pub metric: AlertMetric,
    pub comparator: AlertComparator,
    pub threshold: f64,
    pub observed: f64,
    pub triggered_at_ms: i64,
}

#[derive(Debug, Clone, Default)]
struct RuleState {
    breach_started_ms: Option<i64>,
    last_fired_ms: Option<i64>,
}

/// Stateful per-server evaluator tracking sustained durations and cooldowns.
#[derive(Debug, Clone, Default)]
pub struct AlertEvaluator {
    states: HashMap<AlertMetric, RuleState>,
    prev_sample: Option<AlertSample>,
    active_alerts: Vec<TriggeredAlert>,
}

impl AlertEvaluator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reset all state (e.g. on server switch or when alerts are disabled).
    pub fn reset(&mut self) {
        self.states.clear();
        self.prev_sample = None;
        self.active_alerts.clear();
    }

    /// Alerts whose condition is *currently* breaching past their sustained
    /// duration on the latest sample.
    pub fn active_alerts(&self) -> &[TriggeredAlert] {
        &self.active_alerts
    }

    /// Evaluate `sample` against `rules`. Returns only the alerts that should
    /// **fire a notification on this tick** (i.e. sustained duration met and
    /// cooldown elapsed), while [`Self::active_alerts`] holds all currently
    /// active breaches.
    pub fn evaluate(&mut self, rules: &[AlertRule], sample: AlertSample) -> Vec<TriggeredAlert> {
        let mut fired = Vec::new();
        let mut currently_active = Vec::new();
        let prev = self.prev_sample.as_ref();

        for rule in rules {
            if !rule.enabled {
                self.states.remove(&rule.metric);
                continue;
            }
            let Some(observed) = sample.value_for(rule.metric, prev) else {
                // If link went offline, non-link metrics are unknown rather
                // than cleared, except LinkOffline which evaluates above.
                if !sample.link_offline {
                    self.states.remove(&rule.metric);
                }
                continue;
            };

            if rule.comparator.matches(observed, rule.threshold) {
                let state = self.states.entry(rule.metric).or_default();
                let started_ms = *state.breach_started_ms.get_or_insert(sample.timestamp_ms);
                let sustained_ms = (rule.sustained_secs as i64).saturating_mul(1000);
                if sample.timestamp_ms.saturating_sub(started_ms) >= sustained_ms {
                    let alert = TriggeredAlert {
                        metric: rule.metric,
                        comparator: rule.comparator,
                        threshold: rule.threshold,
                        observed,
                        triggered_at_ms: sample.timestamp_ms,
                    };
                    currently_active.push(alert.clone());

                    let cooldown_ms = (rule.cooldown_secs as i64).saturating_mul(1000);
                    let cooldown_elapsed = state
                        .last_fired_ms
                        .is_none_or(|last| sample.timestamp_ms.saturating_sub(last) >= cooldown_ms);
                    if cooldown_elapsed {
                        state.last_fired_ms = Some(sample.timestamp_ms);
                        fired.push(alert);
                    }
                }
            } else if let Some(state) = self.states.get_mut(&rule.metric) {
                // Breach ended: clear `breach_started_ms` so the next breach
                // must sustain again, but keep `last_fired_ms` so flapping
                // around the threshold still respects the cooldown.
                state.breach_started_ms = None;
            }
        }

        if !sample.link_offline {
            self.prev_sample = Some(sample);
        }
        self.active_alerts = currently_active;
        fired
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_rule(threshold: f64, sustained_secs: u64, cooldown_secs: u64) -> AlertRule {
        AlertRule {
            metric: AlertMetric::MemoryPercent,
            enabled: true,
            comparator: AlertComparator::Above,
            threshold,
            sustained_secs,
            cooldown_secs,
        }
    }

    #[test]
    fn memory_percent_requires_maxmemory_and_sustained_duration_and_cooldown() {
        let mut eval = AlertEvaluator::new();
        let rules = vec![memory_rule(80.0, 10, 60)];

        // maxmemory == 0: never fires even if used_memory is large.
        let s0 = AlertSample {
            timestamp_ms: 1_000,
            used_memory: 900,
            maxmemory: 0,
            ..Default::default()
        };
        assert!(eval.evaluate(&rules, s0).is_empty());
        assert!(eval.active_alerts().is_empty());

        // Breach starts at t=2s (90% > 80%), sustained_secs = 10s -> not yet fired.
        let s1 = AlertSample {
            timestamp_ms: 2_000,
            used_memory: 900,
            maxmemory: 1_000,
            ..Default::default()
        };
        assert!(eval.evaluate(&rules, s1).is_empty());
        assert!(eval.active_alerts().is_empty());

        // At t=11s (9s elapsed < 10s): still waiting.
        let s2 = AlertSample {
            timestamp_ms: 11_000,
            used_memory: 900,
            maxmemory: 1_000,
            ..Default::default()
        };
        assert!(eval.evaluate(&rules, s2).is_empty());

        // At t=12s (10s elapsed): fires once and becomes active!
        let s3 = AlertSample {
            timestamp_ms: 12_000,
            used_memory: 920,
            maxmemory: 1_000,
            ..Default::default()
        };
        let fired = eval.evaluate(&rules, s3);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].metric, AlertMetric::MemoryPercent);
        assert!((fired[0].observed - 92.0).abs() < 0.01);
        assert_eq!(eval.active_alerts().len(), 1);

        // At t=30s (still breaching, inside 60s cooldown): stays active, does not re-fire.
        let s4 = AlertSample {
            timestamp_ms: 30_000,
            used_memory: 930,
            maxmemory: 1_000,
            ..Default::default()
        };
        assert!(eval.evaluate(&rules, s4).is_empty());
        assert_eq!(eval.active_alerts().len(), 1);

        // Drops below threshold at t=40s: active alerts clear.
        let s5 = AlertSample {
            timestamp_ms: 40_000,
            used_memory: 500,
            maxmemory: 1_000,
            ..Default::default()
        };
        assert!(eval.evaluate(&rules, s5).is_empty());
        assert!(eval.active_alerts().is_empty());

        // Re-breaches at t=75s, sustained until t=85s (after 60s cooldown from t=12s): fires again.
        let s6 = AlertSample {
            timestamp_ms: 75_000,
            used_memory: 850,
            maxmemory: 1_000,
            ..Default::default()
        };
        assert!(eval.evaluate(&rules, s6).is_empty());
        let s7 = AlertSample {
            timestamp_ms: 85_000,
            used_memory: 860,
            maxmemory: 1_000,
            ..Default::default()
        };
        assert_eq!(eval.evaluate(&rules, s7).len(), 1);
    }

    #[test]
    fn evicted_keys_rate_and_link_offline_fire_immediately_when_sustained_zero() {
        let mut eval = AlertEvaluator::new();
        let rules = default_alert_rules();

        // First sample establishes baseline for evicted_keys.
        let s1 = AlertSample {
            timestamp_ms: 10_000,
            evicted_keys: 100,
            ..Default::default()
        };
        assert!(eval.evaluate(&rules, s1).is_empty());

        // Second sample 2s later has 106 evicted_keys (3.0/s > 0.0/s).
        let s2 = AlertSample {
            timestamp_ms: 12_000,
            evicted_keys: 106,
            ..Default::default()
        };
        let fired = eval.evaluate(&rules, s2);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].metric, AlertMetric::EvictedKeysPerSec);
        assert!((fired[0].observed - 3.0).abs() < 0.01);

        // Link goes offline at t=14s: LinkOffline fires immediately.
        let s3 = AlertSample {
            timestamp_ms: 14_000,
            link_offline: true,
            ..Default::default()
        };
        let fired_offline = eval.evaluate(&rules, s3);
        assert_eq!(fired_offline.len(), 1);
        assert_eq!(fired_offline[0].metric, AlertMetric::LinkOffline);
    }

    #[test]
    fn normalize_preserves_saved_overrides_in_canonical_order() {
        let custom = vec![AlertRule {
            metric: AlertMetric::LatencyMs,
            enabled: false,
            comparator: AlertComparator::Above,
            threshold: 500.0,
            sustained_secs: 30,
            cooldown_secs: 600,
        }];
        let normalized = normalize_alert_rules(&custom);
        assert_eq!(normalized.len(), AlertMetric::ALL.len());
        let latency = normalized
            .iter()
            .find(|r| r.metric == AlertMetric::LatencyMs)
            .expect("latency rule present");
        assert!(!latency.enabled);
        assert!((latency.threshold - 500.0).abs() < f64::EPSILON);
        assert_eq!(latency.sustained_secs, 30);
    }

    #[test]
    fn validate_alert_webhook_url_accepts_empty_and_valid_http_https_urls() {
        assert_eq!(validate_alert_webhook_url(""), Ok(None));
        assert_eq!(validate_alert_webhook_url("   \t  "), Ok(None));

        assert_eq!(
            validate_alert_webhook_url("https://hooks.slack.com/services/T000/B000/XXXX"),
            Ok(Some("https://hooks.slack.com/services/T000/B000/XXXX".to_string()))
        );
        assert_eq!(
            validate_alert_webhook_url("  HTTPS://Alert.Example.COM:8443/hook?token=AbC  "),
            Ok(Some("https://Alert.Example.COM:8443/hook?token=AbC".to_string()))
        );
        assert_eq!(
            validate_alert_webhook_url("http://127.0.0.1:8080/webhook"),
            Ok(Some("http://127.0.0.1:8080/webhook".to_string()))
        );
        assert_eq!(
            validate_alert_webhook_url("http://[::1]:9093/api/v2/alerts"),
            Ok(Some("http://[::1]:9093/api/v2/alerts".to_string()))
        );
        assert_eq!(
            validate_alert_webhook_url("http://localhost:3000/alerts"),
            Ok(Some("http://localhost:3000/alerts".to_string()))
        );
    }

    #[test]
    fn validate_alert_webhook_url_rejects_bad_schemes_hosts_ports_and_control_chars() {
        assert_eq!(
            validate_alert_webhook_url("ftp://example.com/hook"),
            Err(AlertWebhookUrlError::InvalidScheme)
        );
        assert_eq!(
            validate_alert_webhook_url("file:///etc/passwd"),
            Err(AlertWebhookUrlError::InvalidScheme)
        );
        assert_eq!(
            validate_alert_webhook_url("example.com/hook"),
            Err(AlertWebhookUrlError::InvalidScheme)
        );
        assert_eq!(
            validate_alert_webhook_url("https://"),
            Err(AlertWebhookUrlError::MissingHost)
        );
        assert_eq!(
            validate_alert_webhook_url("https:///hook"),
            Err(AlertWebhookUrlError::MissingHost)
        );
        assert_eq!(
            validate_alert_webhook_url("http://:8080/hook"),
            Err(AlertWebhookUrlError::MissingHost)
        );
        assert_eq!(
            validate_alert_webhook_url("http://bad..host/hook"),
            Err(AlertWebhookUrlError::InvalidHost)
        );
        assert_eq!(
            validate_alert_webhook_url("http://::1/hook"),
            Err(AlertWebhookUrlError::InvalidHost)
        );
        assert_eq!(
            validate_alert_webhook_url("http://example.com:0/hook"),
            Err(AlertWebhookUrlError::InvalidPort)
        );
        assert_eq!(
            validate_alert_webhook_url("http://example.com:99999/hook"),
            Err(AlertWebhookUrlError::InvalidPort)
        );
        assert_eq!(
            validate_alert_webhook_url("http://example.com:abc/hook"),
            Err(AlertWebhookUrlError::InvalidPort)
        );
        assert_eq!(
            validate_alert_webhook_url("https://example.com/foo bar"),
            Err(AlertWebhookUrlError::ContainsWhitespaceOrControl)
        );
        assert_eq!(
            validate_alert_webhook_url("https://example.com/hook\n"),
            Err(AlertWebhookUrlError::ContainsWhitespaceOrControl)
        );
        assert_eq!(
            validate_alert_webhook_url("https://example.com/hook\0"),
            Err(AlertWebhookUrlError::ContainsWhitespaceOrControl)
        );
        for url_with_userinfo in [
            "https://user:secret@hooks.slack.com/services/T000/B000/SECRET?token=abc",
            "https://token@discord.com/api/webhooks/123/SECRET",
            "http://@example.com/hook",
            "http://user:pass@[::1]:8080/hook",
        ] {
            let err = validate_alert_webhook_url(url_with_userinfo).expect_err("userinfo must be rejected");
            assert_eq!(err, AlertWebhookUrlError::InvalidHost, "{url_with_userinfo}");
            let msg = err.to_string();
            assert!(!msg.contains("secret") && !msg.contains("SECRET") && !msg.contains("token=abc"));
        }
    }

    #[test]
    fn validate_alert_webhook_url_blocks_cloud_metadata_endpoints() {
        for url in [
            "http://169.254.0.1/latest/meta-data/",
            "http://169.254.169.254/latest/meta-data/?token=SECRET_Q",
            "http://169.254.255.254/hook",
            "http://169.254.169.254:80/latest/api/token",
            "http://169.254.170.2/v2/credentials",
            "http://100.100.100.200/latest/meta-data/",
            "http://[fd00:ec2::254]/latest/meta-data/",
            "http://[::ffff:169.254.169.254]/latest/meta-data/",
            "http://[::169.254.169.254]/latest/meta-data/",
            "http://[::ffff:100.100.100.200]/latest/meta-data/",
            "http://[fe80::1]/latest/meta-data/",
            "http://[febf::1]/latest/meta-data/",
            "http://[fe80::1%eth0]/latest/meta-data/",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://metadata.google.internal./",
            "http://sub.metadata.google.internal/",
            "http://metadata.goog/computeMetadata/v1/",
            "http://metadata/",
            "http://user:pass@169.254.169.254/secret/path?k=v",
            "http://2852039166/",
            "http://0xa9fea9fe/",
            "http://0251.0376.0251.0376/",
            "http://169.254.43518/",
            "http://169.16689662/",
            "http://100.6579400/",
        ] {
            let err = validate_alert_webhook_url(url).expect_err("expected metadata URL to be blocked");
            assert_eq!(
                err,
                AlertWebhookUrlError::BlockedMetadataEndpoint,
                "expected {url} to be blocked"
            );
            let msg = err.to_string();
            assert!(
                !msg.contains("SECRET_Q") && !msg.contains("secret/path") && !msg.contains("k=v"),
                "error echoed url detail: {msg}"
            );
        }
        assert_eq!(
            validate_alert_webhook_url("http://169.254.169.254\\@example.com/"),
            Err(AlertWebhookUrlError::InvalidHost)
        );
    }

    #[test]
    fn webhook_host_label_redacts_paths_queries_and_credentials() {
        assert_eq!(
            webhook_host_label("https://user:secret@hooks.example.com:8443/services/key?token=xyz"),
            "hooks.example.com"
        );
        assert_eq!(webhook_host_label("http://[::1]:8080/hook?k=v"), "[::1]");
    }

    #[test]
    fn redact_webhook_url_in_text_strips_path_query_and_userinfo_secrets() {
        let slack = "https://hooks.slack.com/services/T000/B000/SLACK_BEARER_SECRET";
        let err = format!("http status 404 from {slack} for POST /services/T000/B000/SLACK_BEARER_SECRET");
        let redacted = redact_webhook_url_in_text(slack, &err);
        assert_eq!(
            redacted,
            "http status 404 from https://hooks.slack.com/<redacted> for POST /<redacted>"
        );
        assert!(!redacted.contains("SLACK_BEARER_SECRET"));
        assert!(!redacted.contains("/services/T000/B000"));

        let wecom = "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=WECOM_SECRET_999";
        let body =
            format!("failed {wecom} (path /cgi-bin/webhook/send?key=WECOM_SECRET_999, param key=WECOM_SECRET_999)");
        let redacted_wecom = redact_webhook_url_in_text(wecom, &body);
        assert!(!redacted_wecom.contains("WECOM_SECRET_999"));
        assert!(redacted_wecom.contains("https://qyapi.weixin.qq.com/<redacted>"));

        let mixed_case = "  HTTPS://Hooks.Example.COM:443/api/webhooks/123/DISCORD_SECRET?wait=true#frag  ";
        let ureq_msg = "transport failed on https://hooks.example.com/api/webhooks/123/DISCORD_SECRET?wait=true";
        let redacted_mixed = redact_webhook_url_in_text(mixed_case, ureq_msg);
        assert!(!redacted_mixed.contains("DISCORD_SECRET"));
        assert!(!redacted_mixed.contains("wait=true"));
        assert!(redacted_mixed.contains("https://Hooks.Example.COM/<redacted>"));

        // Benign error messages without the webhook URL remain intact.
        assert_eq!(
            redact_webhook_url_in_text("http://127.0.0.1:8080/alerts", "HTTP 502: down"),
            "HTTP 502: down"
        );
    }

    #[test]
    fn alert_webhook_payload_serializes_expected_contract() {
        let alert = TriggeredAlert {
            metric: AlertMetric::MemoryPercent,
            comparator: AlertComparator::Above,
            threshold: 85.0,
            observed: 92.4,
            triggered_at_ms: 1_700_000_000_123,
        };
        let payload = AlertWebhookPayload::new("srv-1", "prod-redis", &alert)
            .with_summary("prod-redis: Memory usage 92.4% (> 85.0%)");
        let value = serde_json::to_value(&payload).expect("serialize payload");
        assert_eq!(value["event"], ALERT_WEBHOOK_EVENT);
        assert_eq!(value["server_id"], "srv-1");
        assert_eq!(value["server_name"], "prod-redis");
        assert_eq!(value["metric"], "memory_percent");
        assert_eq!(value["comparator"], "above");
        assert_eq!(value["threshold"], 85.0);
        assert_eq!(value["observed_value"], 92.4);
        assert_eq!(value["triggered_at_ms"], 1_700_000_000_123_i64);
        assert_eq!(value["summary"], "prod-redis: Memory usage 92.4% (> 85.0%)");
    }
}
