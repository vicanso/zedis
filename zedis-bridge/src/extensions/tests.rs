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
use crate::accounts::{Accounts, Role, Setup, Signup};
use crate::api::AppState;
use crate::audit::{self, Audit};
use crate::auth::{self, CookiePolicy, Logins, Throttle, TrustedProxy, new_mcp_token};
use crate::mcp;
use crate::metrics::MetricsHistory;
use crate::page_data::PageData;
use crate::policy::Unlocks;
use crate::presence::Presence;
use crate::prom_metrics::{MetricsAccess, PromMetrics};
use crate::session::Sessions;
use crate::store::{Servers, StoreFuture};
use crate::trash::TrashBin;
use crate::watch::Watches;
use crate::{BridgeServerConfig, router};
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;
use zedis_connection::{
    RedisServer, SERVER_TYPE_SENTINEL, WRITE_UNLOCK_SECS, disable_keychain, install_crypto_provider, resp_array,
    resp_bulk,
};
use zedis_core::fs::override_config_dir;

fn init_test_env() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let dir = std::env::temp_dir().join(format!("zedis-bridge-ext-cfg-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        override_config_dir(dir);
        install_crypto_provider();
        disable_keychain();
    });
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
    seen: Arc<Mutex<Vec<Vec<String>>>>,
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
        ("CONFIG", "SET") => b"+OK\r\n".to_vec(),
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
    let seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let captured = seen.clone();
    let task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let captured = captured.clone();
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
                        if args.first().is_some_and(|c| {
                            !matches!(
                                c.to_ascii_uppercase().as_str(),
                                "HELLO" | "AUTH" | "CLIENT" | "PING" | "INFO" | "ROLE" | "CLUSTER" | "SELECT"
                            )
                        }) {
                            captured
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .push(args.clone());
                        }
                        let frame = fake_reply(&args);
                        if socket.write_all(&frame).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    FakeRespServer { port, seen, task }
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

struct TestHarness {
    addr: SocketAddr,
    state: AppState,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TestHarness {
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
) -> TestHarness {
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
        prom_metrics: PromMetrics::default(),
        metrics_access: MetricsAccess::default(),
        oidc: None,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    TestHarness { addr, state, task }
}

fn scratch_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("zedis-ext-{prefix}-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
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

fn exec_json(server_id: &str, parts: &[&str], confirm: Option<&str>) -> String {
    json!({
        "server": server_id,
        "db": 0,
        "commands": [pack_resp_cmd(parts)],
        "confirm": confirm,
    })
    .to_string()
}

struct HeaderAuthProvider {
    expected_token: String,
    account: String,
    fail_with_io: bool,
}

impl AuthProvider for HeaderAuthProvider {
    fn authenticate(&self, headers: &HeaderMap, _peer: SocketAddr) -> StoreFuture<ExternalAuthOutcome> {
        if self.fail_with_io {
            return Box::pin(async { Err(io::Error::other("idp unreachable")) });
        }
        let header = headers
            .get("x-sso-token")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let expected = self.expected_token.clone();
        let account = self.account.clone();
        Box::pin(async move {
            match header.as_deref() {
                None => Ok(ExternalAuthOutcome::Pass),
                Some(tok) if tok == expected => Ok(ExternalAuthOutcome::Authenticated(
                    ExternalAuth::new(account).with_method("sso"),
                )),
                Some("expired") => Ok(ExternalAuthOutcome::Reject {
                    status: StatusCode::UNAUTHORIZED,
                    message: "SSO token expired".to_string(),
                }),
                Some(_) => Ok(ExternalAuthOutcome::Reject {
                    status: StatusCode::FORBIDDEN,
                    message: "invalid SSO token".to_string(),
                }),
            }
        })
    }

    fn extra_routes(&self, base_path: &str, ctx: &ExtensionContext) -> Option<Router> {
        #[derive(Clone)]
        struct ExtState {
            ctx: ExtensionContext,
        }
        async fn whoami(State(ext): State<ExtState>) -> Json<Value> {
            Json(json!({
                "base_path": ext.ctx.base_path,
                "accounts": ext.ctx.accounts.len(),
            }))
        }
        async fn issue_cookie(State(ext): State<ExtState>) -> ([(String, String); 1], Json<Value>) {
            let id = ext
                .ctx
                .logins
                .open_saved("alice", &ext.ctx.accounts, false)
                .await
                .expect("login");
            let cookie = ext.ctx.cookie.set(&id, auth::idle_timeout(false));
            ([("set-cookie".to_string(), cookie)], Json(json!({ "ok": true })))
        }
        async fn create_ext_user(State(ext): State<ExtState>) -> Json<Value> {
            let view = ext
                .ctx
                .accounts
                .create_account("sso-user", Role::Full, None, None)
                .await
                .expect("create account");
            Json(json!({ "name": view.name, "role": view.role.as_str() }))
        }
        let ext_state = ExtState { ctx: ctx.clone() };
        Some(
            Router::new()
                .route(&format!("{base_path}/v1/ext/whoami"), get(whoami))
                .route(&format!("{base_path}/v1/ext/sso-cookie"), get(issue_cookie))
                .route(&format!("{base_path}/v1/ext/create-user"), get(create_ext_user))
                .with_state(ext_state),
        )
    }
}

struct MockApprovalHook {
    decision: Mutex<ApprovalDecision>,
    fail: AtomicBool,
    unlock_calls: AtomicUsize,
    command_calls: AtomicUsize,
    last_command: Mutex<Option<CommandApprovalContext>>,
}

impl MockApprovalHook {
    fn new(decision: ApprovalDecision) -> Self {
        Self {
            decision: Mutex::new(decision),
            fail: AtomicBool::new(false),
            unlock_calls: AtomicUsize::new(0),
            command_calls: AtomicUsize::new(0),
            last_command: Mutex::new(None),
        }
    }

    fn set_decision(&self, decision: ApprovalDecision) {
        *self.decision.lock().unwrap_or_else(PoisonError::into_inner) = decision;
    }
}

impl ApprovalHook for MockApprovalHook {
    fn before_unlock(&self, _ctx: &ApprovalContext) -> StoreFuture<ApprovalDecision> {
        self.unlock_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            return Box::pin(async { Err(io::Error::other("approval service unavailable")) });
        }
        let d = self.decision.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Box::pin(async move { Ok(d) })
    }

    fn before_command(&self, ctx: &CommandApprovalContext) -> StoreFuture<ApprovalDecision> {
        self.command_calls.fetch_add(1, Ordering::SeqCst);
        *self.last_command.lock().unwrap_or_else(PoisonError::into_inner) = Some(ctx.clone());
        if self.fail.load(Ordering::SeqCst) {
            return Box::pin(async { Err(io::Error::other("approval service unavailable")) });
        }
        let d = self.decision.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Box::pin(async move { Ok(d) })
    }
}

struct DynamicPolicy(Mutex<BridgePolicy>);

impl DynamicPolicy {
    fn new(policy: BridgePolicy) -> Self {
        Self(Mutex::new(policy))
    }

    fn update(&self, f: impl FnOnce(&mut BridgePolicy)) {
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut guard);
    }
}

impl PolicySource for DynamicPolicy {
    fn policy(&self) -> BridgePolicy {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

#[test]
fn default_bridge_policy_and_server_config_match_open_core_defaults() {
    let policy = BridgePolicy::default();
    assert_eq!(policy.force_audit_writes, None);
    assert_eq!(policy.max_unlock_window, None);
    assert!(!policy.global_read_only);
    assert!(policy.mcp_enabled);

    let cfg = BridgeServerConfig::default();
    assert_eq!(cfg.listen, "127.0.0.1:7379");
    assert!(cfg.base_path.is_empty());
    assert!(cfg.secure_cookie);
    assert!(!cfg.audit_writes);
    assert_eq!(cfg.audit_retention_days, audit::RETENTION_DAYS);
}

#[tokio::test]
async fn auth_provider_authenticates_rejects_and_passes_without_regressing_built_in_flows() {
    init_test_env();
    let (mcp_token, mcp_sha256) = new_mcp_token();
    let accounts_toml = format!(
        "[[users]]\nname = \"alice\"\npassword = \"alice-pw\"\n\n\
         [[users]]\nname = \"ai\"\nread_only = true\n\
         tokens = [{{ name = \"claude\", sha256 = \"{mcp_sha256}\" }}]\n"
    );
    let dir = scratch_dir("auth-flow");
    let accounts = Accounts::from_toml(&accounts_toml).expect("accounts");
    let extensions = BridgeExtensions::new().with_auth_provider(HeaderAuthProvider {
        expected_token: "valid-sso".to_string(),
        account: "alice".to_string(),
        fail_with_io: false,
    });
    let proxy = TrustedProxy::new("Remote-User", "127.0.0.1").expect("proxy");
    let bridge = spawn_bridge(&dir, accounts, Audit::off(), "", Some(proxy), extensions).await;

    let me_sso = http_call(bridge.addr, "GET", "/v1/account", &[("x-sso-token", "valid-sso")], "").await;
    assert_eq!(me_sso.status, 200, "{}", me_sso.body);
    let me_json: Value = serde_json::from_str(&me_sso.body).expect("json");
    assert_eq!(me_json["name"], "alice");
    assert!(
        bridge
            .state
            .presence
            .online()
            .iter()
            .any(|c| c.account == "alice" && c.kind == "external")
    );

    let basic_alice = format!("Basic {}", B64.encode("alice:alice-pw"));
    let rej_401 = http_call(
        bridge.addr,
        "GET",
        "/v1/account",
        &[("x-sso-token", "expired"), ("authorization", &basic_alice)],
        "",
    )
    .await;
    assert_eq!(rej_401.status, 401);
    assert!(rej_401.body.contains("SSO token expired"), "{}", rej_401.body);

    let rej_403 = http_call(bridge.addr, "GET", "/v1/account", &[("x-sso-token", "wrong")], "").await;
    assert_eq!(rej_403.status, 403);
    assert!(rej_403.body.contains("invalid SSO token"), "{}", rej_403.body);

    assert_eq!(
        http_call(
            bridge.addr,
            "GET",
            "/v1/account",
            &[("authorization", &basic_alice)],
            ""
        )
        .await
        .status,
        200
    );
    assert_eq!(
        http_call(bridge.addr, "GET", "/v1/account", &[("remote-user", "alice")], "")
            .await
            .status,
        200
    );

    let mcp_bearer = format!("Bearer {mcp_token}");
    assert_eq!(
        http_call(
            bridge.addr,
            "POST",
            "/v1/mcp",
            &[("authorization", &mcp_bearer)],
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
        )
        .await
        .status,
        200
    );
    assert_eq!(
        http_call(bridge.addr, "GET", "/v1/account", &[("authorization", &mcp_bearer)], "")
            .await
            .status,
        401
    );

    drop(bridge);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn auth_provider_extra_routes_mount_at_root_and_use_extension_context() {
    init_test_env();
    let dir = scratch_dir("auth-extra-root");
    let accounts = Accounts::from_inline("alice@alice-pw").expect("accounts");
    let extensions = BridgeExtensions::new().with_auth_provider(HeaderAuthProvider {
        expected_token: "valid-sso".to_string(),
        account: "alice".to_string(),
        fail_with_io: false,
    });
    let bridge = spawn_bridge(&dir, accounts, Audit::off(), "", None, extensions).await;

    let who = http_call(bridge.addr, "GET", "/v1/ext/whoami", &[], "").await;
    assert_eq!(who.status, 200, "{}", who.body);
    let who_json: Value = serde_json::from_str(&who.body).expect("json");
    assert_eq!(who_json["base_path"], "");
    assert_eq!(who_json["accounts"], 1);

    let created = http_call(bridge.addr, "GET", "/v1/ext/create-user", &[], "").await;
    assert_eq!(created.status, 200, "{}", created.body);
    assert_eq!(bridge.state.accounts.role("sso-user"), Some(Role::Full));

    let sso_cookie = http_call(bridge.addr, "GET", "/v1/ext/sso-cookie", &[], "").await;
    assert_eq!(sso_cookie.status, 200);
    let set_cookie = sso_cookie.headers.get("set-cookie").expect("set-cookie");
    let cookie_pair = set_cookie.split(';').next().expect("cookie pair");
    let me_cookie = http_call(bridge.addr, "GET", "/v1/account", &[("cookie", cookie_pair)], "").await;
    assert_eq!(me_cookie.status, 200, "{}", me_cookie.body);

    drop(bridge);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn auth_provider_respects_base_path_and_fails_closed_on_unknown_account_or_error() {
    init_test_env();
    let dir = scratch_dir("auth-base");
    let accounts = Accounts::from_inline("alice@alice-pw").expect("accounts");
    let extensions = BridgeExtensions::new().with_auth_provider(HeaderAuthProvider {
        expected_token: "valid-sso".to_string(),
        account: "ghost".to_string(),
        fail_with_io: false,
    });
    let bridge = spawn_bridge(&dir, accounts, Audit::off(), "/zedis", None, extensions).await;

    let prefixed = http_call(bridge.addr, "GET", "/zedis/v1/ext/whoami", &[], "").await;
    assert_eq!(prefixed.status, 200, "{}", prefixed.body);
    let prefixed_json: Value = serde_json::from_str(&prefixed.body).expect("json");
    assert_eq!(prefixed_json["base_path"], "/zedis");

    assert_eq!(
        http_call(bridge.addr, "GET", "/v1/ext/whoami", &[], "").await.status,
        404
    );
    assert_eq!(
        http_call(bridge.addr, "GET", "/zedis/v1/health", &[], "").await.status,
        200
    );

    let missing_acct = http_call(
        bridge.addr,
        "GET",
        "/zedis/v1/account",
        &[("x-sso-token", "valid-sso")],
        "",
    )
    .await;
    assert_eq!(missing_acct.status, 403, "{}", missing_acct.body);
    drop(bridge);
    let _ = std::fs::remove_dir_all(&dir);

    let dir_err = scratch_dir("auth-err");
    let accounts_err = Accounts::from_inline("alice@alice-pw").expect("accounts");
    let ext_err = BridgeExtensions::new().with_auth_provider(HeaderAuthProvider {
        expected_token: "valid-sso".to_string(),
        account: "alice".to_string(),
        fail_with_io: true,
    });
    let bridge_err = spawn_bridge(&dir_err, accounts_err, Audit::off(), "", None, ext_err).await;
    let basic_alice = format!("Basic {}", B64.encode("alice:alice-pw"));
    let err_res = http_call(
        bridge_err.addr,
        "GET",
        "/v1/account",
        &[("authorization", &basic_alice)],
        "",
    )
    .await;
    assert_eq!(err_res.status, 502, "{}", err_res.body);
    drop(bridge_err);
    let _ = std::fs::remove_dir_all(&dir_err);
}

#[tokio::test]
async fn approval_hook_governs_unlock_with_allow_require_approval_and_deny() {
    init_test_env();
    let dir = scratch_dir("approval-unlock");
    let audit_path = dir.join("audit.log");
    let accounts = Accounts::from_inline("alice@alice-pw").expect("accounts");
    let hook = Arc::new(MockApprovalHook::new(ApprovalDecision::RequireApproval {
        reason: "ticket approval required".to_string(),
        reference: Some("CHG-42".to_string()),
    }));
    let bridge = spawn_bridge(
        &dir,
        accounts,
        Audit::open(&audit_path, false).expect("audit"),
        "",
        None,
        BridgeExtensions::new().with_approval_hook(hook.clone()),
    )
    .await;

    let locked_id = format!("ext-unlock-{}", Uuid::new_v4().simple());
    let mut locked_srv = server_entry(&locked_id, "prod-db", 6379);
    locked_srv.tag_color = Some("magenta".to_string());
    bridge.state.servers.put(locked_srv.clone()).await.expect("put locked");

    let auth = format!("Basic {}", B64.encode("alice:alice-pw"));
    let hdr = [("authorization", auth.as_str())];
    let path = format!("/v1/servers/{locked_id}/unlock");

    assert_eq!(
        http_call(bridge.addr, "POST", &path, &hdr, r#"{"confirm":"wrong"}"#)
            .await
            .status,
        428
    );
    assert_eq!(hook.unlock_calls.load(Ordering::SeqCst), 0);

    let req_res = http_call(bridge.addr, "POST", &path, &hdr, r#"{"confirm":"prod-db"}"#).await;
    assert_eq!(req_res.status, 428, "{}", req_res.body);
    let body: Value = serde_json::from_str(&req_res.body).expect("json");
    assert_eq!(body["reason"], "ticket approval required");
    assert_eq!(body["reference"], "CHG-42");
    assert!(!bridge.state.unlocks.active("alice", &locked_id));

    hook.set_decision(ApprovalDecision::Deny {
        reason: "outside maintenance window".to_string(),
    });
    let deny_res = http_call(bridge.addr, "POST", &path, &hdr, r#"{"confirm":"prod-db"}"#).await;
    assert_eq!(deny_res.status, 403, "{}", deny_res.body);
    let body: Value = serde_json::from_str(&deny_res.body).expect("json");
    assert_eq!(body["reason"], "outside maintenance window");
    assert!(body.get("reference").is_none());

    hook.set_decision(ApprovalDecision::Allow);
    let ok_res = http_call(bridge.addr, "POST", &path, &hdr, r#"{"confirm":"prod-db"}"#).await;
    assert_eq!(ok_res.status, 200, "{}", ok_res.body);
    assert!(bridge.state.unlocks.active("alice", &locked_id));

    let _ = bridge.state.servers.swap(locked_srv, None).await;
    drop(bridge);
    let audit_text = std::fs::read_to_string(&audit_path).unwrap_or_default();
    assert!(audit_text.contains("\"action\":\"unlock\""), "{audit_text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn approval_hook_gates_writes_admin_commands_and_pipelines_without_gating_reads() {
    init_test_env();
    let fake_redis = start_fake_resp().await;
    let dir = scratch_dir("approval-exec");
    let audit_path = dir.join("audit.log");
    let accounts = Accounts::from_inline("alice@alice-pw").expect("accounts");
    let hook = Arc::new(MockApprovalHook::new(ApprovalDecision::Deny {
        reason: "writes frozen".to_string(),
    }));
    let bridge = spawn_bridge(
        &dir,
        accounts,
        Audit::open(&audit_path, false).expect("audit"),
        "",
        None,
        BridgeExtensions::new().with_approval_hook(hook.clone()),
    )
    .await;

    let plain_id = format!("ext-plain-{}", Uuid::new_v4().simple());
    let plain_srv = server_entry(&plain_id, "dev-db", fake_redis.port);
    bridge.state.servers.put(plain_srv.clone()).await.expect("put plain");

    let auth = format!("Basic {}", B64.encode("alice:alice-pw"));
    let hdr = [("authorization", auth.as_str())];

    let read_res = http_call(
        bridge.addr,
        "POST",
        "/v1/exec",
        &hdr,
        &exec_json(&plain_id, &["GET", "k1"], None),
    )
    .await;
    assert_eq!(read_res.status, 200, "{}", read_res.body);
    assert_eq!(hook.command_calls.load(Ordering::SeqCst), 0);
    fake_redis.seen.lock().unwrap_or_else(PoisonError::into_inner).clear();

    let set_body = exec_json(&plain_id, &["SET", "k1", "v1"], None);
    let set_denied = http_call(bridge.addr, "POST", "/v1/exec", &hdr, &set_body).await;
    assert_eq!(set_denied.status, 403, "{}", set_denied.body);
    let body: Value = serde_json::from_str(&set_denied.body).expect("json");
    assert_eq!(body["reason"], "writes frozen");

    let pipe_body = json!({
        "server": plain_id,
        "db": 0,
        "commands": [pack_resp_cmd(&["GET", "k1"]), pack_resp_cmd(&["SET", "k1", "v1"])],
        "pipeline": { "offset": 0, "count": 2, "atomic": false },
    })
    .to_string();
    assert_eq!(
        http_call(bridge.addr, "POST", "/v1/exec", &hdr, &pipe_body)
            .await
            .status,
        403
    );

    hook.set_decision(ApprovalDecision::RequireApproval {
        reason: "change ticket missing".to_string(),
        reference: None,
    });
    let cfg_body = exec_json(&plain_id, &["CONFIG", "SET", "requirepass", "top-secret"], Some("yes"));
    let cfg_req = http_call(bridge.addr, "POST", "/v1/exec", &hdr, &cfg_body).await;
    assert_eq!(cfg_req.status, 428, "{}", cfg_req.body);
    let body: Value = serde_json::from_str(&cfg_req.body).expect("json");
    assert_eq!(body["reason"], "change ticket missing");
    assert!(body.get("reference").is_none());
    let ctx = hook
        .last_command
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .expect("captured ctx");
    assert_eq!(ctx.command, "CONFIG");
    assert!(ctx.is_admin);
    assert_eq!(ctx.args, vec!["SET", "requirepass", "***"]);
    assert!(
        fake_redis
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    );

    hook.set_decision(ApprovalDecision::Allow);
    assert_eq!(
        http_call(bridge.addr, "POST", "/v1/exec", &hdr, &set_body).await.status,
        200
    );
    {
        let seen = fake_redis.seen.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0], vec!["SET", "k1", "v1"]);
    }

    let _ = bridge.state.servers.swap(plain_srv, None).await;
    drop(bridge);
    let audit_text = std::fs::read_to_string(&audit_path).unwrap_or_default();
    assert!(audit_text.contains("\"outcome\":\"denied\""), "{audit_text}");
    assert!(audit_text.contains("\"outcome\":\"confirm_required\""), "{audit_text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn approval_hook_gates_sentinel_kill_script_monitor_and_fails_closed() {
    init_test_env();
    let fake_redis = start_fake_resp().await;
    let dir = scratch_dir("approval-ops");
    let accounts = Accounts::from_inline("alice@alice-pw").expect("accounts");
    let hook = Arc::new(MockApprovalHook::new(ApprovalDecision::RequireApproval {
        reason: "ops ticket needed".to_string(),
        reference: Some("OPS-9".to_string()),
    }));
    let bridge = spawn_bridge(
        &dir,
        accounts,
        Audit::off(),
        "",
        None,
        BridgeExtensions::new().with_approval_hook(hook.clone()),
    )
    .await;

    let tag = Uuid::new_v4().simple().to_string();
    let plain_id = format!("ext-ops-plain-{tag}");
    let sentinel_id = format!("ext-ops-snt-{tag}");
    let plain_srv = server_entry(&plain_id, "dev-db", fake_redis.port);
    let mut sentinel_srv = server_entry(&sentinel_id, "sentinel-db", fake_redis.port);
    sentinel_srv.server_type = Some(SERVER_TYPE_SENTINEL);
    sentinel_srv.master_name = Some("mymaster".to_string());
    bridge.state.servers.put(plain_srv.clone()).await.expect("put plain");
    bridge
        .state
        .servers
        .put(sentinel_srv.clone())
        .await
        .expect("put sentinel");

    let auth = format!("Basic {}", B64.encode("alice:alice-pw"));
    let hdr = [("authorization", auth.as_str())];

    let sent_res = http_call(
        bridge.addr,
        "POST",
        &format!("/v1/servers/{sentinel_id}/sentinel/failover"),
        &hdr,
        r#"{"master_name":"mymaster"}"#,
    )
    .await;
    assert_eq!(sent_res.status, 428, "{}", sent_res.body);

    let kill_res = http_call(
        bridge.addr,
        "POST",
        &format!("/v1/servers/{plain_id}/kill-script"),
        &hdr,
        r#"{"target":"script"}"#,
    )
    .await;
    assert_eq!(kill_res.status, 428, "{}", kill_res.body);

    let monitor_res = http_call(
        bridge.addr,
        "POST",
        "/v1/watch",
        &hdr,
        &json!({ "server": plain_id, "db": 0, "kind": "monitor", "channels": [] }).to_string(),
    )
    .await;
    assert_eq!(monitor_res.status, 428, "{}", monitor_res.body);

    hook.fail.store(true, Ordering::SeqCst);
    let set_body = exec_json(&plain_id, &["SET", "k1", "v1"], None);
    assert_eq!(
        http_call(bridge.addr, "POST", "/v1/exec", &hdr, &set_body).await.status,
        502
    );
    assert!(
        fake_redis
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    );

    let _ = bridge.state.servers.swap(plain_srv, None).await;
    let _ = bridge.state.servers.swap(sentinel_srv, None).await;
    drop(bridge);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn policy_source_dynamically_toggles_force_audit_writes() {
    init_test_env();
    let fake_redis = start_fake_resp().await;
    let auth = format!("Basic {}", B64.encode("alice:alice-pw"));
    let hdr = [("authorization", auth.as_str())];

    // Startup --audit-writes OFF, overridden to Some(true).
    let dir1 = scratch_dir("policy-audit-on");
    let audit1 = dir1.join("audit.log");
    let policy1 = Arc::new(DynamicPolicy::new(BridgePolicy::default()));
    let bridge1 = spawn_bridge(
        &dir1,
        Accounts::from_inline("alice@alice-pw").expect("accounts"),
        Audit::open(&audit1, false).expect("audit"),
        "",
        None,
        BridgeExtensions::new().with_policy_source(policy1.clone()),
    )
    .await;
    let srv1_id = format!("ext-aw1-{}", Uuid::new_v4().simple());
    let srv1 = server_entry(&srv1_id, "dev", fake_redis.port);
    bridge1.state.servers.put(srv1.clone()).await.expect("put srv1");

    let set1 = exec_json(&srv1_id, &["SET", "k_off", "1"], None);
    assert_eq!(
        http_call(bridge1.addr, "POST", "/v1/exec", &hdr, &set1).await.status,
        200
    );
    assert!(!std::fs::read_to_string(&audit1).unwrap_or_default().contains("SET"));

    policy1.update(|p| p.force_audit_writes = Some(true));
    assert_eq!(
        http_call(bridge1.addr, "POST", "/v1/exec", &hdr, &set1).await.status,
        200
    );
    assert!(
        std::fs::read_to_string(&audit1)
            .unwrap_or_default()
            .contains("\"command\":\"SET\"")
    );

    let _ = bridge1.state.servers.swap(srv1, None).await;
    drop(bridge1);
    let _ = std::fs::remove_dir_all(&dir1);

    // Startup --audit-writes ON, dynamically suppressed via Some(false).
    let dir2 = scratch_dir("policy-audit-off");
    let audit2 = dir2.join("audit.log");
    let policy2 = Arc::new(DynamicPolicy::new(BridgePolicy {
        force_audit_writes: Some(false),
        ..BridgePolicy::default()
    }));
    let bridge2 = spawn_bridge(
        &dir2,
        Accounts::from_inline("alice@alice-pw").expect("accounts"),
        Audit::open(&audit2, true).expect("audit"),
        "",
        None,
        BridgeExtensions::new().with_policy_source(policy2.clone()),
    )
    .await;
    let srv2_id = format!("ext-aw2-{}", Uuid::new_v4().simple());
    let srv2 = server_entry(&srv2_id, "sup", fake_redis.port);
    bridge2.state.servers.put(srv2.clone()).await.expect("put srv2");

    let set2 = exec_json(&srv2_id, &["SET", "ksup", "1"], None);
    assert_eq!(
        http_call(bridge2.addr, "POST", "/v1/exec", &hdr, &set2).await.status,
        200
    );
    assert_eq!(
        http_call(
            bridge2.addr,
            "POST",
            &format!("/v1/servers/{srv2_id}/trash"),
            &hdr,
            &json!({ "key": "ksup", "db": 0, "pttl_ms": 0, "payload": B64.encode(b"v") }).to_string(),
        )
        .await
        .status,
        200
    );
    let log_sup = std::fs::read_to_string(&audit2).unwrap_or_default();
    assert!(!log_sup.contains("\"command\":\"SET\""), "{log_sup}");
    assert!(!log_sup.contains("\"event\":\"trash_put\""), "{log_sup}");

    policy2.update(|p| p.force_audit_writes = None);
    assert_eq!(
        http_call(bridge2.addr, "POST", "/v1/exec", &hdr, &set2).await.status,
        200
    );
    assert!(
        std::fs::read_to_string(&audit2)
            .unwrap_or_default()
            .contains("\"command\":\"SET\"")
    );

    let _ = bridge2.state.servers.swap(srv2, None).await;
    drop(bridge2);
    let _ = std::fs::remove_dir_all(&dir2);
}

#[tokio::test]
async fn policy_source_dynamically_caps_and_invalidates_unlock_windows() {
    init_test_env();
    let dir = scratch_dir("policy-unlock");
    let policy = Arc::new(DynamicPolicy::new(BridgePolicy {
        max_unlock_window: Some(Duration::from_secs(WRITE_UNLOCK_SECS + 600)),
        ..BridgePolicy::default()
    }));
    let bridge = spawn_bridge(
        &dir,
        Accounts::from_inline("alice@alice-pw").expect("accounts"),
        Audit::off(),
        "",
        None,
        BridgeExtensions::new().with_policy_source(policy.clone()),
    )
    .await;

    let prod_id = format!("ext-cap-{}", Uuid::new_v4().simple());
    let mut prod_srv = server_entry(&prod_id, "prod", 6379);
    prod_srv.tag_color = Some("red".to_string());
    bridge.state.servers.put(prod_srv.clone()).await.expect("put prod");

    let auth = format!("Basic {}", B64.encode("alice:alice-pw"));
    let hdr = [("authorization", auth.as_str())];
    let unlock_path = format!("/v1/servers/{prod_id}/unlock");

    let uncapped = http_call(bridge.addr, "POST", &unlock_path, &hdr, r#"{"confirm":"prod"}"#).await;
    assert_eq!(uncapped.status, 200, "{}", uncapped.body);
    let uncapped_json: Value = serde_json::from_str(&uncapped.body).expect("json");
    assert_eq!(uncapped_json["seconds"], WRITE_UNLOCK_SECS);

    policy.update(|p| p.max_unlock_window = Some(Duration::from_secs(45)));
    let capped = http_call(bridge.addr, "POST", &unlock_path, &hdr, r#"{"confirm":"prod"}"#).await;
    assert_eq!(capped.status, 200, "{}", capped.body);
    let capped_json: Value = serde_json::from_str(&capped.body).expect("json");
    assert_eq!(capped_json["seconds"], 45);

    tokio::time::sleep(Duration::from_millis(20)).await;
    policy.update(|p| p.max_unlock_window = Some(Duration::from_millis(1)));
    let expired_res = http_call(
        bridge.addr,
        "POST",
        "/v1/exec",
        &hdr,
        &exec_json(&prod_id, &["SET", "pk", "1"], None),
    )
    .await;
    assert_eq!(expired_res.status, 428, "{}", expired_res.body);

    policy.update(|p| p.max_unlock_window = Some(Duration::ZERO));
    let zero_unlock = http_call(bridge.addr, "POST", &unlock_path, &hdr, r#"{"confirm":"prod"}"#).await;
    assert_eq!(zero_unlock.status, 403, "{}", zero_unlock.body);

    let _ = bridge.state.servers.swap(prod_srv, None).await;
    drop(bridge);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn policy_source_dynamically_enforces_global_read_only() {
    init_test_env();
    let fake_redis = start_fake_resp().await;
    let dir = scratch_dir("policy-global-ro");
    let accounts = Accounts::from_toml("[[users]]\nname = \"alice\"\npassword = \"alice-pw\"\n").expect("accounts");
    let policy = Arc::new(DynamicPolicy::new(BridgePolicy {
        global_read_only: true,
        mcp_enabled: true,
        ..BridgePolicy::default()
    }));
    let bridge = spawn_bridge(
        &dir,
        accounts,
        Audit::off(),
        "",
        None,
        BridgeExtensions::new().with_policy_source(policy.clone()),
    )
    .await;

    let tag = Uuid::new_v4().simple().to_string();
    let prod_id = format!("ext-gro-prod-{tag}");
    let dev_id = format!("ext-gro-dev-{tag}");
    let mut prod_srv = server_entry(&prod_id, "prod", fake_redis.port);
    prod_srv.tag_color = Some("red".to_string());
    let dev_srv = server_entry(&dev_id, "dev", fake_redis.port);
    bridge.state.servers.put(prod_srv.clone()).await.expect("put prod");
    bridge.state.servers.put(dev_srv.clone()).await.expect("put dev");

    let auth = format!("Basic {}", B64.encode("alice:alice-pw"));
    let hdr = [("authorization", auth.as_str())];

    let list_json: Value =
        serde_json::from_str(&http_call(bridge.addr, "GET", "/v1/servers", &hdr, "").await.body).expect("json");
    let prod_entry = list_json
        .as_array()
        .expect("array")
        .iter()
        .find(|entry| entry["id"] == prod_id)
        .expect("prod entry");
    assert_eq!(prod_entry["account_read_only"], true);

    let page_data_json: Value =
        serde_json::from_str(&http_call(bridge.addr, "GET", "/v1/page-data", &hdr, "").await.body).expect("json");
    assert_eq!(page_data_json["read_only"], true);

    let get_dev = exec_json(&dev_id, &["GET", "k"], None);
    let set_dev = exec_json(&dev_id, &["SET", "k", "v"], None);
    assert_eq!(
        http_call(bridge.addr, "POST", "/v1/exec", &hdr, &get_dev).await.status,
        200
    );
    assert_eq!(
        http_call(bridge.addr, "POST", "/v1/exec", &hdr, &set_dev).await.status,
        403
    );
    assert_eq!(
        http_call(
            bridge.addr,
            "POST",
            &format!("/v1/servers/{prod_id}/unlock"),
            &hdr,
            r#"{"confirm":"prod"}"#,
        )
        .await
        .status,
        403
    );
    assert_eq!(
        http_call(
            bridge.addr,
            "POST",
            &format!("/v1/servers/{dev_id}/kill-script"),
            &hdr,
            r#"{"target":"script"}"#,
        )
        .await
        .status,
        403
    );
    assert_eq!(
        http_call(bridge.addr, "DELETE", &format!("/v1/servers/{dev_id}"), &hdr, "")
            .await
            .status,
        403
    );

    policy.update(|p| p.global_read_only = false);
    assert_eq!(
        http_call(bridge.addr, "POST", "/v1/exec", &hdr, &set_dev).await.status,
        200
    );

    let _ = bridge.state.servers.swap(prod_srv, None).await;
    let _ = bridge.state.servers.swap(dev_srv, None).await;
    drop(bridge);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn policy_source_dynamically_toggles_mcp_enabled() {
    init_test_env();
    let dir = scratch_dir("policy-mcp-enabled");
    let (mcp_token, mcp_sha256) = new_mcp_token();
    let accounts = Accounts::from_toml(&format!(
        "[[users]]\nname = \"ai\"\nread_only = true\n\
         tokens = [{{ name = \"claude\", sha256 = \"{mcp_sha256}\" }}]\n"
    ))
    .expect("accounts");
    let policy = Arc::new(DynamicPolicy::new(BridgePolicy {
        mcp_enabled: true,
        ..BridgePolicy::default()
    }));
    let bridge = spawn_bridge(
        &dir,
        accounts,
        Audit::off(),
        "",
        None,
        BridgeExtensions::new().with_policy_source(policy.clone()),
    )
    .await;

    let mcp_bearer = format!("Bearer {mcp_token}");
    let mcp_req = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    assert_eq!(
        http_call(
            bridge.addr,
            "POST",
            "/v1/mcp",
            &[("authorization", &mcp_bearer)],
            mcp_req
        )
        .await
        .status,
        200
    );
    policy.update(|p| p.mcp_enabled = false);
    assert_eq!(
        http_call(
            bridge.addr,
            "POST",
            "/v1/mcp",
            &[("authorization", &mcp_bearer)],
            mcp_req
        )
        .await
        .status,
        403
    );
    assert_eq!(
        http_call(bridge.addr, "POST", "/v1/mcp", &[], mcp_req).await.status,
        401
    );
    policy.update(|p| p.mcp_enabled = true);
    assert_eq!(
        http_call(
            bridge.addr,
            "POST",
            "/v1/mcp",
            &[("authorization", &mcp_bearer)],
            mcp_req
        )
        .await
        .status,
        200
    );

    drop(bridge);
    let _ = std::fs::remove_dir_all(&dir);
}
