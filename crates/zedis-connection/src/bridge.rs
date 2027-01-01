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

//! Talking to Redis through a narrow [`RespCarrier`] seam instead of a socket.
//!
//! A browser cannot open a TCP connection, so the web build sends packed
//! commands to `zedis-bridge` and gets packed replies back (ADR 9). What
//! makes that cheap is where it plugs in: [`BridgeConn`] implements
//! `redis::aio::ConnectionLike`, so it becomes one more variant of
//! [`RedisAsyncConn`](crate::RedisAsyncConn) and every existing call site
//! keeps working untouched.

#[cfg(target_family = "wasm")]
use crate::conn::RedisAsyncConn;
// The blocking `ConnectionLike` — the one `Pipeline::query` takes — named
// apart from `aio`'s, which the host build imports below.
use redis::ConnectionLike as BlockingConnectionLike;
use redis::{Cmd, ErrorKind, FromRedisValue, Pipeline, RedisError, RedisResult, Value};
// `aio` is what carries `ConnectionLike` and `Cmd::query_async`, and it cannot
// be built for `wasm32-unknown-unknown` — it insists on a socket runtime. The
// browser gets the same call sites from the traits at the bottom of this file
// instead (ADR 9).
#[cfg(not(target_family = "wasm"))]
use redis::{RedisFuture, aio::ConnectionLike};
use std::sync::Arc;

use crate::command::{command_group, is_known_command};

mod accounts;
mod batch;
mod carrier;
mod control;
mod page_data;
mod sentinel;
mod storage;
#[cfg(not(target_family = "wasm"))]
pub mod test_carrier;
mod watch;
pub mod wire;

use batch::batch_ranges;

pub use accounts::{
    BridgeAccount, BridgeAccountChange, BridgeAccountError, BridgeAccountErrorKind, BridgeAccountResult,
    BridgeAccounts, BridgeAuditPage, BridgeAuditQuery, BridgeClient, BridgeClients, BridgeDisposition, BridgeInvite,
    BridgeInviteKind, BridgeMfaSetup, BridgeNewInvite, BridgeOrphans, BridgeOwnAccount, BridgeOwned, BridgeOwnedItem,
    BridgeRole, BridgeSignup, BridgeToken, bridge_accounts, set_bridge_accounts,
};
pub use carrier::{
    BRIDGE_MAX_REQUEST_BYTES, BRIDGE_MAX_VALUE_BYTES, BridgeError, BridgeErrorKind, BridgeReply, BridgeRequest,
    PipelineSpec, RespCarrier, resp_carrier, set_resp_carrier,
};
pub use control::{
    BridgeControl, bridge_control, diagnose_on_bridge, kill_on_bridge, set_bridge_control, set_bridge_transport,
    sign_out_of_bridge, signed_in_to_bridge,
};
pub use page_data::{
    BridgeKeyNote, BridgePageData, BridgePageRow, BridgePageSeed, BridgeScript, bridge_page_data, set_bridge_page_data,
};
pub use sentinel::{BridgeSentinel, bridge_sentinel, set_bridge_sentinel};
pub use storage::{
    BridgeServerStore, BridgeStorage, BridgeTrashEntry, bridge_server_store, bridge_storage, set_bridge_server_store,
    set_bridge_storage,
};
pub use watch::{BridgeWatch, WatchBatch, WatchItem, WatchKind, WatchOpened, bridge_watch, set_bridge_watch};

/// How many commands of one request get a [`describe_packed_command`] label.
/// A key-tree round packs two thousand; the labels are for a person reading
/// the request, and the first few tell them what it is.
pub const DESCRIBED_COMMANDS: usize = 32;

/// The `commands.json` groups whose commands take a key first.
const KEY_FIRST_GROUPS: [&str; 11] = [
    "string",
    "hash",
    "list",
    "set",
    "sorted_set",
    "stream",
    "geo",
    "bitmap",
    "hyperloglog",
    "array",
    "generic",
];

/// Module families the table does not carry, whose first argument is a key
/// (or an index name, `FT.*`) — never a credential.
const KEY_FIRST_PREFIXES: [&str; 8] = ["JSON.", "TS.", "BF.", "CF.", "CMS.", "TOPK.", "TDIGEST.", "FT."];

/// Commands outside those groups that take a key first: the vector sets, which
/// the table does not carry either, and `MEMORY USAGE`, which it files under
/// `server`.
const KEY_FIRST_COMMANDS: [&str; 14] = [
    "MEMORY USAGE",
    "VADD",
    "VCARD",
    "VDIM",
    "VEMB",
    "VGETATTR",
    "VINFO",
    "VISMEMBER",
    "VLINKS",
    "VRANDMEMBER",
    "VRANGE",
    "VREM",
    "VSETATTR",
    "VSIM",
];

/// Characters of a key a label keeps.
const LABEL_KEY_CHARS: usize = 64;

/// Replies a pipeline already received, played back to redis-rs's own
/// blocking `Pipeline::query`, so the request is finished by the same code
/// as on the host: a transaction's `EXEC` array unwrapped, what `.ignore()`
/// marked dropped, an error reply surfaced.
struct Replayed(Option<Vec<Value>>);

impl BlockingConnectionLike for Replayed {
    fn req_packed_command(&mut self, _cmd: &[u8]) -> RedisResult<Value> {
        Err(RedisError::from((
            ErrorKind::Client,
            "redis bridge",
            "a replayed pipeline answers pipelines only".to_string(),
        )))
    }

    fn req_packed_commands(&mut self, _cmd: &[u8], _offset: usize, _count: usize) -> RedisResult<Vec<Value>> {
        self.0.take().ok_or_else(|| {
            RedisError::from((
                ErrorKind::Client,
                "redis bridge",
                "a replayed pipeline answers once".to_string(),
            ))
        })
    }

    fn get_db(&self) -> i64 {
        0
    }

    fn check_connection(&mut self) -> bool {
        true
    }

    fn is_open(&self) -> bool {
        true
    }
}

/// Readable labels for a request's packed commands — one per command up to
/// [`DESCRIBED_COMMANDS`], then one `… +N more`.
pub fn describe_commands(commands: &[Vec<u8>]) -> Vec<String> {
    let mut labels: Vec<String> = commands
        .iter()
        .take(DESCRIBED_COMMANDS)
        .map(|packed| describe_packed_command(packed))
        .collect();
    if commands.len() > DESCRIBED_COMMANDS {
        labels.push(format!("… +{} more", commands.len() - DESCRIBED_COMMANDS));
    }
    labels
}

/// A packed command as a person reads it: its name — with the subcommand,
/// `ACL LIST` — the key when it has one, and how many arguments follow:
/// `HSET user:1 (+4 args)`.
pub fn describe_packed_command(packed: &[u8]) -> String {
    let Some(args) = unpack_command(packed) else {
        return "(unreadable command)".to_string();
    };
    let Some((first, mut rest)) = args.split_first() else {
        return "(empty command)".to_string();
    };
    let mut name = String::from_utf8_lossy(first).to_ascii_uppercase();
    if let Some((sub, after)) = rest.split_first() {
        let full = format!("{name} {}", String::from_utf8_lossy(sub).to_ascii_uppercase());
        if is_known_command(&full) {
            name = full;
            rest = after;
        }
    }
    let takes_key = KEY_FIRST_COMMANDS.contains(&name.as_str())
        || match command_group(&name) {
            Some(group) => KEY_FIRST_GROUPS.contains(&group),
            None => KEY_FIRST_PREFIXES.iter().any(|prefix| name.starts_with(prefix)),
        };
    let key = rest.first().filter(|_| takes_key);
    let mut label = name;
    if let Some(key) = key {
        label.push(' ');
        label.push_str(&label_key(key));
    }
    match rest.len() - usize::from(key.is_some()) {
        0 => {}
        1 => label.push_str(" (+1 arg)"),
        n => label.push_str(&format!(" (+{n} args)")),
    }
    label
}

fn label_key(key: &[u8]) -> String {
    let text = String::from_utf8_lossy(key);
    let mut shown: String = text.chars().take(LABEL_KEY_CHARS).collect();
    let cut = text.chars().count() > LABEL_KEY_CHARS;
    let plain = std::str::from_utf8(key).is_ok()
        && !shown.is_empty()
        && !shown
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '"' || c == '\\');
    if !plain {
        shown = format!("{shown:?}");
    }
    if cut {
        shown.push('…');
    }
    shown
}

/// The arguments of a command as `Cmd::get_packed_command` packs it: a RESP
/// array of bulk strings. `None` for anything else.
pub(crate) fn unpack_command(packed: &[u8]) -> Option<Vec<&[u8]>> {
    fn line(bytes: &[u8], at: usize) -> Option<(&[u8], usize)> {
        let end = at + bytes.get(at..)?.windows(2).position(|w| w == b"\r\n")?;
        Some((&bytes[at..end], end + 2))
    }
    let (header, mut at) = line(packed, 0)?;
    let count: usize = std::str::from_utf8(header.strip_prefix(b"*")?).ok()?.parse().ok()?;
    let mut args = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let (len, next) = line(packed, at)?;
        let len: usize = std::str::from_utf8(len.strip_prefix(b"$")?).ok()?.parse().ok()?;
        let arg = packed.get(next..next.checked_add(len)?)?;
        args.push(arg);
        at = next + len + 2;
    }
    Some(args)
}

/// A Redis connection whose carrier is [`RespCarrier`].
#[derive(Clone)]
pub struct BridgeConn {
    carrier: Arc<dyn RespCarrier>,
    server_id: String,
    db: usize,
    session: Option<String>,
    /// When set, aim every command at this cluster node (`host:port`).
    node: Option<String>,
    /// Sent with every request: the answer to the question the bridge's
    /// policy would otherwise ask of a destructive command (`ServerDb::confirmed`).
    confirm: Option<String>,
}

impl std::fmt::Debug for BridgeConn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BridgeConn")
            .field("server_id", &self.server_id)
            .field("db", &self.db)
            .field("session", &self.session.is_some())
            .field("node", &self.node)
            .finish()
    }
}

impl BridgeConn {
    /// A pooled connection: the bridge picks whichever backend connection is
    /// free, which is right for everything that carries no session state.
    pub fn new(carrier: Arc<dyn RespCarrier>, server_id: impl Into<String>, db: usize) -> Self {
        Self {
            carrier,
            server_id: server_id.into(),
            db,
            session: None,
            node: None,
            confirm: None,
        }
    }

    /// Aim every command sent on this connection at one cluster node (`host:port`).
    pub fn with_node(mut self, node: impl Into<String>) -> Self {
        self.node = Some(node.into());
        self
    }

    /// Carry `token` as the confirmation on every request from here on.
    pub fn with_confirmation(mut self, token: Option<String>) -> Self {
        self.confirm = token;
        self
    }

    /// Pin every command to one backend connection. `session` is the token
    /// the bridge handed out; the caller is responsible for releasing it.
    pub fn with_session(mut self, session: impl Into<String>) -> Self {
        self.session = Some(session.into());
        self
    }

    pub fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    /// The carrier behind this connection, for opening a second one without
    /// threading it through the caller.
    pub fn carrier(&self) -> Arc<dyn RespCarrier> {
        Arc::clone(&self.carrier)
    }

    fn request(&self, commands: Vec<Vec<u8>>, pipeline: Option<PipelineSpec>) -> BridgeRequest {
        BridgeRequest {
            server_id: self.server_id.clone(),
            db: self.db,
            session: self.session.clone(),
            commands,
            pipeline,
            node: self.node.clone(),
            fanout_masters: false,
            fanout_nodes: Vec::new(),
            confirm: self.confirm.clone(),
        }
    }

    /// Run `commands` on every master of this server, through the bridge.
    pub async fn fanout_masters(&self, commands: Vec<Vec<u8>>) -> Result<(Vec<String>, Vec<Value>), BridgeError> {
        self.fanout(commands, Vec::new()).await
    }

    /// Fan out to named nodes only: `commands[i]` goes to `nodes[i]`.
    pub async fn fanout_nodes(
        &self,
        commands: Vec<Vec<u8>>,
        nodes: Vec<String>,
    ) -> Result<(Vec<String>, Vec<Value>), BridgeError> {
        if commands.len() == nodes.len() && commands.len() > 1 {
            let ranges = batch_ranges(&commands, |i| nodes[i].len());
            if ranges.len() > 1 {
                let mut all_nodes = Vec::with_capacity(commands.len());
                let mut all_values = Vec::with_capacity(commands.len());
                for range in ranges {
                    let (chunk_nodes, chunk_values) = self
                        .fanout(commands[range.clone()].to_vec(), nodes[range].to_vec())
                        .await?;
                    all_nodes.extend(chunk_nodes);
                    all_values.extend(chunk_values);
                }
                return Ok((all_nodes, all_values));
            }
        }
        self.fanout(commands, nodes).await
    }

    async fn fanout(
        &self,
        commands: Vec<Vec<u8>>,
        nodes: Vec<String>,
    ) -> Result<(Vec<String>, Vec<Value>), BridgeError> {
        let mut request = self.request(commands, None);
        request.node = None;
        request.fanout_masters = true;
        request.fanout_nodes = nodes;
        let reply = self.carrier.send(request).await?;
        let values = reply
            .frames
            .iter()
            .enumerate()
            .map(|(index, frame)| {
                redis::parse_redis_value(frame)
                    .map_err(|e| BridgeError::transport(format!("fan-out reply {index} is not RESP: {e}")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok((reply.nodes, values))
    }
}

/// Turn one reply frame into a value, or say which frame was unreadable.
fn parse_frame(index: usize, frame: &[u8]) -> Result<Value, RedisError> {
    redis::parse_redis_value(frame).map_err(|e| {
        RedisError::from((
            ErrorKind::Parse,
            "redis bridge",
            format!("reply {index} from the bridge is not RESP: {e}"),
        ))
    })
}

impl BridgeConn {
    /// One command, one reply. The shared body behind `ConnectionLike` on the
    /// host and [`BridgeQuery`] in the browser.
    pub async fn send_command(&self, cmd: &Cmd) -> Result<Value, RedisError> {
        let request = self.request(vec![cmd.get_packed_command()], None);
        let reply = self.carrier.send(request).await.map_err(RedisError::from)?;
        let frame = reply.frames.first().ok_or_else(|| {
            RedisError::from((
                ErrorKind::Parse,
                "redis bridge",
                "the bridge returned no reply".to_string(),
            ))
        })?;
        parse_frame(0, frame)
    }

    /// One command's reply as `T`, the way redis-rs's `Cmd::query_async`
    /// hands it over: an error reply is an `Err` carrying the server's kind.
    pub async fn query_command<T: FromRedisValue>(&self, cmd: &Cmd) -> Result<T, RedisError> {
        let value = self.send_command(cmd).await?;
        T::from_redis_value(value.extract_error()?).map_err(RedisError::from)
    }

    /// A pipeline's `count` replies, after `offset` are discarded.
    pub async fn send_pipeline(
        &self,
        pipeline: &Pipeline,
        offset: usize,
        count: usize,
    ) -> Result<Vec<Value>, RedisError> {
        let commands: Vec<Vec<u8>> = pipeline.cmd_iter().map(|c| c.get_packed_command()).collect();
        let atomic = pipeline.is_transaction();
        if !atomic && offset == 0 && count == commands.len() && commands.len() > 1 {
            let pinned_node_len = self.node.as_ref().map_or(0, String::len);
            let ranges = batch_ranges(&commands, |_| pinned_node_len);
            if ranges.len() > 1 {
                let mut all_values = Vec::with_capacity(count);
                for range in ranges {
                    let chunk_len = range.len();
                    let request = self.request(
                        commands[range].to_vec(),
                        Some(PipelineSpec {
                            offset: 0,
                            count: chunk_len,
                            atomic: false,
                        }),
                    );
                    let reply = self.carrier.send(request).await.map_err(RedisError::from)?;
                    if reply.frames.len() != chunk_len {
                        return Err(RedisError::from((
                            ErrorKind::Parse,
                            "redis bridge",
                            format!(
                                "expected {chunk_len} replies from the bridge, got {}",
                                reply.frames.len()
                            ),
                        )));
                    }
                    let base = all_values.len();
                    for (idx, frame) in reply.frames.iter().enumerate() {
                        all_values.push(parse_frame(base + idx, frame)?);
                    }
                }
                return Ok(all_values);
            }
        }
        let request = self.request(commands, Some(PipelineSpec { offset, count, atomic }));
        let reply = self.carrier.send(request).await.map_err(RedisError::from)?;
        let frames = reply.frames;
        if frames.len() != count {
            return Err(RedisError::from((
                ErrorKind::Parse,
                "redis bridge",
                format!("expected {count} replies from the bridge, got {}", frames.len()),
            )));
        }
        frames
            .iter()
            .enumerate()
            .map(|(index, frame)| parse_frame(index, frame))
            .collect()
    }

    /// Run `pipeline` and finish it the way redis-rs's `Pipeline::query_async`
    /// does on the host.
    pub async fn query_pipeline<T: FromRedisValue>(&self, pipeline: &Pipeline) -> Result<T, RedisError> {
        if pipeline.is_empty() {
            return T::from_redis_value(Value::Array(Vec::new())).map_err(RedisError::from);
        }
        let spec = PipelineSpec::for_pipeline(pipeline.len(), pipeline.is_transaction());
        let replies = self.send_pipeline(pipeline, spec.offset, spec.count).await?;
        pipeline.query(&mut Replayed(Some(replies)))
    }
}

/// On the host the enum variant is reached through redis-rs's own trait, so
/// every `cmd(...).query_async(&mut conn)` in the workspace keeps working.
#[cfg(not(target_family = "wasm"))]
impl ConnectionLike for BridgeConn {
    fn req_packed_command<'a>(&'a mut self, cmd: &'a Cmd) -> RedisFuture<'a, Value> {
        Box::pin(self.send_command(cmd))
    }

    fn req_packed_commands<'a>(
        &'a mut self,
        pipeline: &'a Pipeline,
        offset: usize,
        count: usize,
    ) -> RedisFuture<'a, Vec<Value>> {
        Box::pin(self.send_pipeline(pipeline, offset, count))
    }

    fn get_db(&self) -> i64 {
        self.db as i64
    }
}

/// What `aio` would have put on `Cmd`, for the browser where it cannot.
#[cfg(target_family = "wasm")]
pub trait BridgeQuery {
    fn query_async<T: FromRedisValue>(&self, conn: &mut RedisAsyncConn) -> impl Future<Output = Result<T, RedisError>>;
    fn exec_async(&self, conn: &mut RedisAsyncConn) -> impl Future<Output = Result<(), RedisError>>;
}

#[cfg(target_family = "wasm")]
impl BridgeQuery for Cmd {
    async fn query_async<T: FromRedisValue>(&self, conn: &mut RedisAsyncConn) -> Result<T, RedisError> {
        let RedisAsyncConn::Bridge(conn) = conn;
        conn.query_command(self).await
    }

    async fn exec_async(&self, conn: &mut RedisAsyncConn) -> Result<(), RedisError> {
        let RedisAsyncConn::Bridge(conn) = conn;
        conn.query_command::<()>(self).await
    }
}

/// The same for a pipeline.
#[cfg(target_family = "wasm")]
pub trait BridgePipeline {
    fn query_async<T: FromRedisValue>(&self, conn: &mut RedisAsyncConn) -> impl Future<Output = Result<T, RedisError>>;
    fn exec_async(&self, conn: &mut RedisAsyncConn) -> impl Future<Output = Result<(), RedisError>>;
}

#[cfg(target_family = "wasm")]
impl BridgePipeline for Pipeline {
    async fn query_async<T: FromRedisValue>(&self, conn: &mut RedisAsyncConn) -> Result<T, RedisError> {
        let RedisAsyncConn::Bridge(conn) = conn;
        conn.query_pipeline(self).await
    }

    async fn exec_async(&self, conn: &mut RedisAsyncConn) -> Result<(), RedisError> {
        let RedisAsyncConn::Bridge(conn) = conn;
        conn.query_pipeline::<()>(self).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::future::BoxFuture;
    use std::sync::Mutex;

    #[test]
    fn the_desktop_has_no_accounts_to_manage() {
        assert!(!signed_in_to_bridge());
        assert!(bridge_accounts().is_none());
        assert!(bridge_page_data().is_none());
    }

    #[test]
    fn a_role_is_spelled_as_the_bridge_spells_it() {
        for role in BridgeRole::ALL {
            assert_eq!(BridgeRole::from_name(role.as_str()), Some(role));
        }
        assert_eq!(BridgeRole::ReadOnly.as_str(), "read_only");
        assert_eq!(BridgeRole::from_name("owner"), None);
    }

    fn packed(args: &[&[u8]]) -> Vec<u8> {
        let mut command = redis::cmd(std::str::from_utf8(args[0]).expect("name"));
        for arg in &args[1..] {
            command.arg(*arg);
        }
        command.get_packed_command()
    }

    fn label(args: &[&str]) -> String {
        crate::init_commands_json(include_bytes!("../../../assets/commands.json").to_vec());
        let args: Vec<&[u8]> = args.iter().map(|a| a.as_bytes()).collect();
        describe_packed_command(&packed(&args))
    }

    #[test]
    fn a_label_names_the_command_its_key_and_how_many_arguments_follow() {
        assert_eq!(label(&["get", "user:42"]), "GET user:42");
        assert_eq!(
            label(&["HSET", "user:1", "name", "alice", "age", "30"]),
            "HSET user:1 (+4 args)"
        );
        assert_eq!(label(&["ACL", "LIST"]), "ACL LIST");
        assert_eq!(label(&["OBJECT", "ENCODING", "user:1"]), "OBJECT ENCODING user:1");
        assert_eq!(
            label(&["MEMORY", "USAGE", "user:1", "SAMPLES", "0"]),
            "MEMORY USAGE user:1 (+2 args)"
        );
        assert_eq!(label(&["JSON.GET", "doc", "$.a"]), "JSON.GET doc (+1 arg)");
        assert_eq!(label(&["VSIM", "vs", "ELE", "a"]), "VSIM vs (+2 args)");
        assert_eq!(label(&["PING"]), "PING");
    }

    #[test]
    fn a_label_never_shows_an_argument_that_may_be_a_credential() {
        for (args, expected) in [
            (vec!["AUTH", "hunter2"], "AUTH (+1 arg)"),
            (vec!["AUTH", "alice", "hunter2"], "AUTH (+2 args)"),
            (vec!["CONFIG", "SET", "requirepass", "hunter2"], "CONFIG SET (+2 args)"),
            (
                vec!["ACL", "SETUSER", "alice", "on", ">hunter2"],
                "ACL SETUSER (+3 args)",
            ),
            (vec!["HELLO", "3", "AUTH", "alice", "hunter2"], "HELLO (+4 args)"),
            (vec!["CLIENT", "SETNAME", "hunter2"], "CLIENT SETNAME (+1 arg)"),
            (vec!["EVAL", "return 'hunter2'", "0"], "EVAL (+2 args)"),
            (vec!["VENDOR.LOGIN", "hunter2"], "VENDOR.LOGIN (+1 arg)"),
        ] {
            let shown = label(&args);
            assert_eq!(shown, expected, "{args:?}");
            assert!(!shown.contains("hunter2"), "{shown}");
        }
    }

    #[test]
    fn a_key_that_would_read_ambiguously_is_quoted_and_a_long_one_cut() {
        assert_eq!(label(&["GET", "my key"]), r#"GET "my key""#);
        assert_eq!(label(&["GET", ""]), r#"GET """#);
        let long = "k".repeat(100);
        assert_eq!(label(&["GET", &long]), format!("GET {}…", "k".repeat(LABEL_KEY_CHARS)));
        crate::init_commands_json(include_bytes!("../../../assets/commands.json").to_vec());
        let binary = describe_packed_command(&packed(&[b"GET", b"\xff\x00k"]));
        assert_eq!(binary, "GET \"\u{fffd}\\0k\"");
    }

    #[test]
    fn a_long_batch_is_labelled_up_to_the_cap_and_then_counted() {
        let commands: Vec<Vec<u8>> = (0..DESCRIBED_COMMANDS + 8)
            .map(|i| packed(&[b"TYPE", format!("k{i}").as_bytes()]))
            .collect();
        crate::init_commands_json(include_bytes!("../../../assets/commands.json").to_vec());
        let labels = describe_commands(&commands);
        assert_eq!(labels.len(), DESCRIBED_COMMANDS + 1);
        assert_eq!(labels[0], "TYPE k0");
        assert_eq!(labels[DESCRIBED_COMMANDS], "… +8 more");
        assert_eq!(describe_commands(&commands[..2]), ["TYPE k0", "TYPE k1"]);
    }

    #[test]
    fn a_frame_that_is_not_a_packed_command_is_said_to_be_one() {
        assert_eq!(describe_packed_command(b"+OK\r\n"), "(unreadable command)");
        assert_eq!(
            describe_packed_command(b"*2\r\n$3\r\nGET\r\n$9\r\nshort"),
            "(unreadable command)"
        );
        assert_eq!(describe_packed_command(b"*0\r\n"), "(empty command)");
    }

    /// Records what it was asked to send and replays canned frames.
    struct Recorder {
        seen: Mutex<Vec<BridgeRequest>>,
        reply: Result<BridgeReply, BridgeError>,
    }

    impl RespCarrier for Recorder {
        fn send(&self, request: BridgeRequest) -> BoxFuture<'static, Result<BridgeReply, BridgeError>> {
            self.seen.lock().expect("lock").push(request);
            let reply = self.reply.clone();
            Box::pin(async move { reply })
        }
    }

    #[test]
    fn without_a_bridge_there_is_no_login_to_end() {
        assert!(!signed_in_to_bridge());
        let err = smol::block_on(sign_out_of_bridge()).expect_err("nothing to sign out of");
        assert_eq!(err.kind, BridgeErrorKind::Transport);
    }

    #[test]
    fn a_request_too_large_is_not_a_lost_link() {
        use crate::error::{ConnectionErrorKind, Error};
        let kind = |kind: BridgeErrorKind| Error::from(RedisError::from(BridgeError::new(kind, "x"))).connection_kind();
        assert_eq!(kind(BridgeErrorKind::Transport), ConnectionErrorKind::Network);
        assert_ne!(kind(BridgeErrorKind::TooLarge), ConnectionErrorKind::Network);
    }

    fn frames(frames: Vec<Vec<u8>>) -> Result<BridgeReply, BridgeError> {
        Ok(BridgeReply {
            frames,
            nodes: Vec::new(),
        })
    }

    fn recorder(reply: Result<BridgeReply, BridgeError>) -> Arc<Recorder> {
        Arc::new(Recorder {
            seen: Mutex::new(Vec::new()),
            reply,
        })
    }

    #[test]
    fn a_command_is_sent_packed_and_its_reply_parsed() {
        let rec = recorder(frames(vec![b"+PONG\r\n".to_vec()]));
        let mut conn = BridgeConn::new(rec.clone(), "srv", 2);
        let value = smol::block_on(conn.req_packed_command(&Cmd::new().arg("PING").clone())).expect("reply");
        assert_eq!(value, Value::SimpleString("PONG".to_string()));

        let seen = rec.seen.lock().expect("lock");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].server_id, "srv");
        assert_eq!(seen[0].db, 2);
        assert!(seen[0].pipeline.is_none());
        assert_eq!(seen[0].commands, vec![Cmd::new().arg("PING").get_packed_command()]);
    }

    #[test]
    fn an_error_reply_is_an_error_whatever_type_was_asked_for() {
        let rec = recorder(frames(vec![
            b"-NOSCRIPT No matching script. Please use EVAL.\r\n".to_vec(),
        ]));
        let conn = BridgeConn::new(rec, "srv", 0);
        let evalsha = Cmd::new().arg("EVALSHA").arg("deadbeef").arg(0).clone();
        let as_value = smol::block_on(conn.query_command::<Value>(&evalsha)).expect_err("an error, not a value");
        assert_eq!(as_value.code(), Some("NOSCRIPT"));
        let as_text = smol::block_on(conn.query_command::<String>(&evalsha)).expect_err("an error");
        assert_eq!(
            as_text.code(),
            Some("NOSCRIPT"),
            "the server's kind, not a parse failure"
        );
        let as_unit = smol::block_on(conn.query_command::<()>(&evalsha)).expect_err("a refused write is not done");
        assert_eq!(as_unit.code(), Some("NOSCRIPT"));

        let rec = recorder(frames(vec![
            b"*2\r\n:1\r\n-WRONGTYPE Operation against a key\r\n".to_vec(),
        ]));
        let conn = BridgeConn::new(rec, "srv", 0);
        let nested = smol::block_on(conn.query_command::<Value>(&Cmd::new().arg("X").clone())).expect_err("nested");
        assert_eq!(nested.code(), Some("WRONGTYPE"));

        let rec = recorder(frames(vec![b"$3\r\nabc\r\n".to_vec()]));
        let conn = BridgeConn::new(rec, "srv", 0);
        let ok: String = smol::block_on(conn.query_command(&Cmd::new().arg("GET").arg("k").clone())).expect("value");
        assert_eq!(ok, "abc");
    }

    #[test]
    fn a_session_rides_along_with_every_command() {
        let rec = recorder(frames(vec![b"+OK\r\n".to_vec()]));
        let mut conn = BridgeConn::new(rec.clone(), "srv", 0).with_session("tok");
        assert_eq!(conn.session(), Some("tok"));
        let _ = smol::block_on(conn.req_packed_command(&Cmd::new().arg("MULTI").clone()));
        assert_eq!(rec.seen.lock().expect("lock")[0].session.as_deref(), Some("tok"));
    }

    #[test]
    fn a_pipeline_travels_as_its_commands_plus_its_framing() {
        let rec = recorder(frames(vec![b":1\r\n".to_vec(), b":2\r\n".to_vec()]));
        let mut conn = BridgeConn::new(rec.clone(), "srv", 0);
        let mut pipe = redis::pipe();
        pipe.atomic().cmd("INCR").arg("a").cmd("INCR").arg("b");
        let values = smol::block_on(conn.req_packed_commands(&pipe, 1, 2)).expect("replies");
        assert_eq!(values, vec![Value::Int(1), Value::Int(2)]);

        let seen = rec.seen.lock().expect("lock");
        let spec = seen[0].pipeline.expect("pipeline spec");
        assert_eq!(spec.offset, 1);
        assert_eq!(spec.count, 2);
        assert!(spec.atomic, "an atomic pipeline must say so, or EXEC is lost");
        assert_eq!(seen[0].commands.len(), 2, "MULTI/EXEC are added by the far side");
    }

    #[test]
    fn aiming_at_a_single_node_keeps_the_node_and_preserves_pipeline_framing() {
        let rec = recorder(frames(vec![b"+OK\r\n".to_vec(), b":2\r\n".to_vec()]));
        let conn = BridgeConn::new(rec.clone(), "srv", 0).with_node("10.0.0.2:6379");
        let mut pipe = redis::pipe();
        pipe.cmd("PING").cmd("DBSIZE");
        let (pong, count): (String, i64) = smol::block_on(conn.query_pipeline(&pipe)).expect("node pipeline");
        assert_eq!((pong.as_str(), count), ("OK", 2));

        let seen = rec.seen.lock().expect("lock");
        assert_eq!(seen[0].node.as_deref(), Some("10.0.0.2:6379"));
        assert!(!seen[0].fanout_masters);
        assert!(seen[0].fanout_nodes.is_empty());
        assert_eq!(seen[0].pipeline, Some(PipelineSpec::for_pipeline(2, false)));
    }

    #[test]
    fn a_transaction_is_framed_and_finished_the_way_redis_rs_does_it() {
        let rec = recorder(frames(vec![b"*2\r\n+OK\r\n$1\r\n7\r\n".to_vec()]));
        let conn = BridgeConn::new(rec.clone(), "srv", 0);
        let mut pipe = redis::pipe();
        pipe.atomic().cmd("SET").arg("a").arg(7).ignore().cmd("GET").arg("a");
        let (got,): (String,) = smol::block_on(conn.query_pipeline(&pipe)).expect("transaction");
        assert_eq!(got, "7");

        let seen = rec.seen.lock().expect("lock");
        let spec = seen[0].pipeline.expect("pipeline spec");
        assert_eq!(spec, PipelineSpec::for_pipeline(2, true));
        assert_eq!((spec.offset, spec.count), (3, 1));
    }

    #[test]
    fn a_plain_pipeline_drops_what_was_ignored() {
        let rec = recorder(frames(vec![b"+OK\r\n".to_vec(), b":5\r\n".to_vec()]));
        let conn = BridgeConn::new(rec.clone(), "srv", 0);
        let mut pipe = redis::pipe();
        pipe.cmd("SET").arg("n").arg(4).ignore().cmd("INCR").arg("n");
        let (n,): (i64,) = smol::block_on(conn.query_pipeline(&pipe)).expect("pipeline");
        assert_eq!(n, 5);
        let spec = rec.seen.lock().expect("lock")[0].pipeline.expect("pipeline spec");
        assert_eq!((spec.offset, spec.count, spec.atomic), (0, 2, false));
    }

    #[test]
    fn a_short_pipeline_reply_is_an_error_not_a_silent_truncation() {
        let rec = recorder(frames(vec![b":1\r\n".to_vec()]));
        let mut conn = BridgeConn::new(rec, "srv", 0);
        let mut pipe = redis::pipe();
        pipe.cmd("INCR").arg("a").cmd("INCR").arg("b");
        assert!(smol::block_on(conn.req_packed_commands(&pipe, 0, 2)).is_err());
    }

    #[test]
    fn a_fan_out_asks_the_far_side_and_keeps_the_node_labels() {
        let rec = Arc::new(Recorder {
            seen: Mutex::new(Vec::new()),
            reply: Ok(BridgeReply {
                frames: vec![b"+OK\r\n".to_vec(), b"+OK\r\n".to_vec()],
                nodes: vec!["10.0.0.1:6379".to_string(), "10.0.0.2:6379".to_string()],
            }),
        });
        let conn = BridgeConn::new(rec.clone(), "srv", 0);
        let (nodes, values) =
            smol::block_on(conn.fanout_masters(vec![Cmd::new().arg("BGSAVE").get_packed_command()])).expect("fan-out");
        assert_eq!(nodes, vec!["10.0.0.1:6379", "10.0.0.2:6379"]);
        assert_eq!(values, vec![Value::Okay, Value::Okay]);
        let seen = rec.seen.lock().expect("lock");
        assert!(seen[0].fanout_masters);
        assert!(seen[0].pipeline.is_none());
    }

    #[test]
    fn aiming_at_named_nodes_sends_the_labels_and_nothing_positional() {
        let rec = Arc::new(Recorder {
            seen: Mutex::new(Vec::new()),
            reply: Ok(BridgeReply {
                frames: vec![b":1\r\n".to_vec()],
                nodes: vec!["10.0.0.2:6379".to_string()],
            }),
        });
        let conn = BridgeConn::new(rec.clone(), "srv", 0);
        let (nodes, values) = smol::block_on(conn.fanout_nodes(
            vec![Cmd::new().arg("SCAN").arg(0).get_packed_command()],
            vec!["10.0.0.2:6379".to_string()],
        ))
        .expect("fan-out");
        assert_eq!(nodes, vec!["10.0.0.2:6379"]);
        assert_eq!(values, vec![Value::Int(1)]);

        let seen = rec.seen.lock().expect("lock");
        assert!(seen[0].fanout_masters);
        assert_eq!(seen[0].fanout_nodes, vec!["10.0.0.2:6379"]);
    }

    #[test]
    fn a_plain_fan_out_names_no_nodes() {
        let rec = recorder(frames(vec![b"+OK\r\n".to_vec()]));
        let conn = BridgeConn::new(rec.clone(), "srv", 0);
        let _ = smol::block_on(conn.fanout_masters(vec![Cmd::new().arg("BGSAVE").get_packed_command()]));
        assert!(rec.seen.lock().expect("lock")[0].fanout_nodes.is_empty());
    }

    #[test]
    fn a_confirmed_connection_sends_its_answer_with_every_request() {
        let rec = recorder(frames(vec![b"+OK\r\n".to_vec()]));
        let mut plain = BridgeConn::new(rec.clone(), "srv", 0);
        let _ = smol::block_on(plain.req_packed_command(&Cmd::new().arg("FLUSHDB").clone()));
        let mut confirmed = BridgeConn::new(rec.clone(), "srv", 0).with_confirmation(Some("production".to_string()));
        let _ = smol::block_on(confirmed.req_packed_command(&Cmd::new().arg("FLUSHDB").clone()));
        let _ = smol::block_on(confirmed.fanout_masters(vec![Cmd::new().arg("FLUSHALL").get_packed_command()]));
        let seen = rec.seen.lock().expect("lock");
        assert_eq!(seen[0].confirm, None);
        assert_eq!(seen[1].confirm.as_deref(), Some("production"));
        assert_eq!(seen[2].confirm.as_deref(), Some("production"));
    }

    #[test]
    fn a_confirmation_refusal_reaches_the_caller_as_an_error() {
        let rec = recorder(Err(BridgeError::new(
            BridgeErrorKind::ConfirmationRequired {
                danger_key: "danger.flushall".to_string(),
                type_name_required: false,
            },
            "needs confirmation",
        )));
        let mut conn = BridgeConn::new(rec, "srv", 0);
        let err =
            smol::block_on(conn.req_packed_command(&Cmd::new().arg("FLUSHALL").clone())).expect_err("must not succeed");
        assert!(err.to_string().contains("needs confirmation"), "got {err}");
    }

    #[test]
    fn a_garbled_reply_is_reported_with_its_index() {
        let rec = recorder(frames(vec![b"not resp".to_vec()]));
        let mut conn = BridgeConn::new(rec, "srv", 0);
        let err =
            smol::block_on(conn.req_packed_command(&Cmd::new().arg("PING").clone())).expect_err("must not succeed");
        assert!(err.to_string().contains("not RESP"), "got {err}");
    }

    struct EchoBatchCarrier {
        seen_sizes: Mutex<Vec<usize>>,
    }

    impl RespCarrier for EchoBatchCarrier {
        fn send(&self, request: BridgeRequest) -> BoxFuture<'static, Result<BridgeReply, BridgeError>> {
            let n = request.commands.len();
            self.seen_sizes.lock().expect("lock").push(n);
            let nodes = request.fanout_nodes.clone();
            let frames = (0..n).map(|i| format!(":{i}\r\n").into_bytes()).collect();
            Box::pin(async move { Ok(BridgeReply { frames, nodes }) })
        }
    }

    #[test]
    fn large_fanout_nodes_and_non_atomic_pipelines_split_across_requests() {
        let carrier = Arc::new(EchoBatchCarrier {
            seen_sizes: Mutex::new(Vec::new()),
        });
        let conn = BridgeConn::new(carrier.clone(), "srv", 0);

        let payload = vec![b'k'; 200];
        let total = 8_000;
        let cmds: Vec<Vec<u8>> = (0..total)
            .map(|_| Cmd::new().arg("TYPE").arg(&payload).get_packed_command())
            .collect();
        let nodes: Vec<String> = (0..total).map(|i| format!("10.0.0.{}:6379", i % 3)).collect();

        let (reply_nodes, values) = smol::block_on(conn.fanout_nodes(cmds, nodes.clone())).expect("chunked fanout");
        assert_eq!(reply_nodes, nodes);
        assert_eq!(values.len(), total);

        let fanout_chunks = carrier.seen_sizes.lock().expect("lock").clone();
        assert!(
            fanout_chunks.len() >= 2,
            "expected multiple chunks, got {fanout_chunks:?}"
        );
        assert_eq!(fanout_chunks.iter().sum::<usize>(), total);

        carrier.seen_sizes.lock().expect("lock").clear();
        let mut pipe = Pipeline::new();
        for _ in 0..total {
            pipe.cmd("TYPE").arg(&payload);
        }
        let replies: Vec<i64> = smol::block_on(conn.query_pipeline(&pipe)).expect("chunked pipeline");
        assert_eq!(replies.len(), total);
        let pipe_chunks = carrier.seen_sizes.lock().expect("lock").clone();
        assert!(
            pipe_chunks.len() >= 2,
            "expected multiple pipeline chunks, got {pipe_chunks:?}"
        );
        assert_eq!(pipe_chunks.iter().sum::<usize>(), total);
    }
}
