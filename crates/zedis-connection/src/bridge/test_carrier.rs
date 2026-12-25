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

//! In-memory test registry and scripted RESP adapter for headless desktop tests.
//!
//! Never active in production unless a test explicitly registers a server id
//! via [`register_test_server`]; production lookups fast-path past an atomic flag.

use super::{BridgeError, BridgeReply, BridgeRequest, RespCarrier, unpack_command};
use crate::config::{RedisServer, SERVER_TYPE_SENTINEL, SERVER_TYPE_STANDALONE};
use futures::future::BoxFuture;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};

static HAS_TEST_CARRIERS: AtomicBool = AtomicBool::new(false);
static NEXT_TEST_SERVER_ID: AtomicU64 = AtomicU64::new(1);

type Registry = HashMap<String, (RedisServer, Arc<dyn RespCarrier>)>;

static TEST_CARRIERS: LazyLock<RwLock<Registry>> = LazyLock::new(|| RwLock::new(HashMap::new()));

/// Fast-path lookup for synthetic test servers registered via [`register_test_server`].
pub(crate) fn lookup_test_server(id: &str) -> Option<RedisServer> {
    if !HAS_TEST_CARRIERS.load(Ordering::Acquire) {
        return None;
    }
    TEST_CARRIERS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(id)
        .map(|(server, _)| server.clone())
}

/// Fast-path lookup for synthetic RESP carriers registered via [`register_test_server`].
pub(crate) fn lookup_test_carrier(id: &str) -> Option<Arc<dyn RespCarrier>> {
    if !HAS_TEST_CARRIERS.load(Ordering::Acquire) {
        return None;
    }
    TEST_CARRIERS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(id)
        .map(|(_, carrier)| Arc::clone(carrier))
}

/// Drops the test server registration and any pooled clients/features on drop.
pub struct TestServerGuard {
    server: RedisServer,
}

impl TestServerGuard {
    pub fn server_id(&self) -> &str {
        &self.server.id
    }

    pub fn server(&self) -> &RedisServer {
        &self.server
    }
}

impl Drop for TestServerGuard {
    fn drop(&mut self) {
        {
            let mut map = TEST_CARRIERS.write().unwrap_or_else(PoisonError::into_inner);
            map.remove(&self.server.id);
            if map.is_empty() {
                HAS_TEST_CARRIERS.store(false, Ordering::Release);
            }
        }
        crate::manager::get_connection_manager().remove_server(&self.server);
    }
}

/// Registers `carrier` under a unique synthetic server entry for the lifetime
/// of the returned [`TestServerGuard`].
pub fn register_test_server(mut server: RedisServer, carrier: Arc<dyn RespCarrier>) -> TestServerGuard {
    if server.id.is_empty() {
        let seq = NEXT_TEST_SERVER_ID.fetch_add(1, Ordering::Relaxed);
        server.id = format!("__test_carrier_{}_{seq}", std::process::id());
    }
    if server.name.is_empty() {
        server.name = server.id.clone();
    }
    if server.host.is_empty() {
        server.host = "127.0.0.1".to_string();
    }
    if server.port == 0 {
        server.port = 6379;
    }
    {
        let mut map = TEST_CARRIERS.write().unwrap_or_else(PoisonError::into_inner);
        map.insert(server.id.clone(), (server.clone(), carrier));
        HAS_TEST_CARRIERS.store(true, Ordering::Release);
    }
    TestServerGuard { server }
}

struct Rule {
    prefix: Vec<String>,
    frame: Vec<u8>,
}

#[derive(Default)]
struct State {
    oneshot: VecDeque<Rule>,
    sticky: Vec<Rule>,
    fail_next_transport: Option<String>,
    recorded: Vec<Vec<String>>,
    next_session: u64,
}

/// Encodes a slice of byte chunks as a RESP2 array frame.
pub fn resp_array(elements: &[&[u8]]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", elements.len()).into_bytes();
    for el in elements {
        out.extend_from_slice(el);
    }
    out
}

/// Encodes a byte slice as a RESP2 bulk string frame.
pub fn resp_bulk(bytes: &[u8]) -> Vec<u8> {
    let mut out = format!("${}\r\n", bytes.len()).into_bytes();
    out.extend_from_slice(bytes);
    out.extend_from_slice(b"\r\n");
    out
}

/// Scripted in-memory [`RespCarrier`] with sane Redis/Valkey defaults for connect,
/// `ACL` read-only probing, `MODULE LIST`, `INFO`, and `probe_server_features`.
pub struct ScriptedRespCarrier {
    version: String,
    databases: usize,
    read_only_user: bool,
    server_type: usize,
    node_label: String,
    state: Mutex<State>,
}

impl ScriptedRespCarrier {
    pub fn standalone(version: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            version: version.into(),
            databases: 16,
            read_only_user: false,
            server_type: SERVER_TYPE_STANDALONE,
            node_label: "127.0.0.1:6379".to_string(),
            state: Mutex::new(State::default()),
        })
    }

    pub fn with_server_type(self: Arc<Self>, server_type: usize) -> Arc<Self> {
        let mut this = Arc::try_unwrap(self).unwrap_or_else(|arc| Self {
            version: arc.version.clone(),
            databases: arc.databases,
            read_only_user: arc.read_only_user,
            server_type: arc.server_type,
            node_label: arc.node_label.clone(),
            state: Mutex::new(State::default()),
        });
        this.server_type = server_type;
        Arc::new(this)
    }

    pub fn with_read_only_user(self: Arc<Self>, read_only: bool) -> Arc<Self> {
        let mut this = Arc::try_unwrap(self).unwrap_or_else(|arc| Self {
            version: arc.version.clone(),
            databases: arc.databases,
            read_only_user: arc.read_only_user,
            server_type: arc.server_type,
            node_label: arc.node_label.clone(),
            state: Mutex::new(State::default()),
        });
        this.read_only_user = read_only;
        Arc::new(this)
    }

    /// Queues a one-shot RESP frame for the next command matching `prefix`
    /// (case-insensitive on command words).
    pub fn enqueue_reply(&self, prefix: &[&str], frame: impl Into<Vec<u8>>) {
        let rule = Rule {
            prefix: prefix.iter().map(|s| s.to_ascii_uppercase()).collect(),
            frame: frame.into(),
        };
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .oneshot
            .push_back(rule);
    }

    /// Sets a persistent RESP frame returned whenever `prefix` matches and no
    /// one-shot reply is pending. Replaces any earlier sticky rule for the same prefix.
    pub fn on_command(&self, prefix: &[&str], frame: impl Into<Vec<u8>>) {
        let upper: Vec<String> = prefix.iter().map(|s| s.to_ascii_uppercase()).collect();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.sticky.retain(|r| r.prefix != upper);
        state.sticky.push(Rule {
            prefix: upper,
            frame: frame.into(),
        });
    }

    /// Fails the next `send` call with a transport error (simulating a dropped link).
    pub fn fail_transport_next(&self, message: impl Into<String>) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .fail_next_transport = Some(message.into());
    }

    /// Returns every command sent so far as uppercase-first-word argument lists.
    pub fn recorded_commands(&self) -> Vec<Vec<String>> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recorded
            .clone()
    }

    fn reply_for(&self, state: &mut State, args: &[String]) -> Vec<u8> {
        if let Some(pos) = state.oneshot.iter().position(|r| matches_prefix(args, &r.prefix))
            && let Some(rule) = state.oneshot.remove(pos)
        {
            return rule.frame;
        }
        if let Some(rule) = state.sticky.iter().rev().find(|r| matches_prefix(args, &r.prefix)) {
            return rule.frame.clone();
        }
        self.default_reply(args)
    }

    fn default_reply(&self, args: &[String]) -> Vec<u8> {
        let cmd_word = args.first().map(String::as_str).unwrap_or_default();
        let sub_word = args.get(1).map(String::as_str).unwrap_or_default();
        match (cmd_word, sub_word) {
            ("PING", _) => b"+PONG\r\n".to_vec(),
            ("ROLE", _) => {
                if self.server_type == SERVER_TYPE_SENTINEL {
                    resp_array(&[resp_bulk(b"sentinel").as_slice(), resp_array(&[]).as_slice()])
                } else {
                    resp_array(&[resp_bulk(b"master").as_slice(), b":0\r\n", resp_array(&[]).as_slice()])
                }
            }
            ("ACL", "WHOAMI") => resp_bulk(b"default"),
            ("ACL", "DRYRUN") | ("SET", _) => {
                if self.read_only_user {
                    b"-NOPERM this user has no permissions to run the 'set' command\r\n".to_vec()
                } else if cmd_word == "ACL" {
                    b"+OK\r\n".to_vec()
                } else {
                    b"$-1\r\n".to_vec()
                }
            }
            ("MODULE", "LIST") => b"*0\r\n".to_vec(),
            ("CONFIG", "GET") => match args.get(2).map(String::as_str) {
                Some("maxmemory-policy") => resp_array(&[
                    resp_bulk(b"maxmemory-policy").as_slice(),
                    resp_bulk(b"noeviction").as_slice(),
                ]),
                _ => {
                    let db_str = self.databases.to_string();
                    resp_array(&[
                        resp_bulk(b"databases").as_slice(),
                        resp_bulk(db_str.as_bytes()).as_slice(),
                    ])
                }
            },
            ("INFO", _) => {
                let info = format!(
                    "# Server\r\nredis_version:{}\r\n# Clients\r\nconnected_clients:1\r\n# Memory\r\nused_memory:1024\r\n# Stats\r\ninstantaneous_ops_per_sec:0\r\n# Replication\r\nrole:master\r\n# Keyspace\r\n",
                    self.version
                );
                resp_bulk(info.as_bytes())
            }
            ("DBSIZE", _) => b":0\r\n".to_vec(),
            ("SCAN", _) => resp_array(&[resp_bulk(b"0").as_slice(), b"*0\r\n"]),
            ("TYPE", _) => b"+none\r\n".to_vec(),
            ("PTTL", _) | ("TTL", _) => b":-1\r\n".to_vec(),
            ("SLOWLOG", _) | ("LATENCY", _) | ("CLIENT", _) | ("COMMANDLOG", _) | ("COMMAND", _) => b"*0\r\n".to_vec(),
            ("HOTKEYS", _) | ("LCS", _) | ("EXPIRETIME", _) => b"$-1\r\n".to_vec(),
            _ => b"$-1\r\n".to_vec(),
        }
    }
}

fn matches_prefix(args: &[String], prefix: &[String]) -> bool {
    if prefix.is_empty() || args.len() < prefix.len() {
        return false;
    }
    prefix
        .iter()
        .enumerate()
        .all(|(idx, expected)| args[idx].eq_ignore_ascii_case(expected))
}

impl RespCarrier for ScriptedRespCarrier {
    fn send(&self, request: BridgeRequest) -> BoxFuture<'static, Result<BridgeReply, BridgeError>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(msg) = state.fail_next_transport.take() {
            return Box::pin(async move { Err(BridgeError::transport(msg)) });
        }
        let mut per_cmd_frames = Vec::with_capacity(request.commands.len());
        for packed in &request.commands {
            let decoded: Vec<String> = unpack_command(packed)
                .unwrap_or_default()
                .into_iter()
                .enumerate()
                .map(|(i, arg)| {
                    let s = String::from_utf8_lossy(arg).into_owned();
                    if i == 0 { s.to_ascii_uppercase() } else { s }
                })
                .collect();
            let frame = self.reply_for(&mut state, &decoded);
            state.recorded.push(decoded);
            per_cmd_frames.push(frame);
        }

        let frames = if let Some(spec) = request.pipeline
            && spec.atomic
        {
            let refs: Vec<&[u8]> = per_cmd_frames.iter().map(Vec::as_slice).collect();
            vec![resp_array(&refs)]
        } else {
            per_cmd_frames
        };

        let nodes = if request.fanout_masters {
            vec![self.node_label.clone(); frames.len()]
        } else {
            Vec::new()
        };

        Box::pin(async move { Ok(BridgeReply { frames, nodes }) })
    }

    fn open_session(&self, server_id: String, db: usize) -> BoxFuture<'static, Result<String, BridgeError>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.next_session += 1;
        let token = format!("test-session-{server_id}-{db}-{}", state.next_session);
        Box::pin(async move { Ok(token) })
    }
}
