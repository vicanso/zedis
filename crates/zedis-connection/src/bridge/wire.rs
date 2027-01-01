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

//! Shared serde wire contracts exchanged between `zedis-web` and `zedis-bridge`.

use super::{
    BridgeDisposition, BridgeError, BridgeKeyNote, BridgePageRow, BridgeRequest, BridgeRole, BridgeTrashEntry,
    PipelineSpec, describe_commands,
};
use crate::config::RedisServer;
use crate::diagnosis::DiagReportRow;
use crate::error::Error;
use crate::script_kill::{KillReply, KillTarget};
use crate::sentinel_types::{SentinelMaster, SentinelPeer, SentinelReplica, SentinelReply};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Base64 serde helper for raw byte vectors.
pub mod base64_bytes {
    use super::*;

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&B64.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        B64.decode(encoded.as_bytes()).map_err(serde::de::Error::custom)
    }
}

/// Base64 serde helper for optional/empty-when-absent byte vectors.
pub mod opt_base64_bytes {
    use super::*;

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&B64.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        match Option::<String>::deserialize(deserializer)? {
            Some(encoded) => B64.decode(encoded.as_bytes()).map_err(serde::de::Error::custom),
            None => Ok(Vec::new()),
        }
    }
}

/// Distinguishes an omitted field (`None`) from an explicit JSON `null` (`Some(None)`).
pub fn double_option<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(deserializer).map(Some)
}

pub fn rows_kept_by_default() -> bool {
    true
}

/// JSON error envelope returned on non-2xx responses from `zedis-bridge`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ErrorWireBody {
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strictness: Option<String>,
}

/// Request body for `POST /v1/exec`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExecWireRequest {
    #[serde(default)]
    pub server: String,
    #[serde(default)]
    pub db: usize,
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub desc: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<PipelineSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fanout: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fanout_nodes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
}

impl ExecWireRequest {
    /// Builds an exec wire request from a [`BridgeRequest`], encoding commands to base64
    /// and attaching readable `desc` labels.
    pub fn from_bridge_request(request: &BridgeRequest) -> Self {
        Self {
            server: request.server_id.clone(),
            db: request.db,
            commands: request.commands.iter().map(|c| B64.encode(c)).collect(),
            desc: describe_commands(&request.commands),
            pipeline: request.pipeline,
            node: request.node.clone(),
            fanout: request.fanout_masters.then(|| "masters".to_string()),
            fanout_nodes: if request.fanout_masters {
                request.fanout_nodes.clone()
            } else {
                Vec::new()
            },
            session: request.session.clone(),
            confirm: request.confirm.clone(),
        }
    }

    /// Builds a decoded-command placeholder request for internal MCP forwarding.
    pub fn decoded(server: &str, db: usize, fanout_nodes: Vec<String>, every_master: bool) -> Self {
        Self {
            server: server.to_string(),
            db,
            fanout: (every_master || !fanout_nodes.is_empty()).then(|| "masters".to_string()),
            fanout_nodes,
            ..Default::default()
        }
    }
}

/// Response body for `POST /v1/exec`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExecWireResponse {
    pub replies: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<String>,
}

impl ExecWireResponse {
    /// Decodes base64-encoded RESP reply frames.
    pub fn decode_replies(&self) -> Result<Vec<Vec<u8>>, BridgeError> {
        self.replies
            .iter()
            .enumerate()
            .map(|(index, reply)| {
                B64.decode(reply.as_bytes())
                    .map_err(|e| BridgeError::transport(format!("reply {index} is not base64: {e}")))
            })
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionWireRequest {
    pub server: String,
    #[serde(default)]
    pub db: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionWireResponse {
    pub session: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UnlockWireRequest {
    pub confirm: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnlockWireResponse {
    pub seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchWireRequest {
    pub server: String,
    #[serde(default)]
    pub db: usize,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WatchPollWireRequest {
    #[serde(default)]
    pub wait_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerEntryWire {
    #[serde(flatten)]
    pub server: RedisServer,
    #[serde(default)]
    pub secrets_set: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub account_read_only: bool,
}

impl ServerEntryWire {
    /// Builds a sanitized server entry wire payload with stored secrets stripped
    /// and listed in `secrets_set`.
    pub fn new(mut server: RedisServer, account_read_only: bool) -> Self {
        let secrets_set = server.take_secrets().into_iter().map(str::to_string).collect();
        Self {
            server,
            secrets_set,
            account_read_only,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnoseWireRequest {
    pub server: RedisServer,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keep_secrets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnoseWireResponse {
    pub stages: Vec<DiagReportRow>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct KillWireRequest {
    pub target: KillTarget,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KillWireResponse {
    pub replies: Vec<KillReply>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PutTrashWireRequest {
    pub key: String,
    #[serde(default)]
    pub db: usize,
    #[serde(default)]
    pub pttl_ms: i64,
    pub payload: String,
}

impl PutTrashWireRequest {
    pub fn from_entry(entry: &BridgeTrashEntry) -> Self {
        Self {
            key: entry.key.clone(),
            db: entry.db,
            pttl_ms: entry.pttl_ms,
            payload: B64.encode(&entry.payload),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PutMetricsWireRequest<S> {
    pub ts_ms: i64,
    pub sample: S,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricsWireResponse<S> {
    pub samples: Vec<S>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasswordWireRequest {
    pub current: String,
    pub new: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MfaCodeWireRequest {
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MfaEnableWireResponse {
    pub recovery_codes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct MfaDisableWireRequest {
    pub password: String,
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueTokenWireRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueTokenWireResponse {
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoverWireRequest {
    pub private: BridgeDisposition,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateInviteWireRequest {
    pub role: BridgeRole,
    #[serde(default)]
    pub servers: Option<Vec<String>>,
    #[serde(default)]
    pub proxy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApproveSignupWireRequest {
    pub role: BridgeRole,
    #[serde(default)]
    pub servers: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ResetDaysWireRequest {
    pub days: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuditPageWire<L> {
    #[serde(default)]
    pub lines: Vec<L>,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub stopped_early: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientServerWire {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientWire {
    pub account: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarded_for: Option<String>,
    #[serde(default)]
    pub last_seen: String,
    #[serde(default)]
    pub seen_at: u64,
    #[serde(default)]
    pub idle_secs: u64,
    #[serde(default)]
    pub servers: Vec<ClientServerWire>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientsWireResponse {
    #[serde(default)]
    pub process: String,
    #[serde(default)]
    pub online: usize,
    #[serde(default)]
    pub window_secs: u64,
    #[serde(default)]
    pub clients: Vec<ClientWire>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageScriptWire<S> {
    pub id: String,
    #[serde(default)]
    pub shared: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub updated_by: String,
    #[serde(default)]
    pub updated_at: u64,
    pub script: S,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageDataWire<S> {
    pub account: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default = "rows_kept_by_default")]
    pub rows_kept: bool,
    #[serde(default)]
    pub rows: Vec<BridgePageRow>,
    #[serde(default)]
    pub key_notes: Vec<BridgeKeyNote>,
    #[serde(default)]
    pub scripts: Vec<PageScriptWire<S>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PutPageRowWireRequest {
    pub table: String,
    pub key: String,
    #[serde(default)]
    pub value: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PutKeyNoteWireRequest {
    pub key: String,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PutScriptWireRequest<S> {
    pub script: S,
    #[serde(default)]
    pub shared: bool,
}

/// Wire representation of one per-sentinel reply ([`SentinelReply`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentinelReplyWire {
    pub sentinel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl From<SentinelReply> for SentinelReplyWire {
    fn from(reply: SentinelReply) -> Self {
        match reply.result {
            Ok(ok) => Self {
                sentinel: reply.sentinel,
                ok: Some(ok),
                error: None,
            },
            Err(err) => Self {
                sentinel: reply.sentinel,
                ok: None,
                error: Some(err.to_string()),
            },
        }
    }
}

impl SentinelReplyWire {
    pub fn into_reply(self) -> SentinelReply {
        let result = match (self.ok, self.error) {
            (Some(ok), None) => Ok(ok),
            (_, Some(message)) => Err(Error::Invalid { message }),
            (None, None) => Ok(String::new()),
        };
        SentinelReply {
            sentinel: self.sentinel,
            result,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SentinelMastersWireResponse {
    pub masters: Vec<SentinelMaster>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SentinelInfoWireResponse {
    pub masters: Vec<SentinelMaster>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen_master: Option<String>,
    #[serde(default)]
    pub replicas: Vec<SentinelReplica>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SentinelMasterWireRequest {
    pub master_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SentinelReplicasWireResponse {
    pub replicas: Vec<SentinelReplica>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SentinelPeersWireResponse {
    pub sentinels: Vec<SentinelPeer>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SentinelRepliesWireResponse {
    pub replies: Vec<SentinelReplyWire>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SentinelFailoverWireResponse {
    pub reply: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SentinelMonitorWireRequest {
    pub master_name: String,
    pub ip: String,
    pub port: u16,
    pub quorum: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SentinelSetWireRequest {
    pub master_name: String,
    pub options: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SentinelResetWireRequest {
    pub pattern: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SentinelConfirmWireRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
}
