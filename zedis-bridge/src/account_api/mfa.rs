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

//! TOTP two-factor authentication routes: self-service setup, enable, disable,
//! and administrator reset for locked-out accounts.

use super::{authorize_admin, not_throttled, password_is, refuse_locked};
use crate::accounts::AccountError;
use crate::api::{ApiError, ApiResult, AppState, authorize};
use crate::audit::{Event, Origin};
use crate::auth::{self, attempt_key};
use axum::{
    Json,
    extract::{ConnectInfo, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use std::net::SocketAddr;
use zedis_connection::BridgeMfaSetup;
use zedis_connection::bridge_wire::{MfaCodeWireRequest, MfaDisableWireRequest, MfaEnableWireResponse};

/// Begin authenticator enrollment: generate and store a pending sealed secret.
pub(super) async fn setup_mfa(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Json<BridgeMfaSetup>> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    refuse_locked(&state, &account, &origin, "mfa_setup")?;
    let setup = state.accounts.setup_mfa(&account).await?;
    Ok(Json(setup))
}

/// Confirm authenticator enrollment with a valid 6-digit code and return
/// 8 single-use recovery codes once.
pub(super) async fn enable_mfa(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<MfaCodeWireRequest>,
) -> ApiResult<Json<MfaEnableWireResponse>> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    refuse_locked(&state, &account, &origin, "mfa_enable")?;
    let attempt = attempt_key(origin.peer_ip, &account);
    not_throttled(&state, &attempt)?;
    match state.accounts.enable_mfa(&account, &req.code).await {
        Ok(recovery_codes) => {
            state.throttle.succeeded(&attempt);
            state.audit.record(&account, &origin, Event::MfaEnabled);
            Ok(Json(MfaEnableWireResponse { recovery_codes }))
        }
        Err(AccountError::MfaCodeInvalid) => {
            state.throttle.failed(&attempt);
            Err(AccountError::MfaCodeInvalid.into())
        }
        Err(err) => Err(err.into()),
    }
}

/// Disable MFA after verifying password (when password-authenticated) plus a
/// valid TOTP or single-use recovery code.
pub(super) async fn disable_mfa(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<MfaDisableWireRequest>,
) -> ApiResult<Response> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    refuse_locked(&state, &account, &origin, "mfa_disable")?;
    let attempt = attempt_key(origin.peer_ip, &account);
    not_throttled(&state, &attempt)?;

    let has_password = state.accounts.view(&account).is_some_and(|v| v.has_password);
    if has_password && !password_is(&state, &account, &req.password).await {
        state.throttle.failed(&attempt);
        return Err(ApiError::Forbidden("the current password is not right".to_string()));
    }

    let cookie = headers.get("cookie").and_then(|v| v.to_str().ok());
    let session_remember = auth::cookie_value(cookie)
        .and_then(|id| state.logins.idle_timeout_of(id))
        .map(|idle| idle == auth::idle_timeout(true));

    match state.accounts.disable_mfa(&account, &req.code).await {
        Ok(()) => {}
        Err(AccountError::MfaCodeInvalid) => {
            state.throttle.failed(&attempt);
            return Err(AccountError::MfaCodeInvalid.into());
        }
        Err(err) => return Err(err.into()),
    }

    state.throttle.succeeded(&attempt);
    state.audit.record(&account, &origin, Event::MfaDisabled);

    if let Some(remember) = session_remember
        && let Some(id) = state.logins.open_saved(&account, &state.accounts, remember).await
    {
        return Ok((
            [("set-cookie", state.cookie.set(&id, auth::idle_timeout(remember)))],
            Json(serde_json::json!({ "status": "ok", "account": account })),
        )
            .into_response());
    }
    Ok(Json(serde_json::json!({ "status": "ok", "account": account })).into_response())
}

/// Administrator reset of a locked-out account's MFA state.
pub(super) async fn admin_reset_mfa(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> ApiResult<StatusCode> {
    let mut origin = Origin::new(peer, &headers);
    let admin = authorize_admin(&state, &headers, &mut origin, "mfa_reset").await?;
    state.accounts.admin_reset_mfa(&name).await?;
    state.audit.record(&admin, &origin, Event::MfaReset { target: name });
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_api::own::own_account;
    use crate::accounts::{AccountRecord, Accounts, Role, Signup, hash_password};
    use crate::api::sign_in::{LoginRequest, login};
    use crate::audit::Audit;
    use crate::extensions::BridgeExtensions;
    use crate::prom_metrics::{MetricsAccess, PromMetrics};
    use crate::totp::{TOTP_PERIOD_SECS, base32_decode, totp_at};
    use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
    use std::time::{SystemTime, UNIX_EPOCH};
    use zedis_connection::disable_keychain;

    fn test_state(dir: &std::path::Path, records: Vec<AccountRecord>) -> AppState {
        disable_keychain();
        AppState {
            accounts: Accounts::in_memory(records),
            sessions: crate::session::Sessions::new(),
            logins: auth::Logins::new(),
            audit: Audit::open(&dir.join("audit.log"), false).expect("audit"),
            trusted: None,
            unlocks: crate::policy::Unlocks::new(),
            cookie: auth::CookiePolicy::new(false, ""),
            base_path: String::new(),
            web_root: None,
            mcp_calls: crate::mcp::Limiter::new(),
            presence: crate::presence::Presence::new(),
            watches: crate::watch::Watches::new(),
            servers: crate::store::Servers::local(),
            trash: crate::trash::TrashBin::local(dir.join("bridge-trash")),
            metrics: crate::metrics::MetricsHistory::local(dir.join("bridge-metrics")),
            page_data: crate::page_data::PageData::local(dir),
            throttle: auth::Throttle::new(),
            setup: crate::accounts::Setup::in_dir(dir),
            signup: Signup::Off,
            store_probe: None,
            extensions: BridgeExtensions::default(),
            prom_metrics: PromMetrics::default(),
            metrics_access: MetricsAccess::default(),
            oidc: None,
        }
    }

    fn peer() -> ConnectInfo<SocketAddr> {
        ConnectInfo("10.0.0.9:5000".parse().expect("address"))
    }

    fn basic_headers(pair: &str, totp: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let value = format!("Basic {}", B64.encode(pair));
        headers.insert("authorization", value.parse().expect("auth"));
        if let Some(code) = totp {
            headers.insert("x-zedis-totp", code.parse().expect("totp"));
        }
        headers
    }

    fn cookie_headers(response: &Response) -> HeaderMap {
        let set = response
            .headers()
            .get("set-cookie")
            .and_then(|v| v.to_str().ok())
            .expect("set-cookie");
        let pair = set.split(';').next().expect("pair");
        let mut headers = HeaderMap::new();
        headers.insert("cookie", pair.parse().expect("cookie"));
        headers
    }

    fn now_totp(secret_b32: &str, offset_steps: i64) -> String {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let raw = base32_decode(secret_b32).expect("b32");
        let step = (secs / TOTP_PERIOD_SECS).saturating_add_signed(offset_steps);
        format!("{:06}", totp_at(&raw, step))
    }

    #[tokio::test]
    async fn full_mfa_login_basic_mcp_and_admin_reset_lifecycle() {
        let dir = std::env::temp_dir().join(format!("zedis-mfa-api-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("dir");

        let (mcp_token, mcp_sha) = auth::new_mcp_token();
        let alice = AccountRecord {
            name: "alice".to_string(),
            role: Role::Admin,
            password: Some(hash_password("alice-password").expect("hash")),
            version: 1,
            ..Default::default()
        };
        let bob = AccountRecord {
            name: "bob".to_string(),
            role: Role::ReadOnly,
            password: Some(hash_password("bob-password").expect("hash")),
            tokens: vec![crate::accounts::TokenRecord {
                name: "ci".to_string(),
                sha256: mcp_sha,
                expires_at: None,
                created_at: 1,
            }],
            version: 1,
            ..Default::default()
        };
        let demo = AccountRecord {
            name: "demo".to_string(),
            role: Role::ReadOnly,
            password: Some(hash_password("demo-password").expect("hash")),
            locked: true,
            version: 1,
            ..Default::default()
        };
        let proxy_user = AccountRecord {
            name: "sso".to_string(),
            role: Role::Full,
            password: None,
            version: 1,
            ..Default::default()
        };
        let state = test_state(&dir, vec![alice, bob, demo, proxy_user]);

        // Locked account cannot enroll MFA.
        assert!(matches!(
            setup_mfa(State(state.clone()), peer(), basic_headers("demo:demo-password", None)).await,
            Err(ApiError::Forbidden(_))
        ));

        // Sign bob in with cookie first so we verify session stays alive across enable_mfa.
        let Ok(bob_login) = login(
            State(state.clone()),
            peer(),
            HeaderMap::new(),
            Json(LoginRequest {
                username: "bob".to_string(),
                password: "bob-password".to_string(),
                remember: false,
                totp: None,
            }),
        )
        .await
        else {
            panic!("bob initial login");
        };
        assert_eq!(bob_login.status(), StatusCode::OK);
        let bob_cookie = cookie_headers(&bob_login);

        // Setup & enable MFA for bob.
        let Ok(Json(setup)) = setup_mfa(State(state.clone()), peer(), bob_cookie.clone()).await else {
            panic!("setup");
        };
        let code_prev = now_totp(&setup.secret, -1);
        let Ok(Json(enabled)) = enable_mfa(
            State(state.clone()),
            peer(),
            bob_cookie.clone(),
            Json(MfaCodeWireRequest { code: code_prev }),
        )
        .await
        else {
            panic!("enable");
        };
        assert_eq!(enabled.recovery_codes.len(), 8);

        // Current browser session still works and sees mfa_enabled = true.
        let Ok(Json(me)) = own_account(State(state.clone()), peer(), bob_cookie.clone()).await else {
            panic!("session preserved after enable");
        };
        assert!(me.account.mfa_enabled);

        // Wrong password returns 401 and does NOT return 202 mfa_required.
        let wrong_pw = login(
            State(state.clone()),
            peer(),
            HeaderMap::new(),
            Json(LoginRequest {
                username: "bob".to_string(),
                password: "wrong-password".to_string(),
                remember: false,
                totp: None,
            }),
        )
        .await;
        assert!(matches!(wrong_pw, Err(ApiError::Unauthorized)));

        // Right password without totp returns 202 mfa_required with no cookie.
        let Ok(step1) = login(
            State(state.clone()),
            peer(),
            HeaderMap::new(),
            Json(LoginRequest {
                username: "bob".to_string(),
                password: "bob-password".to_string(),
                remember: false,
                totp: None,
            }),
        )
        .await
        else {
            panic!("step 1");
        };
        assert_eq!(step1.status(), StatusCode::ACCEPTED);
        assert!(step1.headers().get("set-cookie").is_none());

        // Right password with invalid totp returns 401.
        let bad_totp = login(
            State(state.clone()),
            peer(),
            HeaderMap::new(),
            Json(LoginRequest {
                username: "bob".to_string(),
                password: "bob-password".to_string(),
                remember: false,
                totp: Some("000000".to_string()),
            }),
        )
        .await;
        assert!(matches!(bad_totp, Err(ApiError::Unauthorized)));

        // Right password + valid current TOTP completes login.
        let code_curr = now_totp(&setup.secret, 0);
        let Ok(step2) = login(
            State(state.clone()),
            peer(),
            HeaderMap::new(),
            Json(LoginRequest {
                username: "bob".to_string(),
                password: "bob-password".to_string(),
                remember: true,
                totp: Some(code_curr.clone()),
            }),
        )
        .await
        else {
            panic!("step 2");
        };
        assert_eq!(step2.status(), StatusCode::OK);
        assert!(step2.headers().get("set-cookie").is_some());

        // Replaying the same code fails.
        let replay = login(
            State(state.clone()),
            peer(),
            HeaderMap::new(),
            Json(LoginRequest {
                username: "bob".to_string(),
                password: "bob-password".to_string(),
                remember: false,
                totp: Some(code_curr),
            }),
        )
        .await;
        assert!(matches!(replay, Err(ApiError::Unauthorized)));

        // HTTP Basic without X-Zedis-Totp is refused; with recovery code or next step succeeds.
        let mut origin = Origin::default();
        assert!(matches!(
            authorize(&state, &basic_headers("bob:bob-password", None), &mut origin).await,
            Err(ApiError::Unauthorized)
        ));
        let mut origin = Origin::default();
        let next_code = now_totp(&setup.secret, 1);
        let Ok(acct) = authorize(
            &state,
            &basic_headers("bob:bob-password", Some(&next_code)),
            &mut origin,
        )
        .await
        else {
            panic!("basic + totp");
        };
        assert_eq!(acct, "bob");

        // Single-use recovery code works once for HTTP Basic, then is rejected.
        let mut origin = Origin::default();
        let Ok(acct) = authorize(
            &state,
            &basic_headers("bob:bob-password", Some(&enabled.recovery_codes[0])),
            &mut origin,
        )
        .await
        else {
            panic!("recovery");
        };
        assert_eq!(acct, "bob");
        let mut origin = Origin::default();
        assert!(matches!(
            authorize(
                &state,
                &basic_headers("bob:bob-password", Some(&enabled.recovery_codes[0])),
                &mut origin,
            )
            .await,
            Err(ApiError::Unauthorized)
        ));

        // MCP bearer tokens stay unaffected by MFA.
        let mut mcp_headers = HeaderMap::new();
        mcp_headers.insert("authorization", format!("Bearer {mcp_token}").parse().expect("bearer"));
        let mut origin = Origin::default();
        let Ok(acct) = crate::api::authorize_mcp(&state, &mcp_headers, &mut origin).await else {
            panic!("mcp token");
        };
        assert_eq!(acct, "bob");

        // Non-admin cannot reset another account's MFA; admin reset clears it and bumps version.
        assert!(matches!(
            admin_reset_mfa(
                State(state.clone()),
                peer(),
                bob_cookie.clone(),
                Path("bob".to_string())
            )
            .await,
            Err(ApiError::Forbidden(_))
        ));
        let Ok(reset_status) = admin_reset_mfa(
            State(state.clone()),
            peer(),
            basic_headers("alice:alice-password", None),
            Path("bob".to_string()),
        )
        .await
        else {
            panic!("admin reset");
        };
        assert_eq!(reset_status, StatusCode::NO_CONTENT);
        assert!(!state.accounts.has_mfa("bob"));
        // Old cookie was invalidated by version bump on admin reset.
        assert!(matches!(
            own_account(State(state.clone()), peer(), bob_cookie).await,
            Err(ApiError::Unauthorized)
        ));

        // Proxy account (no password) disables MFA with TOTP/recovery code alone and wrong password check is skipped.
        let sso_setup = state.accounts.setup_mfa("sso").await.expect("sso setup");
        let sso_code = now_totp(&sso_setup.secret, -1);
        let sso_recovery = state.accounts.enable_mfa("sso", &sso_code).await.expect("sso enable");
        let Ok(sso_cookie_res) = crate::account_api::signed_in(&state, "sso", false, &Origin::default()).await else {
            panic!("sso sign in");
        };
        let sso_cookie = cookie_headers(&sso_cookie_res);
        let Ok(disable_res) = disable_mfa(
            State(state.clone()),
            peer(),
            sso_cookie,
            Json(MfaDisableWireRequest {
                password: String::new(),
                code: sso_recovery[0].clone(),
            }),
        )
        .await
        else {
            panic!("proxy disable");
        };
        assert_eq!(disable_res.status(), StatusCode::OK);
        let renewed = cookie_headers(&disable_res);
        let Ok(Json(sso_me)) = own_account(State(state.clone()), peer(), renewed).await else {
            panic!("renewed session valid after disable");
        };
        assert!(!sso_me.account.mfa_enabled);

        let log = std::fs::read_to_string(dir.join("audit.log")).expect("audit log");
        assert!(log.contains("\"mfa_enabled\""), "{log}");
        assert!(log.contains("\"mfa_reset\""), "{log}");
        assert!(log.contains("\"mfa_disabled\""), "{log}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
