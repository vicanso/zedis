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

//! Connect flow (server-type detection, AccessMode probe, database
//! count) and the pooled `ConnectionManager`.

use super::*;
#[cfg(not(target_family = "wasm"))]
use crate::async_connection::open_single_client;
use crate::bridge::{BridgeConn, RespCarrier, bridge_sentinel};
#[cfg(target_family = "wasm")]
use crate::bridge::{BridgeQuery as _, resp_carrier};
use std::sync::Arc;
use tracing::warn;
use uuid::Uuid;
use zedis_core::string::split_label;

/// Detects the type of Redis server (Sentinel, Cluster, or Standalone).
/// This function checks the role of the Redis server and returns the server type.
/// # Arguments
/// * `client` - The Redis client to check the server type.
/// # Returns
/// * `ServerType` - The type of the Redis server.
#[cfg(not(target_family = "wasm"))]
async fn detect_server_type(conn: MultiplexedConnection) -> Result<ServerType> {
    detect_server_type_over(&mut RedisAsyncConn::Single(conn)).await
}

/// The detection itself: two commands and no dialling, so the browser runs
/// exactly this over the bridge.
async fn detect_server_type_over(conn: &mut RedisAsyncConn) -> Result<ServerType> {
    // Check if it's a Sentinel. `ROLE` is missing on some managed / old servers
    // (e.g. Upstash, which answers "command not available"). Treat that as
    // "not a sentinel" and fall through to the INFO check rather than failing
    // detection outright — only a genuine error is propagated.
    //
    // Read as a plain reply, because the one thing asked of it is whether it
    // is a sentinel's. redis-rs's typed `Role` holds every role to Redis's
    // own shape — a master is `[master, offset, replicas]` — so a compatible
    // server that answers a shorter one (Dragonfly: `[master, []]`) failed
    // the parse, and the connect with it, over fields nobody here reads.
    match cmd("ROLE").query_async::<Value>(conn).await {
        Ok(role) if role_is_sentinel(&role) => return Ok(ServerType::Sentinel),
        Ok(_) => {}
        Err(e) if is_ignorable_server_error(&e.to_string()) => {
            // Visible at the default INFO level (fires once per connection, not
            // per heartbeat), so a restricted server is still diagnosable.
            info!("ROLE command unavailable, assuming non-sentinel: {e}");
        }
        Err(e) => return Err(e.into()),
    }

    // Check if Cluster mode is enabled via INFO command. A user who may not
    // run it (`INFO` is `@dangerous`, outside `+@read`) is read as standalone,
    // like the denied `ROLE` above: failing the connect over it left a user
    // who could read every key with nothing.
    let reply: Value = match cmd("INFO").arg("cluster").query_async(conn).await {
        Ok(reply) => reply,
        Err(e) if is_ignorable_server_error(&e.to_string()) => {
            info!("INFO unavailable, assuming standalone: {e}");
            return Ok(ServerType::Standalone);
        }
        Err(e) => return Err(e.into()),
    };
    if cluster_enabled(reply)? {
        Ok(ServerType::Cluster)
    } else {
        Ok(ServerType::Standalone)
    }
}

/// What `INFO server` says a server is.
///
/// Two versions, because a compatible server has two. `version` is the one
/// the floors are asked (`floors.rs`): Valkey's own, since Valkey has its own
/// column there, and otherwise `redis_version` — for Redis its release, for
/// Dragonfly and the rest the Redis they claim to speak, which is the right
/// question to put to a floor written in Redis's numbers. `flavor_version`
/// is the product's own release, for showing: a Dragonfly 2.0.2 that answers
/// `redis_version:7.4.0` was labelled "Redis 7.4.0".
#[derive(Debug, Default, PartialEq)]
struct ServerIdentity {
    is_valkey: bool,
    version: Option<Version>,
    flavor: ServerFlavor,
    /// Empty where the product names no version of its own.
    flavor_version: String,
}

impl ServerIdentity {
    fn from_info(info: &str) -> Self {
        let fields = || crate::probe::info_fields(info).map(|(key, value)| (key.trim(), value.trim()));
        let field = |name: &str| fields().find(|(key, _)| *key == name).map(|(_, value)| value);
        // `valkey_version` decides the floors' column, as it always has.
        let valkey = field("valkey_version");
        let flavor = ServerFlavor::from_info(fields());
        Self {
            is_valkey: valkey.is_some(),
            version: valkey
                .or_else(|| field("redis_version"))
                .and_then(|version| Version::parse(version).ok()),
            flavor,
            flavor_version: flavor.own_version(fields()).unwrap_or_default(),
        }
    }
}

/// Whether a `ROLE` reply is a sentinel's: the role is its first element,
/// and that is all this reads. What follows differs by role and by server.
fn role_is_sentinel(role: &Value) -> bool {
    let Value::Array(items) = role else {
        return false;
    };
    items
        .first()
        .and_then(crate::reply::text)
        .is_some_and(|name| name.eq_ignore_ascii_case("sentinel"))
}

/// `cluster_enabled` out of an `INFO cluster` reply, in either shape it comes.
///
/// The desktop asks over a single connection to the seed and gets the text.
/// The browser asks over the bridge, whose pooled connection for an entry it
/// already knows to be a cluster is redis-rs's *cluster-routed* one — and that
/// sends a keyless `INFO` to every node and answers a map of node → text
/// (`ResponsePolicy::Special`). Reading only the first shape made the browser
/// call every cluster "standalone", after which `INFO server` took the
/// non-cluster branch, met the same map, and failed the whole selection. Any
/// node's answer settles it: they are all members of the one cluster.
fn cluster_enabled(reply: Value) -> Result<bool> {
    let text = match reply {
        Value::Map(nodes) => nodes.into_iter().next().map(|(_node, text)| text).unwrap_or(Value::Nil),
        text => text,
    };
    // The same conversion `query_async::<InfoDict>` makes, so a reply that is
    // neither shape is the error it always was.
    let info = InfoDict::from_redis_value(text).map_err(redis::RedisError::from)?;
    Ok(info.get("cluster_enabled").unwrap_or(0i64) == 1)
}

/// Whether the *caller* may write at all, before any Redis user is asked.
///
/// There is only a caller to ask about in the browser. On the desktop the
/// person running the app is the account, so nothing ever sets this and the
/// question is entirely the Redis user's; through a bridge there is a second
/// one in front of it, and an account marked read-only there is refused
/// whatever its Redis user may do (`zedis-bridge`'s `auth::Account`).
///
/// Ungated on purpose, even though only `zedis-web` ever writes it: a
/// `cfg(target_family = "wasm")` export here is invisible to `make lint`,
/// which builds every crate — `zedis-web` included — for the host.
static ACCOUNT_READ_ONLY_ON: std::sync::LazyLock<std::sync::RwLock<std::collections::HashSet<String>>> =
    std::sync::LazyLock::new(Default::default);

/// Whether the signed-in bridge account may not write on `server_id` —
/// never, on the desktop, which has no account.
pub fn account_is_read_only_on(server_id: &str) -> bool {
    ACCOUNT_READ_ONLY_ON
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .contains(server_id)
}

/// Record on which entries the signed-in bridge account may not write. Set
/// from the server list — the whole set each time, so an entry the bridge
/// no longer marks drops out — before anything is connected.
///
/// A read-only *account* marks every entry; an account whose `servers`
/// rules grant an entry as `:ro` marks that entry. Either way the
/// connection becomes [`AccessMode::StrictReadOnly`] — the one the UI
/// cannot switch off — rather than the entry-level `SafeMode`, because this
/// is not a setting the user chose and so is not one they can revoke. The
/// bridge refuses the write either way; this is what stops the app offering
/// a button whose only possible outcome is a `403`.
pub fn set_account_read_only_on(server_ids: std::collections::HashSet<String>) {
    *ACCOUNT_READ_ONLY_ON
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = server_ids;
}

/// What a permission probe learned about the connected ACL user's right to
/// write. Only [`CommandDenied`](Self::CommandDenied) makes the connection
/// [`AccessMode::StrictReadOnly`]; everything uncertain leans writable,
/// because a wrongly locked UI blocks real work while a wrongly unlocked one
/// just surfaces the server's own `NOPERM` on the first write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WriteVerdict {
    /// The write would go through.
    Allowed,
    /// The user may not run the write command at all — a read-only user.
    CommandDenied,
    /// The command is allowed, just not on the probe key: the user writes
    /// within a key scope (`~app:*`). A `%R~*` read-only key permission
    /// lands here too — the one shape a fresh-key probe cannot tell apart.
    KeyDenied,
    /// The reply said nothing about the user: a replica's `READONLY`, an
    /// `OOM`, a proxy's refusal.
    Unknown,
}

/// Read a denial — `ACL DRYRUN`'s reply text or a `NOPERM` error — for
/// *what* was denied. Every Redis since 6.0 words a command denial as
/// "…no permissions to run the '<cmd>' command" and a key denial as
/// "…no permissions to access …" (6.x: "one of the keys used as arguments";
/// 7.0+: "a key" / "the '<key>' key"). Unrecognised text counts as a
/// command denial, the conservative reading of "not OK".
fn classify_denial(text: &str) -> WriteVerdict {
    if text.contains("to run the") {
        WriteVerdict::CommandDenied
    } else if text.contains("to access") {
        WriteVerdict::KeyDenied
    } else {
        WriteVerdict::CommandDenied
    }
}

/// Key name for the write probes. Fresh per call, so it cannot collide with
/// a real key: `SET … XX` only ever meets an absent key and stays a no-op.
fn probe_key() -> String {
    format!("zedis:acl-probe:{}", Uuid::now_v7())
}

/// Fallback when `ACL DRYRUN` is unavailable (before 7.0) or denied to this
/// user (it is `@admin` — exactly what a restricted user lacks): send a real
/// write so the ACL check runs, but one that cannot mutate. `SET <fresh key>
/// 1 XX` (2.6.12+) aborts with nil before touching the dataset when the key
/// is absent: no key, no keyspace event, nothing replicated or appended to
/// the AOF. Only MONITOR, `INFO commandstats` and, when denied, `ACL LOG`
/// see it. Its predecessor, `SET … EX 1`, really wrote a key on production
/// and fired set / expire / expired events on every connect.
async fn probe_write_permission(mut conn: RedisAsyncConn) -> WriteVerdict {
    let key = probe_key();
    let probe: redis::RedisResult<Value> = cmd("SET").arg(&key).arg("1").arg("XX").query_async(&mut conn).await;
    match probe {
        Ok(Value::Okay) => {
            // Only possible if the fresh key already existed. Nothing can be
            // undone safely from here, so say so.
            warn!(key, "write probe found its fresh key present and overwrote it");
            WriteVerdict::Allowed
        }
        Ok(_) => WriteVerdict::Allowed,
        Err(e) => match e.code() {
            Some("NOPERM") => classify_denial(&e.to_string()),
            // A replica refuses every write whatever the ACL says (`READONLY`);
            // `OOM`, `NOREPLICAS` or a proxy's refusal are about the server
            // too. None of them describes the user.
            Some(code) => {
                debug!(code, error = %e, "write probe inconclusive");
                WriteVerdict::Unknown
            }
            None => WriteVerdict::Unknown,
        },
    }
}

/// Stage 2: `ACL DRYRUN` (7.0+) is a pure simulation — no side effects at
/// all — so it is asked first. When the server has no DRYRUN ("unknown
/// subcommand" before 7.0) or the user may not run it, the no-op write
/// answers instead.
async fn dryrun_or_probe(mut conn: RedisAsyncConn, user: &str) -> WriteVerdict {
    let result: redis::RedisResult<String> = cmd("ACL")
        .arg("DRYRUN")
        .arg(user)
        .arg("SET")
        .arg(probe_key())
        .arg("1")
        .query_async(&mut conn)
        .await;
    match result {
        Ok(res) if res == "OK" => WriteVerdict::Allowed,
        Ok(res) => classify_denial(&res),
        Err(e) if e.code() == Some("NOPERM") || e.to_string().to_ascii_lowercase().contains("unknown") => {
            probe_write_permission(conn).await
        }
        Err(e) => {
            debug!(error = %e, "ACL DRYRUN inconclusive");
            WriteVerdict::Unknown
        }
    }
}

/// Whether the connected ACL user is read-only. Three stages, each asked
/// only when the previous one could not answer, and none of them writes:
///
/// 1. `ACL WHOAMI`. "Unknown command" means no ACL at all (pre-6.0, some
///    proxies) and therefore no read-only users. A `NOPERM` is itself
///    information — ACL exists, the user just cannot introspect — and goes
///    straight to stage 3: `+@read ~*`, the most ordinary read-only user,
///    lands here, and used to be reported writable because the check gave
///    up on it.
/// 2. [`dryrun_or_probe`] — `ACL DRYRUN`, falling through to
/// 3. [`probe_write_permission`] — the no-op write.
///
/// Only a denial of the *command* is read-only; a denial of the probe *key*
/// means the user writes within a key scope and must keep the write UI
/// (`~app:*` users used to be locked out entirely).
async fn safe_check_user_readonly(mut conn: RedisAsyncConn) -> bool {
    let whoami: redis::RedisResult<String> = cmd("ACL").arg("WHOAMI").query_async(&mut conn).await;
    let verdict = match whoami {
        Ok(user) if !user.is_empty() => dryrun_or_probe(conn, &user).await,
        Ok(_) => WriteVerdict::Unknown,
        Err(e) if e.code() == Some("NOPERM") => probe_write_permission(conn).await,
        Err(e) => {
            debug!(error = %e, "ACL WHOAMI unavailable, assuming a server without ACL users");
            WriteVerdict::Unknown
        }
    };
    verdict == WriteVerdict::CommandDenied
}

async fn get_modules(mut conn: RedisAsyncConn) -> Result<Vec<(String, Version)>> {
    let module_list: Vec<redis::Value> = cmd("MODULE").arg("LIST").query_async(&mut conn).await?;
    let mut modules = Vec::with_capacity(module_list.len());
    for module_info in module_list {
        if let Value::Array(info_kv) = module_info {
            // 遍历内部的 Key-Value 数组 (例如 ["name", "ReJSON", "ver", 20407])
            let mut name: Option<String> = None;
            let mut version = Version::new(0, 0, 0);
            let mut iter = info_kv.chunks(2);
            while let Some([key, val]) = iter.next() {
                if let Value::BulkString(k) = key {
                    match k.as_slice() {
                        b"name" => {
                            if let Value::BulkString(v) = val {
                                name = Some(String::from_utf8_lossy(v).into_owned());
                            }
                        }
                        b"ver" => {
                            if let Value::Int(v) = val {
                                let v = *v as u64;
                                version = Version::new(v / 10000, (v % 10000) / 100, v % 100);
                            }
                        }
                        _ => {}
                    }
                }
            }
            if let Some(name) = name {
                modules.push((name, version));
            }
        }
    }
    Ok(modules)
}
/// The count in a `CONFIG GET <name>` reply (`[name, value]`), when it is one.
fn configured_count(reply: &[String]) -> Option<usize> {
    reply.get(1).and_then(|s| s.parse::<usize>().ok()).filter(|&n| n > 0)
}

/// What the database probe learned about a server's addressable DB count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DatabaseProbe {
    /// Highest count of databases inferred or configured (`>= 1`).
    pub count: usize,
    /// `true` when from explicit server config or `CONFIG GET`, `false` when
    /// estimated from `INFO keyspace` or the 1-DB fallback after `CONFIG` failed.
    pub known: bool,
}

async fn get_databases(mut conn: RedisAsyncConn, is_cluster: bool) -> Result<DatabaseProbe> {
    // Step 0 — a cluster is asked `cluster-databases` first. Valkey 9 lets a
    // cluster hold more than one database, sized by that setting (default
    // 1, immutable at run time), and leaves `databases` at its standalone
    // value: a default 9.0 cluster node answers `databases` with 16 and
    // `SELECT 1` with "DB index is out of range", so the standalone count
    // would put fifteen databases the server refuses into the switcher.
    // Redis and Valkey 8 know no such parameter and answer an empty list:
    // their clusters have db 0 alone, and that is the answer. `databases` is
    // not asked — newer servers force it to 1 in cluster mode ("Changing
    // databases number from 16 to 1 since we are in cluster mode"), but
    // Redis 6.2 leaves it at 16 and refuses every `SELECT`, so reading it
    // offered fifteen databases that do not exist. Only a refused `CONFIG`
    // (a managed cloud) falls through, to the proven count of INFO keyspace.
    if is_cluster {
        let reply: redis::RedisResult<Vec<String>> = cmd("CONFIG")
            .arg("GET")
            .arg("cluster-databases")
            .query_async(&mut conn)
            .await;
        if let Ok(reply) = reply {
            return Ok(DatabaseProbe {
                count: configured_count(&reply).unwrap_or(1),
                known: true,
            });
        }
    }

    // Step 1 — CONFIG GET databases: the exact count on self-hosted /
    // unrestricted servers, and on every cluster step 0 did not answer.
    let config_reply: redis::RedisResult<Vec<String>> =
        cmd("CONFIG").arg("GET").arg("databases").query_async(&mut conn).await;
    if let Ok(reply) = config_reply
        && let Some(count) = configured_count(&reply)
    {
        return Ok(DatabaseProbe { count, known: true });
    }

    // Step 2 — CONFIG blocked (e.g. AWS ElastiCache) → degrade to INFO
    // keyspace, which ACLs and managed clouds almost always allow. It lists
    // only *non-empty* DBs, so the highest `dbN:` line proves at least N+1
    // selectable DBs exist; clamp up to the conventional 16 so the switcher
    // offers the usual range. NOT in cluster mode: a stock cluster is
    // db0-only, so rounding "saw db0" up to 16 would offer 15 databases
    // that don't exist — stick to the proven count there.
    let info_reply: redis::RedisResult<String> = cmd("INFO").arg("keyspace").query_async(&mut conn).await;
    if let Ok(info) = info_reply {
        let mut max_db: Option<usize> = None;
        for line in info.lines() {
            if let Some(rest) = line.strip_prefix("db")
                && let Some(n) = rest.split(':').next().and_then(|s| s.parse::<usize>().ok())
            {
                max_db = Some(max_db.map_or(n, |m| m.max(n)));
            }
        }
        if let Some(n) = max_db {
            return Ok(DatabaseProbe {
                count: if is_cluster { n + 1 } else { (n + 1).max(16) },
                known: false,
            });
        }
    }

    // Both probes inconclusive (CONFIG blocked + every DB empty). Fall back to
    // 1 — the user can still set an explicit count in the server config or
    // switch manually from the UI.
    Ok(DatabaseProbe { count: 1, known: false })
}
/// A server that has been reached, before anything is asked of it.
///
/// The one thing that genuinely differs between the two builds. Splitting it
/// out is what keeps `get_client_without_cache` single: everything past this
/// point is commands, and commands travel the same way on both (ADR 9).
struct Reached {
    connection: RedisAsyncConn,
    server_type: ServerType,
    nodes: Vec<RedisNode>,
    master_nodes: Vec<RedisNode>,
    sentinel_master_names: Vec<String>,
    /// What built the connection, so a second one can be opened without
    /// re-running discovery. Nothing builds connections in the browser.
    #[cfg(not(target_family = "wasm"))]
    rclient: RClient,
}

/// The cluster's masters, as the labels the carrier answers a fan-out with.
///
/// A `PING` is the cheapest command that reaches every master, and the reply
/// is thrown away — only the `nodes` list beside it is wanted.
async fn bridge_master_nodes(connection: &RedisAsyncConn) -> Vec<RedisNode> {
    let Some(conn) = connection.as_bridge() else {
        return Vec::new();
    };
    match conn.fanout_masters(vec![cmd("PING").get_packed_command()]).await {
        Ok((labels, _)) => labels
            .iter()
            .map(|label| {
                let (host, port) = split_label(label);
                RedisNode {
                    server: RedisServer {
                        name: label.clone(),
                        host: host.to_string(),
                        port,
                        ..Default::default()
                    },
                    ..Default::default()
                }
            })
            .collect(),
        Err(e) => {
            warn!(error = %e, "the bridge could not list the masters");
            Vec::new()
        }
    }
}

/// Sentinel topology discovered through [`BridgeSentinel::sentinel_info`]:
/// active master node (carrying `master_name`), its replicas, and the sorted
/// list of every master name the sentinel monitors.
async fn bridge_sentinel_nodes(
    server_id: &str,
    config: &RedisServer,
) -> Option<(Vec<RedisNode>, Vec<RedisNode>, Vec<String>)> {
    let sentinel = bridge_sentinel()?;
    let info = sentinel.sentinel_info(server_id.to_string()).await.ok()?;
    if info.masters.is_empty() {
        return None;
    }
    let mut masters = info.masters;
    masters.sort_by(|a, b| a.name.cmp(&b.name));
    let names: Vec<String> = masters.iter().map(|m| m.name.clone()).collect();
    let wanted = info
        .chosen_master
        .as_deref()
        .or(config.master_name.as_deref())
        .filter(|n| !n.is_empty());
    let chosen = match wanted {
        Some(wanted) => masters.iter().find(|m| m.name == wanted).or_else(|| masters.first())?,
        None => masters.first()?,
    };
    let chosen_name = chosen.name.clone();
    let mut master_cfg = config.clone();
    master_cfg.host = chosen.ip.clone();
    master_cfg.port = chosen.port;
    let master_node = RedisNode {
        server: master_cfg,
        role: NodeRole::Master,
        master_name: Some(chosen_name.clone()),
        ..Default::default()
    };
    let mut nodes = vec![master_node.clone()];
    for rep in info.replicas {
        if rep.ip.is_empty() || rep.port == 0 {
            continue;
        }
        let health = if rep.flags.split(',').any(|f| f == "o_down" || f == "disconnected") {
            NodeHealth::Failing
        } else if rep.flags.split(',').any(|f| f == "s_down") {
            NodeHealth::PossiblyFailing
        } else {
            NodeHealth::Ok
        };
        let mut rep_cfg = config.clone();
        rep_cfg.host = rep.ip;
        rep_cfg.port = rep.port;
        nodes.push(RedisNode {
            server: rep_cfg,
            role: NodeRole::Slave,
            master_name: Some(chosen_name.clone()),
            health,
            ..Default::default()
        });
    }
    Some((nodes, vec![master_node], names))
}

/// The cluster's full topology (masters, replicas, slot ranges, migrations)
/// from `CLUSTER NODES` over a bridge fan-out, with the bridge's `nodes`
/// labels as the fallback when `CLUSTER NODES` is refused.
async fn bridge_cluster_nodes(connection: &RedisAsyncConn, config: &RedisServer) -> (Vec<RedisNode>, Vec<RedisNode>) {
    if let Some(conn) = connection.as_bridge()
        && let Ok((labels, values)) = conn
            .fanout_masters(vec![cmd("CLUSTER").arg("NODES").get_packed_command()])
            .await
    {
        let fallback_host = labels
            .first()
            .map(|label| split_label(label).0.to_string())
            .unwrap_or_else(|| config.host.clone());
        if let Some(raw) = values.iter().find_map(crate::reply::text)
            && let Ok(parsed) = parse_cluster_nodes(&raw)
            && !parsed.is_empty()
        {
            let peer_host = parsed
                .iter()
                .find(|item| !item.ip.is_empty())
                .map(|item| item.ip.clone())
                .unwrap_or(fallback_host);
            let nodes: Vec<RedisNode> = parsed
                .into_iter()
                .map(|item| {
                    let host = if item.ip.is_empty() { peer_host.clone() } else { item.ip };
                    let mut tmp_config = config.clone();
                    tmp_config.host = host;
                    tmp_config.port = item.port;
                    RedisNode {
                        server: tmp_config,
                        role: item.role,
                        cluster_id: Some(item.id),
                        master_cluster_id: item.master_id,
                        health: item.health,
                        slots: item.slots,
                        migrations: item.migrations,
                        ..Default::default()
                    }
                })
                .collect();
            let master_nodes: Vec<RedisNode> = nodes
                .iter()
                .filter(|node| joins_fan_out(&node.role, node.health, node.server.port, true))
                .cloned()
                .collect();
            if !master_nodes.is_empty() {
                return (nodes, master_nodes);
            }
        }
        let masters: Vec<RedisNode> = labels
            .iter()
            .map(|label| {
                let (host, port) = split_label(label);
                RedisNode {
                    server: RedisServer {
                        name: label.clone(),
                        host: host.to_string(),
                        port,
                        ..Default::default()
                    },
                    ..Default::default()
                }
            })
            .collect();
        if !masters.is_empty() {
            return (masters.clone(), masters);
        }
    }
    let masters = bridge_master_nodes(connection).await;
    (masters.clone(), masters)
}

impl ConnectionManager {
    pub fn new() -> Self {
        Self {
            clients: TtlCache::new(Duration::from_secs(5 * 60)),
        }
    }
    /// Discovers Redis nodes and server type based on initial configuration.
    /// `pub(super)` so the sharded Pub/Sub sibling module can build its
    /// dedicated connection from the same node discovery.
    #[cfg(not(target_family = "wasm"))]
    pub(super) async fn get_redis_nodes(&self, name: &str) -> Result<NodeDiscovery> {
        let config = get_server(name)?;
        let (mut conn, server_type) = {
            // A seed the helper cannot reach is not a standalone in
            // disguise. The old fallback re-dialled the very same endpoint
            // with the same credentials and TLS material as a standalone,
            // so an unreachable server cost two handshakes per attempt and
            // surfaced as a "standalone" whose PING then failed a second
            // later. The error (already retried with the sentinel's
            // credentials, or none) is the answer; only a server that
            // *answers* but rejects the detection commands is treated as a
            // standalone below (ADR 5).
            let conn = open_seed_connection(&config).await?;
            if let Some(server_type) = config.server_type
                && server_type != SERVER_TYPE_AUTO
            {
                (conn, server_type.into())
            } else {
                match detect_server_type(conn.clone()).await {
                    Ok(server_type) => (conn, server_type),
                    Err(e) => {
                        if !is_ignorable_server_error(&e.to_string()) {
                            return Err(e);
                        }
                        // Expected on restricted servers (Upstash etc.) — not an
                        // error, but logged at INFO so it stays visible by default.
                        info!("server type detection unsupported, using standalone mode: {e:?}");
                        (conn, ServerType::Standalone)
                    }
                }
            }
        };
        match server_type {
            ServerType::Cluster => {
                // Fetch cluster topology
                let nodes: String = cmd("CLUSTER").arg("NODES").query_async(&mut conn).await?;
                // Parse nodes and convert to RedisNode
                let nodes = parse_cluster_nodes(&nodes)?
                    .iter()
                    .map(|item| {
                        let mut tmp_config = config.clone();
                        tmp_config.port = item.port;
                        if !item.ip.is_empty() {
                            tmp_config.host = item.ip.clone();
                        }

                        RedisNode {
                            server: tmp_config,
                            role: item.role.clone(),
                            cluster_id: Some(item.id.clone()),
                            master_cluster_id: item.master_id.clone(),
                            health: item.health,
                            slots: item.slots.clone(),
                            migrations: item.migrations.clone(),
                            ..Default::default()
                        }
                    })
                    .collect();
                Ok(NodeDiscovery::new(nodes, server_type))
            }
            ServerType::Sentinel => {
                // Every master the sentinel monitors, by name. The entry's
                // master name picks one; without it the first by name is
                // used and the whole list travels with the client, so the
                // Topology panel can offer the others instead of the connect
                // failing on an ambiguity the user has not been shown yet.
                let masters_response: Vec<HashMap<String, String>> =
                    cmd("SENTINEL").arg("MASTERS").query_async(&mut conn).await?;
                let mut masters: Vec<(String, RedisNode)> = vec![];
                for item in masters_response {
                    let ip = item.get("ip").ok_or_else(|| Error::Invalid {
                        message: "ip is not found".to_string(),
                    })?;
                    let port: u16 = item
                        .get("port")
                        .ok_or_else(|| Error::Invalid {
                            message: "port is not found".to_string(),
                        })?
                        .parse()
                        .map_err(|e| Error::Invalid {
                            message: format!("Invalid port {e:?}"),
                        })?;
                    let name = item.get("name").ok_or_else(|| Error::Invalid {
                        message: "master_name is not found".to_string(),
                    })?;
                    let mut tmp_config = config.clone();
                    tmp_config.host = ip.clone();
                    tmp_config.port = port;
                    masters.push((
                        name.clone(),
                        RedisNode {
                            server: tmp_config,
                            role: NodeRole::Master,
                            master_name: Some(name.clone()),
                            ..Default::default()
                        },
                    ));
                }
                masters.sort_by(|a, b| a.0.cmp(&b.0));
                let names: Vec<String> = masters.iter().map(|(name, _)| name.clone()).collect();
                let chosen = match config.master_name.as_deref().filter(|n| !n.is_empty()) {
                    Some(wanted) => masters
                        .into_iter()
                        .find(|(name, _)| name == wanted)
                        .map(|(_, node)| node)
                        .ok_or_else(|| Error::Invalid {
                            message: format!(
                                "master {wanted} is not monitored by this sentinel; it monitors {names:?}"
                            ),
                        })?,
                    None => masters
                        .into_iter()
                        .next()
                        .map(|(_, node)| node)
                        .ok_or_else(|| Error::Invalid {
                            message: "the sentinel monitors no master".to_string(),
                        })?,
                };
                let chosen_name = chosen.master_name.clone().unwrap_or_default();
                let mut nodes = vec![chosen];
                if !chosen_name.is_empty()
                    && let Ok(replicas) = cmd("SENTINEL")
                        .arg("REPLICAS")
                        .arg(&chosen_name)
                        .query_async::<Vec<HashMap<String, String>>>(&mut conn)
                        .await
                {
                    for item in replicas {
                        let Some(ip) = item.get("ip").filter(|s| !s.is_empty()) else {
                            continue;
                        };
                        let Some(port) = item.get("port").and_then(|p| p.parse::<u16>().ok()) else {
                            continue;
                        };
                        let flags = item.get("flags").map(String::as_str).unwrap_or_default();
                        let health = if flags.split(',').any(|f| f == "o_down" || f == "disconnected") {
                            NodeHealth::Failing
                        } else if flags.split(',').any(|f| f == "s_down") {
                            NodeHealth::PossiblyFailing
                        } else {
                            NodeHealth::Ok
                        };
                        let mut tmp_config = config.clone();
                        tmp_config.host = ip.clone();
                        tmp_config.port = port;
                        nodes.push(RedisNode {
                            server: tmp_config,
                            role: NodeRole::Slave,
                            master_name: Some(chosen_name.clone()),
                            health,
                            ..Default::default()
                        });
                    }
                }
                Ok(NodeDiscovery {
                    nodes,
                    server_type,
                    sentinel_master_names: names,
                })
            }
            _ => Ok(NodeDiscovery::new(
                vec![RedisNode {
                    server: config.clone(),
                    role: NodeRole::Master,
                    ..Default::default()
                }],
                server_type,
            )),
        }
    }
    /// The masters of the pooled client for `(server, db)` when one is
    /// cached — read without dialling, so a server answering `BUSY` to
    /// everything still yields the nodes a kill has to reach.
    pub fn cached_master_servers(&self, server_id: &str, db: usize) -> Option<Vec<RedisServer>> {
        let config = get_server(server_id).ok()?;
        self.clients
            .get(&config.get_hash(db))
            .map(|client| client.master_servers())
    }

    pub fn remove_client(&self, server_id: &str, db: usize) {
        let Ok(config) = get_server(server_id) else {
            return;
        };
        let key = config.get_hash(db);
        let removed = self.clients.remove(&key);
        Self::evict_client_connections(&config, db, removed.as_ref());
    }

    /// Evict every pooled client and per-node connection for `config` across
    /// all databases, plus its cached feature probe — without requiring
    /// `config` to still be present in `SERVER_CONFIG_MAP`.
    pub fn remove_server(&self, config: &RedisServer) {
        let removed = self.clients.retain_removed(|_, client| client.server_id != config.id);
        Self::evict_server_connections(config, &removed);
        crate::probe::invalidate_server_features(&config.id);
    }

    #[cfg(not(target_family = "wasm"))]
    fn evict_client_connections(config: &RedisServer, db: usize, client: Option<&RedisClient>) {
        // A cluster's per-node connections are pooled under each node's own
        // address and database, so forgetting the entry's alone left them in
        // use for their idle window — the very connections a failover had broken.
        if let Some(client) = client {
            for node in &client.nodes {
                remove_connection_from_pool(&node.server, db);
            }
            for addr in client.node_addrs() {
                remove_node_connection_for_config(config, &addr, db);
            }
        }
        remove_connection_from_pool(config, db);
    }

    #[cfg(target_family = "wasm")]
    fn evict_client_connections(_config: &RedisServer, _db: usize, _client: Option<&RedisClient>) {}

    #[cfg(not(target_family = "wasm"))]
    fn evict_server_connections(config: &RedisServer, removed: &[RedisClient]) {
        for client in removed {
            remove_connection_from_pool(config, client.db);
            for node in &client.nodes {
                remove_connection_from_pool(&node.server, client.db);
            }
            for addr in client.node_addrs() {
                remove_node_connection_for_config(config, &addr, client.db);
            }
        }
        remove_connection_from_pool(config, 0);
    }

    #[cfg(target_family = "wasm")]
    fn evict_server_connections(_config: &RedisServer, _removed: &[RedisClient]) {}
    /// A long-lived push stream, which the bridge's request/response protocol
    /// has no shape for — the web build drops the panels that subscribe
    /// (ADR 9).
    #[cfg(not(target_family = "wasm"))]
    pub async fn get_pubsub_connection(&self, server_id: &str) -> Result<redis::aio::PubSub> {
        let config = get_server(server_id)?;
        // The shared builder, so a subscription gets the same TLS handling
        // and the keepalive probes a read-only connection depends on.
        let client = open_single_client(&config)?;
        let pubsub = client.get_async_pubsub().await?;
        Ok(pubsub)
    }
    /// Retrieves or creates a RedisClient for the given configuration name without caching.
    ///
    /// Everything after [`Reached`] is the same on both targets, because it is
    /// all ordinary commands: the access-mode probe, `MODULE LIST`, the
    /// database count, `INFO server`. Only *getting there* differs (ADR 9).
    pub async fn get_client_without_cache(&self, server_id: &str, db: usize) -> Result<RedisClient> {
        let config = get_server(server_id)?;
        // The desktop reads the entry again inside discovery; the browser has
        // nothing to discover and reads it here.
        #[cfg(not(target_family = "wasm"))]
        let reached = self.reach(server_id, db).await?;
        #[cfg(target_family = "wasm")]
        let reached = self.reach(server_id, &config, db).await?;
        let Reached {
            connection,
            server_type,
            nodes,
            master_nodes,
            sentinel_master_names,
            #[cfg(not(target_family = "wasm"))]
            rclient,
        } = reached;
        let access_mode = if account_is_read_only_on(&config.id) || safe_check_user_readonly(connection.clone()).await {
            AccessMode::StrictReadOnly
        } else if config.readonly.unwrap_or(false) {
            AccessMode::SafeMode
        } else {
            AccessMode::ReadWrite
        };
        // `MODULE LIST` is denied on most managed clouds; module panels
        // then stay hidden, which is right — but the reason belongs in the log.
        let modules = get_modules(connection.clone()).await.unwrap_or_else(|e| {
            debug!(error = %e, "MODULE LIST unavailable, assuming no modules");
            Vec::new()
        });
        // Prefer the user-configured count — it works on managed clouds that
        // block `CONFIG` (ElastiCache) and on Valkey cluster (multi-db). Only
        // probe `CONFIG GET databases` when the server config leaves it unset.
        let probe = match config.databases {
            Some(n) => DatabaseProbe { count: n, known: true },
            None => get_databases(connection.clone(), server_type == ServerType::Cluster)
                .await
                .unwrap_or(DatabaseProbe { count: 1, known: false }),
        };
        let mut client = RedisClient {
            server_id: config.id.clone(),
            db,
            databases: probe.count,
            databases_known: probe.known,
            modules,
            access_mode,
            server_type: server_type.clone(),
            nodes,
            master_nodes,
            sentinel_master_names,
            version: Version::new(0, 0, 0),
            is_valkey: false,
            flavor: ServerFlavor::default(),
            flavor_version: String::new(),
            info_unavailable: false,
            connection,
            #[cfg(not(target_family = "wasm"))]
            client: rclient,
        };
        let mut conn = client.connection.clone();

        // The version is `INFO`'s to tell. Where the user may not run it (or
        // the server has none) the client is still a client: the version
        // stays unknown — every floor reads as "not supported", the safe
        // side — and the heartbeat is told to probe with `PING`.
        let server_info = match cmd("INFO").arg("server").query_async::<redis::Value>(&mut conn).await {
            Ok(info) => Some(info),
            Err(e) if is_ignorable_server_error(&e.to_string()) => {
                info!(server_id, "INFO unavailable, version unknown: {e}");
                client.info_unavailable = true;
                None
            }
            Err(e) => return Err(e.into()),
        };
        // One node's answer speaks for a cluster: the first that names a
        // version. A reply that is not an INFO text names none.
        let identity = match (server_info, server_type) {
            (None, _) => ServerIdentity::default(),
            (Some(redis::Value::Map(nodes)), ServerType::Cluster) => nodes
                .iter()
                .filter_map(|(_node, info)| crate::reply::text(info))
                .map(|info| ServerIdentity::from_info(&info))
                .find(|identity| identity.version.is_some())
                .unwrap_or_default(),
            (Some(_), ServerType::Cluster) => ServerIdentity::default(),
            (Some(info), _) => crate::reply::text(&info)
                .map(|info| ServerIdentity::from_info(&info))
                .unwrap_or_default(),
        };
        client.is_valkey = identity.is_valkey;
        client.version = identity.version.unwrap_or(Version::new(0, 0, 0));
        client.flavor = identity.flavor;
        client.flavor_version = identity.flavor_version;

        debug!(server_id, version = client.version(), modules = ?client.modules, db, access_mode = ?client.access_mode(), "create redis client success");
        Ok(client)
    }

    /// Reach the server the desktop way: discover the topology, build the
    /// redis-rs client for it, and open a connection. Test-registered servers
    /// fast-path onto [`Self::reach_via_bridge`] with zero impact on real dials.
    #[cfg(not(target_family = "wasm"))]
    async fn reach(&self, server_id: &str, db: usize) -> Result<Reached> {
        if let Some(carrier) = crate::bridge::test_carrier::lookup_test_carrier(server_id) {
            let config = get_server(server_id)?;
            return self.reach_via_bridge(carrier, server_id, &config, db).await;
        }
        let NodeDiscovery {
            nodes,
            server_type,
            sentinel_master_names,
        } = self.get_redis_nodes(server_id).await?;
        debug!(server_id, server_type = ?server_type, nodes = ?nodes, "get redis nodes");
        let Some(first_node) = nodes.first() else {
            return Err(Error::Invalid {
                message: "no nodes found".to_string(),
            });
        };
        let rclient = match server_type {
            ServerType::Cluster => {
                let addrs: Vec<String> = nodes.iter().map(|n| n.server.get_connection_url()).collect();
                // Bake the (per-server, else global) timeouts into the client
                // here — the cluster connection getters use the client's
                // configured timeouts rather than a per-call override.
                let mut builder = cluster::ClusterClientBuilder::new(addrs)
                    .connection_timeout(resolve_connection_timeout(&first_node.server))
                    .response_timeout(resolve_response_timeout(&first_node.server));
                // Valkey 9+ supports multiple databases in cluster mode;
                // clients are cached per `(server, db)`, so bake the db into
                // the cluster client (the driver issues SELECT on connect and
                // re-applies it after reconnects). Skipped for db 0 — the
                // default — so stock Redis clusters (db0-only) never see a
                // SELECT in the handshake.
                if db != 0 {
                    builder = builder.database_id(db as i64);
                }
                if let Some(certificates) = first_node.server.tls_certificates()? {
                    builder = builder.certs(certificates);
                }
                if first_node.server.insecure.unwrap_or(false) {
                    builder = builder.danger_accept_invalid_hostnames(true);
                }
                // Reads go to a replica of the slot's shard when asked;
                // scans are unaffected (they fan out to the masters explicitly).
                if first_node.server.cluster_read_replicas.unwrap_or(false) {
                    builder = builder.read_routing_strategy(redis::cluster_read_routing::RandomReplicaStrategy);
                }
                if first_node.server.uses_resp3() {
                    builder = builder.use_protocol(redis::ProtocolVersion::RESP3);
                }
                if first_node.server.is_ssh_tunnel() {
                    builder = builder.username(server_id);

                    RClient::SshCluster(builder.build()?)
                } else {
                    RClient::Cluster(builder.build()?)
                }
            }
            _ => RClient::Single(Box::new(first_node.server.clone())),
        };
        let master_nodes: Vec<RedisNode> = nodes
            .iter()
            .filter(|node| {
                joins_fan_out(
                    &node.role,
                    node.health,
                    node.server.port,
                    server_type == ServerType::Cluster,
                )
            })
            .cloned()
            .collect();
        let master_nodes_description: Vec<String> = master_nodes.iter().map(|node| node.host_port()).collect();
        info!(master_nodes = ?master_nodes_description, "server master nodes");
        let connection = get_async_connection(&rclient, db, false).await?;
        Ok(Reached {
            connection,
            server_type,
            nodes,
            master_nodes,
            sentinel_master_names,
            rclient,
        })
    }

    /// Reach the server the browser way: there is nothing to dial, so the
    /// connection is a bridge request and the questions that follow are the
    /// commands `get_client_without_cache` was going to ask anyway.
    #[cfg(target_family = "wasm")]
    async fn reach(&self, server_id: &str, config: &RedisServer, db: usize) -> Result<Reached> {
        let carrier = resp_carrier().ok_or_else(|| Error::Invalid {
            message: "no bridge transport is installed".to_string(),
        })?;
        self.reach_via_bridge(carrier, server_id, config, db).await
    }

    async fn reach_via_bridge(
        &self,
        carrier: Arc<dyn RespCarrier>,
        server_id: &str,
        config: &RedisServer,
        db: usize,
    ) -> Result<Reached> {
        let bridge_conn = BridgeConn::new(carrier, server_id, db);
        let mut connection = RedisAsyncConn::Bridge(bridge_conn.clone());
        // What kind of server the bridge reached is still answered by
        // commands, so this is the desktop's own detection, unchanged.
        let mut server_type = match config.server_type {
            Some(pinned) if pinned != SERVER_TYPE_AUTO => pinned.into(),
            _ => detect_server_type_over(&mut connection).await.unwrap_or_else(|e| {
                info!("server type detection unsupported, using standalone mode: {e:?}");
                ServerType::Standalone
            }),
        };
        let mut sentinel_master_names = Vec::new();
        let (mut nodes, mut master_nodes) = if server_type == ServerType::Cluster {
            bridge_cluster_nodes(&connection, config).await
        } else if server_type == ServerType::Sentinel {
            if let Some((all_nodes, masters, names)) = bridge_sentinel_nodes(server_id, config).await {
                sentinel_master_names = names;
                (all_nodes, masters)
            } else {
                let masters = bridge_master_nodes(&connection).await;
                (masters.clone(), masters)
            }
        } else {
            let masters = bridge_master_nodes(&connection).await;
            let looks_like_auto_sentinel = matches!(config.server_type, None | Some(SERVER_TYPE_AUTO))
                && (config.master_name.as_deref().is_some_and(|n| !n.is_empty())
                    || config.has_sentinel_credentials()
                    || masters
                        .first()
                        .is_some_and(|m| m.host_port() != format_host_port(&config.host, config.port)));
            if looks_like_auto_sentinel
                && let Some((all_nodes, snt_masters, names)) = bridge_sentinel_nodes(server_id, config).await
            {
                server_type = ServerType::Sentinel;
                sentinel_master_names = names;
                (all_nodes, snt_masters)
            } else {
                (masters.clone(), masters)
            }
        };
        if master_nodes.is_empty() {
            // The fan-out did not answer; keep the entry itself so the client
            // still has a node to count, even if it cannot aim a scan.
            let fallback = RedisNode {
                server: config.clone(),
                ..Default::default()
            };
            if nodes.is_empty() {
                nodes.push(fallback.clone());
            }
            master_nodes.push(fallback);
        }
        Ok(Reached {
            connection,
            server_type,
            nodes,
            master_nodes,
            sentinel_master_names,
            #[cfg(not(target_family = "wasm"))]
            rclient: RClient::Bridge(bridge_conn),
        })
    }

    /// Retrieves or creates a RedisClient for the given configuration name.
    pub async fn get_client(&self, server_id: &str, db: usize) -> Result<RedisClient> {
        let config = get_server(server_id)?;
        let key = config.get_hash(db);
        if let Some(client) = self.clients.get(&key) {
            debug!(server_id, db, "get client from cache");
            return Ok(client.clone());
        }
        let client = self.get_client_without_cache(server_id, db).await?;
        // Cache the client
        self.clients.insert(key, client.clone());
        Ok(client)
    }
    /// Shorthand to get an async connection directly.
    pub async fn get_connection(&self, server_id: &str, db: usize) -> Result<RedisAsyncConn> {
        let client = self.get_client(server_id, db).await?;
        Ok(client.connection.clone())
    }

    /// A fresh connection that shares nothing with the pooled client, for an
    /// owner that sends *connection-scoped* commands. The terminal is the
    /// case: `SELECT`, `AUTH`, `CLIENT SETNAME`, `CLIENT TRACKING` and
    /// `MULTI` typed there change the state of whichever connection carries
    /// them — and on the pooled one that state is shared with the key tree,
    /// so a `SELECT 3` silently moved every later `SCAN` to db 3.
    ///
    /// Topology (cluster / SSH cluster) comes from the cached client, so no
    /// discovery re-runs. The connection itself is never cached, never
    /// heartbeat-checked and never healed: the caller owns it, drops it to
    /// close it, and reopens after a link error.
    pub async fn open_dedicated_connection(&self, server_id: &str, db: usize) -> Result<RedisAsyncConn> {
        let client = self.get_client(server_id, db).await?;
        client.open_dedicated_connection().await
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ServerIdentity, WriteVerdict, classify_denial, cluster_enabled, configured_count, probe_key, role_is_sentinel,
    };
    use redis::Value;
    use semver::Version;
    use zedis_core::features::ServerFlavor;

    /// A compatible server has two versions, and each has its use: the Redis
    /// it claims is what the floors are asked, its own is what it is called.
    /// Valkey's own is both, because the floors have a column for it.
    #[test]
    fn a_server_is_identified_by_its_own_version_and_gated_by_the_one_it_claims() {
        let dragonfly = ServerIdentity::from_info(
            "# Server\r\nredis_version:7.4.0\r\ndragonfly_version:df-v2.0.2\r\nredis_mode:standalone\r\n",
        );
        assert_eq!(dragonfly.flavor, ServerFlavor::Dragonfly);
        assert_eq!(dragonfly.flavor_version, "2.0.2");
        assert_eq!(dragonfly.version, Some(Version::new(7, 4, 0)), "the floors' question");
        assert!(!dragonfly.is_valkey);

        let valkey = ServerIdentity::from_info("redis_version:7.2.4\r\nserver_name:valkey\r\nvalkey_version:9.0.3\r\n");
        assert_eq!(valkey.flavor, ServerFlavor::Valkey);
        assert_eq!(valkey.flavor_version, "9.0.3");
        assert_eq!(valkey.version, Some(Version::new(9, 0, 3)));
        assert!(valkey.is_valkey);

        let redis = ServerIdentity::from_info("# Server\r\nredis_version:8.6.1\r\n");
        assert_eq!(redis.flavor, ServerFlavor::Redis);
        assert_eq!(redis.flavor_version, "", "it has no second version");
        assert_eq!(redis.version, Some(Version::new(8, 6, 1)));

        // Not an INFO text at all: nothing is known, and nothing is guessed.
        assert_eq!(ServerIdentity::from_info("nope"), ServerIdentity::default());
    }

    /// Only the first element of `ROLE` is read. Redis's master answers
    /// three elements and Dragonfly's two; a parse that held both to Redis's
    /// shape refused the connect to the second (`Role primary response too
    /// short, expected 3 elements`).
    #[test]
    fn a_role_reply_is_a_sentinel_only_when_it_says_so() {
        let name = |role: &str| Value::BulkString(role.as_bytes().to_vec());
        let redis_master = Value::Array(vec![name("master"), Value::Int(3129659), Value::Array(vec![])]);
        let dragonfly_master = Value::Array(vec![name("master"), Value::Array(vec![])]);
        let replica = Value::Array(vec![
            name("slave"),
            name("127.0.0.1"),
            Value::Int(6379),
            name("connected"),
            Value::Int(3129659),
        ]);
        let sentinel = Value::Array(vec![name("sentinel"), Value::Array(vec![name("mymaster")])]);
        assert!(role_is_sentinel(&sentinel));
        assert!(role_is_sentinel(&Value::Array(vec![Value::SimpleString(
            "sentinel".into()
        )])));
        for other in [
            redis_master,
            dragonfly_master,
            replica,
            Value::Array(vec![]),
            Value::Nil,
        ] {
            assert!(!role_is_sentinel(&other), "{other:?}");
        }
    }

    fn text(info: &str) -> Value {
        Value::BulkString(info.as_bytes().to_vec())
    }

    #[test]
    fn a_config_count_is_read_from_the_value_and_an_unknown_name_is_none() {
        let reply = |v: &str| vec!["cluster-databases".to_string(), v.to_string()];
        assert_eq!(configured_count(&reply("16")), Some(16));
        assert_eq!(configured_count(&reply("1")), Some(1));
        // Zero is no count, and the empty list Redis answers for a name it
        // does not know is what sends a cluster on to `databases`.
        assert_eq!(configured_count(&reply("0")), None);
        assert_eq!(configured_count(&reply("many")), None);
        assert_eq!(configured_count(&[]), None);
    }

    #[test]
    fn cluster_mode_is_read_from_a_single_reply_and_from_a_per_node_map() {
        // A single connection to the seed: what the desktop's detection sees.
        assert!(cluster_enabled(text("# Cluster\r\ncluster_enabled:1\r\n")).expect("text"));
        assert!(!cluster_enabled(text("# Cluster\r\ncluster_enabled:0\r\n")).expect("text"));
        assert!(!cluster_enabled(text("# Cluster\r\n")).expect("absent means no"));

        // redis-rs's cluster-routed connection: what the bridge hands the
        // browser for an entry it knows to be a cluster. Read as text only,
        // this was an error, the browser fell back to "standalone", and the
        // selection then failed on the same map from `INFO server`.
        let per_node = Value::Map(vec![
            (text("10.51.168.20:31545"), text("# Cluster\r\ncluster_enabled:1\r\n")),
            (text("10.51.135.55:30505"), text("# Cluster\r\ncluster_enabled:1\r\n")),
        ]);
        assert!(cluster_enabled(per_node).expect("map"));
        // No node answered: an error, which the caller logs — not a quiet
        // "not a cluster".
        assert!(cluster_enabled(Value::Map(Vec::new())).is_err());
    }

    #[test]
    fn denial_texts_of_every_supported_server_are_classified() {
        // Redis 7.0+ / Valkey — DRYRUN reply and the real NOPERM.
        assert_eq!(
            classify_denial("User ro has no permissions to run the 'set' command"),
            WriteVerdict::CommandDenied
        );
        assert_eq!(
            classify_denial("NOPERM User ro has no permissions to run the 'set' command"),
            WriteVerdict::CommandDenied
        );
        assert_eq!(
            classify_denial("User scoped has no permissions to access the 'zedis:acl-probe:x' key"),
            WriteVerdict::KeyDenied
        );
        assert_eq!(
            classify_denial("NOPERM No permissions to access a key"),
            WriteVerdict::KeyDenied
        );
        // Redis 6.x wording.
        assert_eq!(
            classify_denial("NOPERM this user has no permissions to run the 'set' command or its subcommand"),
            WriteVerdict::CommandDenied
        );
        assert_eq!(
            classify_denial("NOPERM this user has no permissions to access one of the keys used as arguments"),
            WriteVerdict::KeyDenied
        );
        // Anything else that was still "not OK" stays on the safe side.
        assert_eq!(classify_denial("NOPERM"), WriteVerdict::CommandDenied);
    }

    #[test]
    fn probe_keys_never_repeat() {
        let a = probe_key();
        let b = probe_key();
        assert!(a.starts_with("zedis:acl-probe:"));
        assert_ne!(
            a, b,
            "a repeated probe key could meet a key the previous probe left behind"
        );
    }

    /// An endpoint that refuses the connection is reported as the error it
    /// is and never re-dialled as a "standalone" (ADR 5): the heartbeat used
    /// to pay two handshakes per tick for that against a dead server.
    #[test]
    fn unreachable_seed_is_an_error_not_a_standalone() {
        use crate::config::{RedisServer, save_servers};
        use crate::error::ConnectionErrorKind;
        use crate::get_connection_manager;
        use std::net::TcpListener;
        use zedis_core::fs::override_config_dir;

        override_config_dir(std::env::temp_dir().join(format!("zedis-test-config-{}", std::process::id())));
        // Bind an ephemeral port and release it: nothing listens there now.
        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .expect("ephemeral port")
            .port();
        let id = "unreachable-seed";
        let server = RedisServer {
            id: id.to_string(),
            name: id.to_string(),
            host: "127.0.0.1".to_string(),
            port,
            ..Default::default()
        };
        let err = smol::block_on(async {
            save_servers(vec![server]).await.expect("save servers");
            get_connection_manager()
                .get_client(id, 0)
                .await
                .err()
                .expect("a refused connection must not become a standalone client")
        });
        assert_eq!(err.connection_kind(), ConnectionErrorKind::Network, "{err}");
    }
}
