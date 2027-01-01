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

//! Verifies that a downstream consumer of the `zedis_bridge` library crate can
//! import every public extension seam and launch via `serve_with_extensions`.

use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;
use zedis_bridge::{
    ApprovalContext, ApprovalDecision, ApprovalHook, AuthProvider, BridgeExtensions, BridgePolicy, BridgeServerConfig,
    CommandApprovalContext, ExtensionContext, ExternalAuth, ExternalAuthOutcome, PolicySource, Role, StoreFuture,
    run_cli, serve_with_extensions,
};

struct ExternalDummyAuth;

impl AuthProvider for ExternalDummyAuth {
    fn authenticate(&self, _headers: &HeaderMap, _peer: SocketAddr) -> StoreFuture<ExternalAuthOutcome> {
        let _auth = ExternalAuth::new("ext-user").with_method("oidc");
        Box::pin(async { Ok(ExternalAuthOutcome::Pass) })
    }

    fn extra_routes(&self, base_path: &str, ctx: &ExtensionContext) -> Option<Router> {
        let role_name = Role::ReadOnly.as_str().to_string();
        let base = ctx.base_path.clone();
        Some(Router::new().route(
            &format!("{base_path}/v1/ext/ping"),
            get(move || async move { format!("pong:{base}:{role_name}") }),
        ))
    }
}

struct ExternalDummyApproval;

impl ApprovalHook for ExternalDummyApproval {
    fn before_unlock(&self, _ctx: &ApprovalContext) -> StoreFuture<ApprovalDecision> {
        Box::pin(async { Ok(ApprovalDecision::Allow) })
    }

    fn before_command(&self, _ctx: &CommandApprovalContext) -> StoreFuture<ApprovalDecision> {
        Box::pin(async { Ok(ApprovalDecision::Allow) })
    }
}

struct ExternalDummyPolicy;

impl PolicySource for ExternalDummyPolicy {
    fn policy(&self) -> BridgePolicy {
        BridgePolicy {
            max_unlock_window: Some(Duration::from_secs(60)),
            ..BridgePolicy::default()
        }
    }
}

#[tokio::test]
async fn downstream_binary_can_boot_serve_with_extensions_and_mounted_routes() {
    fn assert_async_cli<F: std::future::Future<Output = Result<(), Box<dyn std::error::Error>>>>(_: fn() -> F) {}
    assert_async_cli(run_cli);

    let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("bind free port");
    let addr = probe.local_addr().expect("addr");
    drop(probe);

    let data_dir = std::env::temp_dir().join(format!("zedis-bridge-lib-it-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&data_dir).expect("scratch data dir");

    let config = BridgeServerConfig {
        listen: addr.to_string(),
        base_path: "/zedis".to_string(),
        secure_cookie: false,
        data_dir: Some(data_dir.clone()),
        ..BridgeServerConfig::default()
    };
    let extensions = BridgeExtensions::new()
        .with_auth_provider(ExternalDummyAuth)
        .with_approval_hook(ExternalDummyApproval)
        .with_policy_source(ExternalDummyPolicy);

    let server = tokio::spawn(async move {
        let _ = serve_with_extensions(config, extensions).await;
    });

    // Wait briefly for listener bind.
    let mut stream = loop {
        match tokio::net::TcpStream::connect(addr).await {
            Ok(s) => break s,
            Err(_) => tokio::time::sleep(Duration::from_millis(15)).await,
        }
    };
    stream
        .write_all(b"GET /zedis/v1/ext/ping HTTP/1.1\r\nhost: bridge\r\nconnection: close\r\n\r\n")
        .await
        .expect("write");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read");
    let text = String::from_utf8_lossy(&raw);
    assert!(text.starts_with("HTTP/1.1 200 "), "{text}");
    assert!(text.ends_with("pong:/zedis:read_only"), "{text}");

    let mut health = tokio::net::TcpStream::connect(addr).await.expect("connect health");
    health
        .write_all(b"GET /zedis/v1/health HTTP/1.1\r\nhost: bridge\r\nconnection: close\r\n\r\n")
        .await
        .expect("write health");
    let mut hraw = Vec::new();
    health.read_to_end(&mut hraw).await.expect("read health");
    let htext = String::from_utf8_lossy(&hraw);
    assert!(htext.contains(&StatusCode::OK.as_u16().to_string()), "{htext}");

    server.abort();
    let _ = std::fs::remove_dir_all(&data_dir);
}
