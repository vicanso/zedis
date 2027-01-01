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

//! Axum HTTP handlers for native OIDC login (`/v1/auth/oidc/start` & `callback`).

use super::{
    OidcService, PENDING_TTL, STATE_COOKIE_NAME, encode_form_params, pkce_s256_challenge, random_token, unix_secs_now,
};
use crate::accounts::{AccountChange, AccountError, Role, check_new_name};
use crate::api::{ApiError, ApiResult, AppState, MAX_TRIED_NAME};
use crate::audit::{Change, Event, Origin};
use crate::auth::{self, CookiePolicy};
use crate::prom_metrics::AuthOutcome;
use axum::{
    Json,
    extract::{ConnectInfo, Query, State},
    http::{HeaderMap, StatusCode},
    response::{AppendHeaders, IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, PoisonError};
use std::time::Instant;

#[derive(Deserialize, Default)]
#[serde(default)]
pub(crate) struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

struct OidcFailure {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl OidcFailure {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    fn into_response(self, cookie: &CookiePolicy) -> Response {
        (
            self.status,
            [("set-cookie", cookie.clear_lax(STATE_COOKIE_NAME))],
            Json(serde_json::json!({ "error": self.code, "message": self.message })),
        )
            .into_response()
    }
}

fn record_failed(
    state: &AppState,
    origin: &Origin,
    account: &str,
    status: StatusCode,
    code: &'static str,
    message: impl Into<String>,
) -> OidcFailure {
    state.audit.record(account, origin, Event::LoginFailed);
    state.prom_metrics.record_auth_attempt(AuthOutcome::Failed);
    OidcFailure::new(status, code, message)
}

/// `GET /v1/auth/oidc/start`: mint PKCE + CSRF state, store in bounded map, bind
/// to `HttpOnly; SameSite=Lax` state cookie, and redirect `302` to the IdP.
pub(crate) async fn start(State(state): State<AppState>) -> ApiResult<Response> {
    let oidc = state
        .oidc
        .clone()
        .ok_or_else(|| ApiError::NotFound("OIDC is not configured".to_string()))?;

    let oidc_for_discovery = oidc.clone();
    let discovery = tokio::task::spawn_blocking(move || oidc_for_discovery.discovery_sync())
        .await
        .map_err(|e| ApiError::Upstream(e.to_string()))?
        .map_err(ApiError::Upstream)?;

    let oidc_state = random_token();
    let cookie_token = random_token();
    let nonce = random_token();
    let code_verifier = random_token();
    let code_challenge = pkce_s256_challenge(&code_verifier);

    {
        let mut store = oidc.pending.lock().unwrap_or_else(PoisonError::into_inner);
        store.insert(
            oidc_state.clone(),
            cookie_token.clone(),
            nonce.clone(),
            code_verifier,
            Instant::now(),
        );
    }

    let query = encode_form_params(&[
        ("response_type", "code"),
        ("client_id", &oidc.config.client_id),
        ("redirect_uri", &oidc.config.redirect_url),
        ("scope", &oidc.config.scopes),
        ("state", &oidc_state),
        ("nonce", &nonce),
        ("code_challenge", &code_challenge),
        ("code_challenge_method", "S256"),
    ]);
    let sep = if discovery.authorization_endpoint.contains('?') {
        "&"
    } else {
        "?"
    };
    let location = format!("{}{sep}{query}", discovery.authorization_endpoint);
    let cookie_hdr = state
        .cookie
        .set_lax(STATE_COOKIE_NAME, &cookie_token, PENDING_TTL.as_secs());

    Ok((
        StatusCode::FOUND,
        [("location", location), ("set-cookie", cookie_hdr)],
        (),
    )
        .into_response())
}

/// `GET /v1/auth/oidc/callback`: validate state cookie + single-use state, exchange
/// code + PKCE `code_verifier`, verify ID token + `nonce`, map groups & JIT-provision,
/// and issue the bridge session cookie.
pub(crate) async fn callback(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> ApiResult<Response> {
    let oidc = state
        .oidc
        .clone()
        .ok_or_else(|| ApiError::NotFound("OIDC is not configured".to_string()))?;
    let origin = Origin::new(peer, &headers);
    match callback_inner(&state, &oidc, &origin, &headers, query).await {
        Ok(resp) => Ok(resp),
        Err(err) => Ok(err.into_response(&state.cookie)),
    }
}

async fn callback_inner(
    state: &AppState,
    oidc: &Arc<OidcService>,
    origin: &Origin,
    headers: &HeaderMap,
    query: CallbackQuery,
) -> Result<Response, OidcFailure> {
    let claims = verify_callback_claims(state, oidc, origin, headers, query).await?;
    let (username, mapped_role) = extract_identity(state, oidc, origin, &claims)?;
    sync_or_provision_account(state, oidc, origin, &username, mapped_role).await?;
    issue_session_redirect(state, origin, &username).await
}

async fn verify_callback_claims(
    state: &AppState,
    oidc: &Arc<OidcService>,
    origin: &Origin,
    headers: &HeaderMap,
    query: CallbackQuery,
) -> Result<Map<String, Value>, OidcFailure> {
    if let Some(idp_err) = query.error {
        return Err(record_failed(
            state,
            origin,
            "",
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            format!("OIDC provider refused login: {idp_err}"),
        ));
    }

    let cookie_hdr = headers.get("cookie").and_then(|v| v.to_str().ok());
    let cookie_token = auth::cookie_named(cookie_hdr, STATE_COOKIE_NAME);
    let pending = match (query.state.as_deref(), cookie_token) {
        (Some(state_param), Some(cookie_val)) => {
            oidc.pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .consume(state_param, cookie_val, Instant::now())
        }
        _ => None,
    };
    let (Some(pending), Some(code)) = (pending, query.code.as_deref().filter(|c| !c.is_empty())) else {
        return Err(record_failed(
            state,
            origin,
            "",
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "invalid or expired OIDC state",
        ));
    };

    let oidc_worker = oidc.clone();
    let code_owned = code.to_string();
    match tokio::task::spawn_blocking(move || {
        let discovery = oidc_worker.discovery_sync()?;
        oidc_worker.exchange_and_verify_sync(&discovery, &code_owned, &pending, unix_secs_now())
    })
    .await
    {
        Ok(Ok(claims)) => Ok(claims),
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "OIDC callback verification failed");
            Err(record_failed(
                state,
                origin,
                "",
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "OIDC authentication failed",
            ))
        }
        Err(err) => Err(OidcFailure::new(StatusCode::BAD_GATEWAY, "upstream", err.to_string())),
    }
}

fn extract_identity(
    state: &AppState,
    oidc: &OidcService,
    origin: &Origin,
    claims: &Map<String, Value>,
) -> Result<(String, Option<Role>), OidcFailure> {
    let Some(username) = claims
        .get(&oidc.config.username_claim)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        return Err(record_failed(
            state,
            origin,
            "",
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            format!("OIDC ID token missing `{}` claim", oidc.config.username_claim),
        ));
    };

    let tried: String = username.chars().take(MAX_TRIED_NAME).collect();
    if check_new_name(&username).is_err() {
        return Err(record_failed(
            state,
            origin,
            &tried,
            StatusCode::FORBIDDEN,
            "forbidden",
            "OIDC username is not acceptable",
        ));
    }

    let groups = extract_groups(claims, &oidc.config.groups_claim);
    let mapped_role = oidc.config.resolve_mapped_role(&groups);
    Ok((username, mapped_role))
}

fn extract_groups(claims: &Map<String, Value>, claim: &str) -> Vec<String> {
    match claims.get(claim) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        Some(Value::String(single)) => single
            .split([',', ' '])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

async fn sync_or_provision_account(
    state: &AppState,
    oidc: &OidcService,
    origin: &Origin,
    username: &str,
    mapped_role: Option<Role>,
) -> Result<(), OidcFailure> {
    state.accounts.catch_up().await;
    if let Some(existing) = state.accounts.view(username) {
        return sync_existing_account(state, origin, username, &existing, mapped_role).await;
    }

    if !oidc.config.jit {
        let tried: String = username.chars().take(MAX_TRIED_NAME).collect();
        state.audit.record(&tried, origin, Event::NoAccount);
        state.prom_metrics.record_auth_attempt(AuthOutcome::NoAccount);
        return Err(OidcFailure::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            format!("no account for {tried:?}"),
        ));
    }

    jit_provision_account(state, oidc, origin, username, mapped_role).await
}

async fn sync_existing_account(
    state: &AppState,
    origin: &Origin,
    username: &str,
    existing: &crate::accounts::AccountView,
    mapped_role: Option<Role>,
) -> Result<(), OidcFailure> {
    if existing.disabled {
        return Err(record_failed(
            state,
            origin,
            username,
            StatusCode::FORBIDDEN,
            "forbidden",
            "this account is disabled",
        ));
    }
    let Some(target_role) = mapped_role.filter(|&role| role != existing.role) else {
        return Ok(());
    };
    let change = AccountChange {
        role: Some(target_role),
        ..Default::default()
    };
    match state.accounts.update(username, change).await {
        Ok(changed) if !changed.is_empty() => {
            let changed: BTreeMap<String, Change> = changed
                .into_iter()
                .map(|(k, from, to)| {
                    (
                        k.to_string(),
                        Change {
                            from: Value::String(from),
                            to: Value::String(to),
                        },
                    )
                })
                .collect();
            state.audit.record(
                username,
                origin,
                Event::AccountUpdated {
                    target: username.to_string(),
                    changed,
                },
            );
            Ok(())
        }
        Ok(_) => Ok(()),
        Err(err) => {
            let status = match err {
                AccountError::LastAdmin | AccountError::NotReadOnly => StatusCode::CONFLICT,
                _ => StatusCode::BAD_REQUEST,
            };
            Err(OidcFailure::new(status, "conflict", err.to_string()))
        }
    }
}

async fn jit_provision_account(
    state: &AppState,
    oidc: &OidcService,
    origin: &Origin,
    username: &str,
    mapped_role: Option<Role>,
) -> Result<(), OidcFailure> {
    let role = mapped_role.unwrap_or(oidc.config.default_role);
    match state.accounts.create_account(username, role, None, None).await {
        Ok(_) => {
            state.audit.record(
                username,
                origin,
                Event::AccountRegistered {
                    invite: "oidc".to_string(),
                    role: role.name(),
                },
            );
            Ok(())
        }
        // Concurrent JIT sign-in already created it; fall through to open session.
        Err(AccountError::NameTaken) => Ok(()),
        Err(err) => Err(OidcFailure::new(StatusCode::FORBIDDEN, "forbidden", err.to_string())),
    }
}

async fn issue_session_redirect(state: &AppState, origin: &Origin, username: &str) -> Result<Response, OidcFailure> {
    let Some(id) = state.logins.open_saved(username, &state.accounts, false).await else {
        state.prom_metrics.record_auth_attempt(AuthOutcome::Failed);
        return Err(OidcFailure::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "could not open login session",
        ));
    };

    state.prom_metrics.record_auth_attempt(AuthOutcome::Ok);
    tracing::info!(account = username, "oidc login");
    state.audit.record(username, origin, Event::Login { remember: false });

    let redirect_to = if state.base_path.is_empty() {
        "/".to_string()
    } else {
        format!("{}/", state.base_path)
    };
    let login_cookie = state.cookie.set(&id, auth::idle_timeout(false));
    let clear_state_cookie = state.cookie.clear_lax(STATE_COOKIE_NAME);

    Ok((
        StatusCode::FOUND,
        AppendHeaders([
            ("location", redirect_to),
            ("set-cookie", login_cookie),
            ("set-cookie", clear_state_cookie),
        ]),
        (),
    )
        .into_response())
}
