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
use crate::accounts::{Accounts, Setup, Signup};
use crate::api::{AppState, router};
use crate::audit::{BatchedAudit, Event, Origin};
use crate::auth::{CookiePolicy, Logins, Throttle, TrustedProxy, new_mcp_token};
use crate::extensions::{
    ApprovalContext, ApprovalDecision, ApprovalHook, AuthProvider, BridgeExtensions, CommandApprovalContext,
    ExtensionContext, ExternalAuth, ExternalAuthOutcome,
};
use crate::mcp;
use crate::metrics::MetricsHistory;
use crate::page_data::PageData;
use crate::policy::Unlocks;
use crate::presence::Presence;
use crate::session::Sessions;
use crate::store::{AuditBackend, AuditEntry, AuditPage, AuditQuery, Servers, StoreFuture};
use crate::trash::TrashBin;
use crate::watch::Watches;
use crate::webhook::{Webhook, WebhookConfig};
use crate::{BridgeServerConfig, serve_with_extensions};
use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use uuid::Uuid;
use zedis_connection::{
    RedisServer, SERVER_TYPE_SENTINEL, disable_keychain, install_crypto_provider, resp_array, resp_bulk,
};
use zedis_core::fs::override_config_dir;

fn init_test_env() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let dir = std::env::temp_dir().join(format!("zedis-bridge-prom-cfg-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        override_config_dir(dir);
        install_crypto_provider();
        disable_keychain();
    });
}

fn scratch_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("zedis-prom-{prefix}-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

struct HttpAnswer {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

async fn http_call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: &str,
) -> HttpAnswer {
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect bridge");
    let mut hdr_block = String::new();
    for (k, v) in extra_headers {
        hdr_block.push_str(&format!("{k}: {v}\r\n"));
    }
    let req = format!(
        "{method} {path} HTTP/1.1\r\nhost: bridge\r\ncontent-type: application/json\r\n\
         {hdr_block}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).await.expect("write request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read response");
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("headers");
    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("status code");
    let mut headers = HashMap::new();
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let body = String::from_utf8_lossy(&raw[split + 4..]).into_owned();
    HttpAnswer { status, headers, body }
}

fn pack_resp_cmd(parts: &[&str]) -> String {
    let mut frame = format!("*{}\r\n", parts.len()).into_bytes();
    for part in parts {
        frame.extend_from_slice(format!("${}\r\n", part.len()).as_bytes());
        frame.extend_from_slice(part.as_bytes());
        frame.extend_from_slice(b"\r\n");
    }
    B64.encode(frame)
}

fn parse_resp_command(buf: &[u8]) -> Option<(Vec<String>, usize)> {
    fn read_line(bytes: &[u8], at: usize) -> Option<(&[u8], usize)> {
        let rel = bytes.get(at..)?.windows(2).position(|w| w == b"\r\n")?;
        Some((&bytes[at..at + rel], at + rel + 2))
    }
    let (head, mut pos) = read_line(buf, 0)?;
    let count: usize = std::str::from_utf8(head.strip_prefix(b"*")?).ok()?.parse().ok()?;
    let mut args = Vec::with_capacity(count);
    for _ in 0..count {
        let (len_line, next) = read_line(buf, pos)?;
        let len: usize = std::str::from_utf8(len_line.strip_prefix(b"$")?).ok()?.parse().ok()?;
        let end = next.checked_add(len)?;
        let arg = buf.get(next..end)?;
        if buf.get(end..end + 2)? != b"\r\n" {
            return None;
        }
        args.push(String::from_utf8_lossy(arg).into_owned());
        pos = end + 2;
    }
    Some((args, pos))
}

struct FakeRespServer {
    port: u16,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeRespServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn fake_reply(args: &[String]) -> Vec<u8> {
    let cmd = args.first().map(|s| s.to_ascii_uppercase()).unwrap_or_default();
    let sub = args.get(1).map(|s| s.to_ascii_uppercase()).unwrap_or_default();
    match (cmd.as_str(), sub.as_str()) {
        ("AUTH", _) | ("CLIENT", _) | ("SELECT", _) | ("SET", _) | ("FLUSHDB", _) => b"+OK\r\n".to_vec(),
        ("PING", _) => b"+PONG\r\n".to_vec(),
        ("GET", _) => resp_bulk(b"value"),
        ("INFO", _) => resp_bulk(b"# Server\r\nredis_version:7.2.4\r\n"),
        ("ROLE", _) => {
            let role = resp_bulk(b"master");
            let mut out = b"*3\r\n".to_vec();
            out.extend_from_slice(&role);
            out.extend_from_slice(b":0\r\n*0\r\n");
            out
        }
        ("MODULE", "LIST") => b"*0\r\n".to_vec(),
        ("CONFIG", "GET") => resp_array(&[resp_bulk(b"databases").as_slice(), resp_bulk(b"16").as_slice()]),
        ("ACL", "WHOAMI") => resp_bulk(b"default"),
        ("ACL", "DRYRUN") => b"+OK\r\n".to_vec(),
        ("SENTINEL", "MASTERS") => {
            let pairs = [
                resp_bulk(b"name"),
                resp_bulk(b"mymaster"),
                resp_bulk(b"ip"),
                resp_bulk(b"127.0.0.1"),
                resp_bulk(b"port"),
                resp_bulk(b"6379"),
                resp_bulk(b"flags"),
                resp_bulk(b"master"),
            ];
            let refs: Vec<&[u8]> = pairs.iter().map(Vec::as_slice).collect();
            let master = resp_array(&refs);
            resp_array(&[master.as_slice()])
        }
        ("SENTINEL", "FAILOVER") => b"+OK\r\n".to_vec(),
        ("CLUSTER", _) => b"-ERR This instance has cluster support disabled\r\n".to_vec(),
        _ => b"+OK\r\n".to_vec(),
    }
}

async fn start_fake_resp() -> FakeRespServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind fake resp");
    let port = listener.local_addr().expect("local addr").port();
    let task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 2048];
                loop {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                    while let Some((args, consumed)) = parse_resp_command(&buf) {
                        buf.drain(..consumed);
                        let frame = fake_reply(&args);
                        if socket.write_all(&frame).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    FakeRespServer { port, task }
}

struct BridgeHarness {
    addr: SocketAddr,
    state: AppState,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for BridgeHarness {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn spawn_bridge(
    dir: &Path,
    accounts: Accounts,
    audit: Audit,
    base_path: &str,
    trusted: Option<TrustedProxy>,
    extensions: BridgeExtensions,
    metrics_access: MetricsAccess,
) -> BridgeHarness {
    let state = AppState {
        accounts,
        sessions: Sessions::new(),
        logins: Logins::new(),
        audit,
        trusted,
        unlocks: Unlocks::new(),
        cookie: CookiePolicy::new(false, base_path),
        base_path: base_path.to_string(),
        web_root: None,
        mcp_calls: mcp::Limiter::new(),
        presence: Presence::new(),
        watches: Watches::new(),
        servers: Servers::local(),
        trash: TrashBin::local(dir.join("bridge-trash")),
        metrics: MetricsHistory::local(dir.join("bridge-metrics")),
        page_data: PageData::local(dir),
        throttle: Throttle::new(),
        setup: Setup::in_dir(dir),
        signup: Signup::Off,
        store_probe: None,
        extensions,
        prom_metrics: PromMetrics::new("local"),
        metrics_access,
        oidc: None,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    BridgeHarness { addr, state, task }
}

fn server_entry(id: &str, name: &str, port: u16) -> RedisServer {
    RedisServer {
        id: id.to_string(),
        name: name.to_string(),
        host: "127.0.0.1".to_string(),
        port,
        ..Default::default()
    }
}

fn metric_value<'a>(body: &'a str, line_prefix: &str) -> Option<&'a str> {
    body.lines()
        .find(|line| !line.starts_with('#') && line.starts_with(line_prefix))
        .and_then(|line| line.split_whitespace().last())
}

#[test]
fn format_0_0_4_escapes_labels_and_keeps_histogram_buckets_cumulative() {
    let prom = PromMetrics::new("post\"gres\\line\nstore");
    prom.record_http(&Method::GET, "/v1/custom\"path\\x\ny", 200, 0.0005);
    prom.record_http(&Method::GET, "/v1/custom\"path\\x\ny", 200, 0.200);
    prom.record_http(&Method::GET, "/v1/custom\"path\\x\ny", 200, 30.0);
    prom.record_http(
        &Method::from_bytes(b"BREW").expect("custom method"),
        "unmatched",
        405,
        0.01,
    );

    let text = prom.render(2, 3, 4, &Audit::off());
    assert!(text.contains(r#"zedis_bridge_info{version=""#), "{text}");
    assert!(text.contains(r#",store="post\"gres\\line\nstore"} 1"#), "{text}");
    assert!(text.contains("# TYPE zedis_bridge_uptime_seconds gauge\n"));
    assert!(text.contains("zedis_bridge_active_sessions 2\n"));
    assert!(text.contains("zedis_bridge_active_watches 3\n"));
    assert!(text.contains("zedis_bridge_online_clients 4\n"));
    assert!(
        text.contains(
            r#"zedis_bridge_http_requests_total{method="GET",route="/v1/custom\"path\\x\ny",status="200"} 3"#
        ),
        "{text}"
    );
    assert!(
        text.contains(r#"zedis_bridge_http_requests_total{method="OTHER",route="unmatched",status="405"} 1"#),
        "{text}"
    );

    let route_escaped = r#"method="GET",route="/v1/custom\"path\\x\ny""#;
    let bucket = |le: &str| -> u64 {
        let prefix = format!("zedis_bridge_http_request_duration_seconds_bucket{{{route_escaped},le=\"{le}\"}} ");
        metric_value(&text, &prefix)
            .expect("bucket line")
            .parse()
            .expect("u64 bucket")
    };
    assert_eq!(bucket("0.001"), 1);
    assert_eq!(bucket("0.1"), 1);
    assert_eq!(bucket("0.25"), 2);
    assert_eq!(bucket("25"), 2);
    assert_eq!(bucket("+Inf"), 3);

    let sum_prefix = format!("zedis_bridge_http_request_duration_seconds_sum{{{route_escaped}}} ");
    let sum: f64 = metric_value(&text, &sum_prefix)
        .expect("sum line")
        .parse()
        .expect("f64 sum");
    assert!((sum - 30.2005).abs() < 0.001, "sum={sum}");

    let count_prefix = format!("zedis_bridge_http_request_duration_seconds_count{{{route_escaped}}} ");
    assert_eq!(metric_value(&text, &count_prefix), Some("3"));
}

#[test]
fn metrics_access_uses_constant_time_bearer_match_and_never_logs_secret() {
    let secret = "super-secret-prom-token-12345";
    let access = MetricsAccess::new(false, Some(secret));
    assert!(access.matches_bearer(Some("Bearer super-secret-prom-token-12345")));
    assert!(access.matches_bearer(Some("bearer super-secret-prom-token-12345")));
    assert!(!access.matches_bearer(Some("Bearer super-secret-prom-token-12346")));
    assert!(!access.matches_bearer(Some("Basic dXNlcjpwYXNz")));
    assert!(!access.matches_bearer(None));
    let debug = format!("{access:?}");
    assert!(!debug.contains(secret), "debug must never leak token: {debug}");
    assert!(debug.contains("token_configured: true"), "{debug}");
}

#[tokio::test]
async fn metrics_endpoint_enforces_auth_matrix_at_root_and_base_path() {
    init_test_env();
    let dir = scratch_dir("auth-matrix");
    let accounts = Accounts::from_toml(
        "[[users]]\nname = \"admin\"\npassword = \"admin-pw\"\n\n\
         [[users]]\nname = \"dev\"\npassword = \"dev-pw\"\n\n\
         [[users]]\nname = \"viewer\"\npassword = \"viewer-pw\"\nread_only = true\n",
    )
    .expect("accounts");
    accounts.make_admin("admin", None).await.expect("make admin");
    let token = "prom-scrape-secret";
    let bridge = spawn_bridge(
        &dir,
        accounts.clone(),
        Audit::off(),
        "",
        None,
        BridgeExtensions::default(),
        MetricsAccess::new(false, Some(token)),
    )
    .await;

    assert_eq!(http_call(bridge.addr, "GET", "/v1/metrics", &[], "").await.status, 401);

    let full_auth = format!("Basic {}", B64.encode("dev:dev-pw"));
    assert_eq!(
        http_call(bridge.addr, "GET", "/v1/metrics", &[("authorization", &full_auth)], "")
            .await
            .status,
        403
    );

    let ro_auth = format!("Basic {}", B64.encode("viewer:viewer-pw"));
    assert_eq!(
        http_call(bridge.addr, "GET", "/v1/metrics", &[("authorization", &ro_auth)], "")
            .await
            .status,
        403
    );

    assert_eq!(
        http_call(
            bridge.addr,
            "GET",
            "/v1/metrics",
            &[("authorization", "Bearer wrong-token")],
            "",
        )
        .await
        .status,
        401
    );

    let admin_auth = format!("Basic {}", B64.encode("admin:admin-pw"));
    let admin_ok = http_call(bridge.addr, "GET", "/v1/metrics", &[("authorization", &admin_auth)], "").await;
    assert_eq!(admin_ok.status, 200);
    assert_eq!(
        admin_ok.headers.get("content-type").map(String::as_str),
        Some(CONTENT_TYPE)
    );
    assert!(admin_ok.body.contains("zedis_bridge_info{"));
    assert!(
        admin_ok
            .body
            .contains("zedis_bridge_auth_attempts_total{outcome=\"failed\"} 1")
    );

    let bearer_ok = http_call(
        bridge.addr,
        "GET",
        "/v1/metrics",
        &[("authorization", &format!("Bearer {token}"))],
        "",
    )
    .await;
    assert_eq!(bearer_ok.status, 200);
    assert!(bearer_ok.body.contains("zedis_bridge_uptime_seconds "));

    // Public mode + --base-path /zedis
    let public_bridge = spawn_bridge(
        &dir,
        accounts,
        Audit::off(),
        "/zedis",
        None,
        BridgeExtensions::default(),
        MetricsAccess::new(true, None),
    )
    .await;
    assert_eq!(
        http_call(public_bridge.addr, "GET", "/v1/metrics", &[], "")
            .await
            .status,
        404
    );
    let prefixed = http_call(public_bridge.addr, "GET", "/zedis/v1/metrics", &[], "").await;
    assert_eq!(prefixed.status, 200);
    assert!(
        prefixed
            .body
            .contains(r#"zedis_bridge_http_requests_total{method="GET",route="unmatched",status="404"} 1"#)
    );

    drop(bridge);
    drop(public_bridge);
    let _ = std::fs::remove_dir_all(&dir);
}

struct TestAuthProvider;

impl AuthProvider for TestAuthProvider {
    fn authenticate(&self, headers: &HeaderMap, _peer: SocketAddr) -> StoreFuture<ExternalAuthOutcome> {
        let hdr = headers.get("x-ext").and_then(|v| v.to_str().ok()).map(str::to_string);
        Box::pin(async move {
            match hdr.as_deref() {
                None => Ok(ExternalAuthOutcome::Pass),
                Some("alice") => Ok(ExternalAuthOutcome::Authenticated(ExternalAuth::new("alice"))),
                Some("ghost") => Ok(ExternalAuthOutcome::Authenticated(ExternalAuth::new("ghost"))),
                Some(_) => Ok(ExternalAuthOutcome::Reject {
                    status: StatusCode::UNAUTHORIZED,
                    message: "bad ext".to_string(),
                }),
            }
        })
    }

    fn extra_routes(&self, base_path: &str, _ctx: &ExtensionContext) -> Option<Router> {
        Some(Router::new().route(&format!("{base_path}/v1/ext/ping"), get(|| async { "pong" })))
    }
}

#[tokio::test]
async fn http_middleware_bounds_unmatched_routes_and_templated_paths() {
    init_test_env();
    let dir = scratch_dir("http-routes");
    let accounts = Accounts::from_toml("[[users]]\nname = \"alice\"\npassword = \"alice-pw\"\n").expect("accounts");
    let bridge = spawn_bridge(
        &dir,
        accounts,
        Audit::off(),
        "",
        None,
        BridgeExtensions::new().with_auth_provider(TestAuthProvider),
        MetricsAccess::new(true, None),
    )
    .await;

    for path in ["/random-a", "/wp-login.php", "/v1/does-not-exist/999"] {
        assert_eq!(http_call(bridge.addr, "GET", path, &[], "").await.status, 404);
    }
    assert_eq!(http_call(bridge.addr, "GET", "/v1/ext/ping", &[], "").await.status, 200);
    let admin_hdr = format!("Basic {}", B64.encode("alice:alice-pw"));
    for id in ["id-alpha", "id-beta"] {
        assert_eq!(
            http_call(
                bridge.addr,
                "DELETE",
                &format!("/v1/servers/{id}"),
                &[("authorization", &admin_hdr)],
                "",
            )
            .await
            .status,
            204
        );
    }

    let scrape = http_call(bridge.addr, "GET", "/v1/metrics", &[], "").await;
    assert_eq!(scrape.status, 200);
    assert_eq!(
        metric_value(
            &scrape.body,
            r#"zedis_bridge_http_requests_total{method="GET",route="unmatched",status="404"} "#,
        ),
        Some("3")
    );
    assert_eq!(
        metric_value(
            &scrape.body,
            r#"zedis_bridge_http_requests_total{method="GET",route="/v1/ext/ping",status="200"} "#,
        ),
        Some("1")
    );
    assert_eq!(
        metric_value(
            &scrape.body,
            r#"zedis_bridge_http_requests_total{method="DELETE",route="/v1/servers/{id}",status="204"} "#,
        ),
        Some("2")
    );
    assert!(!scrape.body.contains("id-alpha"), "no raw ids in labels");
    assert!(!scrape.body.contains("random-a"), "no raw unmatched path in labels");

    drop(bridge);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn instruments_auth_attempts_across_proxy_external_basic_and_login() {
    init_test_env();
    let dir = scratch_dir("http-auth");
    let accounts = Accounts::from_toml("[[users]]\nname = \"alice\"\npassword = \"alice-pw\"\n").expect("accounts");
    let trusted = TrustedProxy::new("Remote-User", "127.0.0.1").expect("trusted");
    let bridge = spawn_bridge(
        &dir,
        accounts,
        Audit::off(),
        "",
        Some(trusted),
        BridgeExtensions::new().with_auth_provider(TestAuthProvider),
        MetricsAccess::new(true, None),
    )
    .await;

    assert_eq!(
        http_call(bridge.addr, "GET", "/v1/servers", &[("remote-user", "missing")], "")
            .await
            .status,
        403
    );
    assert_eq!(
        http_call(bridge.addr, "GET", "/v1/servers", &[("x-ext", "alice")], "")
            .await
            .status,
        200
    );
    assert_eq!(
        http_call(bridge.addr, "GET", "/v1/servers", &[("x-ext", "bad")], "")
            .await
            .status,
        401
    );
    assert_eq!(
        http_call(
            bridge.addr,
            "POST",
            "/v1/login",
            &[],
            r#"{"username":"alice","password":"alice-pw"}"#,
        )
        .await
        .status,
        200
    );
    for _ in 0..11 {
        let _ = http_call(
            bridge.addr,
            "POST",
            "/v1/login",
            &[],
            r#"{"username":"alice","password":"wrong"}"#,
        )
        .await;
    }

    let scrape = http_call(bridge.addr, "GET", "/v1/metrics", &[], "").await;
    assert_eq!(scrape.status, 200);
    assert_eq!(
        metric_value(
            &scrape.body,
            r#"zedis_bridge_auth_attempts_total{outcome="no_account"} "#
        ),
        Some("1")
    );
    assert_eq!(
        metric_value(
            &scrape.body,
            r#"zedis_bridge_auth_attempts_total{outcome="external_ok"} "#
        ),
        Some("1")
    );
    assert_eq!(
        metric_value(
            &scrape.body,
            r#"zedis_bridge_auth_attempts_total{outcome="external_rejected"} "#
        ),
        Some("1")
    );
    assert_eq!(
        metric_value(&scrape.body, r#"zedis_bridge_auth_attempts_total{outcome="failed"} "#),
        Some("10")
    );
    assert_eq!(
        metric_value(
            &scrape.body,
            r#"zedis_bridge_auth_attempts_total{outcome="throttled"} "#
        ),
        Some("1")
    );
    assert_eq!(
        metric_value(&scrape.body, r#"zedis_bridge_auth_attempts_total{outcome="ok"} "#),
        Some("1")
    );

    drop(bridge);
    let _ = std::fs::remove_dir_all(&dir);
}

struct DenyHookOnFlush;

impl ApprovalHook for DenyHookOnFlush {
    fn before_unlock(&self, _ctx: &ApprovalContext) -> StoreFuture<ApprovalDecision> {
        Box::pin(async { Ok(ApprovalDecision::Allow) })
    }

    fn before_command(&self, ctx: &CommandApprovalContext) -> StoreFuture<ApprovalDecision> {
        let cmd = ctx.command.clone();
        Box::pin(async move {
            if cmd == "ACL" {
                Ok(ApprovalDecision::Deny {
                    reason: "blocked by hook".to_string(),
                })
            } else {
                Ok(ApprovalDecision::Allow)
            }
        })
    }
}

#[tokio::test]
async fn instruments_redis_commands_and_sentinel_outcomes() {
    init_test_env();
    let fake_redis = start_fake_resp().await;
    let dir = scratch_dir("cmd-outcomes");
    let accounts = Accounts::from_toml(
        "[[users]]\nname = \"ops\"\npassword = \"ops-pw\"\n\n\
         [[users]]\nname = \"ro\"\npassword = \"ro-pw\"\nread_only = true\n",
    )
    .expect("accounts");
    let bridge = spawn_bridge(
        &dir,
        accounts,
        Audit::off(),
        "",
        None,
        BridgeExtensions::new().with_approval_hook(DenyHookOnFlush),
        MetricsAccess::new(true, None),
    )
    .await;

    let tag = Uuid::new_v4().simple().to_string();
    let srv_id = format!("prom-srv-{tag}");
    let srv = server_entry(&srv_id, "prom-prod", fake_redis.port);
    let down_id = format!("prom-down-{tag}");
    let down_srv = server_entry(&down_id, "prom-down", 1);
    bridge.state.servers.put(srv.clone()).await.expect("put srv");
    bridge.state.servers.put(down_srv.clone()).await.expect("put down");

    let ops_auth = format!("Basic {}", B64.encode("ops:ops-pw"));
    let ro_auth = format!("Basic {}", B64.encode("ro:ro-pw"));
    let ops_hdr = [("authorization", ops_auth.as_str())];
    let ro_hdr = [("authorization", ro_auth.as_str())];
    let exec_req =
        |sid: &str, parts: &[&str]| json!({ "server": sid, "db": 0, "commands": [pack_resp_cmd(parts)] }).to_string();

    for (sid, parts, expected) in [
        (srv_id.as_str(), &["SET", "k", "v"][..], 200),
        (srv_id.as_str(), &["FLUSHDB"][..], 428),
        (srv_id.as_str(), &["ACL", "SETUSER", "x"][..], 403),
        (down_id.as_str(), &["GET", "k"][..], 502),
    ] {
        assert_eq!(
            http_call(bridge.addr, "POST", "/v1/exec", &ops_hdr, &exec_req(sid, parts))
                .await
                .status,
            expected
        );
    }
    assert_eq!(
        http_call(
            bridge.addr,
            "POST",
            &format!("/v1/servers/{srv_id}/kill-script"),
            &ro_hdr,
            r#"{"target":"script"}"#,
        )
        .await
        .status,
        403
    );

    let scrape = http_call(bridge.addr, "GET", "/v1/metrics", &[], "").await;
    assert_eq!(
        metric_value(&scrape.body, r#"zedis_bridge_redis_commands_total{outcome="ok"} "#),
        Some("1")
    );
    assert_eq!(
        metric_value(
            &scrape.body,
            r#"zedis_bridge_redis_commands_total{outcome="confirm_required"} "#
        ),
        Some("1")
    );
    assert_eq!(
        metric_value(&scrape.body, r#"zedis_bridge_redis_commands_total{outcome="denied"} "#),
        Some("2")
    );
    assert_eq!(
        metric_value(&scrape.body, r#"zedis_bridge_redis_commands_total{outcome="error"} "#),
        Some("1")
    );

    let _ = bridge.state.servers.swap(srv, None).await;
    let _ = bridge.state.servers.swap(down_srv, None).await;
    drop(bridge);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn instruments_mcp_calls_unknown_fallback_and_rate_limit() {
    init_test_env();
    let dir = scratch_dir("mcp-outcomes");
    let (mcp_token, mcp_sha256) = new_mcp_token();
    let accounts = Accounts::from_toml(&format!(
        "[[users]]\nname = \"ai\"\nread_only = true\n\
         tokens = [{{ name = \"claude\", sha256 = \"{mcp_sha256}\" }}]\n"
    ))
    .expect("accounts");
    let audit = Audit::open(&dir.join("audit.log"), false).expect("audit");
    let bridge = spawn_bridge(
        &dir,
        accounts,
        audit,
        "",
        None,
        BridgeExtensions::default(),
        MetricsAccess::new(true, None),
    )
    .await;

    let mcp_hdr = format!("Bearer {mcp_token}");
    let mcp_ref = [("authorization", mcp_hdr.as_str())];
    assert_eq!(
        http_call(
            bridge.addr,
            "POST",
            "/v1/mcp",
            &mcp_ref,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_servers","arguments":{}}}"#,
        )
        .await
        .status,
        200
    );
    assert_eq!(
        http_call(
            bridge.addr,
            "POST",
            "/v1/mcp",
            &mcp_ref,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"attacker_cmd_xyz","arguments":{}}}"#,
        )
        .await
        .status,
        200
    );
    assert_eq!(
        http_call(
            bridge.addr,
            "POST",
            "/v1/mcp",
            &mcp_ref,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"inspect_key","arguments":{"server":"missing","key":"k"}}}"#,
        )
        .await
        .status,
        200
    );
    for _ in 0..(mcp::CALLS_PER_MINUTE - 1) {
        assert!(bridge.state.mcp_calls.allow("ai"));
    }
    assert_eq!(
        http_call(
            bridge.addr,
            "POST",
            "/v1/mcp",
            &mcp_ref,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_servers","arguments":{}}}"#,
        )
        .await
        .status,
        200
    );

    let scrape = http_call(bridge.addr, "GET", "/v1/metrics", &[], "").await;
    assert_eq!(
        metric_value(
            &scrape.body,
            r#"zedis_bridge_mcp_calls_total{tool="list_servers",outcome="ok"} "#
        ),
        Some("1")
    );
    assert_eq!(
        metric_value(
            &scrape.body,
            r#"zedis_bridge_mcp_calls_total{tool="list_servers",outcome="rate_limited"} "#,
        ),
        Some("1")
    );
    assert_eq!(
        metric_value(
            &scrape.body,
            r#"zedis_bridge_mcp_calls_total{tool="unknown",outcome="error"} "#
        ),
        Some("1")
    );
    assert_eq!(
        metric_value(
            &scrape.body,
            r#"zedis_bridge_mcp_calls_total{tool="inspect_key",outcome="error"} "#
        ),
        Some("1")
    );
    assert!(!scrape.body.contains("attacker_cmd_xyz"));
    assert_ne!(
        metric_value(&scrape.body, "zedis_bridge_audit_events_total "),
        Some("0")
    );

    drop(bridge);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn samples_active_sessions_watches_and_online_clients_on_scrape() {
    init_test_env();
    let fake_redis = start_fake_resp().await;
    let dir = scratch_dir("live-gauges");
    let accounts = Accounts::from_toml("[[users]]\nname = \"ops\"\npassword = \"ops-pw\"\n").expect("accounts");
    let bridge = spawn_bridge(
        &dir,
        accounts,
        Audit::off(),
        "",
        None,
        BridgeExtensions::default(),
        MetricsAccess::new(true, None),
    )
    .await;

    let srv_id = format!("prom-gauge-{}", Uuid::new_v4().simple());
    let srv = server_entry(&srv_id, "gauge-srv", fake_redis.port);
    bridge.state.servers.put(srv.clone()).await.expect("put srv");
    let ops_auth = format!("Basic {}", B64.encode("ops:ops-pw"));
    let ops_hdr = [("authorization", ops_auth.as_str())];

    let session_resp = http_call(
        bridge.addr,
        "POST",
        "/v1/session",
        &ops_hdr,
        &json!({ "server": srv_id, "db": 0 }).to_string(),
    )
    .await;
    assert_eq!(session_resp.status, 200);
    let session_tok = serde_json::from_str::<Value>(&session_resp.body).expect("session json")["session"]
        .as_str()
        .expect("token")
        .to_string();

    let watch_resp = http_call(
        bridge.addr,
        "POST",
        "/v1/watch",
        &ops_hdr,
        &json!({ "server": srv_id, "db": 0, "kind": "monitor", "channels": [] }).to_string(),
    )
    .await;
    assert_eq!(watch_resp.status, 200);
    let watch_tok = serde_json::from_str::<Value>(&watch_resp.body).expect("watch json")["token"]
        .as_str()
        .expect("watch token")
        .to_string();

    let scrape = http_call(bridge.addr, "GET", "/v1/metrics", &[], "").await;
    assert_eq!(metric_value(&scrape.body, "zedis_bridge_active_sessions "), Some("1"));
    assert_eq!(metric_value(&scrape.body, "zedis_bridge_active_watches "), Some("1"));
    assert_eq!(metric_value(&scrape.body, "zedis_bridge_online_clients "), Some("1"));

    assert_eq!(
        http_call(
            bridge.addr,
            "DELETE",
            &format!("/v1/session/{session_tok}"),
            &ops_hdr,
            ""
        )
        .await
        .status,
        204
    );
    assert_eq!(
        http_call(bridge.addr, "DELETE", &format!("/v1/watch/{watch_tok}"), &ops_hdr, "")
            .await
            .status,
        204
    );
    let after = http_call(bridge.addr, "GET", "/v1/metrics", &[], "").await;
    assert_eq!(metric_value(&after.body, "zedis_bridge_active_sessions "), Some("0"));
    assert_eq!(metric_value(&after.body, "zedis_bridge_active_watches "), Some("0"));

    let _ = bridge.state.servers.swap(srv, None).await;
    drop(bridge);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn instruments_sentinel_commands_and_serve_with_extensions_metrics() {
    init_test_env();
    let fake_sentinel = start_fake_resp().await;
    let dir = scratch_dir("sentinel-prom");
    let accounts = Accounts::from_toml(
        "[[users]]\nname = \"ops\"\npassword = \"ops-pw\"\n\n\
         [[users]]\nname = \"ro\"\npassword = \"ro-pw\"\nread_only = true\n",
    )
    .expect("accounts");
    let bridge = spawn_bridge(
        &dir,
        accounts,
        Audit::off(),
        "",
        None,
        BridgeExtensions::default(),
        MetricsAccess::new(true, None),
    )
    .await;

    let srv_id = format!("prom-sent-{}", Uuid::new_v4().simple());
    let mut srv = server_entry(&srv_id, "prom-sent", fake_sentinel.port);
    srv.server_type = Some(SERVER_TYPE_SENTINEL);
    srv.master_name = Some("mymaster".to_string());
    bridge.state.servers.put(srv.clone()).await.expect("put sentinel");

    let ops_auth = format!("Basic {}", B64.encode("ops:ops-pw"));
    let ro_auth = format!("Basic {}", B64.encode("ro:ro-pw"));
    assert_eq!(
        http_call(
            bridge.addr,
            "POST",
            &format!("/v1/servers/{srv_id}/sentinel/failover"),
            &[("authorization", &ops_auth)],
            r#"{"master_name":"mymaster"}"#,
        )
        .await
        .status,
        200
    );
    assert_eq!(
        http_call(
            bridge.addr,
            "POST",
            &format!("/v1/servers/{srv_id}/sentinel/failover"),
            &[("authorization", &ro_auth)],
            r#"{"master_name":"mymaster"}"#,
        )
        .await
        .status,
        403
    );

    let scrape = http_call(bridge.addr, "GET", "/v1/metrics", &[], "").await;
    assert_eq!(
        metric_value(&scrape.body, r#"zedis_bridge_redis_commands_total{outcome="ok"} "#),
        Some("1")
    );
    assert_eq!(
        metric_value(&scrape.body, r#"zedis_bridge_redis_commands_total{outcome="denied"} "#),
        Some("1")
    );

    let _ = bridge.state.servers.swap(srv, None).await;
    drop(bridge);
    let _ = std::fs::remove_dir_all(&dir);

    // Verify BridgeServerConfig + serve_with_extensions wires --metrics-token.
    let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("bind probe");
    let addr = probe.local_addr().expect("probe addr");
    drop(probe);
    let boot_dir = scratch_dir("boot-token");
    let cfg = BridgeServerConfig {
        listen: addr.to_string(),
        secure_cookie: false,
        data_dir: Some(boot_dir.clone()),
        metrics_token: Some("boot-scrape-secret".to_string()),
        ..BridgeServerConfig::default()
    };
    let task = tokio::spawn(async move {
        let _ = serve_with_extensions(cfg, BridgeExtensions::default()).await;
    });
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(http_call(addr, "GET", "/v1/metrics", &[], "").await.status, 401);
    let ok = http_call(
        addr,
        "GET",
        "/v1/metrics",
        &[("authorization", "Bearer boot-scrape-secret")],
        "",
    )
    .await;
    assert_eq!(ok.status, 200);
    assert!(ok.body.contains(r#"store="local""#), "{}", ok.body);

    task.abort();
    let _ = std::fs::remove_dir_all(&boot_dir);
}

struct BlockingAuditBackend {
    gate: Arc<Notify>,
}

impl AuditBackend for BlockingAuditBackend {
    fn write_batch(&self, batch: Vec<AuditEntry>) -> StoreFuture<()> {
        let gate = self.gate.clone();
        let n = batch.len();
        Box::pin(async move {
            if n > 0 {
                gate.notified().await;
            }
            Ok(())
        })
    }

    fn query(&self, _query: AuditQuery) -> StoreFuture<AuditPage> {
        Box::pin(async { Ok(AuditPage::default()) })
    }

    fn prune(&self, _before_ms: i64) -> StoreFuture<u64> {
        Box::pin(async { Ok(0) })
    }
}

#[tokio::test]
async fn audit_events_and_drop_paths_update_prometheus_counters() {
    let gate = Arc::new(Notify::new());
    let batched = Arc::new(BatchedAudit::with_capacity(
        Arc::new(BlockingAuditBackend { gate: gate.clone() }),
        1,
        1,
    ));
    let wh_cfg = WebhookConfig::new("https://hooks.example/in", None, None, None).expect("wh cfg");
    let (webhook, _wh_rx) = Webhook::queued(wh_cfg);
    let audit = Audit::to(batched.clone(), false).with_webhook(webhook);

    // Flood both batched store queue (cap=1) and webhook queue (cap=1000).
    for _ in 0..1010 {
        audit.record("alice", &Origin::default(), Event::LoginFailed);
    }

    let prom = PromMetrics::new("postgres");
    let body = prom.render(0, 0, 0, &audit);
    assert!(body.contains(r#"store="postgres""#), "{body}");
    assert_eq!(metric_value(&body, "zedis_bridge_audit_events_total "), Some("1010"));
    let dropped: u64 = metric_value(&body, "zedis_bridge_audit_dropped_total ")
        .expect("dropped metric")
        .parse()
        .expect("u64");
    assert!(
        dropped >= 10,
        "expected queue drops from batched audit and webhook, got {dropped}"
    );

    gate.notify_waiters();
}
