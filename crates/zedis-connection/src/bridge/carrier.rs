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

//! The narrow RESP carrier seam (`RespCarrier`), request/reply types, and
//! error mapping for [`super::BridgeConn`].

use futures::future::BoxFuture;
use redis::{ErrorKind, RedisError};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};

/// Why a bridge call failed, in terms the UI can act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeErrorKind {
    /// The bridge could not be reached, or answered nothing usable.
    Transport,
    /// The bearer token was missing or wrong.
    Unauthorized,
    /// The server id is not in the bridge's list.
    UnknownServer,
    /// The command is destructive and the bridge wants it confirmed. The
    /// payload is what the desktop confirm dialog needs to ask the same
    /// question: a `danger.*` i18n key, and whether clicking is enough.
    ConfirmationRequired {
        danger_key: String,
        type_name_required: bool,
    },
    /// The bridge reached Redis and Redis (or the dial) failed.
    Upstream,
    /// The request is larger than the bridge accepts
    /// ([`BRIDGE_MAX_REQUEST_BYTES`]): refused before it was sent, or
    /// answered `413`. Nothing is wrong with the link, which is why it is a
    /// kind of its own — as a transport failure it read as a dropped
    /// connection, and the page reconnected over a value too large to save.
    TooLarge,
}

/// The most one request to the bridge may carry. The bridge holds every
/// route to it, and the page refuses to send more than it rather than
/// waiting for the `413`.
pub const BRIDGE_MAX_REQUEST_BYTES: usize = 2 * 1024 * 1024;

/// The largest value a page writes in one command: the request carries the
/// command base64 — four bytes for every three — inside JSON, and the key
/// and the rest of the request need room beside it.
pub const BRIDGE_MAX_VALUE_BYTES: usize = BRIDGE_MAX_REQUEST_BYTES / 4 * 3 - 64 * 1024;

#[derive(Debug, Clone)]
pub struct BridgeError {
    pub kind: BridgeErrorKind,
    pub message: String,
}

impl BridgeError {
    pub fn new(kind: BridgeErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn transport(message: impl Into<String>) -> Self {
        Self::new(BridgeErrorKind::Transport, message)
    }
}

impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BridgeError {}

impl From<BridgeError> for RedisError {
    fn from(err: BridgeError) -> Self {
        // `ConnectionLike` can only fail with a `RedisError`, so the shape is
        // flattened here. The kind is preserved as faithfully as redis-rs's
        // vocabulary allows so that the app's existing link-error handling
        // (`note_link_error`) still recognises a dead bridge as a dead link.
        let kind = match err.kind {
            BridgeErrorKind::Transport => ErrorKind::Io,
            BridgeErrorKind::Unauthorized
            | BridgeErrorKind::ConfirmationRequired { .. }
            | BridgeErrorKind::TooLarge => ErrorKind::Client,
            BridgeErrorKind::UnknownServer => ErrorKind::InvalidClientConfig,
            BridgeErrorKind::Upstream => ErrorKind::Extension,
        };
        RedisError::from((kind, "redis bridge", err.message))
    }
}

/// How a pipeline is framed, mirroring what redis-rs asks of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PipelineSpec {
    /// Replies to discard before the interesting ones begin.
    pub offset: usize,
    /// Replies the caller wants.
    pub count: usize,
    /// Whether redis-rs wraps this in `MULTI`/`EXEC`.
    #[serde(default)]
    pub atomic: bool,
}

impl PipelineSpec {
    /// The framing redis-rs asks a connection for when it runs a pipeline
    /// of `len` commands: every reply, or — for a transaction, whose `MULTI`
    /// and `QUEUED`s arrive first — the single `EXEC` array.
    ///
    /// Both sides of the bridge use this. The page frames a pipeline exactly
    /// as the desktop does, and the bridge refuses any other framing: on a
    /// multiplexed connection the count is how replies are handed out, so a
    /// wrong one gives another caller's replies to this one.
    pub fn for_pipeline(len: usize, atomic: bool) -> Self {
        if atomic {
            Self {
                offset: len + 1,
                count: 1,
                atomic,
            }
        } else {
            Self {
                offset: 0,
                count: len,
                atomic,
            }
        }
    }
}

/// One call across a [`RespCarrier`].
#[derive(Debug, Clone)]
pub struct BridgeRequest {
    pub server_id: String,
    pub db: usize,
    /// Pin to a connection of this caller's own, for `SELECT` / `MULTI` and
    /// anything else that is connection state rather than command semantics.
    pub session: Option<String>,
    /// The packed commands: one for a plain command, several for a pipeline.
    pub commands: Vec<Vec<u8>>,
    /// `None` for a plain command.
    pub pipeline: Option<PipelineSpec>,
    /// Aim every command (single or pipeline) at one cluster node (`host:port`).
    pub node: Option<String>,
    /// Run the commands on every master of the server instead of on one
    /// connection. The bridge does the fan-out, because reaching each master
    /// is the same kind of knowledge as reaching the server at all — and the
    /// browser must not be handed dialable node addresses (ADR 9).
    pub fanout_masters: bool,
    /// Which node each command is for, as a `host:port` label.
    ///
    /// Empty means "every master, padding with the first command". When set,
    /// `commands[i]` is for `fanout_nodes[i]` and nodes not listed are not
    /// asked at all.
    pub fanout_nodes: Vec<String>,
    /// Replayed after a [`BridgeErrorKind::ConfirmationRequired`] refusal.
    pub confirm: Option<String>,
}

/// What a [`RespCarrier`] call produced.
#[derive(Debug, Clone, Default)]
pub struct BridgeReply {
    /// One RESP frame per reply, for `redis::parse_redis_value`.
    pub frames: Vec<Vec<u8>>,
    /// For a fan-out, which node answered each frame, as `host:port`.
    pub nodes: Vec<String>,
}

/// The narrow seam [`super::BridgeConn`] sends packed RESP frames and dedicated
/// session tokens across: HTTP to `zedis-bridge` in the browser, or a scripted
/// stand-in in headless tests.
pub trait RespCarrier: Send + Sync + 'static {
    fn send(&self, request: BridgeRequest) -> BoxFuture<'static, Result<BridgeReply, BridgeError>>;

    /// Ask for a backend connection of this caller's own, and get its token.
    fn open_session(&self, _server_id: String, _db: usize) -> BoxFuture<'static, Result<String, BridgeError>> {
        Box::pin(async { Err(BridgeError::transport("sessions are not supported")) })
    }

    /// Release a dedicated session token.
    fn close_session(&self, _session: String) -> BoxFuture<'static, Result<(), BridgeError>> {
        Box::pin(async { Ok(()) })
    }
}

static RESP_CARRIER: OnceLock<Arc<dyn RespCarrier>> = OnceLock::new();

/// Install the process-wide RESP carrier. The first call wins.
pub fn set_resp_carrier(carrier: Arc<dyn RespCarrier>) {
    if RESP_CARRIER.set(carrier).is_err() {
        tracing::warn!("the bridge RESP carrier was already installed; keeping the first");
    }
}

/// The installed RESP carrier, or `None` before [`set_resp_carrier`].
pub fn resp_carrier() -> Option<Arc<dyn RespCarrier>> {
    RESP_CARRIER.get().cloned()
}
