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

//! Setup token, invitation redemption, password reset via link, and signup request routes.

use super::{hashed, not_throttled, password_is, signed_in};
use crate::accounts::{AccountError, InviteKind, InviteView, check_new_name, check_password};
use crate::api::{ApiError, ApiResult, AppState, MAX_TRIED_NAME};
use crate::audit::{Event, Origin};
use crate::auth::attempt_key;
use axum::{
    Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

/// What the sign-in page offers besides signing in.
#[derive(Serialize)]
pub(super) struct SetupState {
    /// Whether the page offers *Create the administrator*.
    pub(super) open: bool,
    /// Whether it offers *Request an account* (`--signup approval`).
    pub(super) signup: bool,
    /// Label of the native OIDC button (`--oidc-label`), when OIDC is enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) oidc_label: Option<String>,
}

pub(super) async fn setup_state(State(state): State<AppState>) -> Json<SetupState> {
    Json(SetupState {
        open: state.setup.open(&state.accounts).await,
        signup: state.signup.is_open(),
        oidc_label: state.oidc.as_ref().map(|o| o.label().to_string()),
    })
}

#[derive(Deserialize)]
pub(super) struct SetupRequest {
    pub(super) token: String,
    pub(super) name: String,
    pub(super) password: String,
    #[serde(default)]
    pub(super) remember: bool,
}

/// Seat an administrator with the setup token: a new account, or an
/// existing one that gives its password.
pub(super) async fn setup(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<SetupRequest>,
) -> ApiResult<Response> {
    let origin = Origin::new(peer, &headers);
    let attempt = attempt_key(origin.peer_ip, "setup");
    not_throttled(&state, &attempt)?;
    if !state.setup.open(&state.accounts).await {
        return Err(ApiError::NotFound("setup is done: an administrator exists".to_string()));
    }
    let name = req.name.trim().to_string();
    let tried: String = name.chars().take(MAX_TRIED_NAME).collect();
    if !state.setup.accepts(&req.token, &state.accounts).await {
        state.throttle.failed(&attempt);
        state.audit.record(&tried, &origin, Event::Refused { action: "setup" });
        return Err(ApiError::Forbidden("that is not the setup token".to_string()));
    }
    let promoted = if state.accounts.exists(&name) {
        if !password_is(&state, &name, &req.password).await {
            state.throttle.failed(&attempt);
            state.audit.record(&tried, &origin, Event::LoginFailed);
            return Err(ApiError::Forbidden(
                "that account exists: its own password makes it the administrator".to_string(),
            ));
        }
        state.accounts.make_admin(&name, None).await?
    } else {
        check_new_name(&name)?;
        check_password(&req.password)?;
        let hash = hashed(req.password).await?;
        state.accounts.make_admin(&name, Some(hash)).await?
    };
    state.setup.used().await;
    state.throttle.succeeded(&attempt);
    state.audit.record(&name, &origin, Event::SetupCompleted { promoted });
    tracing::info!(account = name, promoted, "administrator seated with the setup token");
    signed_in(&state, &name, req.remember, &origin).await
}

#[derive(Deserialize)]
pub(super) struct CodeRequest {
    pub(super) code: String,
}

#[derive(Serialize)]
pub(super) struct InvitationInfo {
    #[serde(flatten)]
    pub(super) invite: InviteView,
    /// For an invitation marked for the proxy: the name it would register,
    /// when the link was opened behind the proxy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) proxy_name: Option<String>,
}

/// What an invitation link is for, so the page can draw its form.
pub(super) async fn invitation(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<CodeRequest>,
) -> ApiResult<Json<InvitationInfo>> {
    let origin = Origin::new(peer, &headers);
    let attempt = attempt_key(origin.peer_ip, "invitation");
    not_throttled(&state, &attempt)?;
    let Some(invite) = state.accounts.invite(&req.code).await else {
        state.throttle.failed(&attempt);
        return Err(AccountError::InviteInvalid.into());
    };
    let proxy_name = match &invite.kind {
        InviteKind::Register { proxy: true, .. } => asserted(&state, &origin, &headers),
        _ => None,
    };
    Ok(Json(InvitationInfo { invite, proxy_name }))
}

/// The name a trusted reverse proxy asserted for this request, if any.
fn asserted(state: &AppState, origin: &Origin, headers: &HeaderMap) -> Option<String> {
    let (proxy, peer) = (state.trusted.as_ref()?, origin.peer_ip?);
    proxy.asserted(peer, headers)
}

#[derive(Deserialize)]
pub(super) struct RegisterRequest {
    pub(super) code: String,
    #[serde(default)]
    pub(super) name: String,
    #[serde(default)]
    pub(super) password: String,
    #[serde(default)]
    pub(super) remember: bool,
}

/// Register with an invitation — or set a new password with a reset one —
/// and sign in.
pub(super) async fn register(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<RegisterRequest>,
) -> ApiResult<Response> {
    let origin = Origin::new(peer, &headers);
    let attempt = attempt_key(origin.peer_ip, "invitation");
    not_throttled(&state, &attempt)?;
    let Some(invite) = state.accounts.invite(&req.code).await else {
        state.throttle.failed(&attempt);
        return Err(AccountError::InviteInvalid.into());
    };
    let name = match invite.kind {
        InviteKind::Register { role, proxy, .. } => {
            let (name, hash) = if proxy {
                let name = asserted(&state, &origin, &headers).ok_or_else(|| {
                    ApiError::BadRequest("open this invitation through the sign-in proxy".to_string())
                })?;
                (name, None)
            } else {
                check_password(&req.password)?;
                (req.name.trim().to_string(), Some(hashed(req.password).await?))
            };
            let (view, invite) = state.accounts.register(&req.code, &name, hash).await?;
            state.audit.record(
                &view.name,
                &origin,
                Event::AccountRegistered {
                    invite,
                    role: role.name(),
                },
            );
            tracing::info!(account = view.name, role = role.name(), "account registered");
            view.name
        }
        InviteKind::Reset { .. } => {
            check_password(&req.password)?;
            let hash = hashed(req.password).await?;
            let (name, _) = state.accounts.reset_password(&req.code, hash).await?;
            state.audit.record(
                &name,
                &origin,
                Event::PasswordChanged {
                    target: name.clone(),
                    reset: true,
                },
            );
            name
        }
    };
    state.throttle.succeeded(&attempt);
    signed_in(&state, &name, req.remember, &origin).await
}

#[derive(Deserialize)]
pub(super) struct SignupRequest {
    pub(super) name: String,
    pub(super) password: String,
    /// What the person tells the administrator.
    #[serde(default)]
    pub(super) note: String,
}

/// Ask for an account (ADR 17, amended 2026-10-18), where the bridge takes
/// requests. The answer is the same whatever the name: whether one is taken
/// is for the administrator to see at approval, not for whoever asks.
pub(super) async fn signup(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<SignupRequest>,
) -> ApiResult<Response> {
    if !state.signup.is_open() {
        return Err(ApiError::NotFound(
            "this bridge takes no requests for an account: ask an administrator for an invitation".to_string(),
        ));
    }
    let origin = Origin::new(peer, &headers);
    let attempt = attempt_key(origin.peer_ip, "signup");
    not_throttled(&state, &attempt)?;
    // Every request counts, not only a refused one: that is what keeps one
    // address from filling the list, and the hash below is paid only
    // within it.
    state.throttle.failed(&attempt);
    let name = req.name.trim().to_string();
    check_new_name(&name)?;
    check_password(&req.password)?;
    let hash = hashed(req.password).await?;
    let peer_ip = origin.peer_ip.map(|ip| ip.to_string());
    let request = state.accounts.request_signup(&name, hash, &req.note, peer_ip).await?;
    state.audit.record(&name, &origin, Event::SignupRequested { request });
    tracing::info!(account = name, "an account was asked for");
    Ok((StatusCode::ACCEPTED, Json(serde_json::json!({ "status": "requested" }))).into_response())
}
