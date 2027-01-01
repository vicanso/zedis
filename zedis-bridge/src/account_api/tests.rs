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
use crate::accounts::{Accounts, Role, Signup};
use crate::api::authorize_mcp;
use crate::audit::Audit;
use crate::extensions::BridgeExtensions;
use crate::prom_metrics::{MetricsAccess, PromMetrics};
use crate::store::servers::MemServerBackend;
use crate::store::{ServerBackend, Servers, StoreFuture};
use axum::http::StatusCode;
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use std::sync::Arc;
use zedis_connection::{RedisServer, disable_keychain, install_crypto_provider};
use zedis_core::fs::override_config_dir;

fn state(dir: &std::path::Path) -> AppState {
    AppState {
        accounts: Accounts::empty(),
        sessions: crate::session::Sessions::new(),
        logins: auth::Logins::new(),
        audit: Audit::off(),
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
    ConnectInfo("10.0.0.7:5000".parse().expect("address"))
}

fn basic(pair: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let value = format!("Basic {}", B64.encode(pair));
    headers.insert("authorization", value.parse().expect("header"));
    headers
}

/// The cookie a sign-in answered with, as the next request carries it.
fn cookie_of(response: &Response) -> HeaderMap {
    let set = response
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .expect("a login cookie");
    let pair = set.split(';').next().expect("name=value");
    let mut headers = HeaderMap::new();
    headers.insert("cookie", pair.parse().expect("header"));
    headers
}

fn status(result: ApiResult<impl IntoResponse>) -> StatusCode {
    match result {
        Ok(answer) => answer.into_response().status(),
        Err(e) => e.into_response().status(),
    }
}

/// The whole of ADR 17's door, through the routes: the setup token seats
/// the administrator once; an invitation registers an account once, with
/// what it says; a non-administrator is refused administration; a
/// read-only account issues itself a token the MCP entry point takes; the
/// last administrator stays; a reset link replaces a password, the old one
/// failing at once; and guessing a code is turned away.
#[tokio::test]
async fn setup_invitation_registration_and_administration() {
    let dir = std::env::temp_dir().join(format!("zedis-account-api-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("dir");
    let state = state(&dir);
    let token = state.setup.mint().await.expect("token");
    assert!(setup_state(State(state.clone())).await.open);

    let seat = |token: &str, name: &str| {
        setup(
            State(state.clone()),
            peer(),
            HeaderMap::new(),
            Json(SetupRequest {
                token: token.to_string(),
                name: name.to_string(),
                password: "root-password".to_string(),
                remember: false,
            }),
        )
    };
    assert_eq!(status(seat("not-the-token", "root").await), StatusCode::FORBIDDEN);
    let Ok(seated) = seat(&token, "root").await else {
        panic!("seated");
    };
    assert!(state.accounts.is_admin("root"));
    let root_cookie = cookie_of(&seated);
    assert!(!setup_state(State(state.clone())).await.open, "closed once used");
    assert_eq!(status(seat(&token, "mallory").await), StatusCode::NOT_FOUND);
    let Ok(Json(me)) = own_account(State(state.clone()), peer(), root_cookie.clone()).await else {
        panic!("the cookie signs in");
    };
    assert_eq!(me.account.role, Role::Admin);

    let root = basic("root:root-password");
    let Ok(Json(invite)) = create_invite(
        State(state.clone()),
        peer(),
        root.clone(),
        Json(CreateInviteWireRequest {
            role: Role::ReadOnly,
            servers: None,
            proxy: false,
            days: None,
        }),
    )
    .await
    else {
        panic!("invited");
    };
    let Ok(Json(info)) = invitation(
        State(state.clone()),
        peer(),
        HeaderMap::new(),
        Json(CodeRequest {
            code: invite.code.clone(),
        }),
    )
    .await
    else {
        panic!("the invitation is open");
    };
    assert_eq!(info.invite.id, invite.invite.id);
    let join = |code: &str, name: &str, password: &str| {
        register(
            State(state.clone()),
            peer(),
            HeaderMap::new(),
            Json(RegisterRequest {
                code: code.to_string(),
                name: name.to_string(),
                password: password.to_string(),
                remember: true,
            }),
        )
    };
    assert_eq!(status(join(&invite.code, "ai", "short").await), StatusCode::BAD_REQUEST);
    let Ok(joined) = join(&invite.code, "ai", "ai-password").await else {
        panic!("registered");
    };
    assert_eq!(
        status(join(&invite.code, "eve", "eve-password").await),
        StatusCode::BAD_REQUEST,
        "used"
    );
    let ai = cookie_of(&joined);
    assert!(state.accounts.is_read_only("ai"));

    assert_eq!(
        status(list_accounts(State(state.clone()), peer(), ai.clone()).await),
        StatusCode::FORBIDDEN
    );
    let Ok(Json(accounts)) = list_accounts(State(state.clone()), peer(), root.clone()).await else {
        panic!("listed");
    };
    assert_eq!(
        accounts.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
        ["ai", "root"]
    );

    let Ok(Json(issued)) = issue_own_token(
        State(state.clone()),
        peer(),
        ai.clone(),
        Json(IssueTokenWireRequest {
            name: "claude".to_string(),
            expires: None,
        }),
    )
    .await
    else {
        panic!("issued");
    };
    let mut bearer = HeaderMap::new();
    let value = format!("Bearer {}", issued.token);
    bearer.insert("authorization", value.parse().expect("header"));
    let mut origin = Origin::default();
    assert_eq!(
        authorize_mcp(&state, &bearer, &mut origin).await.ok().as_deref(),
        Some("ai")
    );

    let demote = update_account(
        State(state.clone()),
        peer(),
        root.clone(),
        Path("root".to_string()),
        Json(AccountChange {
            role: Some(Role::Full),
            servers: None,
            disabled: None,
            locked: None,
        }),
    )
    .await;
    assert_eq!(status(demote), StatusCode::CONFLICT, "the last administrator stays");

    let Ok(Json(reset)) = reset_link(State(state.clone()), peer(), root.clone(), Path("ai".to_string()), None).await
    else {
        panic!("a reset link");
    };
    assert!(join(&reset.code, "", "ai-password-2").await.is_ok());
    assert_eq!(
        status(own_account(State(state.clone()), peer(), ai.clone()).await),
        StatusCode::UNAUTHORIZED,
        "the old login ended"
    );
    assert_eq!(
        status(own_account(State(state.clone()), peer(), basic("ai:ai-password")).await),
        StatusCode::UNAUTHORIZED
    );
    assert!(
        own_account(State(state.clone()), peer(), basic("ai:ai-password-2"))
            .await
            .is_ok()
    );

    for _ in 0..auth::THROTTLE_LIMIT {
        let wrong = invitation(
            State(state.clone()),
            peer(),
            HeaderMap::new(),
            Json(CodeRequest {
                code: "guess".to_string(),
            }),
        )
        .await;
        assert_eq!(status(wrong), StatusCode::BAD_REQUEST);
    }
    let blocked = invitation(
        State(state.clone()),
        peer(),
        HeaderMap::new(),
        Json(CodeRequest {
            code: "guess".to_string(),
        }),
    )
    .await;
    assert_eq!(status(blocked), StatusCode::TOO_MANY_REQUESTS);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The handover tests' accounts: alice administers, bob and carol write,
/// ro reads. The server list is the process's, shared by every test, so
/// each test's names are its own.
struct Names {
    bob: String,
    carol: String,
    ro: String,
}

fn handover_state(dir: &std::path::Path) -> (AppState, Names) {
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let names = Names {
        bob: format!("bob-{tag}"),
        carol: format!("carol-{tag}"),
        ro: format!("ro-{tag}"),
    };
    let inline = format!(
        "{}@bob-password,{}@carol-password,{}:ro@ro-password",
        names.bob, names.carol, names.ro
    );
    let state = AppState {
        accounts: Accounts::from_inline(&inline).expect("accounts"),
        audit: Audit::open(&dir.join("audit.log"), false).expect("audit"),
        ..state(dir)
    };
    (state, names)
}

/// An administrator reads the audit back, narrowed; any other account
/// is refused, and a bridge that keeps none says so (ADR 18).
#[tokio::test]
async fn an_administrator_reads_the_audit() {
    let dir = std::env::temp_dir().join(format!("zedis-audit-route-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("dir");
    let (state, names) = handover_state(&dir);
    seat_alice(&state).await;
    let read = |who: &str, query: AuditQuery| audit_lines(State(state.clone()), peer(), basic(who), Query(query));
    let Ok(Json(page)) = read("alice:alice-password", AuditQuery::default()).await else {
        panic!("an administrator reads the audit");
    };
    let events: Vec<String> = page
        .lines
        .iter()
        .map(|line| serde_json::from_str::<serde_json::Value>(line.get()).expect("json")["event"].to_string())
        .collect();
    assert!(events.contains(&"\"setup_completed\"".to_string()), "{events:?}");
    let narrowed = read(
        "alice:alice-password",
        AuditQuery {
            event: Some("nothing_is_called_this".to_string()),
            ..AuditQuery::default()
        },
    )
    .await;
    assert!(matches!(narrowed, Ok(Json(page)) if page.lines.is_empty()));

    let bob = format!("{}:bob-password", names.bob);
    assert!(matches!(
        read(&bob, AuditQuery::default()).await,
        Err(ApiError::Forbidden(_))
    ));
    let silent = AppState {
        audit: crate::audit::Audit::off(),
        ..state.clone()
    };
    let none = audit_lines(
        State(silent),
        peer(),
        basic("alice:alice-password"),
        Query(AuditQuery::default()),
    )
    .await;
    assert!(matches!(none, Err(ApiError::NotFound(_))));
    let _ = std::fs::remove_dir_all(&dir);
}

async fn seat_alice(state: &AppState) {
    let token = state.setup.mint().await.expect("token");
    let seated = setup(
        State(state.clone()),
        peer(),
        HeaderMap::new(),
        Json(SetupRequest {
            token,
            name: "alice".to_string(),
            password: "alice-password".to_string(),
            remember: false,
        }),
    )
    .await;
    assert!(seated.is_ok(), "alice administers");
}

/// A server entry in the bridge's list, `owner`'s, or shared.
async fn entry(state: &AppState, owner: Option<&str>) -> zedis_connection::RedisServer {
    let server = zedis_connection::RedisServer {
        id: uuid::Uuid::new_v4().simple().to_string(),
        name: "handover".to_string(),
        host: "127.0.0.1".to_string(),
        port: 6379,
        owner: owner.map(str::to_string),
        ..Default::default()
    };
    state.servers.put(server.clone()).await.expect("server");
    server
}

async fn script(state: &AppState, id: &str, owner: Option<&str>) {
    let record = crate::page_data::ScriptRecord {
        id: id.to_string(),
        owner: owner.map(str::to_string),
        script: serde_json::value::RawValue::from_string(format!(r#"{{"name":"{id}"}}"#)).expect("json"),
        updated_by: owner.unwrap_or("alice").to_string(),
        updated_at: 1,
    };
    state.page_data.put_script_raw(record).await.expect("script");
}

async fn owner_of(state: &AppState, id: &str) -> Option<Option<String>> {
    state
        .servers
        .list()
        .await
        .expect("servers")
        .into_iter()
        .find(|s| s.id == id)
        .map(|server| server.owner)
}

async fn script_owner(state: &AppState, id: &str) -> Option<Option<String>> {
    let scripts = state.page_data.list_scripts().await.expect("scripts");
    scripts.into_iter().find(|s| s.id == id).map(|s| s.owner)
}

async fn delete(state: &AppState, name: &str, private: Option<Disposition>) -> StatusCode {
    status(
        delete_account(
            State(state.clone()),
            peer(),
            basic("alice:alice-password"),
            Path(name.to_string()),
            private.map(|private| Json(HandoverWireRequest { private })),
        )
        .await,
    )
}

fn scratch_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("zedis-handover-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

/// Deleting an account hands what it kept to itself to the administrator
/// who deletes it, unless asked otherwise — and says so in the audit.
#[tokio::test]
async fn a_deleted_account_s_own_go_to_the_administrator_by_default() {
    let dir = scratch_dir();
    let (state, names) = handover_state(&dir);
    seat_alice(&state).await;
    let bobs = entry(&state, Some(&names.bob)).await;
    let shared = entry(&state, None).await;
    script(&state, "bob-private", Some(&names.bob)).await;
    script(&state, "everyone", None).await;

    let Ok(Json(owned)) = owned_of(
        State(state.clone()),
        peer(),
        basic("alice:alice-password"),
        Path(names.bob.clone()),
    )
    .await
    else {
        panic!("bob's own");
    };
    assert_eq!(
        owned.servers,
        vec![handover::OwnedItem {
            id: bobs.id.clone(),
            name: "handover".to_string(),
        }]
    );
    assert_eq!(owned.scripts.len(), 1);

    assert_eq!(delete(&state, &names.bob, None).await, StatusCode::NO_CONTENT);
    assert!(!state.accounts.exists(&names.bob));
    assert_eq!(owner_of(&state, &bobs.id).await, Some(Some("alice".to_string())));
    assert_eq!(
        owner_of(&state, &shared.id).await,
        Some(None),
        "what was everyone's stays so"
    );
    assert_eq!(
        script_owner(&state, "bob-private").await,
        Some(Some("alice".to_string()))
    );
    assert_eq!(script_owner(&state, "everyone").await, Some(None));

    let log = std::fs::read_to_string(dir.join("audit.log")).expect("audit");
    let deleted = log
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("json"))
        .find(|line| line["event"] == "account_deleted")
        .expect("an account_deleted line");
    assert_eq!(deleted["private"]["action"], "handed_to");
    assert_eq!(deleted["private"]["to"], "alice");
    assert_eq!(deleted["private"]["servers"], 1);
    assert!(
        log.contains(&format!(r#""owner":{{"from":"{}","to":"alice"}}"#, names.bob)),
        "the entry's owner change"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Shared on purpose, deleted on purpose — and a handover that cannot
/// happen leaves the account and everything it had where they were.
#[tokio::test]
async fn sharing_deleting_and_a_refused_handover() {
    let dir = scratch_dir();
    let (state, names) = handover_state(&dir);
    seat_alice(&state).await;
    let bobs = entry(&state, Some(&names.bob)).await;
    let carols = entry(&state, Some(&names.carol)).await;
    script(&state, "carol-private", Some(&names.carol)).await;

    let to_ro = Disposition::HandTo(names.ro.clone());
    assert_eq!(delete(&state, &names.bob, Some(to_ro)).await, StatusCode::BAD_REQUEST);
    assert!(state.accounts.exists(&names.bob), "nothing happened");
    assert_eq!(owner_of(&state, &bobs.id).await, Some(Some(names.bob.clone())));

    assert_eq!(
        delete(&state, &names.bob, Some(Disposition::Share)).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(owner_of(&state, &bobs.id).await, Some(None), "everyone's now");

    assert_eq!(
        delete(&state, &names.carol, Some(Disposition::Delete)).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(owner_of(&state, &carols.id).await, None, "gone with the account");
    assert_eq!(script_owner(&state, "carol-private").await, None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// What an account deleted before handovers left is listed, and settled
/// the same way; an account's own is not an orphan's.
#[tokio::test]
async fn orphans_are_listed_and_settled() {
    let dir = scratch_dir();
    let (state, names) = handover_state(&dir);
    seat_alice(&state).await;
    let ghost = format!("ghost-{}", uuid::Uuid::new_v4().simple());
    let left = entry(&state, Some(&ghost)).await;
    let bobs = entry(&state, Some(&names.bob)).await;

    let Ok(Json(orphans)) = list_orphans(State(state.clone()), peer(), basic("alice:alice-password")).await else {
        panic!("orphans");
    };
    let found = orphans.iter().find(|o| o.owner == ghost).expect("the ghost's entry");
    assert_eq!(found.owned.servers[0].id, left.id);
    assert!(orphans.iter().all(|o| o.owner != names.bob), "an account is no orphan");

    let settle = |owner: String, private: Disposition| {
        settle_orphans(
            State(state.clone()),
            peer(),
            basic("alice:alice-password"),
            Path(owner),
            Json(HandoverWireRequest { private }),
        )
    };
    assert_eq!(
        status(settle(names.bob.clone(), Disposition::Share).await),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(owner_of(&state, &bobs.id).await, Some(Some(names.bob.clone())));
    let to_carol = Disposition::HandTo(names.carol.clone());
    assert_eq!(status(settle(ghost.clone(), to_carol).await), StatusCode::NO_CONTENT);
    assert_eq!(owner_of(&state, &left.id).await, Some(Some(names.carol.clone())));
    let log = std::fs::read_to_string(dir.join("audit.log")).expect("audit");
    assert!(log.contains(r#""event":"orphans_settled""#));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The second door (ADR 17, amended 2026-10-18), through the routes: shut
/// unless opened; a request answered the same whatever the name; listed
/// and answered by an administrator only; approved into an account that
/// signs in with what it asked; and every step an audit line.
#[tokio::test]
async fn a_request_for_an_account_waits_for_an_administrator() {
    let dir = scratch_dir();
    let mut state = AppState {
        audit: Audit::open(&dir.join("audit.log"), false).expect("audit"),
        ..state(&dir)
    };
    seat_alice(&state).await;
    let ask = |state: &AppState, name: &str| {
        signup(
            State(state.clone()),
            peer(),
            HeaderMap::new(),
            Json(SignupRequest {
                name: name.to_string(),
                password: format!("{name}-password"),
                note: "for the release".to_string(),
            }),
        )
    };
    assert_eq!(
        status(ask(&state, "dana").await),
        StatusCode::NOT_FOUND,
        "shut by default"
    );
    assert!(!setup_state(State(state.clone())).await.signup);

    state.signup = Signup::Approval;
    assert!(setup_state(State(state.clone())).await.signup);
    assert_eq!(status(ask(&state, "dana").await), StatusCode::ACCEPTED);
    assert_eq!(
        status(ask(&state, "alice").await),
        StatusCode::ACCEPTED,
        "a taken name is not told to whoever asks"
    );
    assert_eq!(status(ask(&state, "a/b").await), StatusCode::BAD_REQUEST);
    assert!(!state.accounts.has("dana"));
    assert_eq!(
        status(own_account(State(state.clone()), peer(), basic("dana:dana-password")).await),
        StatusCode::UNAUTHORIZED,
        "a request signs nobody in"
    );

    let admin = || basic("alice:alice-password");
    let Ok(Json(me)) = own_account(State(state.clone()), peer(), admin()).await else {
        panic!("alice");
    };
    assert!(me.signup, "the page has requests to answer");
    let Ok(Json(waiting)) = list_signups(State(state.clone()), peer(), admin()).await else {
        panic!("listed");
    };
    assert_eq!(waiting.len(), 2);
    let dana = waiting.iter().find(|r| r.name == "dana").expect("dana's");
    let alices = waiting.iter().find(|r| r.name == "alice").expect("the one for alice");
    assert!(alices.name_taken && !dana.name_taken);
    assert_eq!(dana.note, "for the release");

    let approve = |id: &str, role: Role| {
        approve_signup(
            State(state.clone()),
            peer(),
            admin(),
            Path(id.to_string()),
            Json(ApproveSignupWireRequest {
                role,
                servers: Some(vec!["staging".to_string()]),
            }),
        )
    };
    assert_eq!(
        status(approve(&alices.id, Role::Full).await),
        StatusCode::CONFLICT,
        "an account has that name"
    );
    let Ok(Json(made)) = approve(&dana.id, Role::ReadOnly).await else {
        panic!("approved");
    };
    assert_eq!((made.name.as_str(), made.role), ("dana", Role::ReadOnly));
    let Ok(Json(own)) = own_account(State(state.clone()), peer(), basic("dana:dana-password")).await else {
        panic!("dana signs in with the password she asked with");
    };
    assert_eq!(own.account.servers, Some(vec!["staging".to_string()]));
    assert_eq!(
        status(list_signups(State(state.clone()), peer(), basic("dana:dana-password")).await),
        StatusCode::FORBIDDEN,
        "administrators only"
    );
    assert_eq!(
        status(reject_signup(State(state.clone()), peer(), admin(), Path(alices.id.clone())).await),
        StatusCode::NO_CONTENT
    );
    let Ok(Json(waiting)) = list_signups(State(state.clone()), peer(), admin()).await else {
        panic!("listed");
    };
    assert!(waiting.is_empty());

    // Each request counts against its address: the throttle's ten.
    let mut refused = None;
    for n in 0..auth::THROTTLE_LIMIT {
        let answer = status(ask(&state, &format!("user{n}")).await);
        if answer == StatusCode::TOO_MANY_REQUESTS {
            refused = Some(n);
            break;
        }
    }
    assert!(refused.is_some(), "an address cannot fill the list");

    let log = std::fs::read_to_string(dir.join("audit.log")).expect("audit");
    for event in ["signup_requested", "signup_approved", "signup_rejected"] {
        assert!(log.contains(&format!(r#""event":"{event}""#)), "{event}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A locked account — a demonstration's, which many people sign in to —
/// changes neither its password nor its tokens; an administrator still
/// does, an administrator cannot be locked, and every refusal is an
/// audit line.
#[tokio::test]
async fn a_locked_account_changes_nothing_of_its_own() {
    let dir = scratch_dir();
    let state = AppState {
        accounts: Accounts::from_inline("demo:ro@demo-password").expect("accounts"),
        audit: Audit::open(&dir.join("audit.log"), false).expect("audit"),
        ..state(&dir)
    };
    seat_alice(&state).await;
    let admin = || basic("alice:alice-password");
    let demo = || basic("demo:demo-password");
    let lock = |name: &str, locked: bool| {
        update_account(
            State(state.clone()),
            peer(),
            admin(),
            Path(name.to_string()),
            Json(AccountChange {
                role: None,
                servers: None,
                disabled: None,
                locked: Some(locked),
            }),
        )
    };
    let Ok(Json(view)) = lock("demo", true).await else {
        panic!("locked");
    };
    assert!(view.locked);
    let Ok(Json(me)) = own_account(State(state.clone()), peer(), demo()).await else {
        panic!("it still signs in");
    };
    assert!(me.account.locked, "the page knows");

    let changed = change_password(
        State(state.clone()),
        peer(),
        demo(),
        Json(PasswordWireRequest {
            current: "demo-password".to_string(),
            new: "mine-now-1".to_string(),
        }),
    )
    .await;
    assert_eq!(status(changed), StatusCode::FORBIDDEN);
    assert!(state.accounts.accepts_password("demo", "demo-password"), "unchanged");
    let token = |name: &str| IssueTokenWireRequest {
        name: name.to_string(),
        expires: None,
    };
    assert_eq!(
        status(issue_own_token(State(state.clone()), peer(), demo(), Json(token("laptop"))).await),
        StatusCode::FORBIDDEN
    );
    let issued = issue_token_for(
        State(state.clone()),
        peer(),
        admin(),
        Path("demo".to_string()),
        Json(token("claude")),
    )
    .await;
    assert!(issued.is_ok(), "an administrator still issues its tokens");
    assert_eq!(
        status(revoke_own_token(State(state.clone()), peer(), demo(), Path("claude".to_string())).await),
        StatusCode::FORBIDDEN,
        "a visitor cannot take another's token away"
    );
    assert_eq!(status(lock("alice", true).await), StatusCode::BAD_REQUEST);

    let log = std::fs::read_to_string(dir.join("audit.log")).expect("audit");
    for action in ["password_change", "token_issue", "token_revoke"] {
        assert!(log.contains(&format!(r#""action":"{action}""#)), "{action}");
    }
    assert!(log.contains(r#""locked":{"from":"false","to":"true"}"#), "{log}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_last_admin_deletions_preserve_surviving_admins_private_assets() {
    let cfg = std::env::temp_dir().join(format!("zedis-bridge-store-{}", std::process::id()));
    std::fs::create_dir_all(&cfg).expect("cfg dir");
    zedis_core::fs::override_config_dir(cfg);
    zedis_connection::install_crypto_provider();
    zedis_connection::disable_keychain();

    let dir = scratch_dir();
    let store = std::sync::Arc::new(crate::accounts::MemoryAccounts::default());
    let state_a = AppState {
        accounts: Accounts::load(store.clone()).await.expect("accounts a"),
        servers: crate::store::Servers::in_memory_isolated_for_test(),
        ..state(&dir)
    };
    seat_alice(&state_a).await;
    state_a
        .accounts
        .make_admin("bob", Some(hash_password("bob-password").expect("hash")))
        .await
        .expect("bob admin");

    let state_b = AppState {
        accounts: Accounts::load(store).await.expect("accounts b"),
        servers: state_a.servers.clone(),
        ..state(&dir)
    };

    let alice_srv = entry(&state_a, Some("alice")).await;
    let bob_srv = entry(&state_b, Some("bob")).await;
    script(&state_a, "alice-priv", Some("alice")).await;
    script(&state_b, "bob-priv", Some("bob")).await;

    let del_bob = delete_account(
        State(state_a.clone()),
        peer(),
        basic("alice:alice-password"),
        Path("bob".to_string()),
        Some(Json(HandoverWireRequest {
            private: Disposition::HandTo("alice".to_string()),
        })),
    );
    let del_alice = delete_account(
        State(state_b.clone()),
        peer(),
        basic("bob:bob-password"),
        Path("alice".to_string()),
        Some(Json(HandoverWireRequest {
            private: Disposition::HandTo("bob".to_string()),
        })),
    );

    let (res_bob, res_alice) = tokio::join!(del_bob, del_alice);
    let (st_bob, st_alice) = (status(res_bob), status(res_alice));
    assert!(
        matches!(
            (st_bob, st_alice),
            (StatusCode::NO_CONTENT, StatusCode::CONFLICT) | (StatusCode::CONFLICT, StatusCode::NO_CONTENT)
        ),
        "expected one 204 and one 409 LastAdmin, got ({st_bob}, {st_alice})"
    );

    state_a.accounts.refresh().await.expect("refresh a");
    let (survivor, deleted, survivor_srv, deleted_srv, survivor_script, deleted_script) =
        if st_bob == StatusCode::NO_CONTENT {
            ("alice", "bob", &alice_srv.id, &bob_srv.id, "alice-priv", "bob-priv")
        } else {
            ("bob", "alice", &bob_srv.id, &alice_srv.id, "bob-priv", "alice-priv")
        };

    assert!(state_a.accounts.is_admin(survivor));
    assert!(!state_a.accounts.exists(deleted));
    assert_eq!(state_a.accounts.admin_count(), 1);
    assert_eq!(owner_of(&state_a, survivor_srv).await, Some(Some(survivor.to_string())));
    assert_eq!(owner_of(&state_a, deleted_srv).await, Some(Some(survivor.to_string())));
    assert_eq!(
        script_owner(&state_a, survivor_script).await,
        Some(Some(survivor.to_string()))
    );
    assert_eq!(
        script_owner(&state_a, deleted_script).await,
        Some(Some(survivor.to_string()))
    );

    let _ = std::fs::remove_dir_all(&dir);
}

struct FailingSwapServerBackend {
    inner: Arc<MemServerBackend>,
    fail_id: String,
}

impl ServerBackend for FailingSwapServerBackend {
    fn load_all(&self) -> StoreFuture<Vec<RedisServer>> {
        self.inner.load_all()
    }

    fn put_entry(&self, server: RedisServer) -> StoreFuture<()> {
        self.inner.put_entry(server)
    }

    fn swap_entry(&self, expected: RedisServer, replacement: Option<RedisServer>) -> StoreFuture<bool> {
        if expected.id == self.fail_id {
            return Box::pin(async { Ok(false) });
        }
        self.inner.swap_entry(expected, replacement)
    }
}

#[tokio::test]
async fn mid_handover_conflict_still_forgets_page_rows_and_records_account_deleted() {
    let cfg = std::env::temp_dir().join(format!("zedis-handover-fail-cfg-{}", std::process::id()));
    std::fs::create_dir_all(&cfg).expect("cfg dir");
    override_config_dir(cfg);
    install_crypto_provider();
    disable_keychain();

    let dir = scratch_dir();
    let backend = Arc::new(FailingSwapServerBackend {
        inner: Arc::new(MemServerBackend::default()),
        fail_id: "srv-conflict".to_string(),
    });
    let (mut state, names) = handover_state(&dir);
    state.servers = Servers::new_isolated_for_test(backend);
    seat_alice(&state).await;

    let ok_srv = RedisServer {
        id: "srv-a-ok".to_string(),
        name: "first".to_string(),
        host: "127.0.0.1".to_string(),
        port: 6379,
        owner: Some(names.bob.clone()),
        ..Default::default()
    };
    let conflict_srv = RedisServer {
        id: "srv-conflict".to_string(),
        name: "second".to_string(),
        host: "127.0.0.1".to_string(),
        port: 6380,
        owner: Some(names.bob.clone()),
        ..Default::default()
    };
    state.servers.put(ok_srv.clone()).await.expect("put ok");
    state.servers.put(conflict_srv.clone()).await.expect("put conflict");

    state
        .page_data
        .put_row_raw(
            names.bob.clone(),
            "favorites".to_string(),
            ok_srv.id.clone(),
            Some(r#"["secret-key"]"#.to_string()),
        )
        .await
        .expect("bob private row");
    assert!(
        !state
            .page_data
            .rows_for(&names.bob, false)
            .await
            .expect("rows before")
            .is_empty()
    );

    assert_eq!(delete(&state, &names.bob, None).await, StatusCode::CONFLICT);

    assert!(!state.accounts.exists(&names.bob), "account deletion committed");
    assert!(
        state
            .page_data
            .rows_for(&names.bob, false)
            .await
            .expect("rows after")
            .is_empty(),
        "private page_rows must be purged even when handover errors"
    );
    assert_eq!(owner_of(&state, &ok_srv.id).await, Some(Some("alice".to_string())));
    assert_eq!(
        owner_of(&state, &conflict_srv.id).await,
        Some(Some(names.bob.clone())),
        "failed server remains unsettled for orphan recovery"
    );

    let log = std::fs::read_to_string(dir.join("audit.log")).expect("audit");
    let deleted = log
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("json"))
        .find(|line| line["event"] == "account_deleted" && line["target"] == names.bob)
        .expect("account_deleted audit event must be recorded despite handover failure");
    assert_eq!(deleted["private"]["action"], "handed_to");
    assert_eq!(deleted["private"]["to"], "alice");
    assert_eq!(deleted["private"]["servers"], 1);

    let _ = std::fs::remove_dir_all(&dir);
}
