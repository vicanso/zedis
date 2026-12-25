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

//! Staged connection diagnostics.
//!
//! Splits "connect to this server" into observable stages (DNS → TCP →
//! SSH auth → SSH tunnel → TLS → AUTH → PING) so a failure points at the
//! exact layer instead of surfacing one opaque driver error. The redis
//! crate performs TLS/AUTH internally in a single connect call, so those
//! stages are attributed by classifying the error of one real connection
//! attempt rather than probed separately.

use super::async_connection::{open_multiplexed_connection, resolve_connection_timeout};
use super::config::{RedisServer, SERVER_TYPE_SENTINEL};
use super::diagnosis::{DiagHint, DiagOutcome, DiagStage, DiagStatus, diag_stages};
use super::ssh_tunnel::{
    SshSession, new_ssh_session, open_forward_channel, resolve_ssh_target, resolve_ssh_target_with, run_in_tokio,
    user_ssh_config,
};
use crate::error::Error;
use redis::{ErrorKind, cmd};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::time::{Duration, Instant};

/// The endpoint we actually dial from this machine: the jump host, else
/// the SSH server, when a tunnel is configured (the Redis host is then
/// resolved remotely by the SSH server), otherwise the Redis host itself —
/// the first seed of a multi-address Sentinel entry.
pub fn dial_endpoint(server: &RedisServer) -> (String, u16) {
    dial_endpoint_with(server, user_ssh_config().as_deref())
}

/// [`dial_endpoint`] against a given ssh config text (`None` = no file).
pub(crate) fn dial_endpoint_with(server: &RedisServer, ssh_config: Option<&str>) -> (String, u16) {
    if server.is_ssh_tunnel() {
        let target = resolve_ssh_target_with(server, ssh_config);
        let hop = target.jump.as_deref().unwrap_or(&target);
        return (hop.host.clone(), hop.port);
    }
    server.primary_endpoint()
}

async fn with_timeout<T>(fut: impl Future<Output = T>, timeout: Duration) -> Option<T> {
    let work = async { Some(fut.await) };
    let timer = async {
        smol::Timer::after(timeout).await;
        None
    };
    smol::future::or(work, timer).await
}

/// Resolve `host` to socket addresses. Skipped (with the parsed address
/// carried through) when `host` is already an IP literal.
pub async fn probe_dns(host: &str, port: u16, timeout: Duration) -> (DiagOutcome, Vec<SocketAddr>) {
    if let Ok(ip) = host.parse::<IpAddr>() {
        let addr = SocketAddr::new(ip, port);
        return (DiagOutcome::skipped(Some(host.to_string()), None), vec![addr]);
    }
    let start = Instant::now();
    let owned_host = host.to_string();
    let resolved = with_timeout(
        smol::unblock(move || {
            (owned_host.as_str(), port)
                .to_socket_addrs()
                .map(|iter| iter.collect::<Vec<_>>())
        }),
        timeout,
    )
    .await;
    let elapsed = start.elapsed();
    match resolved {
        Some(Ok(addrs)) if !addrs.is_empty() => {
            let mut ips: Vec<String> = addrs.iter().take(3).map(|a| a.ip().to_string()).collect();
            if addrs.len() > 3 {
                ips.push(format!("+{}", addrs.len() - 3));
            }
            (DiagOutcome::success(Some(ips.join(", ")), elapsed), addrs)
        }
        Some(Ok(_)) => (
            DiagOutcome::failed("no address records returned".to_string(), DiagHint::Dns, elapsed),
            vec![],
        ),
        Some(Err(e)) => (DiagOutcome::failed(e.to_string(), DiagHint::Dns, elapsed), vec![]),
        None => (
            DiagOutcome::failed("DNS lookup timed out".to_string(), DiagHint::Dns, elapsed),
            vec![],
        ),
    }
}

/// Try a plain TCP connect to each resolved address until one succeeds.
pub async fn probe_tcp(addrs: &[SocketAddr], timeout: Duration) -> DiagOutcome {
    let start = Instant::now();
    let mut last_error: Option<std::io::Error> = None;
    for addr in addrs {
        match with_timeout(smol::net::TcpStream::connect(*addr), timeout).await {
            Some(Ok(_stream)) => {
                return DiagOutcome::success(Some(addr.to_string()), start.elapsed());
            }
            Some(Err(e)) => last_error = Some(e),
            None => {
                return DiagOutcome::failed(
                    format!("connect to {addr} timed out"),
                    DiagHint::TcpUnreachable,
                    start.elapsed(),
                );
            }
        }
    }
    let elapsed = start.elapsed();
    match last_error {
        Some(e) => {
            let hint = if e.kind() == std::io::ErrorKind::ConnectionRefused {
                DiagHint::TcpRefused
            } else {
                DiagHint::TcpUnreachable
            };
            DiagOutcome::failed(e.to_string(), hint, elapsed)
        }
        None => DiagOutcome::failed(
            "no address to connect to".to_string(),
            DiagHint::TcpUnreachable,
            elapsed,
        ),
    }
}

/// Establish a fresh (uncached) SSH session with the configured
/// credentials. A fresh session is deliberate: the shared session cache is
/// keyed only by `user@addr`, so a live session created with *old*
/// credentials would mask an auth problem in the values being edited.
///
/// The success detail lists what `~/.ssh/config` contributed (and the
/// jump host), so a value the form never showed is visible here.
pub async fn probe_ssh_auth(server: &RedisServer) -> (DiagOutcome, Option<SshSession>) {
    let target = resolve_ssh_target(server);
    let mut notes = target.from_config.clone();
    if let Some(jump) = &target.jump {
        notes.push(format!("via {}@{}:{}", jump.user, jump.host, jump.port));
        notes.extend(jump.from_config.iter().map(|n| format!("jump {n}")));
    }
    let detail = (!notes.is_empty()).then(|| format!("~/.ssh/config: {}", notes.join(", ")));
    let start = Instant::now();
    let result = run_in_tokio(async move { new_ssh_session(&target).await }).await;
    let elapsed = start.elapsed();
    match result {
        Ok(session) => (DiagOutcome::success(detail, elapsed), Some(session)),
        Err(e) => (DiagOutcome::failed(e.to_string(), DiagHint::SshAuth, elapsed), None),
    }
}

/// Ask the SSH server to open a direct-tcpip channel to the Redis
/// host:port — this verifies the Redis endpoint is reachable *from the
/// SSH server*, which is the leg a local TCP probe cannot see.
pub async fn probe_ssh_tunnel(session: SshSession, server: &RedisServer) -> DiagOutcome {
    let (host, port) = server.primary_endpoint();
    let via = resolve_ssh_target(server).cache_id();
    let start = Instant::now();
    let result = run_in_tokio(async move {
        let channel = open_forward_channel(&session.handle, &via, &host, port).await?;
        let _ = channel.close().await;
        // The session is dropped here, closing the probe connection.
        Ok::<(), Error>(())
    })
    .await;
    let elapsed = start.elapsed();
    match result {
        Ok(()) => DiagOutcome::success(None, elapsed),
        Err(e) => DiagOutcome::failed(e.to_string(), DiagHint::SshTunnel, elapsed),
    }
}

/// Which layer a full connection attempt's error belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailureClass {
    Auth,
    Tls,
    Other,
}

/// Attribute a connect/PING error to TLS, AUTH, or "other". Auth is
/// checked first: its messages never contain TLS vocabulary, while a TLS
/// mismatch frequently surfaces as a generic-looking IO error.
fn classify_redis_failure(message: &str, is_auth_kind: bool) -> FailureClass {
    let lower = message.to_lowercase();
    if is_auth_kind
        || lower.contains("noauth")
        || lower.contains("wrongpass")
        || lower.contains("invalid username-password")
        || lower.contains("client sent auth")
    {
        return FailureClass::Auth;
    }
    if lower.contains("certificate")
        || lower.contains("handshake")
        || lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("corrupt message")
        || lower.contains("invalid peer")
    {
        return FailureClass::Tls;
    }
    FailureClass::Other
}

/// Outcomes of the real end-to-end connection attempt, split into the
/// stages the UI shows.
pub struct RedisProbe {
    pub tls: DiagOutcome,
    pub auth: DiagOutcome,
    pub ping: DiagOutcome,
}

/// Run one real connection (the same path the app itself uses, including
/// the SSH tunnel when configured) plus a PING, and attribute the result.
pub async fn probe_redis(server: &RedisServer) -> RedisProbe {
    // The configured host of a Sentinel entry *is* a sentinel: dial it with
    // the sentinel's own credentials when it has some.
    let dialed = if server.server_type == Some(SERVER_TYPE_SENTINEL) && server.has_sentinel_credentials() {
        server.sentinel_login()
    } else {
        server.clone()
    };
    let server = &dialed;
    let tls_enabled = server.tls.unwrap_or(false);
    let has_credentials = server.password.as_deref().is_some_and(|p| !p.trim().is_empty())
        || server.username.as_deref().is_some_and(|u| !u.trim().is_empty());
    let start = Instant::now();
    let result = async {
        let mut conn = open_multiplexed_connection(server, 0, false).await?;
        let _: () = cmd("PING").query_async(&mut conn).await?;
        Ok::<(), Error>(())
    }
    .await;
    let elapsed = start.elapsed();

    let tls_ok = || {
        if tls_enabled {
            DiagOutcome::success(None, Duration::ZERO)
        } else {
            DiagOutcome::skipped(None, None)
        }
    };
    match result {
        Ok(()) => {
            let auth = if has_credentials {
                DiagOutcome::success(None, Duration::ZERO)
            } else {
                DiagOutcome::skipped(None, Some(DiagHint::AuthNotConfigured))
            };
            RedisProbe {
                tls: tls_ok(),
                auth,
                ping: DiagOutcome::success(None, elapsed),
            }
        }
        Err(e) => {
            let message = e.to_string();
            let is_auth_kind =
                matches!(&e, Error::Redis { source } if source.0.kind() == ErrorKind::AuthenticationFailed);
            match classify_redis_failure(&message, is_auth_kind) {
                FailureClass::Auth => {
                    let hint = if has_credentials {
                        DiagHint::AuthRejected
                    } else {
                        DiagHint::AuthRequired
                    };
                    RedisProbe {
                        tls: tls_ok(),
                        auth: DiagOutcome::failed(message, hint, elapsed),
                        ping: DiagOutcome::skipped(None, None),
                    }
                }
                FailureClass::Tls if tls_enabled => RedisProbe {
                    tls: DiagOutcome::failed(message, DiagHint::Tls, elapsed),
                    auth: DiagOutcome::skipped(None, None),
                    ping: DiagOutcome::skipped(None, None),
                },
                // When Redis sent back a protocol error code (such as `-DENIED`
                // in protected mode), TLS and any configured AUTH already
                // succeeded; attribute the failure to the Redis stage.
                _ => {
                    let got_redis_reply = matches!(&e, Error::Redis { source } if source.0.code().is_some());
                    let (tls, auth) = if got_redis_reply {
                        let auth = if has_credentials {
                            DiagOutcome::success(None, Duration::ZERO)
                        } else {
                            DiagOutcome::skipped(None, Some(DiagHint::AuthNotConfigured))
                        };
                        (tls_ok(), auth)
                    } else {
                        (DiagOutcome::skipped(None, None), DiagOutcome::skipped(None, None))
                    };
                    RedisProbe {
                        tls,
                        auth,
                        ping: DiagOutcome::failed(message, DiagHint::Redis, elapsed),
                    }
                }
            }
        }
    }
}

/// Per-stage probe timeout: the server's connect timeout.
pub fn diag_timeout(server: &RedisServer) -> Duration {
    resolve_connection_timeout(server)
}

/// Diagnose `server` stage by stage, in [`diag_stages`]' order, telling
/// `report` as each stage starts (`None`) and as it ends (`Some`). A stage
/// that fails ends the run, and the stages after it are reported skipped;
/// `report` answering `false` stops it, its listener gone.
///
/// The desktop dialog draws each answer as it comes; the bridge, which runs
/// this for a page that cannot dial, collects them into one reply.
pub async fn run_diagnostics(server: &RedisServer, mut report: impl FnMut(DiagStage, Option<DiagOutcome>) -> bool) {
    let mut run = Run {
        pending: diag_stages(server),
        report: &mut report,
    };
    let _ = run.stages(server).await;
}

/// A diagnosis under way: the stages not reported finished yet, and whom to
/// tell. Each step answers `None` once the run is over.
struct Run<'a, F> {
    pending: Vec<DiagStage>,
    report: &'a mut F,
}

impl<F: FnMut(DiagStage, Option<DiagOutcome>) -> bool> Run<'_, F> {
    fn start(&mut self, stage: DiagStage) -> Option<()> {
        (self.report)(stage, None).then_some(())
    }

    fn end(&mut self, stage: DiagStage, outcome: DiagOutcome) -> Option<()> {
        // TLS on an entry without it: one connect answers for all three.
        if !self.pending.contains(&stage) {
            return Some(());
        }
        self.pending.retain(|pending| *pending != stage);
        let failed = outcome.status == DiagStatus::Failed;
        (self.report)(stage, Some(outcome)).then_some(())?;
        if failed {
            self.skip_rest();
            return None;
        }
        Some(())
    }

    fn skip_rest(&mut self) {
        for stage in std::mem::take(&mut self.pending) {
            if !(self.report)(stage, Some(DiagOutcome::skipped(None, None))) {
                return;
            }
        }
    }

    async fn stages(&mut self, server: &RedisServer) -> Option<()> {
        let timeout = diag_timeout(server);
        // DNS + TCP — not for a Unix socket, which has neither (the stage
        // list already omits them).
        if !server.is_unix_socket() {
            let (dial_host, dial_port) = dial_endpoint(server);
            self.start(DiagStage::Dns)?;
            let (dns, addrs) = probe_dns(&dial_host, dial_port, timeout).await;
            self.end(DiagStage::Dns, dns)?;
            self.start(DiagStage::Tcp)?;
            let tcp = probe_tcp(&addrs, timeout).await;
            self.end(DiagStage::Tcp, tcp)?;
        }
        if server.is_ssh_tunnel() {
            self.start(DiagStage::SshAuth)?;
            let (auth, session) = probe_ssh_auth(server).await;
            self.end(DiagStage::SshAuth, auth)?;
            let Some(session) = session else {
                self.skip_rest();
                return None;
            };
            self.start(DiagStage::SshTunnel)?;
            let tunnel = probe_ssh_tunnel(session, server).await;
            self.end(DiagStage::SshTunnel, tunnel)?;
        }
        // TLS / AUTH / PING: one real end-to-end connect, attributed by
        // error classification. The first of them spins while it runs.
        let first = if server.tls.unwrap_or(false) {
            DiagStage::Tls
        } else {
            DiagStage::Auth
        };
        self.start(first)?;
        let probe = probe_redis(server).await;
        self.end(DiagStage::Tls, probe.tls)?;
        self.end(DiagStage::Auth, probe.auth)?;
        self.end(DiagStage::Ping, probe.ping)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(host: &str, port: u16) -> RedisServer {
        RedisServer {
            host: host.to_string(),
            port,
            ..Default::default()
        }
    }

    #[test]
    fn test_dial_endpoint() {
        let s = server("redis.internal", 6379);
        assert_eq!(dial_endpoint_with(&s, None), ("redis.internal".to_string(), 6379));
        // A multi-address Sentinel entry dials its first seed.
        let seeds = server("s1.internal:26379, s2.internal:26380", 26379);
        assert_eq!(dial_endpoint_with(&seeds, None), ("s1.internal".to_string(), 26379));

        let mut tunneled = server("10.0.0.5", 6380);
        tunneled.ssh_tunnel = Some(true);
        tunneled.ssh_addr = Some("bastion.example.com:2222".to_string());
        assert_eq!(
            dial_endpoint_with(&tunneled, None),
            ("bastion.example.com".to_string(), 2222)
        );

        tunneled.ssh_addr = Some("bastion.example.com".to_string());
        assert_eq!(
            dial_endpoint_with(&tunneled, None),
            ("bastion.example.com".to_string(), 22)
        );

        // ssh config: the alias resolves, and a ProxyJump is what gets dialed.
        let config = "Host bastion\n  HostName 10.9.9.9\n  Port 2200\nHost prod\n  ProxyJump bastion\n";
        tunneled.ssh_addr = Some("bastion".to_string());
        assert_eq!(
            dial_endpoint_with(&tunneled, Some(config)),
            ("10.9.9.9".to_string(), 2200)
        );
        tunneled.ssh_addr = Some("prod".to_string());
        assert_eq!(
            dial_endpoint_with(&tunneled, Some(config)),
            ("10.9.9.9".to_string(), 2200)
        );
    }

    #[test]
    fn test_classify_redis_failure() {
        assert_eq!(
            classify_redis_failure("NOAUTH Authentication required.", false),
            FailureClass::Auth
        );
        assert_eq!(
            classify_redis_failure("WRONGPASS invalid username-password pair", true),
            FailureClass::Auth
        );
        assert_eq!(
            classify_redis_failure("ERR Client sent AUTH, but no password is set", false),
            FailureClass::Auth
        );
        assert_eq!(
            classify_redis_failure("invalid peer certificate: UnknownIssuer", false),
            FailureClass::Tls
        );
        assert_eq!(
            classify_redis_failure("TLS handshake over SSH tunnel failed: oops", false),
            FailureClass::Tls
        );
        assert_eq!(
            classify_redis_failure("Connection reset by peer (os error 54)", false),
            FailureClass::Other
        );
    }

    /// Each stage is told as it starts and as it ends; a failure ends the
    /// run with the rest skipped; a listener that has gone stops it at once.
    #[test]
    fn a_run_reports_each_stage_and_stops_at_a_failure_or_a_departed_listener() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = closed.local_addr().expect("address").port();
        drop(closed);
        let target = server("127.0.0.1", port);

        let mut heard: Vec<(DiagStage, Option<DiagStatus>)> = Vec::new();
        smol::block_on(run_diagnostics(&target, |stage, outcome| {
            heard.push((stage, outcome.map(|outcome| outcome.status)));
            true
        }));
        assert_eq!(
            heard,
            [
                (DiagStage::Dns, None),
                (DiagStage::Dns, Some(DiagStatus::Skipped)),
                (DiagStage::Tcp, None),
                (DiagStage::Tcp, Some(DiagStatus::Failed)),
                (DiagStage::Auth, Some(DiagStatus::Skipped)),
                (DiagStage::Ping, Some(DiagStatus::Skipped)),
            ]
        );

        let mut told = 0;
        smol::block_on(run_diagnostics(&target, |_, _| {
            told += 1;
            false
        }));
        assert_eq!(told, 1, "nothing after the first answer that nobody heard");
    }

    #[test]
    fn test_probe_dns_ip_literal_is_skipped() {
        let (outcome, addrs) = smol::block_on(probe_dns("127.0.0.1", 6379, Duration::from_secs(1)));
        assert_eq!(outcome.status, DiagStatus::Skipped);
        assert_eq!(addrs.len(), 1);
        assert_eq!(addrs[0].port(), 6379);
    }

    #[test]
    fn probe_redis_surfaces_denied_when_server_drops_right_after_reply() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("address").port();
        let peer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf);
            stream
                .write_all(b"-DENIED Redis is running in protected mode\r\n")
                .expect("write reply");
            let _ = stream.flush();
        });

        let target = server("127.0.0.1", port);
        let probe = smol::block_on(probe_redis(&target));
        peer.join().expect("server thread");

        assert_eq!(probe.ping.status, DiagStatus::Failed);
        let err = probe.ping.error.as_deref().unwrap_or_default();
        assert!(err.contains("DENIED"), "expected DENIED in {err:?}");
        assert!(err.contains("protected mode"), "expected protected mode in {err:?}");
        assert!(
            !err.to_lowercase().contains("broken pipe"),
            "must not hide DENIED behind broken pipe: {err:?}"
        );
    }
}
