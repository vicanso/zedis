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

//! Bridge account, invitation, signup, handover, audit, and presence contracts (ADR 17 & 18).

use futures::future::BoxFuture;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::sync::{Arc, OnceLock};

/// A role on the bridge (ADR 17), as its account routes spell it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeRole {
    /// A full account that also manages the accounts and the invitations.
    Admin,
    Full,
    #[default]
    ReadOnly,
}

impl BridgeRole {
    /// Every role, in the order a picker offers them.
    pub const ALL: [BridgeRole; 3] = [Self::Admin, Self::Full, Self::ReadOnly];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Full => "full",
            Self::ReadOnly => "read_only",
        }
    }

    pub const fn name(self) -> &'static str {
        self.as_str()
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.as_str() == name)
    }
}

/// An MCP token of an account's (ADR 15) — its name, never the token.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BridgeToken {
    pub name: String,
    /// Unix seconds; `None` for one that does not expire.
    #[serde(default)]
    pub expires_at: Option<u64>,
    #[serde(default)]
    pub created_at: u64,
}

/// An account as the bridge describes it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BridgeAccount {
    pub name: String,
    pub role: BridgeRole,
    #[serde(default)]
    pub disabled: bool,
    /// Locked by an administrator — a demonstration's: it changes neither
    /// its password nor its tokens, and the bridge keeps no rows of its own
    /// for it.
    #[serde(default)]
    pub locked: bool,
    /// `false` for an account that signs in through the trusted proxy.
    #[serde(default)]
    pub has_password: bool,
    /// Whether TOTP two-factor authentication is active.
    #[serde(default)]
    pub mfa_enabled: bool,
    /// Which shared entries it sees (ADR 13); `None` is every one.
    #[serde(default)]
    pub servers: Option<Vec<String>>,
    #[serde(default)]
    pub tokens: Vec<BridgeToken>,
    #[serde(default)]
    pub created_at: u64,
}

/// The signed-in account, and whether the bridge believes a sign-in proxy —
/// which is when an invitation may be marked for it — and takes requests
/// for an account, which an administrator then answers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BridgeOwnAccount {
    #[serde(flatten)]
    pub account: BridgeAccount,
    #[serde(default)]
    pub proxy: bool,
    #[serde(default)]
    pub signup: bool,
}

/// A request for an account, waiting for an administrator (ADR 17, amended
/// 2026-10-18) — never its password.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BridgeSignup {
    pub id: String,
    /// The name it asks for.
    pub name: String,
    /// What the person wrote for the administrator.
    #[serde(default)]
    pub note: String,
    /// The address it came from.
    #[serde(default)]
    pub peer: Option<String>,
    /// Unix seconds.
    #[serde(default)]
    pub requested_at: u64,
    #[serde(default)]
    pub expires_at: u64,
    /// An account has this name already: it cannot be approved.
    #[serde(default)]
    pub name_taken: bool,
}

/// What an invitation does when its link is opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BridgeInviteKind {
    /// Registers an account with this role and these rules; `proxy`: as the
    /// name the sign-in proxy asserts, with no password.
    Register {
        role: BridgeRole,
        #[serde(default)]
        servers: Option<Vec<String>>,
        #[serde(default)]
        proxy: bool,
    },
    /// Sets a new password on `account`.
    Reset { account: String },
}

/// An open invitation — never its code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeInvite {
    pub id: String,
    #[serde(flatten)]
    pub kind: BridgeInviteKind,
    pub expires_at: u64,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub created_at: u64,
}

/// An invitation just made, with the code its link carries: shown once,
/// because the bridge keeps only its hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeNewInvite {
    #[serde(flatten)]
    pub invite: BridgeInvite,
    pub code: String,
}

/// What an administrator changes on an account; `None` leaves a setting as
/// it is, and `servers: Some(None)` clears the rules (every shared entry).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BridgeAccountChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<BridgeRole>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::wire::double_option"
    )]
    pub servers: Option<Option<Vec<String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,
}

/// One thing an account keeps to itself: a server entry or a saved script.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BridgeOwnedItem {
    pub id: String,
    #[serde(default)]
    pub name: String,
}

/// What an account keeps to itself on the bridge — what its deletion has to
/// say what becomes of.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BridgeOwned {
    #[serde(default)]
    pub servers: Vec<BridgeOwnedItem>,
    #[serde(default)]
    pub scripts: Vec<BridgeOwnedItem>,
}

impl BridgeOwned {
    pub fn is_empty(&self) -> bool {
        self.servers.is_empty() && self.scripts.is_empty()
    }
}

/// What an account deleted before handovers existed left behind, seen by
/// nobody since.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BridgeOrphans {
    pub owner: String,
    #[serde(flatten)]
    pub owned: BridgeOwned,
}

/// What an administrator asks the audit (ADR 18): every field narrows,
/// none is every line. `before` is the previous page's `next`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BridgeAuditQuery {
    pub account: Option<String>,
    pub event: Option<String>,
    /// A server entry's id.
    pub server: Option<String>,
    pub since_ms: Option<i64>,
    pub before: Option<String>,
}

/// Someone using the bridge now, as `GET /v1/clients` lists them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BridgeClient {
    pub account: String,
    /// `browser`, `basic` (a script with HTTP Basic), `token` (an MCP token)
    /// or `proxy` (signed in by the trusted proxy).
    pub kind: String,
    /// The MCP token's name, for a token client.
    pub token: Option<String>,
    /// The address of its last request, and what a proxy in front said.
    pub peer: Option<String>,
    pub forwarded_for: Option<String>,
    /// Unix seconds.
    pub seen_at: u64,
    /// The server entries it used within the window, the latest first, by
    /// name — only those the asker may see.
    pub servers: Vec<String>,
}

/// Who is using the bridge: every client with a request in the last
/// `window_secs`, the most recently seen first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BridgeClients {
    /// The bridge process that answered. Several bridges on one database
    /// each count their own.
    pub process: String,
    pub window_secs: u64,
    pub clients: Vec<BridgeClient>,
}

/// A page of the audit, newest first: each line the JSON object the bridge
/// kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BridgeAuditPage {
    pub lines: Vec<String>,
    /// Where the next, older page starts; `None` when there is none.
    pub next: Option<String>,
    /// The bridge read its file only so far back for this page.
    pub stopped_early: bool,
}

/// What becomes of what an account kept to itself (ADR 17).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeDisposition {
    /// It becomes this account's.
    HandTo(String),
    /// It becomes every account's — passwords saved in it included.
    Share,
    /// It goes too.
    Delete,
}

#[derive(Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum DispositionWireRef<'a> {
    HandTo { account: &'a str },
    Share,
    Delete,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum DispositionWireOwned {
    HandTo { account: String },
    Share,
    Delete,
}

impl Serialize for BridgeDisposition {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = match self {
            Self::HandTo(account) => DispositionWireRef::HandTo { account },
            Self::Share => DispositionWireRef::Share,
            Self::Delete => DispositionWireRef::Delete,
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for BridgeDisposition {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match DispositionWireOwned::deserialize(deserializer)? {
            DispositionWireOwned::HandTo { account } => Ok(Self::HandTo(account)),
            DispositionWireOwned::Share => Ok(Self::Share),
            DispositionWireOwned::Delete => Ok(Self::Delete),
        }
    }
}

/// Why an account request was refused, in the terms its page words it in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeAccountErrorKind {
    /// Not allowed (`403`): a wrong current password, or not an administrator.
    Refused,
    /// In the way of something (`409`): the last administrator, a token name
    /// already taken.
    Conflict,
    /// Not acceptable as asked (`400`): a short password, a bad rule.
    Invalid,
    /// Not there (`404`): an account or invitation someone else removed.
    NotFound,
    /// Too many failed attempts from this address (`429`).
    TooManyAttempts,
    /// Anything else, the bridge unreachable included.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeAccountError {
    pub kind: BridgeAccountErrorKind,
    /// The bridge's own words, for a refusal the page has no wording of.
    pub message: String,
}

impl BridgeAccountError {
    pub fn new(kind: BridgeAccountErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for BridgeAccountError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BridgeAccountError {}

pub type BridgeAccountResult<T> = BoxFuture<'static, Result<T, BridgeAccountError>>;

/// What `POST /v1/account/mfa/setup` returns for authenticator enrollment.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BridgeMfaSetup {
    pub secret: String,
    pub otpauth_uri: String,
}

/// The account page's requests (ADR 17, amended 2026-10-18).
pub trait BridgeAccounts: Send + Sync + 'static {
    fn account(&self) -> BridgeAccountResult<BridgeOwnAccount>;
    fn change_password(&self, current: String, new: String) -> BridgeAccountResult<()>;
    fn setup_mfa(&self) -> BridgeAccountResult<BridgeMfaSetup>;
    fn enable_mfa(&self, code: String) -> BridgeAccountResult<Vec<String>>;
    fn disable_mfa(&self, password: String, code: String) -> BridgeAccountResult<()>;
    fn reset_mfa(&self, name: String) -> BridgeAccountResult<()>;
    fn issue_token(
        &self,
        account: Option<String>,
        name: String,
        expires: Option<String>,
    ) -> BridgeAccountResult<String>;
    fn revoke_token(&self, account: Option<String>, name: String) -> BridgeAccountResult<()>;
    fn accounts(&self) -> BridgeAccountResult<Vec<BridgeAccount>>;
    fn update_account(&self, name: String, change: BridgeAccountChange) -> BridgeAccountResult<BridgeAccount>;
    fn owned(&self, name: String) -> BridgeAccountResult<BridgeOwned>;
    fn delete_account(&self, name: String, private: BridgeDisposition) -> BridgeAccountResult<()>;
    fn orphans(&self) -> BridgeAccountResult<Vec<BridgeOrphans>>;
    fn settle_orphans(&self, owner: String, private: BridgeDisposition) -> BridgeAccountResult<()>;
    fn audit(&self, query: BridgeAuditQuery) -> BridgeAccountResult<BridgeAuditPage>;
    fn clients(&self) -> BridgeAccountResult<BridgeClients>;
    fn reset_link(&self, name: String) -> BridgeAccountResult<BridgeNewInvite>;
    fn invites(&self) -> BridgeAccountResult<Vec<BridgeInvite>>;
    fn create_invite(
        &self,
        role: BridgeRole,
        servers: Option<Vec<String>>,
        proxy: bool,
        days: u64,
    ) -> BridgeAccountResult<BridgeNewInvite>;
    fn revoke_invite(&self, id: String) -> BridgeAccountResult<()>;
    fn signups(&self) -> BridgeAccountResult<Vec<BridgeSignup>>;
    fn approve_signup(
        &self,
        id: String,
        role: BridgeRole,
        servers: Option<Vec<String>>,
    ) -> BridgeAccountResult<BridgeAccount>;
    fn reject_signup(&self, id: String) -> BridgeAccountResult<()>;
    fn invite_link(&self, code: &str) -> String;
}

static ACCOUNTS: OnceLock<Arc<dyn BridgeAccounts>> = OnceLock::new();

/// Install the account requests. The first call wins.
pub fn set_bridge_accounts(accounts: Arc<dyn BridgeAccounts>) {
    if ACCOUNTS.set(accounts).is_err() {
        tracing::warn!("the bridge accounts were already installed; keeping the first");
    }
}

/// The installed account requests, or `None` — on the desktop, always.
pub fn bridge_accounts() -> Option<Arc<dyn BridgeAccounts>> {
    ACCOUNTS.get().cloned()
}
