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

//! Browser HTTP carrier for [`BridgeSentinel`] (`/v1/servers/{id}/sentinel/…`).

use super::*;
use zedis_connection::bridge_wire::{
    SentinelConfirmWireRequest, SentinelFailoverWireResponse, SentinelInfoWireResponse, SentinelMasterWireRequest,
    SentinelMastersWireResponse, SentinelMonitorWireRequest, SentinelPeersWireResponse, SentinelReplicasWireResponse,
    SentinelRepliesWireResponse, SentinelResetWireRequest, SentinelSetWireRequest,
};
use zedis_connection::{BridgeSentinel, SentinelMaster, SentinelPeer, SentinelReplica, SentinelReply};

fn json_body<T: serde::Serialize>(value: &T) -> Result<String, BridgeError> {
    serde_json::to_string(value).map_err(|e| BridgeError::transport(format!("could not encode request JSON: {e}")))
}

fn parse_json<T: DeserializeOwned>(bytes: &[u8], label: &str) -> Result<T, BridgeError> {
    serde_json::from_slice::<T>(bytes)
        .map_err(|e| BridgeError::transport(format!("the bridge's {label} reply is not JSON: {e}")))
}

fn parse_replies(bytes: &[u8]) -> Result<Vec<SentinelReply>, BridgeError> {
    let body: SentinelRepliesWireResponse = parse_json(bytes, "sentinel")?;
    Ok(body.replies.into_iter().map(|r| r.into_reply()).collect())
}

impl BridgeSentinel for HttpBridgeTransport {
    fn sentinel_info(&self, server_id: String) -> BoxFuture<'static, Result<SentinelInfoWireResponse, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{}/sentinel/info", self.base_url, segment(&server_id));
        Box::pin(async move {
            let (status, bytes) = Self::call(client, "GET", url, String::new()).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            parse_json(&bytes, "sentinel info")
        })
    }

    fn sentinel_masters(&self, server_id: String) -> BoxFuture<'static, Result<Vec<SentinelMaster>, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{}/sentinel/masters", self.base_url, segment(&server_id));
        Box::pin(async move {
            let (status, bytes) = Self::call(client, "GET", url, String::new()).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            parse_json::<SentinelMastersWireResponse>(&bytes, "sentinel masters").map(|b| b.masters)
        })
    }

    fn sentinel_replicas(
        &self,
        server_id: String,
        master_name: String,
    ) -> BoxFuture<'static, Result<Vec<SentinelReplica>, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{}/sentinel/replicas", self.base_url, segment(&server_id));
        Box::pin(async move {
            let body = json_body(&SentinelMasterWireRequest {
                master_name,
                confirm: None,
            })?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            parse_json::<SentinelReplicasWireResponse>(&bytes, "sentinel replicas").map(|b| b.replicas)
        })
    }

    fn sentinel_sentinels(
        &self,
        server_id: String,
        master_name: String,
    ) -> BoxFuture<'static, Result<Vec<SentinelPeer>, BridgeError>> {
        let client = self.client.clone();
        let url = format!(
            "{}/v1/servers/{}/sentinel/sentinels",
            self.base_url,
            segment(&server_id)
        );
        Box::pin(async move {
            let body = json_body(&SentinelMasterWireRequest {
                master_name,
                confirm: None,
            })?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            parse_json::<SentinelPeersWireResponse>(&bytes, "sentinel peers").map(|b| b.sentinels)
        })
    }

    fn sentinel_ckquorum(
        &self,
        server_id: String,
        master_name: String,
    ) -> BoxFuture<'static, Result<Vec<SentinelReply>, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{}/sentinel/ckquorum", self.base_url, segment(&server_id));
        Box::pin(async move {
            let body = json_body(&SentinelMasterWireRequest {
                master_name,
                confirm: None,
            })?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            parse_replies(&bytes)
        })
    }

    fn sentinel_failover(
        &self,
        server_id: String,
        master_name: String,
    ) -> BoxFuture<'static, Result<String, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{}/sentinel/failover", self.base_url, segment(&server_id));
        Box::pin(async move {
            let body = json_body(&SentinelMasterWireRequest {
                master_name,
                confirm: None,
            })?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            parse_json::<SentinelFailoverWireResponse>(&bytes, "sentinel failover").map(|b| b.reply)
        })
    }

    fn sentinel_monitor(
        &self,
        server_id: String,
        master_name: String,
        ip: String,
        port: u16,
        quorum: u32,
    ) -> BoxFuture<'static, Result<Vec<SentinelReply>, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{}/sentinel/monitor", self.base_url, segment(&server_id));
        Box::pin(async move {
            let body = json_body(&SentinelMonitorWireRequest {
                master_name,
                ip,
                port,
                quorum,
                confirm: None,
            })?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            parse_replies(&bytes)
        })
    }

    fn sentinel_set(
        &self,
        server_id: String,
        master_name: String,
        options: Vec<(String, String)>,
    ) -> BoxFuture<'static, Result<Vec<SentinelReply>, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{}/sentinel/set", self.base_url, segment(&server_id));
        Box::pin(async move {
            let body = json_body(&SentinelSetWireRequest {
                master_name,
                options,
                confirm: None,
            })?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            parse_replies(&bytes)
        })
    }

    fn sentinel_remove(
        &self,
        server_id: String,
        master_name: String,
    ) -> BoxFuture<'static, Result<Vec<SentinelReply>, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{}/sentinel/remove", self.base_url, segment(&server_id));
        Box::pin(async move {
            let body = json_body(&SentinelMasterWireRequest {
                master_name,
                confirm: None,
            })?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            parse_replies(&bytes)
        })
    }

    fn sentinel_reset(
        &self,
        server_id: String,
        pattern: String,
    ) -> BoxFuture<'static, Result<Vec<SentinelReply>, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{}/sentinel/reset", self.base_url, segment(&server_id));
        Box::pin(async move {
            let body = json_body(&SentinelResetWireRequest { pattern, confirm: None })?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            parse_replies(&bytes)
        })
    }

    fn sentinel_flushconfig(&self, server_id: String) -> BoxFuture<'static, Result<Vec<SentinelReply>, BridgeError>> {
        let client = self.client.clone();
        let url = format!(
            "{}/v1/servers/{}/sentinel/flushconfig",
            self.base_url,
            segment(&server_id)
        );
        Box::pin(async move {
            let body = json_body(&SentinelConfirmWireRequest { confirm: None })?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            parse_replies(&bytes)
        })
    }
}
