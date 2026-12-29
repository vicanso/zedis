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

//! In-memory rolling history cache and sample decimation for [`RedisMetrics`].

use super::info::RedisMetrics;
use parking_lot::RwLock;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::LazyLock;

pub struct MetricsCache {
    max_history_size: usize,
    data: RwLock<HashMap<String, VecDeque<RedisMetrics>>>,
}

impl MetricsCache {
    pub fn new(max_history_size: usize) -> Self {
        Self {
            max_history_size,
            data: RwLock::new(HashMap::new()),
        }
    }
    pub fn add_metrics(&self, server_id: &str, metrics: RedisMetrics) {
        let mut data = self.data.write();
        if let Some(queue) = data.get_mut(server_id) {
            if queue.len() >= self.max_history_size {
                queue.pop_front();
            }
            queue.push_back(metrics);
        } else {
            let mut new_queue = VecDeque::with_capacity(self.max_history_size);
            new_queue.push_back(metrics);
            data.insert(server_id.to_string(), new_queue);
        }
    }
    pub fn remove_server(&self, server_id: &str) {
        let mut data = self.data.write();
        data.remove(server_id);
    }
    /// Drop cached histories whose server id is not currently present in any open tab.
    pub fn retain_servers(&self, active_server_ids: &HashSet<String>) {
        self.data.write().retain(|id, _| active_server_ids.contains(id));
    }
    pub fn list_metrics(&self, server_id: &str) -> Vec<RedisMetrics> {
        let data = self.data.read();
        data.get(server_id)
            .map(|queue| queue.iter().copied().collect())
            .unwrap_or_default()
    }
    /// The newest sample alone — for a reader that shows one number, where
    /// [`Self::list_metrics`] copies the whole history.
    pub fn latest_metrics(&self, server_id: &str) -> Option<RedisMetrics> {
        self.data.read().get(server_id).and_then(|queue| queue.back().copied())
    }
}

pub(super) static METRICS_CACHE: LazyLock<MetricsCache> = LazyLock::new(|| MetricsCache::new(1800));

pub fn get_metrics_cache() -> &'static MetricsCache {
    &METRICS_CACHE
}

/// Evenly stride `samples` down to `max_points`, always keeping the first
/// and the newest sample so the charted time range stays truthful.
pub(super) fn decimate_samples(samples: Vec<RedisMetrics>, max_points: usize) -> Vec<RedisMetrics> {
    if max_points == 0 {
        return vec![];
    }
    let len = samples.len();
    if len <= max_points {
        return samples;
    }
    if max_points == 1 {
        return samples.last().copied().into_iter().collect();
    }
    let mut picked = Vec::with_capacity(max_points);
    let mut last_ts = i64::MIN;
    for i in 0..max_points {
        let idx = i * (len - 1) / (max_points - 1);
        let sample = samples[idx];
        // The integer stride can land two i on one idx; skip duplicates.
        if sample.timestamp_ms != last_ts {
            last_ts = sample.timestamp_ms;
            picked.push(sample);
        }
    }
    picked
}
