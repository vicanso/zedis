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

//! Administrator invitation lifecycle and signup approval/rejection routes.

use super::authorize_admin;
use crate::accounts::{AccountView, INVITE_DAYS, InviteKind, InviteView, SignupView};
use crate::api::{ApiError, ApiResult, AppState};
use crate::audit::{Event, Origin};
use axum::{
    Json,
    extract::{ConnectInfo, Path, State},
    http::{HeaderMap, StatusCode},
};
use std::net::SocketAddr;
use zedis_connection::BridgeNewInvite;
use zedis_connection::bridge_wire::{ApproveSignupWireRequest, CreateInviteWireRequest};

pub(super) async fn list_invites(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<InviteView>>> {
    authorize_admin(&state, &headers, &mut Origin::new(peer, &headers), "invites").await?;
    Ok(Json(state.accounts.invites()))
}

pub(super) async fn create_invite(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<CreateInviteWireRequest>,
) -> ApiResult<Json<BridgeNewInvite>> {
    let mut origin = Origin::new(peer, &headers);
    let admin = authorize_admin(&state, &headers, &mut origin, "invite_create").await?;
    if req.proxy && state.trusted.is_none() {
        return Err(ApiError::BadRequest(
            "no --trusted-header is configured: nothing would assert the name".to_string(),
        ));
    }
    let kind = InviteKind::Register {
        role: req.role,
        servers: req.servers,
        proxy: req.proxy,
    };
    let (invite, code) = state
        .accounts
        .invite_new(&admin, kind, req.days.unwrap_or(INVITE_DAYS))
        .await?;
    state.audit.record(
        &admin,
        &origin,
        Event::InviteCreated {
            invite: invite.id.clone(),
            kind: "register",
            role: Some(req.role.name()),
            target: None,
            proxy: req.proxy,
            expires_at: invite.expires_at,
        },
    );
    Ok(Json(BridgeNewInvite { invite, code }))
}

pub(super) async fn revoke_invite(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let mut origin = Origin::new(peer, &headers);
    let admin = authorize_admin(&state, &headers, &mut origin, "invite_revoke").await?;
    state.accounts.invite_revoke(&id).await?;
    state.audit.record(&admin, &origin, Event::InviteRevoked { invite: id });
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn list_signups(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<SignupView>>> {
    authorize_admin(&state, &headers, &mut Origin::new(peer, &headers), "signups").await?;
    Ok(Json(state.accounts.signups()))
}

/// Make the account a request asked for, with the role and rules the
/// administrator gives it and the password it was asked with.
pub(super) async fn approve_signup(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<ApproveSignupWireRequest>,
) -> ApiResult<Json<AccountView>> {
    let mut origin = Origin::new(peer, &headers);
    let admin = authorize_admin(&state, &headers, &mut origin, "signup_approve").await?;
    let account = state.accounts.approve_signup(&id, req.role, req.servers).await?;
    state.audit.record(
        &admin,
        &origin,
        Event::SignupApproved {
            request: id,
            target: account.name.clone(),
            role: req.role.name(),
        },
    );
    tracing::info!(
        account = account.name,
        role = req.role.name(),
        by = admin,
        "a request for an account was approved"
    );
    Ok(Json(account))
}

pub(super) async fn reject_signup(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let mut origin = Origin::new(peer, &headers);
    let admin = authorize_admin(&state, &headers, &mut origin, "signup_reject").await?;
    let name = state.accounts.reject_signup(&id).await?;
    state.audit.record(
        &admin,
        &origin,
        Event::SignupRejected {
            request: id,
            target: name,
        },
    );
    Ok(StatusCode::NO_CONTENT)
}
