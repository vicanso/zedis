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

//! The routes of registration and administration (ADR 17): the setup token,
//! invitations, requests for an account where the bridge takes them, an
//! account's own page and the administrators' one. The
//! pages are HTML beside the sign-in form (`zedis-web/www`); these are what
//! they call.
//!
//! A code — the setup token, an invitation's — always travels in a request
//! body, never in a URL: a reverse proxy's access log keeps URLs. The page's
//! links carry an invitation in the fragment (`#invite=…`), which a browser
//! never sends anywhere. Every attempt with a code or a password is counted
//! per address ([`auth::Throttle`]), and the answer to a wrong one is the
//! same whatever was wrong about it.

mod admin;
mod invites;
mod mfa;
mod onboarding;
mod own;

use crate::accounts::{AccountError, hash_password};
use crate::api::{ApiError, ApiResult, AppState, authorize};
use crate::audit::{Event, Origin};
use crate::auth::{self, parse_expiry};
use admin::{
    audit_lines, delete_account, issue_token_for, list_accounts, list_orphans, owned_of, reset_link, revoke_token_of,
    settle_orphans, update_account,
};
use axum::{
    Json, Router,
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
};
use invites::{approve_signup, create_invite, list_invites, list_signups, reject_signup, revoke_invite};
use mfa::{admin_reset_mfa, disable_mfa, enable_mfa, setup_mfa};
use onboarding::{invitation, register, setup, setup_state, signup};
use own::{change_password, issue_own_token, own_account, revoke_own_token};

#[cfg(test)]
use crate::accounts::AccountChange;
#[cfg(test)]
use crate::handover::{self, Disposition};
#[cfg(test)]
use crate::store::AuditQuery;
#[cfg(test)]
use axum::extract::{ConnectInfo, Path, Query, State};
#[cfg(test)]
use onboarding::{CodeRequest, RegisterRequest, SetupRequest, SignupRequest};
#[cfg(test)]
use std::net::SocketAddr;
#[cfg(test)]
use zedis_connection::bridge_wire::{
    ApproveSignupWireRequest, CreateInviteWireRequest, HandoverWireRequest, IssueTokenWireRequest, PasswordWireRequest,
};

/// The routes, at `at(path)` — the same mounting as every other.
pub(crate) fn routes(router: Router<AppState>, at: &impl Fn(&str) -> String) -> Router<AppState> {
    router
        .route(&at("/v1/setup"), get(setup_state).post(setup))
        .route(&at("/v1/invitation"), post(invitation))
        .route(&at("/v1/register"), post(register))
        .route(&at("/v1/signup"), post(signup))
        .route(&at("/v1/account"), get(own_account))
        .route(&at("/v1/account/password"), post(change_password))
        .route(&at("/v1/account/mfa/setup"), post(setup_mfa))
        .route(&at("/v1/account/mfa/enable"), post(enable_mfa))
        .route(&at("/v1/account/mfa/disable"), post(disable_mfa))
        .route(&at("/v1/account/tokens"), post(issue_own_token))
        .route(&at("/v1/account/tokens/{token}"), delete(revoke_own_token))
        .route(&at("/v1/admin/accounts"), get(list_accounts))
        .route(
            &at("/v1/admin/accounts/{name}"),
            patch(update_account).delete(delete_account),
        )
        .route(&at("/v1/admin/accounts/{name}/owned"), get(owned_of))
        .route(&at("/v1/admin/orphans"), get(list_orphans))
        .route(&at("/v1/admin/orphans/{owner}"), post(settle_orphans))
        .route(&at("/v1/admin/accounts/{name}/reset"), post(reset_link))
        .route(&at("/v1/admin/accounts/{name}/mfa"), delete(admin_reset_mfa))
        .route(&at("/v1/admin/accounts/{name}/tokens"), post(issue_token_for))
        .route(&at("/v1/admin/accounts/{name}/tokens/{token}"), delete(revoke_token_of))
        .route(&at("/v1/admin/invites"), get(list_invites).post(create_invite))
        .route(&at("/v1/admin/invites/{id}"), delete(revoke_invite))
        .route(&at("/v1/admin/signups"), get(list_signups))
        .route(&at("/v1/admin/signups/{id}"), delete(reject_signup))
        .route(&at("/v1/admin/signups/{id}/approve"), post(approve_signup))
        .route(&at("/v1/admin/audit"), get(audit_lines))
}

impl From<AccountError> for ApiError {
    fn from(e: AccountError) -> Self {
        match e {
            AccountError::NotFound => ApiError::NotFound(e.to_string()),
            AccountError::NameTaken
            | AccountError::LastAdmin
            | AccountError::TokenNameTaken
            | AccountError::TooManySignups
            | AccountError::MfaAlreadyEnabled => ApiError::Conflict(e.to_string()),
            AccountError::BadName(_)
            | AccountError::BadPassword(_)
            | AccountError::BadRule(_)
            | AccountError::InviteInvalid
            | AccountError::NotReadOnly
            | AccountError::LockedAdmin
            | AccountError::InvalidHandover(_)
            | AccountError::MfaNotPending
            | AccountError::MfaNotEnabled
            | AccountError::MfaCodeInvalid => ApiError::BadRequest(e.to_string()),
            AccountError::Store(_) => ApiError::Upstream(e.to_string()),
        }
    }
}

/// What a page is answered on a sign-in it caused — setup, registration, a
/// new password: the login cookie, as `/v1/login` sets it.
pub(super) async fn signed_in(state: &AppState, account: &str, remember: bool, origin: &Origin) -> ApiResult<Response> {
    let id = state
        .logins
        .open_saved(account, &state.accounts, remember)
        .await
        .ok_or(ApiError::Unauthorized)?;
    state.audit.record(account, origin, Event::Login { remember });
    Ok((
        [("set-cookie", state.cookie.set(&id, auth::idle_timeout(remember)))],
        Json(serde_json::json!({ "status": "ok", "account": account })),
    )
        .into_response())
}

/// Turn away an address that has failed `what` too often, before anything
/// is checked.
fn not_throttled(state: &AppState, key: &str) -> ApiResult<()> {
    if state.throttle.blocked(key) {
        return Err(ApiError::TooManyAttempts);
    }
    Ok(())
}

/// Hash `password` off the async workers.
async fn hashed(password: String) -> ApiResult<String> {
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|e| ApiError::Upstream(e.to_string()))?
        .map_err(ApiError::from)
}

/// Whether `password` is `name`'s, off the async workers.
async fn password_is(state: &AppState, name: &str, password: &str) -> bool {
    let (accounts, name, password) = (state.accounts.clone(), name.to_string(), password.to_string());
    tokio::task::spawn_blocking(move || accounts.accepts_password(&name, &password))
        .await
        .unwrap_or(false)
}

/// Who is calling, for a route only an administrator may use. A refusal is
/// an audit line, as a read-only account's is.
pub(crate) async fn authorize_admin(
    state: &AppState,
    headers: &HeaderMap,
    origin: &mut Origin,
    action: &'static str,
) -> ApiResult<String> {
    let account = authorize(state, headers, origin).await?;
    if !state.accounts.is_admin(&account) {
        state.audit.record(&account, origin, Event::Refused { action });
        return Err(ApiError::Forbidden("administrators only".to_string()));
    }
    Ok(account)
}

/// Turn away a locked account's change to its own credentials — what one
/// visitor of a shared demonstration account would otherwise change for all
/// of them. A refusal is an audit line, as a read-only account's is.
fn refuse_locked(state: &AppState, account: &str, origin: &Origin, action: &'static str) -> ApiResult<()> {
    if state.accounts.is_locked(account) {
        state.audit.record(account, origin, Event::Refused { action });
        return Err(ApiError::Forbidden(
            "this account is locked: an administrator keeps its password and tokens".to_string(),
        ));
    }
    Ok(())
}

/// `"2027-01-01"` → the first second of that day, if it is still to come.
fn expiry(text: Option<&str>) -> ApiResult<Option<u64>> {
    let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    let at = parse_expiry(text).map_err(ApiError::BadRequest)?;
    if at <= auth::now_secs() {
        return Err(ApiError::BadRequest(format!("{text} is already past")));
    }
    Ok(Some(at))
}

#[cfg(test)]
mod tests;
