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

//! SIEM audit sinks: Splunk HEC & OTLP/HTTP JSON payload formatting (used by
//! `--audit-webhook-format splunk|otlp`), plus the non-blocking bounded-queue
//! RFC 5424 Syslog sink (`--audit-syslog udp://host:port|tcp://host:port`).

use crate::audit::ms_of_ts;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpStream, UdpSocket, lookup_host};
use tokio::sync::mpsc;

/// `--audit-syslog` environment variable.
pub const SYSLOG_ENV: &str = "ZEDIS_BRIDGE_AUDIT_SYSLOG";

const SYSLOG_QUEUE: usize = 1000;
const SYSLOG_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const DROP_REPORT_EVERY: Duration = Duration::from_secs(60);

/// Formats a batch of audit lines as newline-delimited Splunk HEC event JSON objects.
pub(crate) fn format_splunk_hec(batch: &[Value], fallback_now: Duration) -> String {
    let mut out = String::new();
    for (idx, line) in batch.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let time = line
            .get("ts")
            .and_then(Value::as_str)
            .and_then(ms_of_ts)
            .map_or_else(|| fallback_now.as_secs_f64(), |ms| (ms as f64) / 1000.0);
        let payload = json!({
            "time": time,
            "sourcetype": "zedis:audit",
            "source": "zedis-bridge",
            "event": line,
        });
        out.push_str(&payload.to_string());
    }
    out
}

/// Formats a batch of audit lines as an OpenTelemetry Logs OTLP/HTTP JSON request.
pub(crate) fn format_otlp_logs(batch: &[Value], fallback_now: Duration) -> String {
    let log_records: Vec<Value> = batch
        .iter()
        .map(|line| {
            let time_nanos = line
                .get("ts")
                .and_then(Value::as_str)
                .and_then(ms_of_ts)
                .and_then(|ms| u128::try_from(ms).ok())
                .map_or_else(|| fallback_now.as_nanos(), |ms| ms * 1_000_000);
            let (severity_number, severity_text) = otlp_severity(line);
            let attributes = otlp_attributes(line);
            json!({
                "timeUnixNano": time_nanos.to_string(),
                "severityNumber": severity_number,
                "severityText": severity_text,
                "body": { "stringValue": line.to_string() },
                "attributes": attributes,
            })
        })
        .collect();

    json!({
        "resourceLogs": [{
            "resource": {
                "attributes": [
                    { "key": "service.name", "value": { "stringValue": "zedis-bridge" } },
                    { "key": "service.version", "value": { "stringValue": env!("CARGO_PKG_VERSION") } },
                ]
            },
            "scopeLogs": [{
                "scope": {
                    "name": "zedis-bridge.audit",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "logRecords": log_records,
            }]
        }]
    })
    .to_string()
}

fn otlp_severity(line: &Value) -> (u8, &'static str) {
    let event = line.get("event").and_then(Value::as_str).unwrap_or_default();
    let has_error = line.get("error").is_some_and(|v| !v.is_null());
    let outcome = line.get("outcome").and_then(Value::as_str).unwrap_or_default();
    if has_error
        || matches!(event, "login_failed" | "no_account" | "refused")
        || matches!(outcome, "denied" | "confirm_required")
    {
        (13, "WARN")
    } else {
        (9, "INFO")
    }
}

fn otlp_attributes(line: &Value) -> Vec<Value> {
    let mut attrs = Vec::new();
    let mut push_str = |key: &str, val: &str| {
        attrs.push(json!({
            "key": key,
            "value": { "stringValue": val }
        }));
    };
    if let Some(ev) = line.get("event").and_then(Value::as_str) {
        push_str("audit.event", ev);
    }
    if let Some(acc) = line.get("account").and_then(Value::as_str) {
        push_str("audit.account", acc);
    }
    if let Some(peer) = line.get("peer").and_then(Value::as_str) {
        push_str("audit.peer", peer);
    }
    if let Some(via) = line.get("via").and_then(Value::as_str) {
        push_str("audit.via", via);
    }
    if let Some(auth) = line.get("auth").and_then(Value::as_str) {
        push_str("audit.auth", auth);
    }
    if let Some(srv) = line.get("server") {
        if let Some(id) = srv.get("id").and_then(Value::as_str) {
            push_str("audit.server.id", id);
        }
        if let Some(name) = srv.get("name").and_then(Value::as_str) {
            push_str("audit.server.name", name);
        }
    }
    if let Some(cmd) = line.get("command").and_then(Value::as_str) {
        push_str("audit.command", cmd);
    }
    if let Some(err) = line.get("error").and_then(Value::as_str) {
        push_str("audit.error", err);
    }
    attrs
}

/// Supported Syslog transports for `--audit-syslog`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyslogTransport {
    Udp,
    Tcp,
}

impl SyslogTransport {
    pub fn name(self) -> &'static str {
        match self {
            Self::Udp => "udp",
            Self::Tcp => "tcp",
        }
    }
}

/// Validated configuration for [`SyslogSink`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyslogConfig {
    transport: SyslogTransport,
    target: String,
    hostname: String,
}

impl SyslogConfig {
    /// Parses `udp://host:port` or `tcp://host:port`, failing fast on invalid syntax.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let (transport, authority) = if let Some(rest) = strip_scheme_ci(trimmed, "udp://") {
            (SyslogTransport::Udp, rest)
        } else if let Some(rest) = strip_scheme_ci(trimmed, "tcp://") {
            (SyslogTransport::Tcp, rest)
        } else {
            return Err("expected udp://host:port or tcp://host:port".to_string());
        };
        if authority.is_empty()
            || authority.contains(['/', '?', '#', '@'])
            || authority.chars().any(char::is_whitespace)
        {
            return Err("expected udp://host:port or tcp://host:port with no path or userinfo".to_string());
        }
        let port_str = if let Some(after_bracket) = authority.strip_prefix('[') {
            let (host, rest) = after_bracket
                .split_once("]:")
                .ok_or("IPv6 syslog target must be [host]:port")?;
            if host.is_empty() {
                return Err("syslog host must not be empty".to_string());
            }
            rest
        } else {
            let (host, port) = authority.split_once(':').ok_or("syslog target must include :port")?;
            if host.is_empty() || host.contains(':') {
                return Err("syslog host is invalid (wrap IPv6 addresses in brackets)".to_string());
            }
            port
        };
        let port: u16 = port_str
            .parse()
            .ok()
            .filter(|&p| p > 0)
            .ok_or("syslog port must be 1..=65535")?;
        let _ = port;

        Ok(Self {
            transport,
            target: authority.to_string(),
            hostname: detect_hostname(),
        })
    }

    pub fn transport(&self) -> SyslogTransport {
        self.transport
    }

    pub fn target(&self) -> &str {
        &self.target
    }
}

fn strip_scheme_ci<'a>(input: &'a str, scheme: &str) -> Option<&'a str> {
    let prefix = input.get(..scheme.len())?;
    prefix.eq_ignore_ascii_case(scheme).then(|| &input[scheme.len()..])
}

fn detect_hostname() -> String {
    let candidate = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .or_else(|| std::fs::read_to_string("/proc/sys/kernel/hostname").ok())
        .unwrap_or_default();
    sanitize_syslog_token(&candidate, 255).unwrap_or_else(|| "localhost".to_string())
}

fn sanitize_syslog_token(raw: &str, max_len: usize) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_graphic())
        .take(max_len)
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Formats one audit JSON value as an RFC 5424 Syslog frame:
/// `<134>1 <ts> <hostname> zedis-bridge <pid> <event> - <json>`.
pub(crate) fn format_rfc5424(line: &Value, hostname: &str, pid: u32) -> String {
    let ts = line
        .get("ts")
        .and_then(Value::as_str)
        .and_then(|s| sanitize_syslog_token(s, 64))
        .unwrap_or_else(|| "-".to_string());
    let host = sanitize_syslog_token(hostname, 255).unwrap_or_else(|| "-".to_string());
    let event = line
        .get("event")
        .and_then(Value::as_str)
        .and_then(|s| sanitize_syslog_token(s, 32))
        .unwrap_or_else(|| "-".to_string());
    let json_msg = line.to_string();
    format!("<134>1 {ts} {host} zedis-bridge {pid} {event} - {json_msg}")
}

/// Non-blocking bounded-queue Syslog sender wired into [`crate::audit::Audit`].
#[derive(Clone)]
pub struct SyslogSink {
    tx: mpsc::Sender<Value>,
    dropped: Arc<AtomicU64>,
    last_drop_report: Arc<std::sync::Mutex<Option<Instant>>>,
}

impl SyslogSink {
    pub fn start(config: SyslogConfig) -> Self {
        let (tx, rx) = mpsc::channel(SYSLOG_QUEUE);
        let dropped: Arc<AtomicU64> = Arc::default();
        tokio::spawn(syslog_loop(config, rx, dropped.clone()));
        Self {
            tx,
            dropped,
            last_drop_report: Arc::default(),
        }
    }

    #[cfg(test)]
    pub fn queued(capacity: usize) -> (Self, mpsc::Receiver<Value>) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let sink = Self {
            tx,
            dropped: Arc::default(),
            last_drop_report: Arc::default(),
        };
        (sink, rx)
    }

    /// Enqueues an audit JSON line without blocking; overflows increment
    /// `dropped` (`zedis_bridge_audit_dropped_total`).
    pub fn push(&self, line: Value) {
        if self.tx.try_send(line).is_ok() {
            return;
        }
        let dropped = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
        let mut last = self
            .last_drop_report
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.is_none_or(|at| at.elapsed() >= DROP_REPORT_EVERY) {
            *last = Some(Instant::now());
            tracing::warn!(dropped, "audit syslog queue full; lines dropped");
        }
    }

    pub fn dropped_count(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

async fn syslog_loop(config: SyslogConfig, mut rx: mpsc::Receiver<Value>, dropped: Arc<AtomicU64>) {
    let pid = std::process::id();
    let mut tcp_conn: Option<TcpStream> = None;
    let mut udp_sock: Option<UdpSocket> = None;

    while let Some(line) = rx.recv().await {
        let frame = format_rfc5424(&line, &config.hostname, pid);
        let sent = match config.transport {
            SyslogTransport::Udp => send_udp(&config.target, &mut udp_sock, frame.as_bytes()).await,
            SyslogTransport::Tcp => send_tcp(&config.target, &mut tcp_conn, &frame).await,
        };
        if let Err(e) = sent {
            dropped.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(
                transport = config.transport.name(),
                target = %config.target,
                error = %e,
                "audit syslog delivery failed"
            );
        }
    }
}

async fn resolve_target(target: &str) -> Result<SocketAddr, String> {
    lookup_host(target)
        .await
        .map_err(|e| format!("resolve {target}: {e}"))?
        .next()
        .ok_or_else(|| format!("resolve {target}: no addresses returned"))
}

async fn send_udp(target: &str, cached: &mut Option<UdpSocket>, frame: &[u8]) -> Result<(), String> {
    let addr = resolve_target(target).await?;
    if cached.is_none() {
        let bind_addr = if addr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
        let sock = UdpSocket::bind(bind_addr).await.map_err(|e| e.to_string())?;
        *cached = Some(sock);
    }
    let Some(sock) = cached.as_ref() else {
        return Err("missing UDP socket".to_string());
    };
    if let Err(e) = sock.send_to(frame, addr).await {
        *cached = None;
        return Err(e.to_string());
    }
    Ok(())
}

async fn connect_tcp(target: &str) -> Result<TcpStream, String> {
    tokio::time::timeout(SYSLOG_CONNECT_TIMEOUT, TcpStream::connect(target))
        .await
        .map_err(|_| "connect timed out".to_string())?
        .map_err(|e| e.to_string())
}

async fn send_tcp(target: &str, cached: &mut Option<TcpStream>, frame: &str) -> Result<(), String> {
    let payload = format!("{frame}\n");
    for attempt in 0..2 {
        if cached.is_none() {
            *cached = Some(connect_tcp(target).await?);
        }
        let Some(stream) = cached.as_mut() else {
            continue;
        };
        match stream.write_all(payload.as_bytes()).await {
            Ok(()) => {
                if let Err(e) = stream.flush().await {
                    *cached = None;
                    if attempt == 0 {
                        continue;
                    }
                    return Err(e.to_string());
                }
                return Ok(());
            }
            Err(e) => {
                *cached = None;
                if attempt == 1 {
                    return Err(e.to_string());
                }
            }
        }
    }
    Err("TCP syslog send failed after reconnect".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::{Audit, Event, Origin};
    use crate::prom_metrics::PromMetrics;
    use tokio::io::AsyncReadExt;

    fn sample_line(event: &str, error: Option<&str>) -> Value {
        let mut v = json!({
            "ts": "2026-10-18T08:12:03.417Z",
            "account": "alice",
            "peer": "10.0.0.7:51234",
            "event": event,
            "server": { "id": "srv-1", "name": "prod" },
            "command": "CONFIG",
            "seq": 1,
            "prev_hash": "0".repeat(64),
            "hash": "a".repeat(64),
        });
        if let Some(err) = error {
            v["error"] = json!(err);
        }
        v
    }

    #[test]
    fn formats_splunk_hec_newline_delimited_events() {
        let batch = [
            sample_line("login_failed", Some("bad password")),
            sample_line("logout", None),
        ];
        let body = format_splunk_hec(&batch, Duration::from_secs(1));
        let lines: Vec<Value> = body
            .lines()
            .map(|l| serde_json::from_str(l).expect("ndjson line"))
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["sourcetype"], "zedis:audit");
        assert_eq!(lines[0]["source"], "zedis-bridge");
        assert_eq!(lines[0]["event"]["event"], "login_failed");
        assert!(lines[0]["time"].as_f64().is_some_and(|t| t > 1_700_000_000.0));
        assert_eq!(lines[1]["event"]["seq"], 1);
    }

    #[test]
    fn formats_otlp_logs_json_payload() {
        let batch = [
            sample_line("login_failed", Some("bad password")),
            sample_line("login", None),
        ];
        let body = format_otlp_logs(&batch, Duration::from_secs(1));
        let parsed: Value = serde_json::from_str(&body).expect("otlp json");
        let records = parsed["resourceLogs"][0]["scopeLogs"][0]["logRecords"]
            .as_array()
            .expect("logRecords");
        assert_eq!(records.len(), 2);
        assert_eq!(records[0]["severityNumber"], 13);
        assert_eq!(records[0]["severityText"], "WARN");
        assert_eq!(records[1]["severityNumber"], 9);
        assert_eq!(records[1]["severityText"], "INFO");
        assert!(
            records[0]["timeUnixNano"]
                .as_str()
                .is_some_and(|s| s.ends_with("417000000"))
        );
        assert!(
            records[0]["body"]["stringValue"]
                .as_str()
                .is_some_and(|s| s.contains("login_failed"))
        );
        let attrs = records[0]["attributes"].as_array().expect("attrs");
        assert!(
            attrs
                .iter()
                .any(|a| a["key"] == "audit.event" && a["value"]["stringValue"] == "login_failed")
        );
    }

    #[test]
    fn syslog_config_parses_udp_tcp_and_rejects_malformed_urls() {
        let udp = SyslogConfig::parse("udp://127.0.0.1:5514").expect("udp");
        assert_eq!(udp.transport(), SyslogTransport::Udp);
        assert_eq!(udp.target(), "127.0.0.1:5514");

        let tcp6 = SyslogConfig::parse("TCP://[::1]:6514").expect("tcp v6");
        assert_eq!(tcp6.transport(), SyslogTransport::Tcp);
        assert_eq!(tcp6.target(), "[::1]:6514");

        for bad in [
            "",
            "http://127.0.0.1:514",
            "udp://127.0.0.1",
            "udp://127.0.0.1:0",
            "tcp://:514",
            "tcp://127.0.0.1:514/path",
            "udp://user@127.0.0.1:514",
        ] {
            assert!(SyslogConfig::parse(bad).is_err(), "{bad:?} must fail");
        }
    }

    #[test]
    fn rfc5424_frame_matches_specification() {
        let frame = format_rfc5424(&sample_line("server_added", None), "bridge-01", 4242);
        assert!(
            frame.starts_with("<134>1 2026-10-18T08:12:03.417Z bridge-01 zedis-bridge 4242 server_added - {"),
            "{frame}"
        );
    }

    #[test]
    fn syslog_queue_overflow_is_non_blocking_and_counts_drops() {
        let (sink, _rx) = SyslogSink::queued(2);
        let audit = Audit::off().with_syslog(sink.clone());
        for _ in 0..5 {
            audit.record("alice", &Origin::default(), Event::Login { remember: false });
        }
        assert_eq!(sink.dropped_count(), 3);
        let prom_text = PromMetrics::default().render(0, 0, 0, &audit);
        assert!(prom_text.contains("zedis_bridge_audit_events_total 5\n"), "{prom_text}");
        assert!(
            prom_text.contains("zedis_bridge_audit_dropped_total 3\n"),
            "{prom_text}"
        );
    }

    #[tokio::test]
    async fn syslog_sink_delivers_rfc5424_over_udp_and_reconnects_tcp() {
        // UDP socket test
        let udp_srv = UdpSocket::bind("127.0.0.1:0").await.expect("bind udp");
        let udp_port = udp_srv.local_addr().expect("udp addr").port();
        let udp_sink = SyslogSink::start(SyslogConfig::parse(&format!("udp://127.0.0.1:{udp_port}")).expect("cfg"));
        udp_sink.push(sample_line("login", None));

        let mut buf = [0u8; 4096];
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), udp_srv.recv_from(&mut buf))
            .await
            .expect("udp recv timeout")
            .expect("udp recv");
        let msg = std::str::from_utf8(&buf[..n]).expect("utf8");
        assert!(msg.starts_with("<134>1 2026-10-18T08:12:03.417Z "), "{msg}");
        assert!(msg.contains("zedis-bridge"), "{msg}");

        // TCP socket test with drop + reconnect
        let tcp_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind tcp");
        let tcp_port = tcp_listener.local_addr().expect("tcp addr").port();
        let tcp_sink = SyslogSink::start(SyslogConfig::parse(&format!("tcp://127.0.0.1:{tcp_port}")).expect("cfg"));

        tcp_sink.push(sample_line("login_failed", Some("bad")));
        let (mut first_conn, _) = tokio::time::timeout(Duration::from_secs(2), tcp_listener.accept())
            .await
            .expect("accept 1 timeout")
            .expect("accept 1");
        let mut first_buf = vec![0u8; 4096];
        let n1 = tokio::time::timeout(Duration::from_secs(2), first_conn.read(&mut first_buf))
            .await
            .expect("read 1 timeout")
            .expect("read 1");
        let line1 = std::str::from_utf8(&first_buf[..n1]).expect("utf8 1");
        assert!(line1.ends_with('\n') && line1.contains("login_failed"), "{line1}");

        // Close first accepted connection to trigger reconnect on next message.
        drop(first_conn);
        tokio::time::sleep(Duration::from_millis(20)).await;
        tcp_sink.push(sample_line("logout", None));

        // Second connection may receive after broken pipe triggers reconnect.
        let mut deadline_ok = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok((mut second_conn, _))) =
                tokio::time::timeout(Duration::from_millis(500), tcp_listener.accept()).await
            {
                let mut second_buf = vec![0u8; 4096];
                if let Ok(Ok(n2)) =
                    tokio::time::timeout(Duration::from_secs(1), second_conn.read(&mut second_buf)).await
                    && n2 > 0
                {
                    let line2 = std::str::from_utf8(&second_buf[..n2]).expect("utf8 2");
                    if line2.contains("logout") {
                        deadline_ok = true;
                        break;
                    }
                }
            } else {
                tcp_sink.push(sample_line("logout", None));
            }
        }
        assert!(
            deadline_ok,
            "TCP syslog sink did not reconnect and deliver logout frame"
        );
    }
}
