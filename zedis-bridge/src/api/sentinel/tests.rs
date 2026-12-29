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
use crate::api::mcp_auth_tests::state as test_state;
use std::sync::{Arc, Mutex, Once};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use zedis_connection::{
    SERVER_TYPE_SENTINEL, ScriptedRespCarrier, disable_keychain, install_crypto_provider, register_test_server,
    resp_array, resp_bulk,
};
use zedis_core::fs::override_config_dir;

fn isolate_bridge_test_env() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let dir = std::env::temp_dir().join(format!("zedis-bridge-sentinel-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        override_config_dir(dir);
        install_crypto_provider();
        disable_keychain();
    });
}

struct FakeSentinel {
    port: u16,
    seen: Arc<Mutex<Vec<Vec<String>>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeSentinel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn bulk_map(pairs: &[(&str, &str)]) -> Vec<u8> {
    let mut chunks = Vec::with_capacity(pairs.len() * 2);
    for (k, v) in pairs {
        chunks.push(resp_bulk(k.as_bytes()));
        chunks.push(resp_bulk(v.as_bytes()));
    }
    let refs: Vec<&[u8]> = chunks.iter().map(Vec::as_slice).collect();
    resp_array(&refs)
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

fn sentinel_reply_frame(args: &[String]) -> Vec<u8> {
    let cmd_name = args.first().map(|s| s.to_ascii_uppercase()).unwrap_or_default();
    let sub = args.get(1).map(|s| s.to_ascii_uppercase()).unwrap_or_default();
    match (cmd_name.as_str(), sub.as_str()) {
        ("AUTH", _) | ("CLIENT", _) => b"+OK\r\n".to_vec(),
        ("PING", _) => b"+PONG\r\n".to_vec(),
        ("SENTINEL", "MASTERS") => {
            let master = bulk_map(&[
                ("name", "mymaster"),
                ("ip", "127.0.0.1"),
                ("port", "6379"),
                ("flags", "master"),
                ("quorum", "2"),
                ("num-slaves", "1"),
                ("num-other-sentinels", "0"),
                ("down-after-milliseconds", "5000"),
                ("failover-timeout", "180000"),
                ("parallel-syncs", "1"),
            ]);
            resp_array(&[master.as_slice()])
        }
        ("SENTINEL", "REPLICAS") => {
            let replica = bulk_map(&[
                ("ip", "127.0.0.1"),
                ("port", "6380"),
                ("flags", "slave"),
                ("master-link-status", "up"),
                ("slave-priority", "100"),
                ("slave-repl-offset", "4096"),
            ]);
            resp_array(&[replica.as_slice()])
        }
        ("SENTINEL", "SENTINELS") => b"*0\r\n".to_vec(),
        ("SENTINEL", "CKQUORUM") => {
            b"+OK 1 usable Sentinels. Quorum and failover authorization can be reached\r\n".to_vec()
        }
        ("SENTINEL", "FAILOVER" | "MONITOR" | "SET" | "REMOVE" | "RESET" | "FLUSHCONFIG") => b"+OK\r\n".to_vec(),
        _ => b"-ERR unsupported test command\r\n".to_vec(),
    }
}

async fn start_fake_sentinel() -> FakeSentinel {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind fake sentinel");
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
                        if args.first().is_some_and(|c| c.eq_ignore_ascii_case("SENTINEL")) {
                            captured.lock().expect("lock").push(args.clone());
                        }
                        let frame = sentinel_reply_frame(&args);
                        if socket.write_all(&frame).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    FakeSentinel { port, seen, task }
}

struct HttpAnswer {
    status: u16,
    body: String,
}

async fn call_http(addr: SocketAddr, method: &str, path: &str, basic_user_pw: Option<&str>, body: &str) -> HttpAnswer {
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect bridge");
    let auth_header = match basic_user_pw {
        Some(creds) => format!("authorization: Basic {}\r\n", B64.encode(creds)),
        None => String::new(),
    };
    let req = format!(
        "{method} {path} HTTP/1.1\r\nhost: bridge\r\ncontent-type: application/json\r\n\
         {auth_header}content-length: {}\r\nconnection: close\r\n\r\n{body}",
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
    let body = String::from_utf8_lossy(&raw[split + 4..]).into_owned();
    HttpAnswer { status, body }
}

#[tokio::test]
async fn auth_visibility_and_read_only_rbac_hold_across_sentinel_routes() {
    isolate_bridge_test_env();
    let sentinel = start_fake_sentinel().await;

    let shared_guard = register_test_server(
        RedisServer {
            name: "shared-sentinel".to_string(),
            host: "127.0.0.1".to_string(),
            port: sentinel.port,
            server_type: Some(SERVER_TYPE_SENTINEL),
            master_name: Some("mymaster".to_string()),
            owner: None,
            ..Default::default()
        },
        ScriptedRespCarrier::standalone("7.2.4"),
    );
    let private_guard = register_test_server(
        RedisServer {
            name: "alice-private".to_string(),
            host: "127.0.0.1".to_string(),
            port: sentinel.port,
            server_type: Some(SERVER_TYPE_SENTINEL),
            owner: Some("alice".to_string()),
            ..Default::default()
        },
        ScriptedRespCarrier::standalone("7.2.4"),
    );

    let audit_path = std::env::temp_dir().join(format!("zedis-sentinel-rbac-{}.jsonl", Uuid::new_v4().simple()));
    let mut state = test_state(
        "[[users]]\nname = \"alice\"\npassword = \"alice-pw\"\n\
         [[users]]\nname = \"viewer\"\npassword = \"viewer-pw\"\nread_only = true\n\
         [[users]]\nname = \"scoped\"\npassword = \"scoped-pw\"\nservers = [\"shared-*:ro\"]\n",
    );
    state.audit = Audit::open(&audit_path, false).expect("open audit");

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind bridge");
    let addr = listener.local_addr().expect("bridge addr");
    let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
    let bridge = tokio::spawn(async move { axum::serve(listener, app).await });

    let shared_id = shared_guard.server_id();
    let private_id = private_guard.server_id();

    // Unauthenticated callers get 401 on reads and writes.
    assert_eq!(
        call_http(
            addr,
            "GET",
            &format!("/v1/servers/{shared_id}/sentinel/masters"),
            None,
            ""
        )
        .await
        .status,
        401
    );
    assert_eq!(
        call_http(
            addr,
            "POST",
            &format!("/v1/servers/{shared_id}/sentinel/failover"),
            None,
            r#"{"master_name":"mymaster"}"#
        )
        .await
        .status,
        401
    );

    // Another account cannot see or mutate Alice's private Sentinel entry (404).
    for (method, suffix, body) in [
        ("GET", "masters", ""),
        ("POST", "failover", r#"{"master_name":"mymaster"}"#),
    ] {
        let ans = call_http(
            addr,
            method,
            &format!("/v1/servers/{private_id}/sentinel/{suffix}"),
            Some("scoped:scoped-pw"),
            body,
        )
        .await;
        assert_eq!(ans.status, 404, "{suffix}: {}", ans.body);
    }

    // Read-only accounts (and `:ro` server-rule accounts) can run every Sentinel read.
    for creds in ["viewer:viewer-pw", "scoped:scoped-pw"] {
        let info = call_http(
            addr,
            "GET",
            &format!("/v1/servers/{shared_id}/sentinel/info"),
            Some(creds),
            "",
        )
        .await;
        assert_eq!(info.status, 200, "{}", info.body);
        let parsed: SentinelInfoWireResponse = serde_json::from_str(&info.body).expect("info json");
        assert_eq!(parsed.chosen_master.as_deref(), Some("mymaster"));
        assert_eq!(parsed.masters.len(), 1);
        assert_eq!(parsed.replicas.len(), 1);

        for (method, suffix, body) in [
            ("GET", "masters", ""),
            ("POST", "replicas", r#"{"master_name":"mymaster"}"#),
            ("POST", "sentinels", r#"{"master_name":"mymaster"}"#),
            ("POST", "ckquorum", r#"{"master_name":"mymaster"}"#),
        ] {
            let ans = call_http(
                addr,
                method,
                &format!("/v1/servers/{shared_id}/sentinel/{suffix}"),
                Some(creds),
                body,
            )
            .await;
            assert_eq!(ans.status, 200, "{creds} {suffix}: {}", ans.body);
        }

        // Every Sentinel write is refused with 403, even when `confirm` is supplied.
        for (suffix, body) in [
            ("failover", r#"{"master_name":"mymaster","confirm":"shared-sentinel"}"#),
            (
                "monitor",
                r#"{"master_name":"m2","ip":"127.0.0.1","port":6381,"quorum":2,"confirm":"shared-sentinel"}"#,
            ),
            (
                "set",
                r#"{"master_name":"mymaster","options":[["quorum","3"]],"confirm":"shared-sentinel"}"#,
            ),
            ("remove", r#"{"master_name":"mymaster","confirm":"shared-sentinel"}"#),
            ("reset", r#"{"pattern":"*","confirm":"shared-sentinel"}"#),
            ("flushconfig", r#"{"confirm":"shared-sentinel"}"#),
        ] {
            let ans = call_http(
                addr,
                "POST",
                &format!("/v1/servers/{shared_id}/sentinel/{suffix}"),
                Some(creds),
                body,
            )
            .await;
            assert_eq!(ans.status, 403, "{creds} {suffix}: {}", ans.body);
        }
    }

    bridge.abort();
    let audit_text = std::fs::read_to_string(&audit_path).expect("read audit log");
    let _ = std::fs::remove_file(&audit_path);
    let refused_count = audit_text
        .lines()
        .filter(|l| l.contains("\"event\":\"refused\""))
        .count();
    assert_eq!(
        refused_count, 12,
        "all 12 read-only write attempts audited: {audit_text}"
    );
}

#[tokio::test]
async fn prod_write_lock_and_audit_redaction_govern_sentinel_mutations() {
    isolate_bridge_test_env();
    let sentinel = start_fake_sentinel().await;

    let prod_guard = register_test_server(
        RedisServer {
            name: "prod-sentinel".to_string(),
            host: "127.0.0.1".to_string(),
            port: sentinel.port,
            server_type: Some(SERVER_TYPE_SENTINEL),
            tag_color: Some("red".to_string()),
            sentinel_password: Some("sentinel-own-secret".to_string()),
            owner: Some("alice".to_string()),
            ..Default::default()
        },
        ScriptedRespCarrier::standalone("7.2.4"),
    );

    let audit_path = std::env::temp_dir().join(format!("zedis-sentinel-prod-{}.jsonl", Uuid::new_v4().simple()));
    let mut state = test_state("[[users]]\nname = \"alice\"\npassword = \"alice-pw\"\n");
    state.audit = Audit::open(&audit_path, false).expect("open audit");
    let unlocks = state.unlocks.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind bridge");
    let addr = listener.local_addr().expect("bridge addr");
    let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
    let bridge = tokio::spawn(async move { axum::serve(listener, app).await });

    let prod_id = prod_guard.server_id();

    // Outside the write window on Prod: missing confirm or click-only confirm ("yes") is refused with 428 type_name.
    for body in [
        r#"{"master_name":"mymaster"}"#,
        r#"{"master_name":"mymaster","confirm":"yes"}"#,
    ] {
        let ans = call_http(
            addr,
            "POST",
            &format!("/v1/servers/{prod_id}/sentinel/failover"),
            Some("alice:alice-pw"),
            body,
        )
        .await;
        assert_eq!(ans.status, 428, "{}", ans.body);
        let err: ErrorWireBody = serde_json::from_str(&ans.body).expect("error body");
        assert_eq!(err.kind.as_deref(), Some("danger.write_locked"));
        assert_eq!(err.strictness.as_deref(), Some("type_name"));
    }
    assert!(
        sentinel.seen.lock().expect("lock").is_empty(),
        "refused Prod write must not dial Sentinel"
    );

    // Typing the Prod server's name answers the lock for that single command.
    let confirmed = call_http(
        addr,
        "POST",
        &format!("/v1/servers/{prod_id}/sentinel/failover"),
        Some("alice:alice-pw"),
        r#"{"master_name":"mymaster","confirm":"prod-sentinel"}"#,
    )
    .await;
    assert_eq!(confirmed.status, 200, "{}", confirmed.body);

    // Disallowed SENTINEL SET option (such as notification-script) is rejected before dialing.
    unlocks.unlock("alice", prod_id);
    let bad_opt = call_http(
        addr,
        "POST",
        &format!("/v1/servers/{prod_id}/sentinel/set"),
        Some("alice:alice-pw"),
        r#"{"master_name":"mymaster","options":[["notification-script","/bin/sh"]]}"#,
    )
    .await;
    assert_eq!(bad_opt.status, 400, "{}", bad_opt.body);

    // Inside the open write window: SENTINEL SET succeeds without per-request confirm,
    // and `auth-pass` is redacted in the audit log.
    let set_ans = call_http(
        addr,
        "POST",
        &format!("/v1/servers/{prod_id}/sentinel/set"),
        Some("alice:alice-pw"),
        r#"{"master_name":"mymaster","options":[["quorum","3"],["auth-pass","never-log-this-pw"]]}"#,
    )
    .await;
    assert_eq!(set_ans.status, 200, "{}", set_ans.body);
    assert!(!set_ans.body.contains("never-log-this-pw"));
    assert!(!set_ans.body.contains("sentinel-own-secret"));

    bridge.abort();
    let audit_text = std::fs::read_to_string(&audit_path).expect("read audit log");
    let _ = std::fs::remove_file(&audit_path);
    assert!(
        !audit_text.contains("never-log-this-pw"),
        "auth-pass leaked into audit log: {audit_text}"
    );
    assert!(
        !audit_text.contains("sentinel-own-secret"),
        "sentinel_password leaked into audit log: {audit_text}"
    );
    assert!(
        audit_text.contains("\"outcome\":\"confirm_required\""),
        "428 refusal audited: {audit_text}"
    );
    assert!(
        audit_text.contains("\"outcome\":\"confirmed\"") && audit_text.contains("\"confirm\":\"type_name\""),
        "confirmed Prod failover audited: {audit_text}"
    );
    assert!(
        audit_text.contains("\"auth-pass\",\"***\""),
        "SET auth-pass masked in audit args: {audit_text}"
    );
}
