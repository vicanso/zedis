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

use crate::accounts::{
    AccountChange, AccountError, AccountView, INVITE_DAYS, InviteKind, InviteView, SignupView, check_new_name,
    check_password, hash_password,
};
use crate::api::{ApiError, ApiResult, AppState, MAX_TRIED_NAME, authorize};
use crate::audit::{Change, Event, Origin};
use crate::auth::{self, attempt_key, parse_expiry};
use crate::handover::{self, Disposition};
use crate::store::{AuditPage, AuditQuery};
use axum::{
    Json, Router,
    extract::{ConnectInfo, Path, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use zedis_connection::bridge_wire::{
    ApproveSignupWireRequest, CreateInviteWireRequest, HandoverWireRequest, IssueTokenWireRequest,
    IssueTokenWireResponse, PasswordWireRequest, ResetDaysWireRequest,
};
use zedis_connection::{BridgeNewInvite, BridgeOrphans, BridgeOwnAccount};

/// The routes, at `at(path)` — the same mounting as every other.
pub(crate) fn routes(router: Router<AppState>, at: &impl Fn(&str) -> String) -> Router<AppState> {
    router
        .route(&at("/v1/setup"), get(setup_state).post(setup))
        .route(&at("/v1/invitation"), post(invitation))
        .route(&at("/v1/register"), post(register))
        .route(&at("/v1/signup"), post(signup))
        .route(&at("/v1/account"), get(own_account))
        .route(&at("/v1/account/password"), post(change_password))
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
            | AccountError::TooManySignups => ApiError::Conflict(e.to_string()),
            AccountError::BadName(_)
            | AccountError::BadPassword(_)
            | AccountError::BadRule(_)
            | AccountError::InviteInvalid
            | AccountError::NotReadOnly
            | AccountError::LockedAdmin
            | AccountError::InvalidHandover(_) => ApiError::BadRequest(e.to_string()),
            AccountError::Store(_) => ApiError::Upstream(e.to_string()),
        }
    }
}

/// What a page is answered on a sign-in it caused — setup, registration, a
/// new password: the login cookie, as `/v1/login` sets it.
async fn signed_in(state: &AppState, account: &str, remember: bool, origin: &Origin) -> ApiResult<Response> {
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

// ---- setup -------------------------------------------------------------

/// What the sign-in page offers besides signing in.
#[derive(Serialize)]
struct SetupState {
    /// Whether the page offers *Create the administrator*.
    open: bool,
    /// Whether it offers *Request an account* (`--signup approval`).
    signup: bool,
}

async fn setup_state(State(state): State<AppState>) -> Json<SetupState> {
    Json(SetupState {
        open: state.setup.open(&state.accounts).await,
        signup: state.signup.is_open(),
    })
}

#[derive(Deserialize)]
struct SetupRequest {
    token: String,
    name: String,
    password: String,
    #[serde(default)]
    remember: bool,
}

/// Seat an administrator with the setup token: a new account, or an
/// existing one that gives its password.
async fn setup(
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
        crate::accounts::check_new_name(&name)?;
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

// ---- invitations and registration ----------------------------------------

#[derive(Deserialize)]
struct CodeRequest {
    code: String,
}

#[derive(Serialize)]
struct InvitationInfo {
    #[serde(flatten)]
    invite: InviteView,
    /// For an invitation marked for the proxy: the name it would register,
    /// when the link was opened behind the proxy.
    #[serde(skip_serializing_if = "Option::is_none")]
    proxy_name: Option<String>,
}

/// What an invitation link is for, so the page can draw its form.
async fn invitation(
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
struct RegisterRequest {
    code: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    remember: bool,
}

/// Register with an invitation — or set a new password with a reset one —
/// and sign in.
async fn register(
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

// ---- asking for an account ---------------------------------------------------

#[derive(Deserialize)]
struct SignupRequest {
    name: String,
    password: String,
    /// What the person tells the administrator.
    #[serde(default)]
    note: String,
}

/// Ask for an account (ADR 17, amended 2026-10-18), where the bridge takes
/// requests. The answer is the same whatever the name: whether one is taken
/// is for the administrator to see at approval, not for whoever asks.
async fn signup(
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
    Ok((
        axum::http::StatusCode::ACCEPTED,
        Json(serde_json::json!({ "status": "requested" })),
    )
        .into_response())
}

// ---- one's own account -----------------------------------------------------

async fn own_account(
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
async fn change_password(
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

async fn issue_token(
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

async fn revoke_token(
    state: &AppState,
    by: &str,
    target: &str,
    token: &str,
    origin: &Origin,
) -> ApiResult<axum::http::StatusCode> {
    state.accounts.revoke_token(target, token).await?;
    state.audit.record(
        by,
        origin,
        Event::TokenRevoked {
            target: target.to_string(),
            token: token.to_string(),
        },
    );
    Ok(axum::http::StatusCode::NO_CONTENT)
}

/// A read-only account's own MCP token (ADR 15).
async fn issue_own_token(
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

async fn revoke_own_token(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(token): Path<String>,
) -> ApiResult<axum::http::StatusCode> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    refuse_locked(&state, &account, &origin, "token_revoke")?;
    revoke_token(&state, &account, &account, &token, &origin).await
}

// ---- administration ----------------------------------------------------

async fn list_accounts(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<AccountView>>> {
    authorize_admin(&state, &headers, &mut Origin::new(peer, &headers), "accounts").await?;
    Ok(Json(state.accounts.list()))
}

async fn update_account(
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
async fn owned_of(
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
async fn delete_account(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(name): Path<String>,
    body: Option<Json<HandoverWireRequest>>,
) -> ApiResult<axum::http::StatusCode> {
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
    Ok(axum::http::StatusCode::NO_CONTENT)
}

/// What accounts deleted before handovers existed left behind: owned by a
/// name that is no account, so seen by nobody.
async fn list_orphans(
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

async fn settle_orphans(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(owner): Path<String>,
    Json(request): Json<HandoverWireRequest>,
) -> ApiResult<axum::http::StatusCode> {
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
    Ok(axum::http::StatusCode::NO_CONTENT)
}

/// A link that sets a new password on `name` — an administrator never types
/// anyone's password.
async fn reset_link(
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

async fn issue_token_for(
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

async fn revoke_token_of(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((name, token)): Path<(String, String)>,
) -> ApiResult<axum::http::StatusCode> {
    let mut origin = Origin::new(peer, &headers);
    let admin = authorize_admin(&state, &headers, &mut origin, "token_revoke").await?;
    revoke_token(&state, &admin, &name, &token, &origin).await
}

/// The audit, newest first, a page at a time, for an administrator
/// (ADR 18): narrowed by time, account, event and server. Reading it is not
/// itself a line — the log is of the door, and this is not a door.
async fn audit_lines(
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

async fn list_invites(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<InviteView>>> {
    authorize_admin(&state, &headers, &mut Origin::new(peer, &headers), "invites").await?;
    Ok(Json(state.accounts.invites()))
}

async fn create_invite(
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

async fn revoke_invite(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<axum::http::StatusCode> {
    let mut origin = Origin::new(peer, &headers);
    let admin = authorize_admin(&state, &headers, &mut origin, "invite_revoke").await?;
    state.accounts.invite_revoke(&id).await?;
    state.audit.record(&admin, &origin, Event::InviteRevoked { invite: id });
    Ok(axum::http::StatusCode::NO_CONTENT)
}

async fn list_signups(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<SignupView>>> {
    authorize_admin(&state, &headers, &mut Origin::new(peer, &headers), "signups").await?;
    Ok(Json(state.accounts.signups()))
}

/// Make the account a request asked for, with the role and rules the
/// administrator gives it and the password it was asked with.
async fn approve_signup(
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

async fn reject_signup(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<axum::http::StatusCode> {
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
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests;
