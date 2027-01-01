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

//! Native OpenID Connect login with Authorization Code + PKCE (`S256`),
//! JWKS verification, group-to-role mapping, and optional JIT provisioning.

mod handlers;
mod jwt;

pub(crate) use handlers::{callback, start};

use crate::accounts::Role;
use crate::auth::same;
use crate::flag;
use jwt::{
    CLOCK_SKEW_SECS, ClaimExpectations, DEFAULT_JWKS_COOLDOWN, DiscoveryDoc, Jwk, JwksCache, JwksDoc, b64u_encode,
    verify_id_token,
};
use serde::Deserialize;
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub(crate) const ISSUER_ENV: &str = "ZEDIS_BRIDGE_OIDC_ISSUER";
pub(crate) const CLIENT_ID_ENV: &str = "ZEDIS_BRIDGE_OIDC_CLIENT_ID";
pub(crate) const CLIENT_SECRET_ENV: &str = "ZEDIS_BRIDGE_OIDC_CLIENT_SECRET";
pub(crate) const REDIRECT_URL_ENV: &str = "ZEDIS_BRIDGE_OIDC_REDIRECT_URL";
pub(crate) const LABEL_ENV: &str = "ZEDIS_BRIDGE_OIDC_LABEL";
pub(crate) const SCOPES_ENV: &str = "ZEDIS_BRIDGE_OIDC_SCOPES";
pub(crate) const USERNAME_CLAIM_ENV: &str = "ZEDIS_BRIDGE_OIDC_USERNAME_CLAIM";
pub(crate) const GROUPS_CLAIM_ENV: &str = "ZEDIS_BRIDGE_OIDC_GROUPS_CLAIM";
pub(crate) const JIT_ENV: &str = "ZEDIS_BRIDGE_OIDC_JIT";
pub(crate) const DEFAULT_ROLE_ENV: &str = "ZEDIS_BRIDGE_OIDC_DEFAULT_ROLE";
pub(crate) const ROLE_MAP_ENV: &str = "ZEDIS_BRIDGE_OIDC_ROLE_MAP";

pub(crate) const DEFAULT_LABEL: &str = "SSO";
pub(crate) const DEFAULT_SCOPES: &str = "openid email profile";
pub(crate) const DEFAULT_USERNAME_CLAIM: &str = "email";
pub(crate) const DEFAULT_GROUPS_CLAIM: &str = "groups";
pub(crate) const DEFAULT_ROLE_STR: &str = "read_only";

const STATE_COOKIE_NAME: &str = "zedis_oidc_state";
const PENDING_TTL: Duration = Duration::from_secs(300);
const MAX_PENDING_AUTHS: usize = 1000;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// Raw CLI / environment OIDC settings carried in [`crate::BridgeServerConfig`].
#[derive(Clone, Default)]
pub struct OidcSettings {
    pub issuer: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub redirect_url: Option<String>,
    pub label: Option<String>,
    pub scopes: Option<String>,
    pub username_claim: Option<String>,
    pub groups_claim: Option<String>,
    pub jit: bool,
    pub default_role: Option<String>,
    pub role_map: Option<String>,
}

impl fmt::Debug for OidcSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OidcSettings")
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret.as_ref().map(|_| "[REDACTED]"))
            .field("redirect_url", &self.redirect_url)
            .field("label", &self.label)
            .field("scopes", &self.scopes)
            .field("username_claim", &self.username_claim)
            .field("groups_claim", &self.groups_claim)
            .field("jit", &self.jit)
            .field("default_role", &self.default_role)
            .field("role_map", &self.role_map)
            .finish()
    }
}

fn env_setting(flag_name: &str, env_name: &str) -> Option<String> {
    flag(flag_name)
        .or_else(|| std::env::var(env_name).ok())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

impl OidcSettings {
    pub fn from_env_and_args() -> Self {
        let jit = std::env::args().any(|a| a == "--oidc-jit")
            || std::env::var(JIT_ENV)
                .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
        Self {
            issuer: env_setting("--oidc-issuer", ISSUER_ENV),
            client_id: env_setting("--oidc-client-id", CLIENT_ID_ENV),
            client_secret: env_setting("--oidc-client-secret", CLIENT_SECRET_ENV),
            redirect_url: env_setting("--oidc-redirect-url", REDIRECT_URL_ENV),
            label: env_setting("--oidc-label", LABEL_ENV),
            scopes: env_setting("--oidc-scopes", SCOPES_ENV),
            username_claim: env_setting("--oidc-username-claim", USERNAME_CLAIM_ENV),
            groups_claim: env_setting("--oidc-groups-claim", GROUPS_CLAIM_ENV),
            jit,
            default_role: env_setting("--oidc-default-role", DEFAULT_ROLE_ENV),
            role_map: env_setting("--oidc-role-map", ROLE_MAP_ENV),
        }
    }
}

/// Validated OIDC configuration resolved once at bridge startup.
#[derive(Clone)]
pub(crate) struct OidcConfig {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub redirect_url: String,
    pub label: String,
    pub scopes: String,
    pub username_claim: String,
    pub groups_claim: String,
    pub jit: bool,
    pub default_role: Role,
    pub role_map: HashMap<String, Role>,
}

impl fmt::Debug for OidcConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OidcConfig")
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret.as_ref().map(|_| "[REDACTED]"))
            .field("redirect_url", &self.redirect_url)
            .field("label", &self.label)
            .field("scopes", &self.scopes)
            .field("username_claim", &self.username_claim)
            .field("groups_claim", &self.groups_claim)
            .field("jit", &self.jit)
            .field("default_role", &self.default_role)
            .field("role_map", &self.role_map)
            .finish()
    }
}

pub(crate) fn parse_role(raw: &str) -> Result<Role, String> {
    match raw.trim() {
        "admin" => Ok(Role::Admin),
        "full" => Ok(Role::Full),
        "read_only" => Ok(Role::ReadOnly),
        other => Err(format!(
            "unknown OIDC role `{other}` (expected admin, full, or read_only)"
        )),
    }
}

pub(crate) fn parse_role_map(raw: &str) -> Result<HashMap<String, Role>, String> {
    let mut map = HashMap::new();
    for entry in raw.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            return Err("invalid --oidc-role-map: empty mapping entry".to_string());
        }
        let Some((group, role)) = entry.split_once('=') else {
            return Err(format!("invalid --oidc-role-map entry `{entry}`: expected group=role"));
        };
        let group = group.trim();
        if group.is_empty() {
            return Err("invalid --oidc-role-map: empty group name".to_string());
        }
        map.insert(group.to_string(), parse_role(role)?);
    }
    if map.is_empty() {
        return Err("invalid --oidc-role-map: expected at least one group=role entry".to_string());
    }
    Ok(map)
}

fn validate_http_url(label: &str, value: &str) -> Result<String, String> {
    let trimmed = value.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) || trimmed.len() <= 8 {
        return Err(format!("{label} must be an http:// or https:// URL"));
    }
    Ok(trimmed.to_string())
}

impl OidcConfig {
    pub(crate) fn from_settings(settings: &OidcSettings) -> Result<Option<Self>, String> {
        let default_role = match settings.default_role.as_deref() {
            Some(raw) => parse_role(raw)?,
            None => Role::ReadOnly,
        };
        let role_map = match settings.role_map.as_deref() {
            Some(raw) => parse_role_map(raw)?,
            None => HashMap::new(),
        };

        let any_set = settings.issuer.is_some()
            || settings.client_id.is_some()
            || settings.client_secret.is_some()
            || settings.redirect_url.is_some()
            || settings.jit
            || settings.role_map.is_some();
        if !any_set {
            return Ok(None);
        }

        let issuer = settings
            .issuer
            .as_deref()
            .ok_or("--oidc-issuer is required when OIDC is enabled")?;
        let issuer = validate_http_url("--oidc-issuer", issuer)?;
        let client_id = settings
            .client_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("--oidc-client-id is required when OIDC is enabled")?
            .to_string();
        let redirect_url = settings
            .redirect_url
            .as_deref()
            .ok_or("--oidc-redirect-url is required when OIDC is enabled")?;
        let redirect_url = validate_http_url("--oidc-redirect-url", redirect_url)?;

        let pick = |opt: &Option<String>, default: &str| {
            opt.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(default)
                .to_string()
        };

        Ok(Some(Self {
            issuer,
            client_id,
            client_secret: settings
                .client_secret
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            redirect_url,
            label: pick(&settings.label, DEFAULT_LABEL),
            scopes: pick(&settings.scopes, DEFAULT_SCOPES),
            username_claim: pick(&settings.username_claim, DEFAULT_USERNAME_CLAIM),
            groups_claim: pick(&settings.groups_claim, DEFAULT_GROUPS_CLAIM),
            jit: settings.jit,
            default_role,
            role_map,
        }))
    }

    pub(crate) fn resolve_mapped_role(&self, groups: &[String]) -> Option<Role> {
        let rank = |role: Role| match role {
            Role::ReadOnly => 0u8,
            Role::Full => 1,
            Role::Admin => 2,
        };
        let mut best: Option<Role> = None;
        for group in groups {
            if let Some(&role) = self.role_map.get(group)
                && best.is_none_or(|prev| rank(role) > rank(prev))
            {
                best = Some(role);
            }
        }
        best
    }
}

#[derive(Clone, Debug)]
struct PendingAuth {
    cookie_token: String,
    nonce: String,
    code_verifier: String,
    created_at: Instant,
    expires_at: Instant,
}

struct PendingAuthStore {
    entries: HashMap<String, PendingAuth>,
    max_entries: usize,
    ttl: Duration,
}

impl PendingAuthStore {
    fn new(max_entries: usize, ttl: Duration) -> Self {
        Self {
            entries: HashMap::new(),
            max_entries,
            ttl,
        }
    }

    fn insert(&mut self, state: String, cookie_token: String, nonce: String, code_verifier: String, now: Instant) {
        self.entries.retain(|_, entry| entry.expires_at > now);
        while self.entries.len() >= self.max_entries {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.created_at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.entries.remove(&oldest_key);
        }
        self.entries.insert(
            state,
            PendingAuth {
                cookie_token,
                nonce,
                code_verifier,
                created_at: now,
                expires_at: now + self.ttl,
            },
        );
    }

    fn consume(&mut self, state: &str, cookie_token: &str, now: Instant) -> Option<PendingAuth> {
        let entry = self.entries.remove(state)?;
        if entry.expires_at <= now {
            return None;
        }
        if !same(entry.cookie_token.as_bytes(), cookie_token.as_bytes()) {
            return None;
        }
        Some(entry)
    }
}

/// Live OIDC service shared across Axum handlers in [`AppState`].
pub struct OidcService {
    config: OidcConfig,
    agent: ureq::Agent,
    discovery: Mutex<Option<DiscoveryDoc>>,
    jwks: Mutex<JwksCache>,
    pending: Mutex<PendingAuthStore>,
}

impl OidcService {
    pub(crate) fn from_settings(settings: &OidcSettings) -> Result<Option<Arc<Self>>, String> {
        let Some(config) = OidcConfig::from_settings(settings)? else {
            return Ok(None);
        };
        Ok(Some(Self::new(config)))
    }

    pub(crate) fn new(config: OidcConfig) -> Arc<Self> {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(HTTP_TIMEOUT))
            .http_status_as_error(false)
            .build()
            .new_agent();
        Arc::new(Self {
            config,
            agent,
            discovery: Mutex::new(None),
            jwks: Mutex::new(JwksCache::new(DEFAULT_JWKS_COOLDOWN)),
            pending: Mutex::new(PendingAuthStore::new(MAX_PENDING_AUTHS, PENDING_TTL)),
        })
    }

    pub(crate) fn label(&self) -> &str {
        &self.config.label
    }

    fn discovery_sync(&self) -> Result<DiscoveryDoc, String> {
        if let Some(doc) = self.discovery.lock().unwrap_or_else(PoisonError::into_inner).clone() {
            return Ok(doc);
        }
        let url = format!(
            "{}/.well-known/openid-configuration",
            self.config.issuer.trim_end_matches('/')
        );
        let mut resp = self
            .agent
            .get(&url)
            .call()
            .map_err(|e| format!("OIDC discovery request failed: {e}"))?;
        let status = resp.status();
        let body = resp.body_mut().read_to_string().unwrap_or_default();
        if !status.is_success() {
            return Err(format!("OIDC discovery returned HTTP {status}"));
        }
        let doc: DiscoveryDoc = serde_json::from_str(&body).map_err(|e| format!("invalid OIDC discovery JSON: {e}"))?;
        if doc.issuer.trim_end_matches('/') != self.config.issuer.trim_end_matches('/') {
            return Err(format!("OIDC discovery issuer mismatch: {}", doc.issuer));
        }
        let _ = validate_http_url("authorization_endpoint", &doc.authorization_endpoint)?;
        let _ = validate_http_url("token_endpoint", &doc.token_endpoint)?;
        let _ = validate_http_url("jwks_uri", &doc.jwks_uri)?;

        *self.discovery.lock().unwrap_or_else(PoisonError::into_inner) = Some(doc.clone());
        Ok(doc)
    }

    fn fetch_jwks_sync(&self, jwks_uri: &str) -> Result<Vec<Jwk>, String> {
        let mut resp = self
            .agent
            .get(jwks_uri)
            .call()
            .map_err(|e| format!("OIDC JWKS request failed: {e}"))?;
        let status = resp.status();
        let body = resp.body_mut().read_to_string().unwrap_or_default();
        if !status.is_success() {
            return Err(format!("OIDC JWKS endpoint returned HTTP {status}"));
        }
        let doc: JwksDoc = serde_json::from_str(&body).map_err(|e| format!("invalid OIDC JWKS JSON: {e}"))?;
        Ok(doc.keys)
    }

    fn exchange_and_verify_sync(
        &self,
        discovery: &DiscoveryDoc,
        code: &str,
        pending: &PendingAuth,
        now_secs: u64,
    ) -> Result<Map<String, Value>, String> {
        let mut params = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", self.config.redirect_url.as_str()),
            ("client_id", self.config.client_id.as_str()),
            ("code_verifier", pending.code_verifier.as_str()),
        ];
        if let Some(secret) = self.config.client_secret.as_deref() {
            params.push(("client_secret", secret));
        }
        let body = encode_form_params(&params);
        let mut resp = self
            .agent
            .post(&discovery.token_endpoint)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .send(body.as_str())
            .map_err(|e| format!("OIDC token exchange failed: {e}"))?;
        let status = resp.status();
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        if !status.is_success() {
            return Err(format!("OIDC token endpoint returned HTTP {status}"));
        }
        let token_resp: TokenResponse =
            serde_json::from_str(&text).map_err(|e| format!("invalid OIDC token JSON: {e}"))?;
        let id_token = token_resp.id_token.ok_or("OIDC token response missing id_token")?;

        let expect = ClaimExpectations {
            issuer: &discovery.issuer,
            client_id: &self.config.client_id,
            nonce: &pending.nonce,
            now_secs,
            clock_skew_secs: CLOCK_SKEW_SECS,
        };
        let mut cache = self.jwks.lock().unwrap_or_else(PoisonError::into_inner);
        verify_id_token(&id_token, &mut cache, &expect, || {
            self.fetch_jwks_sync(&discovery.jwks_uri)
        })
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    id_token: Option<String>,
}

fn random_token() -> String {
    let mut raw = [0u8; 32];
    raw[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    raw[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    b64u_encode(&raw)
}

/// RFC 7636 S256 code challenge: `BASE64URL-UNPADDED(SHA256(code_verifier))`.
pub(crate) fn pkce_s256_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    b64u_encode(&digest)
}

fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            other => {
                use std::fmt::Write as _;
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

fn encode_form_params(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn unix_secs_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests;
