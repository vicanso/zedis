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

//! The recycle bin and the Metrics history, kept on the bridge
//! ([`BridgeStorage`]).

use super::*;

/// The recycle bin and the Metrics history, kept on the bridge for the
/// page (ADR 9, amended 2026-10-17).
impl BridgeStorage for HttpBridgeTransport {
    fn trash_put(&self, server_id: String, entry: BridgeTrashEntry) -> BoxFuture<'static, Result<(), BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{server_id}/trash", self.base_url);
        Box::pin(async move {
            let body = serde_json::to_string(&PutTrashWireRequest::from_entry(&entry))
                .map_err(|e| BridgeError::transport(format!("could not encode trash entry: {e}")))?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            Ok(())
        })
    }

    fn trash_list(&self, server_id: String) -> BoxFuture<'static, Result<Vec<BridgeTrashEntry>, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{server_id}/trash", self.base_url);
        Box::pin(async move {
            let (status, bytes) = Self::call(client, "GET", url, String::new()).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            serde_json::from_slice::<Vec<BridgeTrashEntry>>(&bytes)
                .map_err(|e| BridgeError::transport(format!("the bin's listing is not JSON: {e}")))
        })
    }

    fn trash_get(
        &self,
        server_id: String,
        id: String,
    ) -> BoxFuture<'static, Result<Option<BridgeTrashEntry>, BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{server_id}/trash/{id}", self.base_url);
        Box::pin(async move {
            let (status, bytes) = Self::call(client, "GET", url, String::new()).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            serde_json::from_slice::<Option<BridgeTrashEntry>>(&bytes)
                .map_err(|e| BridgeError::transport(format!("the bin's entry is not JSON: {e}")))
        })
    }

    fn trash_remove(&self, server_id: String, id: String) -> BoxFuture<'static, Result<(), BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{server_id}/trash/{id}", self.base_url);
        Box::pin(async move {
            let (status, bytes) = Self::call(client, "DELETE", url, String::new()).await?;
            if status != 204 && status != 200 {
                return Err(failure(status, &bytes));
            }
            Ok(())
        })
    }

    fn metrics_put(
        &self,
        server_id: String,
        ts_ms: i64,
        sample: Vec<u8>,
    ) -> BoxFuture<'static, Result<(), BridgeError>> {
        let client = self.client.clone();
        let url = format!("{}/v1/servers/{server_id}/metrics", self.base_url);
        Box::pin(async move {
            let sample = serde_json::from_slice::<serde_json::Value>(&sample)
                .map_err(|e| BridgeError::transport(format!("the sample is not JSON: {e}")))?;
            let body = serde_json::to_string(&PutMetricsWireRequest { ts_ms, sample })
                .map_err(|e| BridgeError::transport(format!("could not encode metrics sample: {e}")))?;
            let (status, bytes) = Self::post(client, url, body).await?;
            if status != 204 && status != 200 {
                return Err(failure(status, &bytes));
            }
            Ok(())
        })
    }

    fn metrics_since(
        &self,
        server_id: String,
        from_ms: i64,
        max_points: usize,
    ) -> BoxFuture<'static, Result<Vec<Vec<u8>>, BridgeError>> {
        let client = self.client.clone();
        let url = format!(
            "{}/v1/servers/{server_id}/metrics?from_ms={from_ms}&max_points={max_points}",
            self.base_url
        );
        Box::pin(async move {
            let (status, bytes) = Self::call(client, "GET", url, String::new()).await?;
            if status != 200 {
                return Err(failure(status, &bytes));
            }
            let body = serde_json::from_slice::<MetricsWireResponse<serde_json::Value>>(&bytes)
                .map_err(|e| BridgeError::transport(format!("the metrics history is not JSON: {e}")))?;
            body.samples
                .iter()
                .map(|sample| serde_json::to_vec(sample).map_err(|e| BridgeError::transport(format!("a sample: {e}"))))
                .collect()
        })
    }
}
