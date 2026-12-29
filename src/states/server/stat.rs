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

//! Server `INFO` metrics, rolling cache, threshold alerts, and heartbeat polling.

mod alerts;
mod cache;
mod heartbeat;
mod info;
// The Metrics history, written and read back: the local database on the
// desktop, the bridge in the browser, whose page keeps nothing past a reload.
#[cfg(not(target_family = "wasm"))]
mod persist;
#[cfg(target_family = "wasm")]
mod persist_web;

#[cfg(test)]
mod tests;

pub use alerts::alert_metric_label;
pub use cache::get_metrics_cache;
pub use info::{
    ClientPause, PersistenceNodeSnapshot, RedisInfo, RedisKeySpaceStats, RedisMetrics, ReplicaInfo, client_pause_now,
};
#[cfg(not(target_family = "wasm"))]
pub use persist::load_persisted_metrics;
#[cfg(not(target_family = "wasm"))]
use persist::maybe_persist_metrics;
#[cfg(target_family = "wasm")]
pub use persist_web::load_persisted_metrics;
#[cfg(target_family = "wasm")]
use persist_web::maybe_persist_metrics;
