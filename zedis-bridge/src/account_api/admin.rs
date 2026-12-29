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

//! Administrator account management, handover/orphan settlement, token, and audit routes.

use super::authorize_admin;
use super::own::{issue_token, revoke_token};
use crate::accounts::{AccountChange, AccountError, AccountView, INVITE_DAYS, InviteKind};
use crate::api::{ApiError, ApiResult, AppState};
use crate::audit::{Change, Event, Origin};
use crate::handover::{self, Disposition};
use crate::store::{AuditPage, AuditQuery};
use axum::{
    Json,
    extract::{ConnectInfo, Path, Query, State},
    http::{HeaderMap, StatusCode},
};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use zedis_connection::bridge_wire::{
    HandoverWireRequest, IssueTokenWireRequest, IssueTokenWireResponse, ResetDaysWireRequest,
};
use zedis_connection::{BridgeNewInvite, BridgeOrphans};

pub(super) async fn list_accounts(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<AccountView>>> {
    authorize_admin(&state, &headers, &mut Origin::new(peer, &headers), "accounts").await?;
    Ok(Json(state.accounts.list()))
}

pub(super) async fn update_account(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(change): Json<AccountChange>,
) -> ApiResult<Json<AccountView>> {
    let mut origin = Origin::new(peer, &headers);
    let admin = authorize_admin(&state, &headers, &mut origin, "account_update").await?;
    let changed = state.accounts.update(&name, change).await?;
    if !changed.is_empty() {
        let changed: BTreeMap<String, Change> = changed
            .into_iter()
            .map(|(setting, from, to)| {
                (
                    setting.to_string(),
                    Change {
                        from: from.into(),
                        to: to.into(),
                    },
                )
            })
            .collect();
        state.audit.record(
            &admin,
            &origin,
            Event::AccountUpdated {
                target: name.clone(),
                changed,
            },
        );
    }
    state.accounts.view(&name).map(Json).ok_or(ApiError::NotFound(name))
}

/// What `name` keeps to itself, for the question its deletion asks.
pub(super) async fn owned_of(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> ApiResult<Json<handover::Owned>> {
    authorize_admin(&state, &headers, &mut Origin::new(peer, &headers), "accounts").await?;
    if !state.accounts.exists(&name) {
        return Err(AccountError::NotFound.into());
    }
    Ok(Json(handover::owned_by(&state, &name).await?))
}

/// Delete `name`, and settle what it kept to itself as the request says —
/// handed to the administrator deleting it when it says nothing, so nothing
/// is left that nobody can see, and nothing a password was saved in is
/// shared without someone choosing that.
pub(super) async fn delete_account(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(name): Path<String>,
    body: Option<Json<HandoverWireRequest>>,
) -> ApiResult<StatusCode> {
    let mut origin = Origin::new(peer, &headers);
    let admin = authorize_admin(&state, &headers, &mut origin, "account_delete").await?;
    let private = body
        .map(|Json(request)| request.private)
        .unwrap_or_else(|| Disposition::HandTo(admin.clone()));
    let outcome = handover::delete_account_and_settle(&state, &admin, &origin, &name, &private).await?;
    state.audit.record(
        &admin,
        &origin,
        Event::AccountDeleted {
            target: name.clone(),
            private: (!outcome.settled.is_empty()).then(|| handover::handover_audit(&outcome.settled, &private)),
        },
    );
    tracing::info!(account = name, by = admin, "account deleted");
    if let Some(err) = outcome.settle_error {
        return Err(err);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// What accounts deleted before handovers existed left behind: owned by a
/// name that is no account, so seen by nobody.
pub(super) async fn list_orphans(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<BridgeOrphans>>> {
    authorize_admin(&state, &headers, &mut Origin::new(peer, &headers), "accounts").await?;
    let orphans = handover::orphans(&state).await?;
    Ok(Json(
        orphans
            .into_iter()
            .map(|(owner, owned)| BridgeOrphans { owner, owned })
            .collect(),
    ))
}

pub(super) async fn settle_orphans(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(owner): Path<String>,
    Json(request): Json<HandoverWireRequest>,
) -> ApiResult<StatusCode> {
    let mut origin = Origin::new(peer, &headers);
    let admin = authorize_admin(&state, &headers, &mut origin, "orphans_settle").await?;
    // An account's own is settled by deleting the account, never from here.
    if state.accounts.exists(&owner) {
        return Err(ApiError::BadRequest(format!(
            "{owner} is an account; what it keeps is its own"
        )));
    }
    let owned = handover::settle(&state, &admin, &origin, &owner, &request.private).await?;
    if owned.is_empty() {
        return Err(ApiError::NotFound(format!("nothing is left by {owner}")));
    }
    state.audit.record(
        &admin,
        &origin,
        Event::OrphansSettled {
            owner,
            private: handover::handover_audit(&owned, &request.private),
        },
    );
    Ok(StatusCode::NO_CONTENT)
}

/// A link that sets a new password on `name` — an administrator never types
/// anyone's password.
pub(super) async fn reset_link(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(name): Path<String>,
    body: Option<Json<ResetDaysWireRequest>>,
) -> ApiResult<Json<BridgeNewInvite>> {
    let mut origin = Origin::new(peer, &headers);
    let admin = authorize_admin(&state, &headers, &mut origin, "password_reset").await?;
    let days = body.and_then(|Json(b)| b.days).unwrap_or(INVITE_DAYS);
    let (invite, code) = state
        .accounts
        .invite_new(&admin, InviteKind::Reset { account: name.clone() }, days)
        .await?;
    state.audit.record(
        &admin,
        &origin,
        Event::InviteCreated {
            invite: invite.id.clone(),
            kind: "reset",
            role: None,
            target: Some(name),
            proxy: false,
            expires_at: invite.expires_at,
        },
    );
    Ok(Json(BridgeNewInvite { invite, code }))
}

pub(super) async fn issue_token_for(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<IssueTokenWireRequest>,
) -> ApiResult<Json<IssueTokenWireResponse>> {
    let mut origin = Origin::new(peer, &headers);
    let admin = authorize_admin(&state, &headers, &mut origin, "token_issue").await?;
    issue_token(&state, &admin, &name, req, &origin).await
}

pub(super) async fn revoke_token_of(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((name, token)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let mut origin = Origin::new(peer, &headers);
    let admin = authorize_admin(&state, &headers, &mut origin, "token_revoke").await?;
    revoke_token(&state, &admin, &name, &token, &origin).await
}

/// The audit, newest first, a page at a time, for an administrator
/// (ADR 18): narrowed by time, account, event and server. Reading it is not
/// itself a line — the log is of the door, and this is not a door.
pub(super) async fn audit_lines(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<AuditQuery>,
) -> ApiResult<Json<AuditPage>> {
    authorize_admin(&state, &headers, &mut Origin::new(peer, &headers), "audit").await?;
    let Some(log) = state.audit.log() else {
        return Err(ApiError::NotFound(
            "this bridge keeps no audit: start it with --audit-log, or on a database".to_string(),
        ));
    };
    log.query(query)
        .await
        .map(Json)
        .map_err(|e| ApiError::Upstream(format!("the audit could not be read: {e}")))
}
