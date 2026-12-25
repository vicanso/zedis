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

//! Long-polled server push streams (`/v1/watch`) and [`BridgeWatch`].

use super::BridgeError;
use futures::future::BoxFuture;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::sync::{Arc, OnceLock};

/// What a page asks the bridge to hold for it: a subscription, or
/// `MONITOR` — what the server pushes, which a request and its reply cannot
/// carry, so the bridge keeps it and the page polls (`/v1/watch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchKind {
    Patterns,
    Sharded,
    KeyspaceEvents,
    Monitor,
}

impl WatchKind {
    /// As the bridge's route names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Patterns => "patterns",
            Self::Sharded => "sharded",
            Self::KeyspaceEvents => "keyspace_events",
            Self::Monitor => "monitor",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "patterns" => Some(Self::Patterns),
            "sharded" => Some(Self::Sharded),
            "keyspace_events" => Some(Self::KeyspaceEvents),
            "monitor" => Some(Self::Monitor),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct WatchFailureWire {
    node: String,
    error: String,
}

mod failures_wire {
    use super::*;

    pub fn serialize<S: Serializer>(failures: &[(String, String)], serializer: S) -> Result<S::Ok, S::Error> {
        let items: Vec<WatchFailureWire> = failures
            .iter()
            .map(|(node, error)| WatchFailureWire {
                node: node.clone(),
                error: error.clone(),
            })
            .collect();
        items.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<(String, String)>, D::Error> {
        let items = Vec::<WatchFailureWire>::deserialize(deserializer)?;
        Ok(items.into_iter().map(|f| (f.node, f.error)).collect())
    }
}

/// A watch the bridge opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchOpened {
    pub token: String,
    /// The nodes a `MONITOR` reads, as `host:port`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<String>,
    /// The nodes it could not start on, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "failures_wire")]
    pub failures: Vec<(String, String)>,
}

/// One thing a watch heard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WatchItem {
    Message {
        channel: String,
        #[serde(with = "super::wire::base64_bytes")]
        payload: Vec<u8>,
    },
    Line {
        node: String,
        line: String,
    },
}

/// What one poll of a watch answered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchBatch {
    #[serde(default)]
    pub items: Vec<WatchItem>,
    /// Dropped on the bridge since the last poll: the page fell behind.
    #[serde(default)]
    pub dropped: u64,
    /// Why it has ended, once it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<String>,
}

/// Long-polled Pub/Sub, keyspace-event, and `MONITOR` watches on the bridge.
pub trait BridgeWatch: Send + Sync + 'static {
    /// Have the bridge subscribe, or start `MONITOR`, for this caller.
    fn open_watch(
        &self,
        server_id: String,
        db: usize,
        kind: WatchKind,
        channels: Vec<String>,
        confirm: Option<String>,
    ) -> BoxFuture<'static, Result<WatchOpened, BridgeError>>;

    /// What has arrived on `token`, waiting a while for something to.
    fn poll_watch(&self, token: String) -> BoxFuture<'static, Result<WatchBatch, BridgeError>>;

    /// End it, without waiting to hear back: this is what dropping a
    /// subscription calls, and a `Drop` cannot await.
    fn release_watch(&self, token: String);
}

static WATCH: OnceLock<Arc<dyn BridgeWatch>> = OnceLock::new();

pub fn set_bridge_watch(watch: Arc<dyn BridgeWatch>) {
    if WATCH.set(watch).is_err() {
        tracing::warn!("the bridge watch was already installed; keeping the first");
    }
}

pub fn bridge_watch() -> Option<Arc<dyn BridgeWatch>> {
    WATCH.get().cloned()
}
