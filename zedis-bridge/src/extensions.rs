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

//! Neutral open-core extension seams for downstream `zedis-bridge` binaries.
//!
//! This module defines trait boundaries without prescribing specific external
//! protocols (such as OIDC, SCIM, ticket approval systems, or fleet policy
//! servers):
//! - [`AuthProvider`] for external request authentication and mounted routes.
//! - [`ApprovalHook`] for external pre-flight approval of write-lock unlocks
//!   and write/administrative commands.
//! - [`PolicySource`] for dynamic runtime policy overrides.
//! - [`BridgeExtensions`] to assemble them into [`crate::api::AppState`] and
//!   [`crate::serve_with_extensions`].

#[cfg(test)]
mod tests;

use crate::accounts::{Accounts, Role};
use crate::audit::Audit;
use crate::auth::{CookiePolicy, Logins, Throttle};
use crate::presence::Presence;
use crate::store::{Servers, StoreFuture};
use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

/// Authenticated external identity returned by [`AuthProvider::authenticate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalAuth {
    /// Account name in the bridge's [`Accounts`] store.
    pub account: String,
    /// Optional auth mechanism label recorded in audit logs (`Origin::auth`).
    /// Defaults to `"external"` when `None`.
    pub method: Option<&'static str>,
}

impl ExternalAuth {
    pub fn new(account: impl Into<String>) -> Self {
        Self {
            account: account.into(),
            method: None,
        }
    }

    pub fn with_method(mut self, method: &'static str) -> Self {
        self.method = Some(method);
        self
    }
}

/// Outcome of an [`AuthProvider::authenticate`] check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalAuthOutcome {
    /// This provider does not handle the request; continue with built-in auth
    /// (HTTP Basic, login cookie, etc.).
    Pass,
    /// Request authenticated as the named external identity.
    Authenticated(ExternalAuth),
    /// Reject the request immediately with the given HTTP status and message.
    Reject { status: StatusCode, message: String },
}

/// Bridge handles passed to [`AuthProvider::extra_routes`] when mounting
/// extension HTTP routes into [`crate::api::router`].
#[derive(Clone)]
pub struct ExtensionContext {
    pub accounts: Accounts,
    pub logins: Logins,
    pub audit: Audit,
    pub servers: Servers,
    pub base_path: String,
    pub cookie: CookiePolicy,
    pub throttle: Throttle,
    pub presence: Presence,
}

/// Pluggable authentication seam consulted during request authorization.
pub trait AuthProvider: Send + Sync {
    /// Inspect request headers and peer address before falling back to Basic or
    /// cookie authentication.
    fn authenticate(&self, headers: &HeaderMap, peer: SocketAddr) -> StoreFuture<ExternalAuthOutcome>;

    /// Optional extra HTTP routes merged into [`crate::api::router`].
    ///
    /// Implementations must mount paths under `base_path` (for example
    /// `format!("{base_path}/v1/auth/callback")`, where `base_path` is `""` for
    /// root or `"/prefix"` without trailing slash) and must not attach a
    /// `.fallback(...)`.
    fn extra_routes(&self, _base_path: &str, _ctx: &ExtensionContext) -> Option<Router> {
        None
    }
}

impl<T: AuthProvider + ?Sized> AuthProvider for Arc<T> {
    fn authenticate(&self, headers: &HeaderMap, peer: SocketAddr) -> StoreFuture<ExternalAuthOutcome> {
        (**self).authenticate(headers, peer)
    }

    fn extra_routes(&self, base_path: &str, ctx: &ExtensionContext) -> Option<Router> {
        (**self).extra_routes(base_path, ctx)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct NoopAuthProvider;

impl AuthProvider for NoopAuthProvider {
    fn authenticate(&self, _headers: &HeaderMap, _peer: SocketAddr) -> StoreFuture<ExternalAuthOutcome> {
        Box::pin(async { Ok(ExternalAuthOutcome::Pass) })
    }
}

/// Outcome of an [`ApprovalHook`] check before unlocking writes or executing a
/// write/administrative command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalDecision {
    /// Proceed with the operation.
    Allow,
    /// Require external approval before proceeding (HTTP 428 with `reason`
    /// and optional `reference`).
    RequireApproval { reason: String, reference: Option<String> },
    /// Deny the operation outright (HTTP 403 with `reason`).
    Deny { reason: String },
}

/// Context passed to [`ApprovalHook::before_unlock`].
#[derive(Clone, Debug)]
pub struct ApprovalContext {
    pub account: String,
    pub role: Option<Role>,
    pub server_id: String,
    pub server_name: String,
    pub server_host: String,
    pub server_port: u16,
    pub tag: Option<String>,
    pub is_production: bool,
    pub confirm: String,
    pub window: Duration,
    pub headers: HeaderMap,
    pub peer: Option<String>,
    pub forwarded_for: Option<String>,
    pub auth: Option<&'static str>,
}

/// Context passed to [`ApprovalHook::before_command`].
#[derive(Clone, Debug)]
pub struct CommandApprovalContext {
    pub account: String,
    pub role: Option<Role>,
    pub server_id: String,
    pub server_name: String,
    pub server_host: String,
    pub server_port: u16,
    pub tag: Option<String>,
    pub is_production: bool,
    pub db: usize,
    pub command: String,
    /// Arguments with known credential slots redacted.
    pub args: Vec<String>,
    pub is_admin: bool,
    pub danger_kind: Option<String>,
    pub unlocked: bool,
    pub confirm: Option<String>,
    pub headers: HeaderMap,
    pub peer: Option<String>,
    pub forwarded_for: Option<String>,
    pub auth: Option<&'static str>,
}

/// Pluggable pre-flight approval hook for write-lock unlocks and write or
/// administrative commands.
pub trait ApprovalHook: Send + Sync {
    /// Consulted on `POST /v1/servers/{id}/unlock` after RBAC, visibility, and
    /// confirmation checks pass.
    fn before_unlock(&self, _ctx: &ApprovalContext) -> StoreFuture<ApprovalDecision> {
        Box::pin(async { Ok(ApprovalDecision::Allow) })
    }

    /// Consulted before forwarding each write or administrative command after
    /// RBAC, visibility, and built-in confirmation checks pass.
    fn before_command(&self, _ctx: &CommandApprovalContext) -> StoreFuture<ApprovalDecision> {
        Box::pin(async { Ok(ApprovalDecision::Allow) })
    }
}

impl<T: ApprovalHook + ?Sized> ApprovalHook for Arc<T> {
    fn before_unlock(&self, ctx: &ApprovalContext) -> StoreFuture<ApprovalDecision> {
        (**self).before_unlock(ctx)
    }

    fn before_command(&self, ctx: &CommandApprovalContext) -> StoreFuture<ApprovalDecision> {
        (**self).before_command(ctx)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct NoopApprovalHook;

impl ApprovalHook for NoopApprovalHook {}

/// Dynamic runtime policy snapshot returned by [`PolicySource::policy`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgePolicy {
    /// Overrides `--audit-writes` when `Some(...)`; `None` preserves startup flag.
    pub force_audit_writes: Option<bool>,
    /// Caps [`zedis_connection::WRITE_UNLOCK_SECS`] when `Some(...)`.
    pub max_unlock_window: Option<Duration>,
    /// Forces every account and server into read-only mode when `true`.
    pub global_read_only: bool,
    /// Enables or disables `POST /v1/mcp`.
    pub mcp_enabled: bool,
}

impl Default for BridgePolicy {
    fn default() -> Self {
        Self {
            force_audit_writes: None,
            max_unlock_window: None,
            global_read_only: false,
            mcp_enabled: true,
        }
    }
}

/// Pluggable dynamic policy source consulted on request paths.
pub trait PolicySource: Send + Sync {
    fn policy(&self) -> BridgePolicy;
}

impl<T: PolicySource + ?Sized> PolicySource for Arc<T> {
    fn policy(&self) -> BridgePolicy {
        (**self).policy()
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct NoopPolicySource;

impl PolicySource for NoopPolicySource {
    fn policy(&self) -> BridgePolicy {
        BridgePolicy::default()
    }
}

/// Bundle of extension hooks installed on a bridge instance.
#[derive(Clone)]
pub struct BridgeExtensions {
    auth_provider: Arc<dyn AuthProvider>,
    approval_hook: Arc<dyn ApprovalHook>,
    policy_source: Arc<dyn PolicySource>,
}

impl Default for BridgeExtensions {
    fn default() -> Self {
        Self {
            auth_provider: Arc::new(NoopAuthProvider),
            approval_hook: Arc::new(NoopApprovalHook),
            policy_source: Arc::new(NoopPolicySource),
        }
    }
}

impl BridgeExtensions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_auth_provider(mut self, provider: impl AuthProvider + 'static) -> Self {
        self.auth_provider = Arc::new(provider);
        self
    }

    pub fn with_approval_hook(mut self, hook: impl ApprovalHook + 'static) -> Self {
        self.approval_hook = Arc::new(hook);
        self
    }

    pub fn with_policy_source(mut self, source: impl PolicySource + 'static) -> Self {
        self.policy_source = Arc::new(source);
        self
    }

    pub fn auth_provider(&self) -> &dyn AuthProvider {
        self.auth_provider.as_ref()
    }

    pub fn approval_hook(&self) -> &dyn ApprovalHook {
        self.approval_hook.as_ref()
    }

    pub fn policy_source(&self) -> &dyn PolicySource {
        self.policy_source.as_ref()
    }
}
