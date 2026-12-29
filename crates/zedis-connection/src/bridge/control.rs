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

//! Session-level bridge control operations (`BridgeControl`): write unlock
//! windows, sign-out, server diagnostics, and runaway-script kill.

use super::{
    BridgeError, BridgeSentinel, BridgeWatch, RespCarrier, set_bridge_sentinel, set_bridge_watch, set_resp_carrier,
};
use crate::config::RedisServer;
use crate::diagnosis::DiagReportRow;
use crate::script_kill::{KillReply, KillTarget};
use futures::future::BoxFuture;
use std::sync::{Arc, OnceLock};

/// Bridge-side control operations that sit outside RESP frame forwarding.
pub trait BridgeControl: Send + Sync + 'static {
    /// Open the bridge's write window on `server_id` for this account, with
    /// `confirm` — the entry's name (ADR 14).
    fn unlock_writes(&self, server_id: String, confirm: String) -> BoxFuture<'static, Result<(), BridgeError>>;

    /// Close it before it would have closed itself.
    fn lock_writes(&self, server_id: String) -> BoxFuture<'static, Result<(), BridgeError>>;

    /// End this caller's login with the bridge and return to the sign-in form.
    fn sign_out(&self) -> BoxFuture<'static, Result<(), BridgeError>>;

    /// Diagnose `server` from the bridge — the process that dials it.
    fn diagnose(&self, server: RedisServer) -> BoxFuture<'static, Result<Vec<DiagReportRow>, BridgeError>>;

    /// Send `SCRIPT KILL` / `FUNCTION KILL` to every data node of `server_id`
    /// from the bridge, over fresh connections that bypass a `BUSY` pool.
    fn kill_running(
        &self,
        server_id: String,
        target: KillTarget,
    ) -> BoxFuture<'static, Result<Vec<KillReply>, BridgeError>>;
}

static CONTROL: OnceLock<Arc<dyn BridgeControl>> = OnceLock::new();

pub fn set_bridge_control(control: Arc<dyn BridgeControl>) {
    if CONTROL.set(control).is_err() {
        tracing::warn!("the bridge control was already installed; keeping the first");
    }
}

pub fn bridge_control() -> Option<Arc<dyn BridgeControl>> {
    CONTROL.get().cloned()
}

/// Convenience installer when a single transport (such as `HttpBridgeTransport`)
/// satisfies [`RespCarrier`], [`BridgeWatch`], [`BridgeControl`], and [`BridgeSentinel`].
pub fn set_bridge_transport<T>(transport: Arc<T>)
where
    T: RespCarrier + BridgeWatch + BridgeControl + BridgeSentinel,
{
    set_resp_carrier(transport.clone());
    set_bridge_watch(transport.clone());
    set_bridge_sentinel(transport.clone());
    set_bridge_control(transport);
}

/// Whether this process reaches Redis through a bridge it signed in to —
/// which is to say, whether it is the browser build.
pub fn signed_in_to_bridge() -> bool {
    CONTROL.get().is_some()
}

/// End the bridge login ([`BridgeControl::sign_out`]).
pub async fn sign_out_of_bridge() -> Result<(), BridgeError> {
    let control = bridge_control().ok_or_else(|| BridgeError::transport("no bridge transport"))?;
    control.sign_out().await
}

/// Diagnose `server` from the bridge ([`BridgeControl::diagnose`]).
pub async fn diagnose_on_bridge(server: RedisServer) -> Result<Vec<DiagReportRow>, BridgeError> {
    let control = bridge_control().ok_or_else(|| BridgeError::transport("no bridge transport"))?;
    control.diagnose(server).await
}

/// Stop a runaway script on `server_id` from the bridge ([`BridgeControl::kill_running`]).
pub async fn kill_on_bridge(server_id: String, target: KillTarget) -> Result<Vec<KillReply>, BridgeError> {
    let control = bridge_control().ok_or_else(|| BridgeError::transport("no bridge transport"))?;
    control.kill_running(server_id, target).await
}
