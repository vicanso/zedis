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

use crate::error::Error;
#[cfg(not(target_family = "wasm"))]
use crate::string::{decrypt, decrypt_with_key, encrypt, encrypt_with_key};
use arc_swap::ArcSwap;
use indexmap::IndexMap;
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
#[cfg(not(target_family = "wasm"))]
use redis::{ClientTlsConfig, TlsCertificates};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(not(target_family = "wasm"))]
use smol::unblock;
use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
#[cfg(not(target_family = "wasm"))]
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_family = "wasm"))]
use tracing::{debug, error, info, warn};
use url::Url;
use uuid::Uuid;
#[cfg(not(target_family = "wasm"))]
use zedis_core::env::is_development;
// The saved server list lives in a file. In the browser there is none: the
// bridge holds the list and the page asks it over HTTP (ADR 9).
#[cfg(not(target_family = "wasm"))]
use zedis_core::fs::{
    ConfigRecovery, get_or_create_config_dir, load_config_with_recovery, resolve_path, write_file_atomic_with_backup,
};
use zedis_core::string::{bracket_ipv6, split_host_port, split_host_port_or, strip_ipv6_brackets};

type Result<T, E = Error> = std::result::Result<T, E>;

// Reading TLS material — PEM from a field or a file, an encrypted client
// key — is the desktop's and the bridge's business: the browser build never
// dials TLS itself. One gated module rather than a gate per item.
#[cfg(not(target_family = "wasm"))]
mod tls;

mod cloud_import;
mod form;
mod store;
mod transfer;
mod uri;

#[cfg(not(target_family = "wasm"))]
pub(crate) use form::parse_ssh_jump_spec;
pub use form::{
    MAX_SSH_HOPS, SshJumpValidationError, TAG_ENV_LABELS, form_fields_from_pasted_host, tag_color_index,
    validate_ssh_jump, writes_index,
};
pub use store::{get_server, get_server_groups, get_servers, save_servers, set_servers_cache};
#[cfg(not(target_family = "wasm"))]
pub use store::{
    open_server_secrets, read_servers_file, reencrypt_server_secrets, seal_server_secrets,
    seal_server_secrets_with_key, servers_toml_redacted,
};
pub use transfer::ImportError;
pub use uri::is_connection_uri;
use uri::{parse_url, scheme_tls};

/// Keys asked for per `SCAN` when neither the entry nor Settings names a
/// number.
pub const DEFAULT_KEY_SCAN_COUNT: usize = 10_000;
/// Floor for a typed SCAN count. Below this a page is too small to be worth
/// the round trip; Settings and `resolve_key_scan_count` clamp to it.
pub const MIN_KEY_SCAN_COUNT: usize = 1_000;
/// Cap for a typed SCAN count so a typo cannot ask the server for the whole
/// keyspace in one `COUNT`.
pub const MAX_KEY_SCAN_COUNT: usize = 100_000;
/// The same default on an entry tagged as production. `SCAN` holds the
/// server's one command thread for the whole count: 10,000 measured 43–50 ms
/// a call on a 100,000-key database — a pause for every other client, and a
/// line in the slow log, each time the tree loads a page. A tenth of it keeps
/// a page a few milliseconds; the tree makes up the difference in rounds.
pub const PRODUCTION_KEY_SCAN_COUNT: usize = MIN_KEY_SCAN_COUNT;

/// `RedisServer::server_type` discriminants — the server form's radio order
/// (Auto · Standalone · Sentinel · Cluster) and what `manager.rs`'s
/// `From<usize> for ServerType` reads back. `SERVER_TYPE_AUTO` (like `None`)
/// lets the pool detect the topology from `ROLE` / `INFO cluster`; the other
/// three pin it and *skip* detection. So an importer that writes the wrong
/// number does worse than mislabel a server: it switches off the detection
/// that would have corrected it.
pub const SERVER_TYPE_AUTO: usize = 0;
pub const SERVER_TYPE_STANDALONE: usize = 1;
pub const SERVER_TYPE_SENTINEL: usize = 2;
pub const SERVER_TYPE_CLUSTER: usize = 3;

/// One saved connection (`redis-servers.toml`). `#[serde(default)]` is the
/// upgrade contract: an entry written by any earlier version must parse, so
/// a new field is always optional or defaulted — see `upgrade_fixtures` in
/// the tests, which loads real old files.
#[derive(Debug, Default, Deserialize, Clone, Serialize, Hash, Eq, PartialEq)]
#[serde(default)]
pub struct RedisServer {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub server_type: Option<usize>,
    /// User-set number of selectable logical databases. When `None` the
    /// count is probed at connect via `CONFIG GET databases`. Lets managed
    /// clouds that block `CONFIG` (e.g. ElastiCache) or Valkey cluster
    /// (which, unlike Redis cluster, allows multi-db) still get the db
    /// switcher by setting it explicitly.
    pub databases: Option<usize>,
    /// Database this server opens on, pinned by the user. `None` (the
    /// default) reopens whichever DB the server was last viewed on — DB 0
    /// the first time. Set it when one DB of a multi-DB server is "the"
    /// working set, so every connect lands there instead of needing a
    /// manual switch.
    ///
    /// `u16` because the real ceiling is the server's own `databases`
    /// count, which isn't known until connect: an out-of-range pin is
    /// accepted here and surfaces as Redis's own "DB index is out of
    /// range" on the first SELECT.
    pub default_db: Option<u16>,
    /// Per-server connection-establishment timeout in **seconds**. When
    /// unset, falls back to the global setting — handy on a flaky link
    /// where the global default is too slow to fail.
    pub connection_timeout: Option<u64>,
    /// Per-server per-command response timeout in **seconds**. When
    /// unset, falls back to the global setting.
    pub response_timeout: Option<u64>,
    /// Character used to split Redis key names into key-tree folders.
    /// When unset or empty, defaults to `":"`.
    pub key_separator: Option<String>,
    /// Keys fetched per SCAN round. When unset, falls back to the global
    /// Settings value (default 10_000).
    pub key_scan_count: Option<usize>,
    /// Max key-tree nesting depth. When unset, falls back to global Settings.
    pub max_key_tree_depth: Option<usize>,
    /// Auto-expand folders when total keys are below this count. When unset,
    /// falls back to global Settings.
    pub auto_expand_threshold: Option<usize>,
    /// Show TTL chips in the key tree. `None` = use global Settings default.
    pub show_key_tree_ttl: Option<bool>,
    pub master_name: Option<String>,
    /// Credentials for the Sentinel nodes themselves, when they differ from
    /// the data nodes' — `username` / `password` always authenticate the
    /// master and replicas Sentinel points at. Both empty means the
    /// sentinels take the same credentials, with the legacy "retry without
    /// a password" fallback for an auth-less sentinel in front of a
    /// protected master.
    pub sentinel_username: Option<String>,
    /// Encrypted at rest like `password`.
    pub sentinel_password: Option<String>,
    pub description: Option<String>,
    pub updated_at: Option<String>,
    /// Whose entry this is on an HTTP bridge with accounts: a name, or `None`
    /// for an entry every account sees. Only the bridge gives it meaning —
    /// it lists an entry to its owner and to nobody else — and only the
    /// bridge assigns it, from who is signed in, never from what a request
    /// claims. The desktop app has no accounts: it never sets this and must
    /// never drop it, or a private entry in a bridge's file would become
    /// everyone's the first time the file was saved from a desktop (ADR 9).
    pub owner: Option<String>,
    pub tls: Option<bool>,
    pub insecure: Option<bool>,
    /// Name the server's certificate is verified against and sent as SNI,
    /// when it differs from `host` — an endpoint reached by IP or through
    /// an SSH tunnel presents a certificate for its DNS name, not for the
    /// address dialed. Standalone and tunnelled connections only: cluster
    /// nodes are dialed by the addresses `CLUSTER NODES` reports.
    pub tls_server_name: Option<String>,
    /// PEM content *or* a file path — every certificate field takes both.
    pub client_cert: Option<String>,
    pub client_key: Option<String>,
    /// Passphrase of a PKCS#8-encrypted `client_key` (`BEGIN ENCRYPTED
    /// PRIVATE KEY`). Encrypted at rest like the other secrets.
    pub client_key_passphrase: Option<String>,
    pub root_cert: Option<String>,
    pub ssh_tunnel: Option<bool>,
    pub readonly: Option<bool>,
    pub ssh_addr: Option<String>,
    pub ssh_username: Option<String>,
    pub ssh_password: Option<String>,
    pub ssh_key: Option<String>,
    /// Passphrase for an encrypted `ssh_key` — distinct from `ssh_password`
    /// (login-password auth) so the two never share a field's semantics.
    /// Encrypted at rest like the other secrets.
    pub ssh_key_passphrase: Option<String>,
    /// Jump host chain between this machine and `ssh_addr`, as OpenSSH `-J`
    /// syntax `[user@]host[:port][,...]` (up to `MAX_SSH_HOPS`, or `none`).
    /// Credentials default to `ssh_username` / `ssh_key` / `ssh_password`
    /// after per-hop `~/.ssh/config` resolution.
    pub ssh_jump: Option<String>,
    /// Cluster only: let reads (not scans, which fan out to masters) be
    /// served by replicas, round-robin. Off keeps every command on masters.
    pub cluster_read_replicas: Option<bool>,
    /// Negotiate RESP3 (`HELLO 3`) on connect. `None` / `Some(false)` keeps
    /// RESP2 (the default, compatible with older Redis, proxies, and every
    /// Redis-compatible server).
    pub resp3: Option<bool>,
    pub tag: Option<String>,
    pub tag_color: Option<String>,
    pub require_confirm_writes: Option<bool>,
    /// Whether threshold alerts are enabled for this server. Off by default
    /// (`None` / `Some(false)`): no rule is evaluated unless the user opts in
    /// on this connection.
    pub alerts_enabled: Option<bool>,
    /// Whether writes start locked, to be unlocked for a while at a time
    /// (`WRITE_UNLOCK_SECS`). `None` follows the tag: a Prod entry is
    /// locked, any other is not — see [`Self::write_locked`].
    pub write_lock: Option<bool>,
    /// Optional grouping label. Servers with the same `group` string
    /// render under one section header on the servers page. Distinct
    /// from `tag` — tag describes risk/role (PROD/DEV), group
    /// describes ownership/team (Team A / Team B / Personal).
    /// `None` or empty → "Ungrouped" section.
    pub group: Option<String>,
    /// Stable sort key within `(group)`. Lower values render first.
    /// Assigned automatically on save when not present (max+1 across
    /// all servers in the same group). Hand-editing the TOML to
    /// renumber is supported.
    pub sort_order: Option<i64>,
}

impl RedisServer {
    /// Tree separator when set and non-empty; otherwise `None` (callers use `":"`).
    pub fn key_separator_override(&self) -> Option<&str> {
        self.key_separator.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
    /// What a browser writes in `owner` to say "private to me". It does not
    /// know the account's name and is not trusted to assign one: the bridge
    /// reads this — or any other name — as *private* and stores the name of
    /// the caller that is signed in.
    pub const OWNER_SELF: &'static str = "@me";

    /// What a browser writes in `owner` to say "everyone's". Spelled out
    /// rather than left empty, because empty has to mean *nobody said*: an
    /// entry that reaches the bridge with no owner came from somewhere with
    /// no checkbox — an import, a `redis://` link — and the bridge then keeps
    /// a new entry private and an edited one as it was. Reading empty as
    /// "shared" published every imported entry, credentials and all, to
    /// every account. Never stored: the bridge turns it into no owner.
    pub const OWNER_SHARED: &'static str = "@shared";

    /// The fields that are secrets, by their serialized names: what is
    /// encrypted at rest, what a diagnostics bundle redacts, and what the
    /// HTTP bridge never sends to a browser. One list, so a new secret is
    /// added in one place (plus `secret_mut` below, which the compiler then
    /// does not let drift: every name here must resolve there).
    pub const SECRET_FIELDS: [&'static str; 7] = [
        "password",
        "sentinel_password",
        "ssh_password",
        "ssh_key",
        "ssh_key_passphrase",
        "client_key",
        "client_key_passphrase",
    ];

    /// The secret field called `name`, or `None` for a name that is not one.
    pub fn secret_mut(&mut self, name: &str) -> Option<&mut Option<String>> {
        match name {
            "password" => Some(&mut self.password),
            "sentinel_password" => Some(&mut self.sentinel_password),
            "ssh_password" => Some(&mut self.ssh_password),
            "ssh_key" => Some(&mut self.ssh_key),
            "ssh_key_passphrase" => Some(&mut self.ssh_key_passphrase),
            "client_key" => Some(&mut self.client_key),
            "client_key_passphrase" => Some(&mut self.client_key_passphrase),
            _ => None,
        }
    }

    /// Take every secret out, answering which of them held a value — what
    /// the bridge lists for a browser: the settings, and *that* a password
    /// is stored, never the password.
    pub fn take_secrets(&mut self) -> Vec<&'static str> {
        let mut set = Vec::new();
        for name in Self::SECRET_FIELDS {
            if let Some(field) = self.secret_mut(name)
                && field.take().is_some_and(|value| !value.is_empty())
            {
                set.push(name);
            }
        }
        set
    }

    pub fn get_hash(&self, db: usize) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.hash(&mut hasher);
        db.hash(&mut hasher);
        hasher.finish()
    }
    pub fn is_ssh_tunnel(&self) -> bool {
        self.ssh_tunnel.unwrap_or(false) && self.ssh_addr.as_ref().map(|addr| !addr.is_empty()).unwrap_or(false)
    }

    /// Whether this connection negotiates RESP3 (`HELLO 3`) on connect.
    pub fn uses_resp3(&self) -> bool {
        self.resp3.unwrap_or(false)
    }

    /// Key-tree separator for this server; defaults to `":"`.
    pub fn resolve_key_separator(&self) -> String {
        self.key_separator_override().unwrap_or(":").to_string()
    }

    /// DB to open this server on: the pinned `default_db` when set,
    /// otherwise `remembered` — the DB the caller last saw it on.
    pub fn resolve_default_db(&self, remembered: usize) -> usize {
        self.default_db.map(usize::from).unwrap_or(remembered)
    }

    /// SCAN page size: the entry's own, else the one chosen in Settings
    /// (`global`, `None` while unset), else the default — the smaller one on
    /// a production-tagged entry. Only the default differs by tag. Typed
    /// values are clamped to `MIN_KEY_SCAN_COUNT..=MAX_KEY_SCAN_COUNT`.
    pub fn resolve_key_scan_count(&self, global: Option<usize>) -> usize {
        let default = if self.is_high_risk_tag() {
            PRODUCTION_KEY_SCAN_COUNT
        } else {
            DEFAULT_KEY_SCAN_COUNT
        };
        self.key_scan_count
            .filter(|&n| n > 0)
            .or(global.filter(|&n| n > 0))
            .unwrap_or(default)
            .clamp(MIN_KEY_SCAN_COUNT, MAX_KEY_SCAN_COUNT)
    }

    /// Max tree depth; `global` is the Settings default when unset.
    pub fn resolve_max_key_tree_depth(&self, global: usize) -> usize {
        self.max_key_tree_depth.filter(|&n| n > 0).unwrap_or(global).max(1)
    }

    /// Auto-expand threshold; `global` is the Settings default when unset.
    pub fn resolve_auto_expand_threshold(&self, global: usize) -> usize {
        self.auto_expand_threshold.unwrap_or(global)
    }

    /// Whether to show TTL chips; `global` is the Settings default when unset.
    pub fn resolve_show_key_tree_ttl(&self, global: bool) -> bool {
        self.show_key_tree_ttl.unwrap_or(global)
    }

    pub fn tag_label(&self) -> Option<&str> {
        self.tag.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty())
    }
    /// Returns true when the tag implies production-grade caution: typed-name confirm,
    /// no "remember choice" shortcut. Driven by tag_color preset key, not by tag text.
    /// `magenta` is the current production color; `red` is honored as a legacy alias
    /// so servers tagged before the palette change keep their safety escalation.
    pub fn is_high_risk_tag(&self) -> bool {
        matches!(self.tag_color.as_deref(), Some("magenta") | Some("red"))
    }
    /// Whether writes to this entry start locked — the app's `SafeMode`, to
    /// be unlocked for `WRITE_UNLOCK_SECS` at a time and re-engaged after —
    /// and, through the bridge, refused outside such a window. Set by the
    /// entry, else by its tag: production is locked by default, which is
    /// what the tag is for (ADR 14).
    pub fn write_locked(&self) -> bool {
        // Read-only is the stronger answer: an entry that may not write at
        // all has no window to open.
        !self.readonly.unwrap_or(false) && self.write_lock.unwrap_or_else(|| self.is_high_risk_tag())
    }
    /// Whether the Sentinel nodes carry credentials of their own.
    pub fn has_sentinel_credentials(&self) -> bool {
        let set = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.trim().is_empty());
        set(&self.sentinel_username) || set(&self.sentinel_password)
    }

    /// This entry with the Sentinel credentials swapped in — what the
    /// sentinel nodes are dialed with. The data nodes keep `username` /
    /// `password`.
    pub fn sentinel_login(&self) -> RedisServer {
        let mut login = self.clone();
        login.username = self.sentinel_username.clone();
        login.password = self.sentinel_password.clone();
        login
    }

    /// A `host` that is a filesystem path is a Unix domain socket
    /// (`/var/run/redis.sock`): no TCP, no TLS, no tunnel.
    pub fn is_unix_socket(&self) -> bool {
        self.host.starts_with('/')
    }

    /// The addresses to dial first, in order. `host` normally holds one
    /// name; a Sentinel entry may list several seeds as
    /// `host[:port], host[:port], …` — an entry without a port takes
    /// `port` — and discovery walks them until one answers. Everything
    /// after the seed (masters, cluster nodes) comes from the server.
    pub fn seed_endpoints(&self) -> Vec<(String, u16)> {
        if self.is_unix_socket() || !self.host.contains(',') {
            return vec![(self.host.clone(), self.port)];
        }
        self.host
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|entry| {
                let (host, port) = split_host_port_or(entry, self.port);
                (host.to_string(), port)
            })
            .collect()
    }

    /// The first seed — what single-address code paths dial.
    pub fn primary_endpoint(&self) -> (String, u16) {
        self.seed_endpoints()
            .into_iter()
            .next()
            .unwrap_or_else(|| (self.host.clone(), self.port))
    }

    /// Generates the connection URL based on host, port, and optional password.
    /// An IPv6 literal host is bracketed, as a URL requires
    /// (`redis://[::1]:6379`); a Unix socket path becomes
    /// `redis+unix:///path?user=…&pass=…`.
    pub fn get_connection_url(&self) -> String {
        let tls = self.tls.unwrap_or(false);
        let scheme = if tls { "rediss" } else { "redis" };

        let safe_pwd = self.password.as_deref().filter(|s| !s.trim().is_empty());
        let safe_usr = self.username.as_deref().filter(|s| !s.trim().is_empty());

        if self.is_unix_socket() {
            let mut query = Vec::new();
            if let Some(user) = safe_usr {
                query.push(format!("user={}", utf8_percent_encode(user, NON_ALPHANUMERIC)));
            }
            if let Some(pwd) = safe_pwd {
                query.push(format!("pass={}", utf8_percent_encode(pwd, NON_ALPHANUMERIC)));
            }
            let query = if query.is_empty() {
                String::new()
            } else {
                format!("?{}", query.join("&"))
            };
            return format!("redis+unix://{}{query}", self.host);
        }

        let (primary_host, port) = self.primary_endpoint();
        let host = bracket_ipv6(&primary_host);

        let url = match (safe_pwd, safe_usr) {
            (Some(pwd), Some(username)) => {
                let pwd_enc = utf8_percent_encode(pwd, NON_ALPHANUMERIC).to_string();
                let username_enc = utf8_percent_encode(username, NON_ALPHANUMERIC).to_string();
                format!("{scheme}://{username_enc}:{pwd_enc}@{host}:{port}")
            }
            (Some(pwd), None) => {
                let pwd_enc = utf8_percent_encode(pwd, NON_ALPHANUMERIC).to_string();
                format!("{scheme}://:{pwd_enc}@{host}:{port}")
            }
            _ => format!("{scheme}://{host}:{port}"),
        };
        if tls && self.insecure.unwrap_or(false) {
            return format!("{url}/#insecure");
        }

        url
    }
}

#[cfg(test)]
mod tests;
