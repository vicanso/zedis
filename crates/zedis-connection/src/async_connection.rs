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

use super::conn::RedisAsyncConn;
use super::config::{RedisServer, SERVER_TYPE_AUTO, SERVER_TYPE_SENTINEL, get_server};
use super::ssh_tunnel::open_single_ssh_tunnel_connection;
use super::tls_connection::{open_single_sni_tls_connection, tls_server_name};
use crate::error::{ConnectionErrorKind, Error};
use crate::floors;
use crate::reply;
use semver::Version;
use arc_swap::ArcSwap;
use futures::future::try_join_all;
use redis::{
    AsyncConnectionConfig, Client, Cmd, ConnectionInfo, FromRedisValue, IntoConnectionInfo, Pipeline,
    Value,
    aio::{ConnectionLike, MultiplexedConnection},
    cmd,
    io::tcp::{TcpSettings, socket2::TcpKeepalive},
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::{sync::LazyLock, time::Duration};
use tracing::debug;
use zedis_core::features::ServerFlavor;
use zedis_core::string::split_host_port;
use zedis_core::ttl_cache::{TtlCache, now_secs};

/// How long a connection may sit idle before the kernel probes the peer.
///
/// The pooled connections never get here — the heartbeat uses them every
/// two seconds. The ones that need it are the dedicated connections a
/// `MONITOR` or a subscription reads from and never writes to. When a
/// middlebox silently drops the flow (corporate NAT, VPN) that read blocks
/// forever: no FIN, so the stream never ends; no request, so the response
/// timeout never applies; no writes, so no retransmit timeout either. The
/// subscription simply goes quiet, and the panel reads as "no messages"
/// rather than "disconnected" — the one failure a monitoring view must not
/// have. Probes make the kernel notice, and the existing read loops exit on
/// the error they then get.
///
/// A connection through an SSH tunnel is not a TCP socket this crate owns,
/// so it keeps whatever the tunnel does.
const TCP_KEEPALIVE_IDLE: Duration = Duration::from_secs(60);

/// TCP settings with the probes on — for a builder that has none yet.
pub fn keepalive_tcp_settings() -> TcpSettings {
    TcpSettings::default().set_keepalive(TcpKeepalive::new().with_time(TCP_KEEPALIVE_IDLE))
}

/// `info` with keepalive probes enabled, keeping every other TCP setting.
pub fn with_keepalive(info: ConnectionInfo) -> ConnectionInfo {
    let settings = info
        .tcp_settings()
        .clone()
        .set_keepalive(TcpKeepalive::new().with_time(TCP_KEEPALIVE_IDLE));
    info.set_tcp_settings(settings)
}

/// Name reported to Redis via `CLIENT SETNAME` — visible in `CLIENT LIST`,
/// `CLIENT INFO` and the slow log, so operators can tell which Zedis version
/// a connection came from.
///
/// The version is this crate's `CARGO_PKG_VERSION`, which tracks the app only
/// because every workspace member inherits `version` from `[workspace.package]`
/// (see the root `Cargo.toml`). Giving this crate a version of its own would
/// silently ship that number to Redis instead — it reported `zedis:v0.1.0` for
/// a while after the crate was split out. `client_name_matches_app_version` in
/// the app crate locks the two together.
const CLIENT_NAME: &str = concat!("zedis:v", env!("CARGO_PKG_VERSION"));

/// The `CLIENT SETNAME` value this build reports to Redis, e.g. `zedis:v0.5.4`.
pub fn client_name() -> &'static str {
    CLIENT_NAME
}

type Result<T, E = Error> = std::result::Result<T, E>;

pub(crate) static DELAY: LazyLock<Option<Duration>> = LazyLock::new(|| {
    let value = std::env::var("REDIS_DELAY").unwrap_or_default();
    zedis_core::parse_human_duration(&value).ok()
});

struct MultiplexedConnectionCache {
    conn: MultiplexedConnection,
    check_time: AtomicU64,
}

impl MultiplexedConnectionCache {
    async fn get_connection(&self) -> Option<MultiplexedConnection> {
        let now = now_secs();
        let last_check = self.check_time.load(Ordering::Acquire);
        if now - last_check < 60 {
            return Some(self.conn.clone());
        }
        let mut conn = self.conn.clone();
        if let Ok(()) = cmd("PING").query_async(&mut conn).await {
            self.check_time.store(now, Ordering::Release);
            return Some(conn);
        }
        None
    }
}

/// Global connection pool that caches Redis connections.
/// Key: (config_hash, database_number), Value: MultiplexedConnection
static CONNECTION_POOL: LazyLock<TtlCache<u64, Arc<MultiplexedConnectionCache>>> =
    LazyLock::new(|| TtlCache::new(Duration::from_secs(5 * 60)));

/// Clears expired connections from the connection pool.
pub fn clear_expired_connection_pool() -> (usize, usize) {
    CONNECTION_POOL.clear_expired()
}

struct RedisConfig {
    connection_timeout: Duration,
    response_timeout: Duration,
}

/// The dial timeout when Settings names none.
pub const DEFAULT_CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);
/// The per-command timeout when Settings names none.
pub const DEFAULT_RESPONSE_TIMEOUT: Duration = Duration::from_secs(20);

static GLOBAL_REDIS_CONFIG: LazyLock<ArcSwap<RedisConfig>> = LazyLock::new(|| {
    ArcSwap::from_pointee(RedisConfig {
        connection_timeout: DEFAULT_CONNECTION_TIMEOUT,
        response_timeout: DEFAULT_RESPONSE_TIMEOUT,
    })
});

pub fn set_redis_connection_timeout(timeout: Duration) {
    let current = GLOBAL_REDIS_CONFIG.load();
    let new_config = RedisConfig {
        connection_timeout: timeout,
        response_timeout: current.response_timeout,
    };
    GLOBAL_REDIS_CONFIG.store(Arc::new(new_config));
}
pub fn set_redis_response_timeout(timeout: Duration) {
    let current = GLOBAL_REDIS_CONFIG.load();
    let new_config = RedisConfig {
        connection_timeout: current.connection_timeout,
        response_timeout: timeout,
    };
    GLOBAL_REDIS_CONFIG.store(Arc::new(new_config));
}

pub fn get_redis_connection_timeout() -> Duration {
    GLOBAL_REDIS_CONFIG.load().connection_timeout
}

pub fn get_redis_response_timeout() -> Duration {
    GLOBAL_REDIS_CONFIG.load().response_timeout
}

/// Per-server connection timeout if set, else the global default.
pub fn resolve_connection_timeout(config: &RedisServer) -> Duration {
    config
        .connection_timeout
        .map(Duration::from_secs)
        .unwrap_or_else(get_redis_connection_timeout)
}

/// Per-server response timeout if set, else the global default.
pub fn resolve_response_timeout(config: &RedisServer) -> Duration {
    config
        .response_timeout
        .map(Duration::from_secs)
        .unwrap_or_else(get_redis_response_timeout)
}

/// Whether a post-connect setup failure means the connection itself cannot
/// serve commands — protected-mode rejection (`-DENIED`), a dropped or broken
/// transport (including TLS 1.3 post-handshake `certificate_required` alerts),
/// or a timeout — rather than an unsupported subcommand or ACL `NOPERM`.
fn is_fatal_setup_error(err: &redis::RedisError) -> bool {
    err.code() == Some("DENIED") || err.is_io_error() || err.is_connection_dropped() || err.is_timeout()
}

/// Post-connect client setup, best-effort for unsupported/ACL-restricted
/// commands and fail-fast for fatal denials (`-DENIED`) or dead links.
///
/// - `INFO server` probes the flavor/version first on its own round trip so a
///   server that rejects the first command and drops the socket (e.g. Redis in
///   protected mode answering `-DENIED ...`, or TLS 1.3 closing on a missing
///   client cert) returns that reply cleanly instead of stalling in a
///   multi-reply pipeline until EOF turns the error into `broken pipe`.
/// - `SETNAME` identifies the connection in `CLIENT LIST` / the slow log.
/// - `NO-EVICT ON` (Redis ≥ 7.0): an admin GUI should stay connected
///   exactly when the server is under memory pressure and evicting
///   clients — the moment the operator needs it most.
/// - `NO-TOUCH ON` (Redis ≥ 7.2): browsing a key must not distort the
///   LRU/LFU accounting the memory analyzer's `OBJECT IDLETIME`/`FREQ`
///   heat column reports — observation shouldn't perturb the observed.
///   **Withheld from the servers it would crash** — see
///   [`floors::no_touch_is_safe`], which is why `INFO server` runs first.
///
/// All `CLIENT` attributes are folded into one pipeline (two round trips
/// total on a healthy connect); unsupported subcommands and `NOPERM` replies
/// are silently skipped with a debug log.
pub(crate) async fn configure_client_connection(conn: &mut impl ConnectionLike) -> Result<()> {
    let mut info_cmd = cmd("INFO");
    info_cmd.arg("server");
    let info_reply = match conn.req_packed_command(&info_cmd).await {
        Ok(Value::ServerError(err)) => {
            let err: redis::RedisError = err.into();
            if is_fatal_setup_error(&err) {
                return Err(err.into());
            }
            debug!(error = %err, "info server probe not applied");
            None
        }
        Ok(value) => reply::text(&value),
        Err(err) => {
            if is_fatal_setup_error(&err) {
                return Err(err.into());
            }
            debug!(error = %err, "info server probe not applied");
            None
        }
    };

    // A server that will not say its version (a proxy, a NOPERM user, a
    // reply this cannot parse) is treated as unsafe: not setting the flag
    // costs a little accuracy in one panel, and setting it on the wrong
    // server costs the server.
    let no_touch_is_safe = info_reply.as_deref().is_some_and(no_touch_is_safe_per);

    let mut steps = vec![
        "client setname",
        "client setinfo lib-name",
        "client setinfo lib-ver",
        "client no-evict",
    ];
    let mut pipe = redis::pipe();
    pipe.cmd("CLIENT").arg("SETNAME").arg(CLIENT_NAME);
    // `CLIENT SETINFO` fills the `lib-name` / `lib-ver` columns of
    // `CLIENT LIST`.
    for (field, value) in [("LIB-NAME", "zedis"), ("LIB-VER", env!("CARGO_PKG_VERSION"))] {
        pipe.cmd("CLIENT").arg("SETINFO").arg(field).arg(value);
    }
    pipe.cmd("CLIENT").arg("NO-EVICT").arg("ON");
    if no_touch_is_safe {
        steps.push("client no-touch");
        pipe.cmd("CLIENT").arg("NO-TOUCH").arg("ON");
    }

    match conn.req_packed_commands(&pipe, 0, steps.len()).await {
        Ok(replies) => {
            for (step, reply) in steps.iter().zip(replies) {
                if let Value::ServerError(err) = reply {
                    let err: redis::RedisError = err.into();
                    if is_fatal_setup_error(&err) {
                        return Err(err.into());
                    }
                    debug!(error = %err, step, "not applied");
                }
            }
        }
        Err(err) => {
            if is_fatal_setup_error(&err) {
                return Err(err.into());
            }
            debug!(error = %err, "configuring client attributes not applied");
        }
    }
    Ok(())
}

/// The verdict for an `INFO server` reply. Valkey prints `redis_version`
/// (its compatibility line, `7.2.4` on every release) *before*
/// `valkey_version`, so the two are asked for in that order of preference,
/// not the reply's: taking the first version line that matched handed the
/// predicate `7.2.4` for every Valkey and made the 8.0 window unreachable —
/// which is how the stream-tail live test came to crash `valkey/valkey:8.0`
/// with the flag this function exists to withhold.
fn no_touch_is_safe_per(info: &str) -> bool {
    let fields = || info.lines().filter_map(|line| line.split_once(':'));
    let is_valkey = ServerFlavor::from_info(fields()) == ServerFlavor::Valkey;
    let version_line = |name: &str| {
        fields()
            .find(|(key, _)| key.trim() == name)
            .and_then(|(_, value)| Version::parse(value.trim()).ok())
    };
    let version = if is_valkey {
        version_line("valkey_version").or_else(|| version_line("redis_version"))
    } else {
        version_line("redis_version")
    };
    version.is_some_and(|version| floors::no_touch_is_safe(is_valkey, &version))
}


/// Opens a single Redis connection with connection pooling support.
///
/// This function attempts to reuse an existing connection from the pool if available
/// and healthy (when caching is enabled). If not, or if caching is bypassed, it creates
/// a new connection (either through SSH tunnel or direct).
/// The connection is then configured to use the specified database.
///
/// # Arguments
///
/// * `config` - Redis server configuration
/// * `db` - Database number to select (0-15 typically)
/// * `use_cache` - If true, attempts to retrieve from and store the connection in the global pool
///
/// # Returns
///
/// A multiplexed Redis connection connected to the specified database
///
/// Crate-internal because it names a concrete transport. Callers outside
/// this crate take [`open_single_connection`], which hands back the
/// `ConnectionLike` enum every other path already speaks.
pub(crate) async fn open_multiplexed_connection(
    config: &RedisServer,
    db: usize,
    use_cache: bool,
) -> Result<MultiplexedConnection> {
    // Generate a unique key for this connection based on config hash and database number
    let key = config.get_hash(db);

    // Try to reuse an existing connection from the pool if caching is enabled
    if use_cache
        && let Some(conn) = CONNECTION_POOL.get(&key)
        && let Some(conn) = conn.get_connection().await
    {
        debug!(name = config.name, "get connection from pool");
        return Ok(conn);
    }

    // Create a new connection: SSH tunnel, TLS with its own server name, or
    // the URL-based client for everything else (plain, TLS, Unix socket).
    let mut conn = if config.is_ssh_tunnel() {
        if config.is_unix_socket() {
            return Err(Error::Invalid {
                message: "a Unix socket cannot be reached through an SSH tunnel".to_string(),
            });
        }
        open_single_ssh_tunnel_connection(config).await?
    } else if config.tls.unwrap_or(false)
        && let Some(server_name) = tls_server_name(config)
    {
        open_single_sni_tls_connection(config, &server_name).await?
    } else {
        let client = open_single_client(config)?;
        // Configure connection with timeouts
        let cfg = AsyncConnectionConfig::default()
            .set_connection_timeout(Some(resolve_connection_timeout(config)))
            .set_response_timeout(Some(resolve_response_timeout(config)));
        client.get_multiplexed_async_connection_with_config(&cfg).await?
    };

    configure_client_connection(&mut conn).await?;
    // Select the specified database if not the default (db 0)
    if db != 0 {
        let _: () = cmd("SELECT").arg(db).query_async(&mut conn).await?;
        debug!(name = config.name, db, "select database");
    }
    if !use_cache {
        return Ok(conn);
    }

    // Cache the connection in the pool for future reuse if caching is enabled
    CONNECTION_POOL.insert(
        key,
        Arc::new(MultiplexedConnectionCache {
            conn: conn.clone(),
            check_time: AtomicU64::new(now_secs()),
        }),
    );

    Ok(conn)
}

/// A dedicated connection to `config`'s database `db`, as the
/// [`ConnectionLike`] enum the rest of the app speaks.
///
/// This is the public way to reach one endpoint outside the pooled client.
/// It returns [`RedisAsyncConn`] rather than the concrete multiplexed
/// connection so that every request/response path in the app goes through
/// one type: a transport added as a variant there (an HTTP bridge for the
/// web build, ADR 9) reaches these callers without touching them.
///
/// `use_cache` shares the underlying connection through the process-wide
/// pool; pass `false` for anything that blocks or holds session state.
pub async fn open_single_connection(config: &RedisServer, db: usize, use_cache: bool) -> Result<RedisAsyncConn> {
    Ok(RedisAsyncConn::Single(
        open_multiplexed_connection(config, db, use_cache).await?,
    ))
}

/// The first connection to a configured endpoint, before its topology is
/// known — what discovery, the form's Test button and the diagnostics dial.
///
/// Sentinel nodes may carry credentials of their own. With
/// `sentinel_username` / `sentinel_password` set they are used outright on
/// an entry pinned to Sentinel, and as the retry when the data-node
/// credentials are refused on an auto-detected one. Without them an
/// authentication failure retries with no password at all — the legacy
/// accommodation for an auth-less sentinel in front of a protected master,
/// which until now was the *only* way a sentinel could differ from its
/// data nodes.
///
/// A Sentinel entry may list several seed addresses (`host:port, …` in
/// its host field): they are tried in order, and only a failure that is
/// not about credentials moves on to the next.
pub async fn open_seed_connection(config: &RedisServer) -> Result<MultiplexedConnection> {
    let endpoints = config.seed_endpoints();
    if endpoints.len() <= 1 {
        return open_seed_endpoint(config).await;
    }
    let mut last_error = None;
    for (host, port) in endpoints {
        let mut seed = config.clone();
        seed.host = host;
        seed.port = port;
        match open_seed_endpoint(&seed).await {
            Ok(conn) => return Ok(conn),
            Err(e) if e.connection_kind() == ConnectionErrorKind::Auth => return Err(e),
            Err(e) => {
                debug!(name = config.name, host = seed.host, port = seed.port, error = %e, "seed unreachable, trying the next");
                last_error = Some(e);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| Error::Invalid {
        message: "no seed address configured".to_string(),
    }))
}

pub(crate) async fn open_seed_endpoint(config: &RedisServer) -> Result<MultiplexedConnection> {
    if config.server_type == Some(SERVER_TYPE_SENTINEL) && config.has_sentinel_credentials() {
        return open_multiplexed_connection(&config.sentinel_login(), 0, false).await;
    }
    let may_be_sentinel = matches!(
        config.server_type,
        None | Some(SERVER_TYPE_AUTO) | Some(SERVER_TYPE_SENTINEL)
    );
    match open_multiplexed_connection(config, 0, false).await {
        Ok(conn) => Ok(conn),
        Err(e) if may_be_sentinel && e.connection_kind() == ConnectionErrorKind::Auth => {
            let retry = if config.has_sentinel_credentials() {
                debug!(
                    name = config.name,
                    "data credentials refused, retrying with the sentinel's"
                );
                config.sentinel_login()
            } else {
                debug!(
                    name = config.name,
                    "credentials refused, retrying without a password (sentinel?)"
                );
                let mut anonymous = config.clone();
                anonymous.password = None;
                anonymous
            };
            let mut conn = match open_multiplexed_connection(&retry, 0, false).await {
                Ok(conn) => conn,
                Err(retry_err) => {
                    return Err(if config.has_sentinel_credentials() {
                        retry_err
                    } else {
                        e
                    });
                }
            };
            // The password-less retry is for a sentinel that needs none. A
            // data node that lets it in has a password-less `default` user,
            // and taking that as success made "Test connection" pass a wrong
            // password — the saved entry then failed with WRONGPASS.
            if config.has_sentinel_credentials() || is_sentinel(&mut conn).await {
                Ok(conn)
            } else {
                Err(e)
            }
        }
        Err(e) => Err(e),
    }
}

/// Whether the connection reached a sentinel: `ROLE` answers `sentinel`.
async fn is_sentinel(conn: &mut MultiplexedConnection) -> bool {
    let role: redis::RedisResult<redis::Value> = cmd("ROLE").query_async(conn).await;
    match role {
        Ok(redis::Value::Array(items)) => items
            .first()
            .and_then(reply::text)
            .is_some_and(|role| role.eq_ignore_ascii_case("sentinel")),
        _ => false,
    }
}

pub fn remove_connection_from_pool(config: &RedisServer, db: usize) {
    let key = config.get_hash(db);
    CONNECTION_POOL.remove(&key);
}

/// Drop the pooled per-node connection kept for `host_port` of `config` on
/// `db` — matching the key `query_async_masters` / [`open_node_connection_cached`]
/// stored it under.
pub fn remove_node_connection_for_config(config: &RedisServer, host_port: &str, db: usize) {
    let Some((host, port)) = split_host_port(host_port) else {
        return;
    };
    let mut node_config = config.clone();
    node_config.host = host.to_string();
    node_config.port = port;
    remove_connection_from_pool(&node_config, db);
}
/// Creates a Redis client from the server configuration.
///
/// This function builds either a TLS-enabled or regular Redis client
/// based on the configuration.
///
/// # Arguments
///
/// * `config` - Redis server configuration
///
/// # Returns
///
/// A Redis client ready to establish connections
pub fn open_single_client(config: &RedisServer) -> Result<Client> {
    let mut info = with_keepalive(config.get_connection_url().into_connection_info()?);
    let mut settings = info.redis_settings().clone().set_skip_set_lib_name();
    if config.uses_resp3() {
        settings = settings.set_protocol(redis::ProtocolVersion::RESP3);
    }
    info = info.set_redis_settings(settings);
    // Build client with TLS if certificates are provided
    let client = if let Some(certificates) = config.tls_certificates()? {
        Client::build_with_tls(info, certificates)?
    } else {
        Client::open(info)?
    };
    Ok(client)
}

/// Opens a dedicated `Monitor` connection for the given Redis server.
///
/// This creates a non-multiplexed connection suitable for the Redis MONITOR
/// command, which streams all commands received by the server.
pub async fn open_monitor_connection(config: &RedisServer) -> Result<redis::aio::Monitor> {
    let client = open_single_client(config)?;
    let monitor = client.get_async_monitor().await?;
    Ok(monitor)
}


/// Queries multiple Redis master nodes concurrently.
///
/// This function establishes connections to all provided addresses in parallel
/// and executes the corresponding commands.
///
/// # Arguments
///
/// * `addrs` - A vector of Redis connection strings (e.g., "redis://127.0.0.1").
/// * `cmds` - A vector of commands to execute.
pub(crate) async fn query_async_masters<T: FromRedisValue>(
    addrs: &[RedisServer],
    db: usize,
    cmds: Vec<Option<Cmd>>,
) -> Result<Vec<Option<T>>> {
    if addrs.len() != cmds.len() {
        return Err(Error::Invalid {
            message: "Commands and addresses length mismatch".to_string(),
        });
    }
    let tasks = addrs.iter().enumerate().map(|(index, addr)| {
        // Clone data to move ownership into the async block.
        let current_cmd = cmds[index].clone();

        async move {
            if let Some(delay) = *DELAY {
                smol::Timer::after(delay).await;
            }
            let Some(current_cmd) = current_cmd else {
                return Ok::<Option<T>, Error>(None);
            };
            // Establish a multiplexed async connection to the specific node.
            let mut conn = open_multiplexed_connection(addr, db, true).await?;

            // Execute the command asynchronously.
            let value: T = current_cmd.query_async(&mut conn).await?;

            Ok::<Option<T>, Error>(Some(value))
        }
    });

    let values = try_join_all(tasks).await?;

    Ok(values)
}

/// Queries multiple Redis master nodes concurrently using pipelines.
///
/// Similar to `query_async_masters`, but executes a `Pipeline` (batched commands)
/// per node instead of a single `Cmd`.
///
/// # Arguments
///
/// * `addrs` - A vector of Redis server configurations.
/// * `db` - Database number to select.
/// * `pipes` - A vector of optional pipelines to execute on each node.
pub(crate) async fn query_async_masters_pipeline(
    addrs: Vec<RedisServer>,
    db: usize,
    pipes: Vec<Option<Pipeline>>,
) -> Result<Vec<Option<Vec<Value>>>> {
    if addrs.len() != pipes.len() {
        return Err(Error::Invalid {
            message: "Pipelines and addresses length mismatch".to_string(),
        });
    }
    let tasks = addrs.into_iter().enumerate().map(|(index, addr)| {
        let current_pipe = pipes[index].clone();

        async move {
            if let Some(delay) = *DELAY {
                smol::Timer::after(delay).await;
            }
            let Some(current_pipe) = current_pipe else {
                return Ok::<Option<Vec<Value>>, Error>(None);
            };
            let mut conn = open_multiplexed_connection(&addr, db, true).await?;

            let values: Vec<Value> = current_pipe.query_async(&mut conn).await?;

            Ok::<Option<Vec<Value>>, Error>(Some(values))
        }
    });

    let values = try_join_all(tasks).await?;

    Ok(values)
}

/// Open a one-shot connection to a specific cluster node by `host:port`,
/// reusing the named server's stored auth (password / TLS / SSH tunnel
/// config). Bypasses the connection cache (`use_cache=false`) — cluster
/// topology ops are rare administrative actions, so caching one
/// `MultiplexedConnection` per node would bloat the pool for ops that
/// don't repeat. The returned conn is expected to be dropped after the
/// single command runs.
///
/// Used by `CLUSTER FAILOVER` and `CLUSTER REPLICATE`, both of which
/// must execute *on* the target node (Redis routes them to the local
/// instance only — they are not gossiped), so an ad-hoc connection
/// to that specific host:port is the correct shape.
pub async fn open_node_connection(server_name: &str, host_port: &str) -> Result<MultiplexedConnection> {
    open_node_connection_inner(server_name, host_port, false).await
}

/// Cache-backed variant of [`open_node_connection`] for *recurring* per-node
/// traffic — the Topology Load poll samples every master on an interval, and
/// rebuilding a fresh TCP+auth (+TLS/SSH) handshake per node per tick is
/// pure churn. The pooled `MultiplexedConnection` is shared and must not be
/// used for connection-scoped state.
pub async fn open_node_connection_cached(server_name: &str, host_port: &str) -> Result<MultiplexedConnection> {
    open_node_connection_inner(server_name, host_port, true).await
}

async fn open_node_connection_inner(
    server_name: &str,
    host_port: &str,
    use_cache: bool,
) -> Result<MultiplexedConnection> {
    // Last colon is the port separator, so an IPv6 literal parses whether
    // it arrives bracketed (a label) or bare (`CLUSTER NODES`).
    let (host, port) = split_host_port(host_port).ok_or_else(|| Error::Invalid {
        message: format!("invalid host:port \"{host_port}\""),
    })?;
    let mut config = get_server(server_name)?;
    config.host = host.to_string();
    config.port = port;
    open_multiplexed_connection(&config, 0, use_cache).await
}

#[cfg(test)]
mod no_touch_tests {
    use super::{configure_client_connection, no_touch_is_safe_per};
    use redis::aio::ConnectionLike;
    use redis::{Cmd, Pipeline, RedisError, RedisFuture, RedisResult, Value, parse_redis_value};
    use std::io::{Error as IoError, ErrorKind as IoErrorKind};

    #[test]
    fn valkeys_own_version_line_decides_not_its_compatibility_one() {
        // As Valkey prints it: the compatibility line first.
        let valkey_8_0 = "# Server\r\nredis_version:7.2.4\r\nserver_name:valkey\r\nvalkey_version:8.0.11\r\n";
        assert!(!no_touch_is_safe_per(valkey_8_0), "8.0.11 is inside the window");
        let valkey_8_1 = "# Server\r\nredis_version:7.2.4\r\nserver_name:valkey\r\nvalkey_version:8.1.10\r\n";
        assert!(no_touch_is_safe_per(valkey_8_1));
        let valkey_9 = "redis_version:7.2.4\r\nserver_name:valkey\r\nvalkey_version:9.0.6\r\n";
        assert!(no_touch_is_safe_per(valkey_9));
        // Redis, either side of its own window.
        assert!(no_touch_is_safe_per("redis_version:7.4.5\r\n"));
        assert!(!no_touch_is_safe_per("redis_version:8.0.6\r\n"));
        assert!(no_touch_is_safe_per("redis_version:8.2.7\r\n"));
        // A server that will not say is treated as unsafe.
        assert!(!no_touch_is_safe_per("# Server\r\nuptime_in_seconds:5\r\n"));
    }

    struct MockSetupConn {
        info_result: Option<RedisResult<Value>>,
        pipeline_result: Option<RedisResult<Vec<Value>>>,
        single_calls: usize,
        pipeline_counts: Vec<usize>,
    }

    impl MockSetupConn {
        fn new(info_result: RedisResult<Value>, pipeline_result: RedisResult<Vec<Value>>) -> Self {
            Self {
                info_result: Some(info_result),
                pipeline_result: Some(pipeline_result),
                single_calls: 0,
                pipeline_counts: Vec::new(),
            }
        }
    }

    impl ConnectionLike for MockSetupConn {
        fn req_packed_command<'a>(&'a mut self, _cmd: &'a Cmd) -> RedisFuture<'a, Value> {
            self.single_calls += 1;
            let res = self.info_result.take().expect("info_result consumed");
            Box::pin(async move { res })
        }

        fn req_packed_commands<'a>(
            &'a mut self,
            _cmd: &'a Pipeline,
            _offset: usize,
            count: usize,
        ) -> RedisFuture<'a, Vec<Value>> {
            self.pipeline_counts.push(count);
            let res = self.pipeline_result.take().expect("pipeline_result consumed");
            Box::pin(async move { res })
        }

        fn get_db(&self) -> i64 {
            0
        }
    }

    fn resp_err_value(raw: &[u8]) -> Value {
        parse_redis_value(raw).expect("valid RESP error")
    }

    fn resp_err(raw: &[u8]) -> RedisError {
        match resp_err_value(raw) {
            Value::ServerError(err) => err.into(),
            other => panic!("expected ServerError, got {other:?}"),
        }
    }

    #[test]
    fn configure_fails_fast_on_denied_without_sending_pipeline() {
        let mut conn = MockSetupConn::new(
            Ok(resp_err_value(b"-DENIED Redis is running in protected mode\r\n")),
            Ok(vec![]),
        );
        let err = smol::block_on(configure_client_connection(&mut conn))
            .expect_err("protected mode DENIED must fail setup");
        assert!(err.to_string().contains("DENIED"), "unexpected error: {err}");
        assert_eq!(conn.single_calls, 1);
        assert!(conn.pipeline_counts.is_empty());
    }

    #[test]
    fn configure_propagates_io_errors_on_info_and_pipeline() {
        let mut info_eof = MockSetupConn::new(
            Err(RedisError::from(IoError::new(
                IoErrorKind::UnexpectedEof,
                "unexpected eof",
            ))),
            Ok(vec![]),
        );
        assert!(smol::block_on(configure_client_connection(&mut info_eof)).is_err());
        assert!(info_eof.pipeline_counts.is_empty());

        let mut pipe_broken = MockSetupConn::new(
            Ok(Value::BulkString(b"redis_version:8.4.0\r\n".to_vec())),
            Err(RedisError::from(IoError::new(
                IoErrorKind::BrokenPipe,
                "broken pipe",
            ))),
        );
        assert!(smol::block_on(configure_client_connection(&mut pipe_broken)).is_err());
        assert_eq!(pipe_broken.pipeline_counts, vec![5]);
    }

    #[test]
    fn configure_keeps_non_fatal_permission_and_unknown_errors_best_effort() {
        let mut server_err_values = MockSetupConn::new(
            Ok(resp_err_value(b"-NOPERM no INFO permission\r\n")),
            Ok(vec![
                Value::Okay,
                resp_err_value(b"-ERR unknown subcommand 'SETINFO'\r\n"),
                resp_err_value(b"-ERR unknown subcommand 'SETINFO'\r\n"),
                resp_err_value(b"-NOPERM no CLIENT NO-EVICT permission\r\n"),
            ]),
        );
        smol::block_on(configure_client_connection(&mut server_err_values)).expect("non-fatal replies");
        assert_eq!(server_err_values.pipeline_counts, vec![4]);

        let mut noauth_and_err = MockSetupConn::new(
            Err(resp_err(b"-NOAUTH Authentication required.\r\n")),
            Err(resp_err(b"-ERR pipeline unsupported\r\n")),
        );
        smol::block_on(configure_client_connection(&mut noauth_and_err)).expect("non-fatal Err replies");
        assert_eq!(noauth_and_err.pipeline_counts, vec![4]);
    }

    #[test]
    fn configure_folds_no_touch_only_when_safe() {
        let mut safe_conn = MockSetupConn::new(
            Ok(Value::BulkString(b"redis_version:8.4.0\r\n".to_vec())),
            Ok(vec![Value::Okay; 5]),
        );
        smol::block_on(configure_client_connection(&mut safe_conn)).expect("safe setup");
        assert_eq!(safe_conn.pipeline_counts, vec![5]);

        let mut unsafe_conn = MockSetupConn::new(
            Ok(Value::BulkString(b"redis_version:8.0.6\r\n".to_vec())),
            Ok(vec![Value::Okay; 4]),
        );
        smol::block_on(configure_client_connection(&mut unsafe_conn)).expect("unsafe setup");
        assert_eq!(unsafe_conn.pipeline_counts, vec![4]);
    }
}
