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

//! Local-only `ServerView` panel usage counter (`panel_usage` redb table).
//!
//! Records per-panel open counts and last-opened timestamps locally on this
//! device (never transmitted over the network). Every struct carries
//! `#[serde(default)]` and unreadable rows are logged and skipped rather than
//! deleted so schema evolution never discards or corrupts local data.

use super::{PANEL_USAGE_TABLE, Result, get_database};
use crate::error::Error;
#[cfg(target_family = "wasm")]
use crate::mem_store::{ReadableDatabase, ReadableTable};
use dashmap::DashMap;
#[cfg(not(target_family = "wasm"))]
use redb::{ReadableDatabase, ReadableTable};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::sync::LazyLock;
use tracing::warn;
use zedis_core::now_unix_secs;

static FALLBACK_PANEL_USAGE: LazyLock<DashMap<String, PanelUsageEntry>> = LazyLock::new(DashMap::new);

/// Persisted local usage statistics for one `ServerView` panel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelUsageEntry {
    pub panel: String,
    pub open_count: u64,
    pub last_opened_unix_secs: i64,
}

fn next_entry(mut existing: PanelUsageEntry, panel: &str, now_secs: i64) -> PanelUsageEntry {
    existing.panel = panel.to_string();
    existing.open_count = existing.open_count.saturating_add(1);
    if now_secs > existing.last_opened_unix_secs {
        existing.last_opened_unix_secs = now_secs;
    }
    existing
}

fn sort_entries(entries: &mut [PanelUsageEntry]) {
    entries.sort_by(|a, b| {
        Reverse(a.open_count)
            .cmp(&Reverse(b.open_count))
            .then_with(|| Reverse(a.last_opened_unix_secs).cmp(&Reverse(b.last_opened_unix_secs)))
            .then_with(|| a.panel.cmp(&b.panel))
    });
}

pub struct PanelUsageManager;

impl PanelUsageManager {
    /// Increments the local open count for `panel` and updates its last-opened timestamp.
    pub fn record_open(panel: &str) -> Result<PanelUsageEntry> {
        Self::record_open_at(panel, now_unix_secs())
    }

    /// Increments the local open count for `panel` at the supplied Unix seconds timestamp.
    pub fn record_open_at(panel: &str, now_secs: i64) -> Result<PanelUsageEntry> {
        let panel = panel.trim();
        if panel.is_empty() {
            return Err(Error::Invalid {
                message: "panel name is empty".to_string(),
            });
        }
        let Ok(db) = get_database() else {
            let mut slot = FALLBACK_PANEL_USAGE.entry(panel.to_string()).or_default();
            let updated = next_entry(slot.clone(), panel, now_secs);
            *slot = updated.clone();
            return Ok(updated);
        };

        let write_txn = db.begin_write()?;
        let updated = {
            let mut table = write_txn.open_table(PANEL_USAGE_TABLE)?;
            let existing = match table.get(panel)? {
                Some(raw) => match serde_json::from_slice::<PanelUsageEntry>(raw.value()) {
                    Ok(entry) => entry,
                    Err(e) => {
                        warn!(panel, error = %e, "unreadable panel usage record, resetting");
                        PanelUsageEntry::default()
                    }
                },
                None => PanelUsageEntry::default(),
            };
            let updated = next_entry(existing, panel, now_secs);
            let payload = serde_json::to_vec(&updated)?;
            table.insert(panel, payload.as_slice())?;
            updated
        };
        write_txn.commit()?;
        Ok(updated)
    }

    /// Loads one panel's local usage entry, returning `None` if absent or unreadable.
    pub fn get(panel: &str) -> Option<PanelUsageEntry> {
        let panel = panel.trim();
        if panel.is_empty() {
            return None;
        }
        let Ok(db) = get_database() else {
            return FALLBACK_PANEL_USAGE.get(panel).map(|entry| entry.value().clone());
        };
        let Ok(read_txn) = db.begin_read() else {
            return None;
        };
        let Ok(table) = read_txn.open_table(PANEL_USAGE_TABLE) else {
            return None;
        };
        let Ok(Some(raw)) = table.get(panel) else {
            return None;
        };
        match serde_json::from_slice::<PanelUsageEntry>(raw.value()) {
            Ok(mut entry) => {
                if entry.panel.trim().is_empty() {
                    entry.panel = panel.to_string();
                }
                Some(entry)
            }
            Err(e) => {
                warn!(panel, error = %e, "unreadable panel usage record, skipped");
                None
            }
        }
    }

    /// Lists all readable panel usage entries sorted by `open_count` descending.
    /// Unreadable rows are logged and skipped without deleting them from the table.
    pub fn list_all() -> Vec<PanelUsageEntry> {
        let Ok(db) = get_database() else {
            let mut entries: Vec<PanelUsageEntry> =
                FALLBACK_PANEL_USAGE.iter().map(|entry| entry.value().clone()).collect();
            sort_entries(&mut entries);
            return entries;
        };
        let Ok(read_txn) = db.begin_read() else {
            return Vec::new();
        };
        let Ok(table) = read_txn.open_table(PANEL_USAGE_TABLE) else {
            return Vec::new();
        };
        let Ok(iter) = table.iter() else {
            return Vec::new();
        };
        let mut entries = Vec::new();
        for item in iter {
            let Ok((key, value)) = item else {
                continue;
            };
            let key_str = key.value();
            match serde_json::from_slice::<PanelUsageEntry>(value.value()) {
                Ok(mut entry) => {
                    if entry.panel.trim().is_empty() {
                        entry.panel = key_str.to_string();
                    }
                    entries.push(entry);
                }
                Err(e) => {
                    warn!(panel = key_str, error = %e, "unreadable panel usage record, skipped");
                }
            }
        }
        sort_entries(&mut entries);
        entries
    }

    /// Removes one panel usage row from the store.
    pub fn delete(panel: &str) -> Result<()> {
        let panel = panel.trim();
        if panel.is_empty() {
            return Ok(());
        }
        let Ok(db) = get_database() else {
            FALLBACK_PANEL_USAGE.remove(panel);
            return Ok(());
        };
        let write_txn = db.begin_write()?;
        {
            let mut table = write_txn.open_table(PANEL_USAGE_TABLE)?;
            table.remove(panel)?;
        }
        write_txn.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::init_database_for_tests;
    use zedis_core::fs::override_config_dir;

    fn setup() {
        override_config_dir(std::env::temp_dir().join(format!("zedis-test-config-{}", std::process::id())));
        init_database_for_tests();
    }

    fn write_raw(panel: &str, bytes: &[u8]) {
        let db = get_database().expect("database");
        let txn = db.begin_write().expect("begin write");
        {
            let mut table = txn.open_table(PANEL_USAGE_TABLE).expect("open panel_usage table");
            table.insert(panel, bytes).expect("insert raw");
        }
        txn.commit().expect("commit");
    }

    fn raw_exists(panel: &str) -> bool {
        let db = get_database().expect("database");
        let txn = db.begin_read().expect("begin read");
        let table = txn.open_table(PANEL_USAGE_TABLE).expect("open panel_usage table");
        table.get(panel).expect("get").is_some()
    }

    #[test]
    fn round_trip_record_open_and_list_all_skipping_unreadable_rows() {
        setup();

        let metrics_key = "panel-usage-test-metrics";
        let slowlog_key = "panel-usage-test-slowlog";
        let legacy_key = "panel-usage-test-legacy";
        let corrupt_key = "panel-usage-test-corrupt";

        let _ = PanelUsageManager::delete(metrics_key);
        let _ = PanelUsageManager::delete(slowlog_key);
        let _ = PanelUsageManager::delete(legacy_key);
        let _ = PanelUsageManager::delete(corrupt_key);

        let first = PanelUsageManager::record_open_at(metrics_key, 1_700_000_010).expect("record first");
        assert_eq!(first.open_count, 1);
        assert_eq!(first.last_opened_unix_secs, 1_700_000_010);

        let second = PanelUsageManager::record_open_at(metrics_key, 1_700_000_050).expect("record second");
        assert_eq!(second.open_count, 2);
        assert_eq!(second.last_opened_unix_secs, 1_700_000_050);

        PanelUsageManager::record_open_at(slowlog_key, 1_700_000_030).expect("record slowlog");
        write_raw(legacy_key, b"{}");
        write_raw(corrupt_key, b"{not valid json");

        let fetched = PanelUsageManager::get(metrics_key).expect("get metrics");
        assert_eq!(fetched, second);
        assert_eq!(PanelUsageManager::get(corrupt_key), None);

        let listed = PanelUsageManager::list_all();
        let test_rows: Vec<&PanelUsageEntry> = listed
            .iter()
            .filter(|e| e.panel.starts_with("panel-usage-test-"))
            .collect();
        assert_eq!(
            test_rows,
            vec![
                &PanelUsageEntry {
                    panel: metrics_key.to_string(),
                    open_count: 2,
                    last_opened_unix_secs: 1_700_000_050,
                },
                &PanelUsageEntry {
                    panel: slowlog_key.to_string(),
                    open_count: 1,
                    last_opened_unix_secs: 1_700_000_030,
                },
                &PanelUsageEntry {
                    panel: legacy_key.to_string(),
                    open_count: 0,
                    last_opened_unix_secs: 0,
                },
            ]
        );
        assert!(
            raw_exists(corrupt_key),
            "unreadable row must be skipped rather than deleted"
        );

        PanelUsageManager::delete(metrics_key).expect("cleanup metrics");
        PanelUsageManager::delete(slowlog_key).expect("cleanup slowlog");
        PanelUsageManager::delete(legacy_key).expect("cleanup legacy");
        PanelUsageManager::delete(corrupt_key).expect("cleanup corrupt");
    }

    #[test]
    fn defaults_fill_missing_fields_on_deserialize() {
        let entry: PanelUsageEntry = serde_json::from_str(r#"{"open_count":3}"#).expect("deserialize");
        assert_eq!(entry.panel, "");
        assert_eq!(entry.open_count, 3);
        assert_eq!(entry.last_opened_unix_secs, 0);
    }

    #[test]
    fn empty_panel_name_is_rejected() {
        assert!(PanelUsageManager::record_open_at("   ", 100).is_err());
    }
}
