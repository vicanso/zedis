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

//! Self-service account routes (`/v1/account`, password change, personal MCP tokens).

use super::{expiry, hashed, not_throttled, password_is, refuse_locked, signed_in};
use crate::accounts::check_password;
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
use zedis_connection::BridgeOwnAccount;
use zedis_connection::bridge_wire::{IssueTokenWireRequest, IssueTokenWireResponse, PasswordWireRequest};

pub(super) async fn own_account(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Json<BridgeOwnAccount>> {
    let account = authorize(&state, &headers, &mut Origin::new(peer, &headers)).await?;
    let view = state
        .accounts
        .view(&account)
        .ok_or_else(|| ApiError::NotFound(account.clone()))?;
    Ok(Json(BridgeOwnAccount {
        account: view,
        proxy: state.trusted.is_some(),
        signup: state.signup.is_open(),
    }))
}

/// A new password, given the current one. It ends every login the account
/// had — this browser's too, which gets a fresh one in the answer.
pub(super) async fn change_password(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<PasswordWireRequest>,
) -> ApiResult<Response> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    refuse_locked(&state, &account, &origin, "password_change")?;
    if !state.accounts.view(&account).is_some_and(|v| v.has_password) {
        // A password would let it sign in around the proxy that is its door.
        return Err(ApiError::BadRequest(
            "this account signs in through the proxy and has no password".to_string(),
        ));
    }
    let attempt = attempt_key(origin.peer_ip, &account);
    not_throttled(&state, &attempt)?;
    if !password_is(&state, &account, &req.current).await {
        state.throttle.failed(&attempt);
        return Err(ApiError::Forbidden("the current password is not right".to_string()));
    }
    check_password(&req.new)?;
    let hash = hashed(req.new).await?;
    state.accounts.set_password(&account, hash).await?;
    state.audit.record(
        &account,
        &origin,
        Event::PasswordChanged {
            target: account.clone(),
            reset: false,
        },
    );
    let cookie = headers.get("cookie").and_then(|v| v.to_str().ok());
    let remember = match auth::cookie_value(cookie) {
        Some(id) => {
            let remember = state.logins.idle_timeout_of(id) == Some(auth::REMEMBERED_IDLE_TIMEOUT);
            state.logins.close(id);
            remember
        }
        None => return Ok(Json(serde_json::json!({ "status": "ok" })).into_response()),
    };
    signed_in(&state, &account, remember, &origin).await
}

pub(super) async fn issue_token(
    state: &AppState,
    by: &str,
    target: &str,
    req: IssueTokenWireRequest,
    origin: &Origin,
) -> ApiResult<Json<IssueTokenWireResponse>> {
    let expires_at = expiry(req.expires.as_deref())?;
    let token = state.accounts.issue_token(target, &req.name, expires_at).await?;
    state.audit.record(
        by,
        origin,
        Event::TokenIssued {
            target: target.to_string(),
            token: req.name.trim().to_string(),
            expires_at,
        },
    );
    Ok(Json(IssueTokenWireResponse { token }))
}

pub(super) async fn revoke_token(
    state: &AppState,
    by: &str,
    target: &str,
    token: &str,
    origin: &Origin,
) -> ApiResult<StatusCode> {
    state.accounts.revoke_token(target, token).await?;
    state.audit.record(
        by,
        origin,
        Event::TokenRevoked {
            target: target.to_string(),
            token: token.to_string(),
        },
    );
    Ok(StatusCode::NO_CONTENT)
}

/// A read-only account's own MCP token (ADR 15).
pub(super) async fn issue_own_token(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<IssueTokenWireRequest>,
) -> ApiResult<Json<IssueTokenWireResponse>> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    refuse_locked(&state, &account, &origin, "token_issue")?;
    issue_token(&state, &account, &account, req, &origin).await
}

pub(super) async fn revoke_own_token(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(token): Path<String>,
) -> ApiResult<StatusCode> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    refuse_locked(&state, &account, &origin, "token_revoke")?;
    revoke_token(&state, &account, &account, &token, &origin).await
}
