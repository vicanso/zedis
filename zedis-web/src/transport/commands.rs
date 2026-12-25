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

//! Commands and what holds a connection: `/v1/exec`, the terminal's
//! sessions ([`RespCarrier`]), `/v1/watch` ([`BridgeWatch`]), and the write
//! lock's window, diagnosis, sign-out, and script kill ([`BridgeControl`]).

use super::*;

fn json_body<T: serde::Serialize>(value: &T) -> Result<String, BridgeError> {
    serde_json::to_string(value).map_err(|e| BridgeError::transport(format!("could not encode request JSON: {e}")))
}

impl RespCarrier for HttpBridgeTransport {
    fn send(&self, request: BridgeRequest) -> BoxFuture<'static, Result<BridgeReply, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/exec", self.base_url);
        let wire = ExecWireRequest::from_bridge_request(&request);

        Box::pin(async move {
            let payload = json_body(&wire)?;
            let (status, bytes) = Self::post(client, url, payload).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            let body = serde_json::from_slice::<ExecWireResponse>(&bytes)
                .map_err(|e| BridgeError::transport(format!("the bridge's reply is not JSON: {e}")))?;
            let frames = body.decode_replies()?;
            Ok(BridgeReply {
                frames,
                nodes: body.nodes,
            })
        })
    }

    fn open_session(&self, server_id: String, db: usize) -> BoxFuture<'static, Result<String, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/session", self.base_url);
        Box::pin(async move {
            let body = json_body(&SessionWireRequest { server: server_id, db })?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            serde_json::from_slice::<SessionWireResponse>(&bytes)
                .map(|b| b.session)
                .map_err(|e| BridgeError::transport(format!("the bridge's session reply is not JSON: {e}")))
        })
    }

    fn close_session(&self, session: String) -> BoxFuture<'static, Result<(), BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/session/{session}", self.base_url);
        Box::pin(async move {
            let (status, bytes) = Self::call(client, "DELETE", url, String::new()).await?;
            if status != 204 && status != 200 {
                return Err(failure(status, &bytes));
            }
            Ok(())
        })
    }
}

impl BridgeWatch for HttpBridgeTransport {
    fn open_watch(
        &self,
        server_id: String,
        db: usize,
        kind: WatchKind,
        channels: Vec<String>,
        confirm: Option<String>,
    ) -> BoxFuture<'static, Result<WatchOpened, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/watch", self.base_url);
        Box::pin(async move {
            let req = WatchWireRequest {
                server: server_id,
                db,
                kind: kind.as_str().to_string(),
                channels,
                confirm,
            };
            let body = json_body(&req)?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            serde_json::from_slice::<WatchOpened>(&bytes)
                .map_err(|e| BridgeError::transport(format!("the bridge's watch reply is not JSON: {e}")))
        })
    }

    fn poll_watch(&self, token: String) -> BoxFuture<'static, Result<WatchBatch, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/watch/{token}/poll", self.base_url);
        Box::pin(async move {
            let body = json_body(&WatchPollWireRequest { wait_ms: WATCH_WAIT_MS })?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            serde_json::from_slice::<WatchBatch>(&bytes)
                .map_err(|e| BridgeError::transport(format!("the bridge's poll reply is not JSON: {e}")))
        })
    }

    fn release_watch(&self, token: String) {
        let client = self.client.clone();
        let url = format!("{}/v1/watch/{token}", self.base_url);
        start_detached(async move {
            let _ = Self::call(client, "DELETE", url, String::new()).await;
        });
    }
}

impl BridgeControl for HttpBridgeTransport {
    fn unlock_writes(&self, server_id: String, confirm: String) -> BoxFuture<'static, Result<(), BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{server_id}/unlock", self.base_url);
        Box::pin(async move {
            let body = json_body(&UnlockWireRequest { confirm })?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            Ok(())
        })
    }

    fn lock_writes(&self, server_id: String) -> BoxFuture<'static, Result<(), BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{server_id}/unlock", self.base_url);
        Box::pin(async move {
            let (status, bytes) = Self::call(client, "DELETE", url, String::new()).await?;
            if status != 204 && status != 200 {
                return Err(failure(status, &bytes));
            }
            Ok(())
        })
    }

    fn sign_out(&self) -> BoxFuture<'static, Result<(), BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/logout", self.base_url);
        Box::pin(async move {
            let (status, bytes) = Self::post(client, url, String::new()).await?;
            if status != 204 && status != 200 {
                return Err(failure(status, &bytes));
            }
            sign_in_again();
            Ok(())
        })
    }

    fn diagnose(&self, server: RedisServer) -> BoxFuture<'static, Result<Vec<DiagReportRow>, BridgeError>> {
        let client = self.client.clone();
        let base_url = self.base_url.clone();
        Box::pin(async move {
            let (url, body) = if server.id.is_empty() {
                let (created, _) = super::servers::split_stored_secrets(server);
                let body = json_body(&DiagnoseWireRequest {
                    server: created,
                    keep_secrets: Vec::new(),
                })?;
                (format!("{base_url}/v1/servers/diagnose"), body)
            } else if get_server(&server.id).ok().as_ref() == Some(&server) {
                (
                    format!("{base_url}/v1/servers/{}/diagnose", segment(&server.id)),
                    String::new(),
                )
            } else {
                let id = server.id.clone();
                let (edited, keep_secrets) = super::servers::split_stored_secrets(server);
                let body = json_body(&DiagnoseWireRequest {
                    server: edited,
                    keep_secrets: keep_secrets.into_iter().map(str::to_string).collect(),
                })?;
                (format!("{base_url}/v1/servers/{}/diagnose", segment(&id)), body)
            };
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            serde_json::from_slice::<DiagnoseWireResponse>(&bytes)
                .map(|body| body.stages)
                .map_err(|e| BridgeError::transport(format!("the bridge's diagnosis is not JSON: {e}")))
        })
    }

    fn kill_running(
        &self,
        server_id: String,
        target: KillTarget,
    ) -> BoxFuture<'static, Result<Vec<KillReply>, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{}/kill-script", self.base_url, segment(&server_id));
        Box::pin(async move {
            let body = json_body(&KillWireRequest { target })?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            serde_json::from_slice::<KillWireResponse>(&bytes)
                .map(|body| body.replies)
                .map_err(|e| BridgeError::transport(format!("the bridge's kill-script reply is not JSON: {e}")))
        })
    }
}

/// How long a watch's poll may wait on the bridge for something to arrive:
/// under the bridge's own cap, so the bridge is what decides.
pub(super) const WATCH_WAIT_MS: u64 = 15_000;
