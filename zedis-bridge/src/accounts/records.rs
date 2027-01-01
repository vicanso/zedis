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

//! What the accounts are made of: the records a store keeps — an account, its
//! MCP tokens, an invitation, a request for an account — the views the pages
//! are shown, and the words a change is said in ([`AccountOp`],
//! [`AccountChange`], [`AccountError`]).

use super::*;
pub use zedis_connection::{
    BridgeAccount as AccountView, BridgeAccountChange as AccountChange, BridgeInviteKind as InviteKind,
    BridgeRole as Role, BridgeToken as TokenView,
};

/// One account as a store keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountRecord {
    pub name: String,
    pub role: Role,
    /// The password's Argon2id hash, in PHC form; `None` for an account only
    /// a reverse proxy signs in.
    pub password: Option<String>,
    /// The server rules of ADR 13 as written (`"prod-*:ro"`); `None` is
    /// every shared entry.
    pub servers: Option<Vec<String>>,
    /// Tokens for the MCP entry point (ADR 15); a read-only account's only.
    pub tokens: Vec<TokenRecord>,
    pub disabled: bool,
    /// Set by an administrator for an account many people sign in to — a
    /// demonstration's: it may not change its own password or tokens, and
    /// the bridge keeps no rows of its own for it (favorites, history,
    /// preferences), so no visitor changes what the next one finds. Never
    /// an administrator's.
    pub locked: bool,
    /// Bumped by every change of password, role, rules or state: a login
    /// carries the version it was opened under and lapses when they differ.
    pub version: u64,
    /// Unix seconds.
    pub created_at: u64,
    /// Sealed Base32 TOTP secret (master-key AES-GCM) once MFA is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mfa_secret_sealed: Option<String>,
    /// Sealed Base32 TOTP secret waiting to be verified by `/v1/account/mfa/enable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mfa_pending_sealed: Option<String>,
    /// SHA-256 hex digests of remaining single-use `xxxx-xxxx` recovery codes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mfa_recovery_hashes: Vec<String>,
    /// Highest verified TOTP 30s time step (replay guard).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mfa_last_step: Option<u64>,
}

/// One MCP token as a store keeps it: what it is called and the SHA-256 of
/// it. The token itself is shown once and never stored — it is 244 random
/// bits, so a plain hash keeps it as safe as a slow one would.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TokenRecord {
    /// What the audit log calls it: the machine or the client it was made
    /// for (`claude-laptop`).
    pub name: String,
    /// Lowercase hex.
    pub sha256: String,
    /// Unix seconds from which it is refused; `None` never expires.
    pub expires_at: Option<u64>,
    pub created_at: u64,
}

/// One open invitation as a store keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteRecord {
    /// What the administrators' list and the audit log call it.
    pub id: String,
    /// SHA-256 of the code its link carries, lowercase hex — the code
    /// itself is never kept.
    pub code_sha256: String,
    #[serde(flatten)]
    pub kind: InviteKind,
    /// Unix seconds from which it is refused.
    pub expires_at: u64,
    pub created_by: String,
    pub created_at: u64,
}

/// A request for an account, as a store keeps it until an administrator
/// answers it or it expires. It signs nobody in and reserves no name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SignupRecord {
    pub id: String,
    /// The name it asks for, checked against the accounts only at approval.
    pub name: String,
    /// The password's Argon2id hash, in PHC form: the approved account's.
    pub password: String,
    /// What the person wrote for the administrator.
    pub note: String,
    /// The address it came from, for the administrator to weigh.
    pub peer: Option<String>,
    /// Unix seconds.
    pub requested_at: u64,
    /// Unix seconds from which it is forgotten.
    pub expires_at: u64,
}

impl AccountRecord {
    /// Projects this stored record into the public API view (omitting secrets).
    pub fn to_view(&self) -> AccountView {
        AccountView {
            name: self.name.clone(),
            role: self.role,
            disabled: self.disabled,
            locked: self.locked,
            has_password: self.password.is_some(),
            mfa_enabled: self.mfa_secret_sealed.is_some(),
            servers: self.servers.clone(),
            tokens: self
                .tokens
                .iter()
                .map(|t| TokenView {
                    name: t.name.clone(),
                    expires_at: t.expires_at,
                    created_at: t.created_at,
                })
                .collect(),
            created_at: self.created_at,
        }
    }
}

/// Why a change was not made.
#[derive(Debug)]
pub enum AccountError {
    NotFound,
    NameTaken,
    BadName(String),
    BadPassword(String),
    /// Used, revoked, expired, or never was — not told apart, so a code
    /// cannot be probed for which.
    InviteInvalid,
    /// It would leave the bridge without a live administrator.
    LastAdmin,
    /// Tokens belong to read-only accounts (ADR 15).
    NotReadOnly,
    TokenNameTaken,
    BadRule(String),
    /// [`MAX_SIGNUPS`] requests are waiting already.
    TooManySignups,
    /// An administrator would be locked: it could not change its own
    /// password.
    LockedAdmin,
    InvalidHandover(String),
    MfaAlreadyEnabled,
    MfaNotPending,
    MfaNotEnabled,
    MfaCodeInvalid,
    Store(io::Error),
}

impl std::fmt::Display for AccountError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AccountError::NotFound => write!(f, "there is no such account"),
            AccountError::NameTaken => write!(f, "that name is taken"),
            AccountError::BadName(m) | AccountError::BadPassword(m) | AccountError::BadRule(m) => write!(f, "{m}"),
            AccountError::InviteInvalid => {
                write!(f, "this invitation is not valid: used, revoked or expired")
            }
            AccountError::LastAdmin => write!(f, "the bridge would be left without an administrator"),
            AccountError::NotReadOnly => {
                write!(
                    f,
                    "tokens are for read-only accounts: the MCP entry point takes no other"
                )
            }
            AccountError::TokenNameTaken => write!(f, "this account already has a token by that name"),
            AccountError::LockedAdmin => {
                write!(
                    f,
                    "an administrator cannot be locked: it could not change its own password"
                )
            }
            AccountError::TooManySignups => {
                write!(f, "too many requests are waiting for an administrator; try again later")
            }
            AccountError::InvalidHandover(m) => write!(f, "{m}"),
            AccountError::MfaAlreadyEnabled => {
                write!(f, "two-factor authentication is already enabled")
            }
            AccountError::MfaNotPending => {
                write!(f, "no two-factor setup is waiting to be confirmed")
            }
            AccountError::MfaNotEnabled => {
                write!(f, "two-factor authentication is not enabled")
            }
            AccountError::MfaCodeInvalid => {
                write!(f, "the verification code is not right")
            }
            AccountError::Store(e) => write!(f, "the accounts could not be saved: {e}"),
        }
    }
}

impl std::error::Error for AccountError {}

/// What an `Authorization: Basic …` credential pair comes to.
#[derive(Debug, PartialEq, Eq)]
pub enum Basic {
    Accepted(String),
    /// The name it tried, for the throttle and the log.
    Refused(String),
}

/// One change, as the store and the memory both apply it.
#[derive(Clone, Debug)]
pub enum AccountOp {
    PutAccount(AccountRecord),
    RemoveAccount(String),
    PutInvite(InviteRecord),
    RemoveInvite(String),
    PutSignup(SignupRecord),
    RemoveSignup(String),
}
