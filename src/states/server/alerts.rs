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

//! Shared thread-safe snapshot of per-server active alert counts for the
//! system tray indicator and quick-jump target selection.

use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::LazyLock;

/// Process-wide snapshot mapping `server_id -> active_alert_count`.
///
/// Only servers with `count > 0` are retained in the map.
#[derive(Debug, Default)]
pub struct ActiveAlertsSnapshot {
    counts: RwLock<HashMap<String, usize>>,
}

impl ActiveAlertsSnapshot {
    pub fn new() -> Self {
        Self::default()
    }

    /// Update the active alert count for `server_id`. Returns `true` if the
    /// stored value changed.
    pub fn set_server_alerts(&self, server_id: &str, count: usize) -> bool {
        if server_id.is_empty() {
            return false;
        }
        let mut guard = self.counts.write();
        if count == 0 {
            guard.remove(server_id).is_some()
        } else {
            guard.insert(server_id.to_string(), count) != Some(count)
        }
    }

    /// Clear `server_id` from the snapshot. Returns `true` if it was present.
    pub fn remove_server(&self, server_id: &str) -> bool {
        if server_id.is_empty() {
            return false;
        }
        self.counts.write().remove(server_id).is_some()
    }

    /// Replace the full snapshot map (dropping any zero-count entries).
    /// Returns `true` when the resulting map changed.
    pub fn replace_all(&self, mut next: HashMap<String, usize>) -> bool {
        next.retain(|id, count| !id.is_empty() && *count > 0);
        let mut guard = self.counts.write();
        if *guard == next {
            return false;
        }
        *guard = next;
        true
    }

    /// Clone the current `server_id -> count` map (only entries with `count > 0`).
    pub fn snapshot(&self) -> HashMap<String, usize> {
        self.counts.read().clone()
    }

    /// Active alert count for `server_id` (`0` when absent).
    pub fn count_for(&self, server_id: &str) -> usize {
        self.counts.read().get(server_id).copied().unwrap_or(0)
    }

    /// Total number of active alerts across all servers.
    pub fn total_count(&self) -> usize {
        self.counts.read().values().sum()
    }

    #[cfg(test)]
    pub(crate) fn clear(&self) {
        self.counts.write().clear();
    }
}

static ACTIVE_ALERTS_SNAPSHOT: LazyLock<ActiveAlertsSnapshot> = LazyLock::new(ActiveAlertsSnapshot::new);

pub fn get_active_alerts_snapshot() -> &'static ActiveAlertsSnapshot {
    &ACTIVE_ALERTS_SNAPSHOT
}

/// Choose the primary alerting server for the tray quick-jump action:
/// highest active alert count first; ties break by position in
/// `ordered_server_ids` (configured server order), then lexicographically.
pub fn pick_primary_alerting_server(
    counts: &HashMap<String, usize>,
    ordered_server_ids: &[&str],
) -> Option<(String, usize)> {
    counts
        .iter()
        .filter(|(id, count)| !id.is_empty() && **count > 0)
        .max_by(|(id_a, count_a), (id_b, count_b)| {
            let pos_a = ordered_server_ids.iter().position(|s| s == id_a).unwrap_or(usize::MAX);
            let pos_b = ordered_server_ids.iter().position(|s| s == id_b).unwrap_or(usize::MAX);
            count_a
                .cmp(count_b)
                // Earlier configured server wins ties (smaller index = greater priority).
                .then_with(|| pos_b.cmp(&pos_a))
                // Lexically smaller server id wins fallback ties.
                .then_with(|| id_b.cmp(id_a))
        })
        .map(|(id, count)| (id.clone(), *count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_tracks_updates_removals_and_replacements() {
        let snap = ActiveAlertsSnapshot::new();
        assert_eq!(snap.total_count(), 0);
        assert!(!snap.set_server_alerts("", 2));

        assert!(snap.set_server_alerts("srv-a", 2));
        assert!(!snap.set_server_alerts("srv-a", 2));
        assert_eq!(snap.count_for("srv-a"), 2);
        assert_eq!(snap.total_count(), 2);

        assert!(snap.set_server_alerts("srv-b", 1));
        assert_eq!(snap.total_count(), 3);

        // Setting 0 removes the entry.
        assert!(snap.set_server_alerts("srv-a", 0));
        assert!(!snap.set_server_alerts("srv-a", 0));
        assert_eq!(snap.count_for("srv-a"), 0);
        assert_eq!(snap.total_count(), 1);

        let mut next = HashMap::new();
        next.insert("srv-c".to_string(), 4);
        next.insert("srv-zero".to_string(), 0);
        assert!(snap.replace_all(next.clone()));
        assert!(!snap.replace_all(next));
        assert_eq!(snap.total_count(), 4);
        assert_eq!(snap.count_for("srv-b"), 0);
        assert_eq!(snap.count_for("srv-c"), 4);

        assert!(snap.remove_server("srv-c"));
        assert!(!snap.remove_server("srv-c"));
        assert_eq!(snap.total_count(), 0);
    }

    #[test]
    fn pick_primary_alerting_server_prefers_highest_count_then_server_order() {
        let mut counts = HashMap::new();
        assert_eq!(pick_primary_alerting_server(&counts, &["a", "b"]), None);

        counts.insert("srv-b".to_string(), 2);
        counts.insert("srv-a".to_string(), 2);
        // Tied at 2: configured order puts srv-a first.
        assert_eq!(
            pick_primary_alerting_server(&counts, &["srv-a", "srv-b"]),
            Some(("srv-a".to_string(), 2))
        );
        // Configured order reversed: srv-b wins.
        assert_eq!(
            pick_primary_alerting_server(&counts, &["srv-b", "srv-a"]),
            Some(("srv-b".to_string(), 2))
        );

        // Higher alert count always wins regardless of order.
        counts.insert("srv-c".to_string(), 5);
        assert_eq!(
            pick_primary_alerting_server(&counts, &["srv-a", "srv-b", "srv-c"]),
            Some(("srv-c".to_string(), 5))
        );
    }
}
