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

use redis::ErrorKind;
use snafu::Snafu;

const DRIVER_PREFIXES: [&str; 4] = ["Redis error: ", "IO error: ", "Invalid: ", "Ssh error: "];

/// Opaque wrapper around `redis::RedisError` so callers outside
/// `zedis-connection` cannot inspect or depend on driver internals (ADR 10).
#[derive(Debug)]
pub struct DriverError(pub(crate) redis::RedisError);

impl std::fmt::Display for DriverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for DriverError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("Invalid: {message}"))]
    Invalid { message: String },
    #[snafu(display("Redis error: {source}"))]
    Redis { source: DriverError },
    #[snafu(display("IO error: {source}"))]
    Io { source: std::io::Error },
    #[snafu(display("Serde json error: {source}"))]
    SerdeJson { source: serde_json::Error },
    #[snafu(display("Serde toml error: {source}"))]
    TomlDe { source: toml::de::Error },
    #[snafu(display("Toml serialize error: {source}"))]
    TomlSe { source: toml::ser::Error },
    /// SSH tunnelling, which the browser build does not do — it reaches
    /// Redis through the HTTP bridge, and `russh` is not compiled there.
    #[cfg(not(target_family = "wasm"))]
    #[snafu(display("Ssh error: {source}"))]
    Ssh { source: russh::Error },
    /// The session is up, but the SSH server could not open the forwarded
    /// channel — the one tunnel failure whose cause is the *destination*, as
    /// seen from the SSH host. It names that destination because after
    /// discovery it may be an address the server reported (a Sentinel's
    /// master, a cluster node) rather than the one in the form, and a bare
    /// `ConnectFailed` says nothing about which. Both ends travel as one
    /// boxed string so the variant stays as small as `Ssh` (clippy's
    /// `result_large_err`).
    #[cfg(not(target_family = "wasm"))]
    #[snafu(display("Ssh error: {source}: {route}"))]
    SshForward { route: Box<str>, source: russh::Error },
    #[cfg(not(target_family = "wasm"))]
    #[snafu(display("Key error: {source}"))]
    Key { source: russh::keys::Error },
}

/// Why a connection or command failed, as far as the driver lets us tell.
/// Lets the UI explain a dropped link ("Connection timed out", "Authentication
/// failed") instead of echoing a raw redis string. Best-effort: `Unknown` when
/// the error doesn't carry enough to disambiguate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectionErrorKind {
    /// Couldn't classify — caller should fall back to a generic message.
    #[default]
    Unknown,
    /// Missing or wrong password (NOAUTH / WRONGPASS / auth required).
    Auth,
    /// Authenticated but the ACL user lacks permission (NOPERM).
    Permission,
    /// Connection or response timed out.
    Timeout,
    /// Host refused the connection, dropped it, or is unreachable.
    Network,
    /// The link was dropped on a plaintext connection — the endpoint likely
    /// requires TLS (e.g. Upstash on :6379). Points the user at the TLS toggle.
    Tls,
    /// The SSH tunnel itself failed to establish.
    Tunnel,
    /// `-LOADING`: the server is (re)starting and still loading its dataset.
    Loading,
    /// `-BUSY`: a long-running script / function blocks every other command.
    Busy,
    /// `-MASTERDOWN`: the replica's master is down and it refuses reads.
    MasterDown,
    /// `-READONLY`: a write hit a replica — typically the old master after
    /// a Sentinel / Cluster failover, still cached as "the master".
    ReadOnly,
    /// `-CLUSTERDOWN`: the cluster can't serve (slots uncovered / majority
    /// of masters down).
    ClusterDown,
}

impl ConnectionErrorKind {
    /// i18n key (in the `status_bar` section) naming this reason. `Unknown`
    /// falls back to the generic "offline" label, so callers get a sensible
    /// string for every variant — used by the offline tooltip and by the
    /// live-tail / MONITOR failure toasts.
    pub fn reason_key(self) -> &'static str {
        match self {
            ConnectionErrorKind::Auth => "conn_reason_auth",
            ConnectionErrorKind::Permission => "conn_reason_permission",
            ConnectionErrorKind::Timeout => "conn_reason_timeout",
            ConnectionErrorKind::Network => "conn_reason_network",
            ConnectionErrorKind::Tls => "conn_reason_tls",
            ConnectionErrorKind::Tunnel => "conn_reason_tunnel",
            ConnectionErrorKind::Loading => "conn_reason_loading",
            ConnectionErrorKind::Busy => "conn_reason_busy",
            ConnectionErrorKind::MasterDown => "conn_reason_masterdown",
            ConnectionErrorKind::ReadOnly => "conn_reason_readonly",
            ConnectionErrorKind::ClusterDown => "conn_reason_clusterdown",
            ConnectionErrorKind::Unknown => "conn_offline",
        }
    }

    /// A condition that clears by itself (restart finishing, script ending,
    /// failover completing, network coming back) — worth a retry later,
    /// unlike a bad password or a missing permission.
    pub const fn is_transient(self) -> bool {
        matches!(
            self,
            ConnectionErrorKind::Timeout
                | ConnectionErrorKind::Network
                | ConnectionErrorKind::Loading
                | ConnectionErrorKind::Busy
                | ConnectionErrorKind::MasterDown
                | ConnectionErrorKind::ClusterDown
        )
    }

    /// The cached topology is stale: the node we call "master" no longer is
    /// (or is gone). The client must be rebuilt so discovery runs again.
    pub const fn is_topology_change(self) -> bool {
        matches!(self, ConnectionErrorKind::ReadOnly | ConnectionErrorKind::MasterDown)
    }
}

/// Semantic server-reply error classes used to render user-facing recovery
/// guidance without scraping driver display prefixes outside `zedis-connection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerReplyErrorKind {
    WrongType,
    Oom,
    Misconf,
    CrossSlot,
    NoScript,
    MaxClients,
    ReadOnlyReplica,
}

impl ServerReplyErrorKind {
    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::WrongType => "err_wrongtype",
            Self::Oom => "err_oom",
            Self::Misconf => "err_misconf",
            Self::CrossSlot => "err_crossslot",
            Self::NoScript => "err_noscript",
            Self::MaxClients => "err_maxclients",
            Self::ReadOnlyReplica => "err_readonly_replica",
        }
    }
}

/// Strips internal snafu/driver prefixes so error summaries stay readable.
pub fn strip_driver_prefix(mut raw: &str) -> &str {
    raw = raw.trim();
    loop {
        let mut stripped = false;
        for prefix in DRIVER_PREFIXES {
            if let Some(rest) = raw.strip_prefix(prefix) {
                raw = rest.trim_start();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    raw
}

impl Error {
    /// Builds an [`Error::Redis`] from a raw RESP error frame (e.g. `b"-NOPERM ...\r\n"`).
    pub fn from_resp_error(frame: &[u8]) -> Self {
        match redis::parse_redis_value(frame) {
            Ok(redis::Value::ServerError(err)) => Self::from(redis::RedisError::from(err)),
            _ => Self::Invalid {
                message: "not a RESP server error frame".to_string(),
            },
        }
    }

    /// Builds an [`Error::Redis`] from a Redis error code and detail message.
    pub fn server_reply(code: &str, detail: &str) -> Self {
        let sanitize = |s: &str| s.replace(['\r', '\n'], " ");
        let code = sanitize(code.trim());
        let detail = sanitize(detail.trim());
        let frame = if detail.is_empty() {
            format!("-{code}\r\n")
        } else {
            format!("-{code} {detail}\r\n")
        };
        Self::from_resp_error(frame.as_bytes())
    }

    /// Error text without internal Snafu/driver enum prefixes.
    pub fn clean_detail(&self) -> String {
        let raw = match self {
            Error::Invalid { message } => message.clone(),
            Error::Redis { source } => source.to_string(),
            Error::Io { source } => source.to_string(),
            Error::SerdeJson { source } => source.to_string(),
            Error::TomlDe { source } => source.to_string(),
            Error::TomlSe { source } => source.to_string(),
            #[cfg(not(target_family = "wasm"))]
            Error::Ssh { source } => source.to_string(),
            #[cfg(not(target_family = "wasm"))]
            Error::SshForward { route, source } => format!("{source}: {route}"),
            #[cfg(not(target_family = "wasm"))]
            Error::Key { source } => source.to_string(),
        };
        strip_driver_prefix(&raw).to_string()
    }

    /// Structured classification for common Redis reply errors.
    pub fn server_reply_kind(&self) -> Option<ServerReplyErrorKind> {
        if let Error::Redis { source } = self {
            match source.0.code() {
                Some("WRONGTYPE") => return Some(ServerReplyErrorKind::WrongType),
                Some("OOM") => return Some(ServerReplyErrorKind::Oom),
                Some("MISCONF") => return Some(ServerReplyErrorKind::Misconf),
                Some("CROSSSLOT") => return Some(ServerReplyErrorKind::CrossSlot),
                Some("NOSCRIPT") => return Some(ServerReplyErrorKind::NoScript),
                Some("READONLY") => return Some(ServerReplyErrorKind::ReadOnlyReplica),
                _ => {}
            }
        }
        let detail = self.clean_detail();
        if detail.contains("WRONGTYPE") {
            Some(ServerReplyErrorKind::WrongType)
        } else if detail.contains("OOM ") || detail.contains("maxmemory") {
            Some(ServerReplyErrorKind::Oom)
        } else if detail.contains("MISCONF") {
            Some(ServerReplyErrorKind::Misconf)
        } else if detail.contains("CROSSSLOT") {
            Some(ServerReplyErrorKind::CrossSlot)
        } else if detail.contains("NOSCRIPT") {
            Some(ServerReplyErrorKind::NoScript)
        } else if detail.contains("max number of clients reached") || detail.contains("maxclients") {
            Some(ServerReplyErrorKind::MaxClients)
        } else if self.connection_kind() == ConnectionErrorKind::ReadOnly || detail.contains("READONLY") {
            Some(ServerReplyErrorKind::ReadOnlyReplica)
        } else {
            None
        }
    }

    /// Best-effort semantic classification of a connection/command failure,
    /// used to tell the user *why* a link went down rather than surfacing a
    /// raw driver string. Order matters: timeouts also report as IO errors, so
    /// they're checked first.
    pub fn connection_kind(&self) -> ConnectionErrorKind {
        use ConnectionErrorKind as K;
        match self {
            Error::Redis { source } => {
                let source = &source.0;
                if source.is_timeout() {
                    return K::Timeout;
                }
                if matches!(source.kind(), ErrorKind::AuthenticationFailed) {
                    return K::Auth;
                }
                match source.code() {
                    Some("NOAUTH" | "WRONGPASS") => return K::Auth,
                    Some("NOPERM" | "DENIED") => return K::Permission,
                    Some("LOADING") => return K::Loading,
                    Some("BUSY") => return K::Busy,
                    Some("MASTERDOWN") => return K::MasterDown,
                    Some("READONLY") => return K::ReadOnly,
                    Some("CLUSTERDOWN") => return K::ClusterDown,
                    _ => {}
                }
                if source.is_connection_refusal() || source.is_connection_dropped() || source.is_io_error() {
                    K::Network
                } else {
                    K::Unknown
                }
            }
            // A deadline this crate put on a dial (an SSH handshake has no
            // timeout of its own) says so; any other IO failure is the host.
            Error::Io { source } if source.kind() == std::io::ErrorKind::TimedOut => K::Timeout,
            Error::Io { .. } => K::Network,
            #[cfg(not(target_family = "wasm"))]
            Error::Ssh { .. } | Error::SshForward { .. } | Error::Key { .. } => K::Tunnel,
            _ => K::Unknown,
        }
    }

    /// Like [`Self::connection_kind`], but reports [`ConnectionErrorKind::Tls`]
    /// when the link was *dropped* on a plaintext connection — a handshake that
    /// gets accepted then reset on `:6379` usually means the endpoint requires
    /// TLS. Only applies when TLS is not already enabled.
    pub fn connection_kind_tls_aware(&self, tls_enabled: bool) -> ConnectionErrorKind {
        let kind = self.connection_kind();
        if kind == ConnectionErrorKind::Network && !tls_enabled && self.is_connection_dropped() {
            return ConnectionErrorKind::Tls;
        }
        kind
    }

    /// Whether the connection was accepted and then dropped (broken pipe /
    /// reset / unexpected EOF), as opposed to refused outright.
    fn is_connection_dropped(&self) -> bool {
        match self {
            // redis-rs 1.x counts a refused connect as "dropped" as well, and
            // a port nobody listens on does not want TLS: without the second
            // test a server that was simply not running was reported as
            // "TLS may be required".
            Error::Redis { source } => source.0.is_connection_dropped() && !source.0.is_connection_refusal(),
            Error::Io { source } => matches!(
                source.kind(),
                std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::UnexpectedEof
            ),
            _ => false,
        }
    }
}

impl From<redis::RedisError> for Error {
    fn from(source: redis::RedisError) -> Self {
        Error::Redis {
            source: DriverError(source),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(source: std::io::Error) -> Self {
        Error::Io { source }
    }
}

impl From<serde_json::Error> for Error {
    fn from(source: serde_json::Error) -> Self {
        Error::SerdeJson { source }
    }
}

impl From<toml::de::Error> for Error {
    fn from(source: toml::de::Error) -> Self {
        Error::TomlDe { source }
    }
}

impl From<toml::ser::Error> for Error {
    fn from(source: toml::ser::Error) -> Self {
        Error::TomlSe { source }
    }
}

#[cfg(not(target_family = "wasm"))]
impl From<russh::Error> for Error {
    fn from(source: russh::Error) -> Self {
        Error::Ssh { source }
    }
}

#[cfg(not(target_family = "wasm"))]
impl From<russh::keys::Error> for Error {
    fn from(source: russh::keys::Error) -> Self {
        Error::Key { source }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_connection_failures() {
        // A raw IO failure reads as an unreachable host.
        let io = Error::Io {
            source: std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "refused"),
        };
        assert_eq!(io.connection_kind(), ConnectionErrorKind::Network);
        let timed_out = Error::Io {
            source: std::io::Error::new(std::io::ErrorKind::TimedOut, "ssh handshake"),
        };
        assert_eq!(timed_out.connection_kind(), ConnectionErrorKind::Timeout);

        // The TLS hint is for a link that was accepted and then dropped on a
        // plaintext connection — never for one that was refused: nothing is
        // listening there, with TLS or without.
        let through_redis =
            |kind: std::io::ErrorKind| Error::from(redis::RedisError::from(std::io::Error::new(kind, "io")));
        let refused = through_redis(std::io::ErrorKind::ConnectionRefused);
        assert_eq!(refused.connection_kind(), ConnectionErrorKind::Network);
        assert_eq!(refused.connection_kind_tls_aware(false), ConnectionErrorKind::Network);
        let reset = through_redis(std::io::ErrorKind::ConnectionReset);
        assert_eq!(reset.connection_kind_tls_aware(false), ConnectionErrorKind::Tls);
        assert_eq!(reset.connection_kind_tls_aware(true), ConnectionErrorKind::Network);

        // A redis auth-kind error maps to Auth.
        let auth = Error::from(redis::RedisError::from((
            ErrorKind::AuthenticationFailed,
            "auth failed",
        )));
        assert_eq!(auth.connection_kind(), ConnectionErrorKind::Auth);

        // Anything that isn't a connection/command failure stays Unknown so
        // the UI falls back to a generic message rather than mislabeling it.
        let other = Error::Invalid { message: "x".into() };
        assert_eq!(other.connection_kind(), ConnectionErrorKind::Unknown);
    }

    #[test]
    fn classifies_server_state_replies() {
        use redis::ServerErrorKind as S;
        let kind = |server: S| {
            Error::from(redis::RedisError::from((ErrorKind::Server(server), "server state"))).connection_kind()
        };
        assert_eq!(kind(S::BusyLoading), ConnectionErrorKind::Loading);
        assert_eq!(kind(S::MasterDown), ConnectionErrorKind::MasterDown);
        assert_eq!(kind(S::ReadOnly), ConnectionErrorKind::ReadOnly);
        assert_eq!(kind(S::ClusterDown), ConnectionErrorKind::ClusterDown);
        assert_eq!(kind(S::NoPerm), ConnectionErrorKind::Permission);
        // `-DENIED` (e.g. protected mode) classifies as Permission too.
        let denied = Error::from_resp_error(b"-DENIED Redis is running in protected mode\r\n");
        assert_eq!(denied.connection_kind(), ConnectionErrorKind::Permission);
        // Transient vs. topology-change vs. the rest drive the recovery path.
        assert!(ConnectionErrorKind::Loading.is_transient());
        assert!(ConnectionErrorKind::Network.is_transient());
        assert!(!ConnectionErrorKind::Auth.is_transient());
        assert!(ConnectionErrorKind::ReadOnly.is_topology_change());
        assert!(!ConnectionErrorKind::Loading.is_topology_change());
        // Every kind names a reason key.
        for k in [
            ConnectionErrorKind::Loading,
            ConnectionErrorKind::Busy,
            ConnectionErrorKind::MasterDown,
            ConnectionErrorKind::ReadOnly,
            ConnectionErrorKind::ClusterDown,
        ] {
            assert!(k.reason_key().starts_with("conn_reason_"), "{k:?}");
        }
    }

    #[test]
    fn builds_and_classifies_server_reply_errors() {
        let wrongtype = Error::server_reply("WRONGTYPE", "Operation against a key holding the wrong kind of value");
        assert_eq!(wrongtype.server_reply_kind(), Some(ServerReplyErrorKind::WrongType));
        assert!(wrongtype.clean_detail().contains("WRONGTYPE"));
        assert!(!wrongtype.clean_detail().starts_with("Redis error:"));

        let oom = Error::server_reply("OOM", "command not allowed when used memory > 'maxmemory'.");
        assert_eq!(oom.server_reply_kind(), Some(ServerReplyErrorKind::Oom));

        let noperm = Error::server_reply("NOPERM", "User u has no permissions to run 'get'");
        assert_eq!(noperm.connection_kind(), ConnectionErrorKind::Permission);
        assert_eq!(noperm.server_reply_kind(), None);

        let nested = Error::Invalid {
            message: "Ssh error: Redis error: handshake failed".to_string(),
        };
        assert_eq!(nested.clean_detail(), "handshake failed");
    }
}
