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

//! Per-server threshold alert configuration persisted in `alert_rules`.
//!
//! Alerts are **off by default** (`enabled: None` / `Some(false)`). No rule is
//! evaluated unless the user explicitly enables alerts for a server in the
//! connection settings dialog or in the Metrics Alerts dialog.

use super::{ALERT_RULES_TABLE, Result, get_database};
#[cfg(target_family = "wasm")]
use crate::mem_store::{ReadableDatabase, ReadableTable};
use dashmap::DashMap;
#[cfg(not(target_family = "wasm"))]
use redb::{ReadableDatabase, ReadableTable};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;
use zedis_core::alerts::{AlertRule, default_alert_rules, normalize_alert_rules};

const ENVELOPE_VERSION: u32 = 1;

fn default_version() -> u32 {
    ENVELOPE_VERSION
}

fn normalize_webhook_url(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// On-disk JSON envelope stored per `server_id`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerAlertConfig {
    #[serde(default = "default_version")]
    pub v: u32,
    /// Explicit per-server enable switch stored in local DB. When `None`,
    /// callers fall back to `RedisServer::alerts_enabled` (which also defaults
    /// to `false`).
    pub enabled: Option<bool>,
    pub rules: Vec<AlertRule>,
    #[serde(default)]
    pub webhook_url: Option<String>,
}

pub struct AlertRulesManager {
    cache: DashMap<String, ServerAlertConfig>,
}

impl AlertRulesManager {
    fn new() -> Self {
        Self { cache: DashMap::new() }
    }

    fn load_or_default(&self, server_id: &str) -> ServerAlertConfig {
        if let Some(cached) = self.cache.get(server_id) {
            return cached.clone();
        }
        let loaded = self.read_from_db(server_id).unwrap_or_default();
        self.cache.insert(server_id.to_string(), loaded.clone());
        loaded
    }

    fn read_from_db(&self, server_id: &str) -> Option<ServerAlertConfig> {
        let db = get_database().ok()?;
        let read_txn = db.begin_read().ok()?;
        let table = read_txn.open_table(ALERT_RULES_TABLE).ok()?;
        let guard = table.get(server_id).ok()??;
        let parsed: ServerAlertConfig = serde_json::from_slice(guard.value()).ok()?;
        (parsed.v == ENVELOPE_VERSION).then_some(parsed)
    }

    fn persist(&self, server_id: &str, config: &ServerAlertConfig) -> Result<()> {
        let Ok(db) = get_database() else {
            return Ok(());
        };
        let payload = serde_json::to_vec(config)?;
        let write_txn = db.begin_write()?;
        {
            let mut table = write_txn.open_table(ALERT_RULES_TABLE)?;
            table.insert(server_id, payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Whether alerts are enabled for `server_id`. Strictly `false` by default
    /// unless opted in via `ServerAlertConfig::enabled` or `server_config_enabled`
    /// (`RedisServer::alerts_enabled`).
    pub fn is_enabled(&self, server_id: &str, server_config_enabled: Option<bool>) -> bool {
        if server_id.is_empty() {
            return false;
        }
        let config = self.load_or_default(server_id);
        config.enabled.or(server_config_enabled).unwrap_or(false)
    }

    /// Update only the per-server `enabled` switch (e.g. when saving the
    /// connection form), preserving any customized rules and webhook URL.
    pub fn set_enabled(&self, server_id: &str, enabled: bool) -> Result<()> {
        if server_id.is_empty() {
            return Ok(());
        }
        let mut config = self.load_or_default(server_id);
        config.v = ENVELOPE_VERSION;
        config.enabled = Some(enabled);
        if config.rules.is_empty() {
            config.rules = default_alert_rules();
        }
        config.webhook_url = normalize_webhook_url(config.webhook_url);
        self.cache.insert(server_id.to_string(), config.clone());
        self.persist(server_id, &config)
    }

    /// Canonical rule list for `server_id` (merged with defaults so all metrics
    /// are present in `AlertMetric::ALL` order).
    pub fn rules_for(&self, server_id: &str) -> Vec<AlertRule> {
        if server_id.is_empty() {
            return default_alert_rules();
        }
        let config = self.load_or_default(server_id);
        normalize_alert_rules(&config.rules)
    }

    /// Configured optional webhook URL for `server_id`, if non-empty.
    pub fn webhook_url_for(&self, server_id: &str) -> Option<String> {
        if server_id.is_empty() {
            return None;
        }
        normalize_webhook_url(self.load_or_default(server_id).webhook_url)
    }

    /// Save the per-server `enabled` switch and customized `rules`, preserving
    /// any previously configured `webhook_url`.
    pub fn save_config(&self, server_id: &str, enabled: bool, rules: Vec<AlertRule>) -> Result<()> {
        if server_id.is_empty() {
            return Ok(());
        }
        let existing_webhook = self.webhook_url_for(server_id);
        self.save_rules(server_id, enabled, rules, existing_webhook)
    }

    /// Save the per-server `enabled` switch, customized `rules`, and optional `webhook_url`.
    pub fn save_rules(
        &self,
        server_id: &str,
        enabled: bool,
        rules: Vec<AlertRule>,
        webhook_url: Option<String>,
    ) -> Result<()> {
        if server_id.is_empty() {
            return Ok(());
        }
        let normalized = normalize_alert_rules(&rules);
        let config = ServerAlertConfig {
            v: ENVELOPE_VERSION,
            enabled: Some(enabled),
            rules: normalized,
            webhook_url: normalize_webhook_url(webhook_url),
        };
        self.cache.insert(server_id.to_string(), config.clone());
        self.persist(server_id, &config)
    }

    /// Clear the in-memory cache so the next read reloads from storage (used
    /// when browser page-data refreshes from `zedis-bridge`).
    pub fn forget_cached(&self) {
        self.cache.clear();
    }

    /// Snapshot all valid stored alert configurations, sorted by `server_id`.
    /// Unreadable rows are skipped rather than deleted.
    pub fn all_configs(&self) -> Result<Vec<(String, ServerAlertConfig)>> {
        let Ok(db) = get_database() else {
            return Ok(Vec::new());
        };
        let read_txn = db.begin_read()?;
        let table = read_txn.open_table(ALERT_RULES_TABLE)?;
        let mut out = Vec::new();
        for row in table.iter()? {
            let (server_id, raw) = row?;
            if let Ok(mut parsed) = serde_json::from_slice::<ServerAlertConfig>(raw.value())
                && parsed.v == ENVELOPE_VERSION
            {
                parsed.rules = normalize_alert_rules(&parsed.rules);
                parsed.webhook_url = normalize_webhook_url(parsed.webhook_url);
                out.push((server_id.value().to_string(), parsed));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    /// Upsert a full [`ServerAlertConfig`] (used when restoring a local-data
    /// backup).
    pub fn upsert_config(&self, server_id: &str, mut config: ServerAlertConfig) -> Result<()> {
        if server_id.is_empty() {
            return Ok(());
        }
        config.v = ENVELOPE_VERSION;
        config.rules = normalize_alert_rules(&config.rules);
        config.webhook_url = normalize_webhook_url(config.webhook_url);
        self.cache.insert(server_id.to_string(), config.clone());
        self.persist(server_id, &config)
    }
}

static ALERT_RULES_MANAGER: LazyLock<AlertRulesManager> = LazyLock::new(AlertRulesManager::new);

pub fn get_alert_rules_manager() -> &'static AlertRulesManager {
    &ALERT_RULES_MANAGER
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::init_database_for_tests;
    use zedis_core::alerts::AlertMetric;
    use zedis_core::fs::override_config_dir;

    #[test]
    fn alerts_are_off_by_default_and_persist_when_opted_in() {
        override_config_dir(std::env::temp_dir().join(format!("zedis-test-config-{}", std::process::id())));
        init_database_for_tests();

        let mgr = get_alert_rules_manager();
        let server_id = "alert-test-srv";

        assert!(!mgr.is_enabled(server_id, None));
        assert!(!mgr.is_enabled(server_id, Some(false)));
        assert!(mgr.is_enabled(server_id, Some(true)));

        let mut rules = mgr.rules_for(server_id);
        assert_eq!(rules.len(), AlertMetric::ALL.len());
        rules[0].threshold = 92.5;

        mgr.save_config(server_id, true, rules).expect("save alert config");
        assert!(mgr.is_enabled(server_id, None));

        // Clear in-memory cache to verify on-disk roundtrip.
        mgr.cache.remove(server_id);
        assert!(mgr.is_enabled(server_id, None));
        let loaded_rules = mgr.rules_for(server_id);
        assert!((loaded_rules[0].threshold - 92.5).abs() < f64::EPSILON);

        mgr.set_enabled(server_id, false).expect("disable alerts");
        assert!(!mgr.is_enabled(server_id, Some(true)));
    }

    #[test]
    fn webhook_url_roundtrips_is_preserved_across_rule_and_enable_updates_and_reads_legacy_rows() {
        override_config_dir(std::env::temp_dir().join(format!("zedis-test-config-{}", std::process::id())));
        init_database_for_tests();

        let mgr = get_alert_rules_manager();
        let server_id = "alert-webhook-srv";

        // Simulate a legacy JSON row written before `webhook_url` existed.
        let legacy_json = br#"{"v":1,"enabled":true,"rules":[]}"#;
        let db = get_database().expect("db");
        let write_txn = db.begin_write().expect("write txn");
        {
            let mut table = write_txn.open_table(ALERT_RULES_TABLE).expect("open table");
            table.insert(server_id, legacy_json.as_slice()).expect("insert legacy");
        }
        write_txn.commit().expect("commit");
        mgr.cache.remove(server_id);

        assert!(mgr.is_enabled(server_id, None));
        assert_eq!(mgr.webhook_url_for(server_id), None);

        let rules = mgr.rules_for(server_id);
        mgr.save_rules(
            server_id,
            true,
            rules.clone(),
            Some("  https://hooks.example.com/alerts  ".to_string()),
        )
        .expect("save rules with webhook");

        mgr.cache.remove(server_id);
        assert_eq!(
            mgr.webhook_url_for(server_id).as_deref(),
            Some("https://hooks.example.com/alerts")
        );

        // set_enabled and save_config both preserve the webhook URL.
        mgr.set_enabled(server_id, false).expect("set_enabled");
        assert_eq!(
            mgr.webhook_url_for(server_id).as_deref(),
            Some("https://hooks.example.com/alerts")
        );
        mgr.save_config(server_id, true, rules.clone()).expect("save_config");
        assert_eq!(
            mgr.webhook_url_for(server_id).as_deref(),
            Some("https://hooks.example.com/alerts")
        );

        // Clearing with empty/None drops the webhook URL.
        mgr.save_rules(server_id, true, rules, Some("   ".to_string()))
            .expect("clear webhook");
        mgr.cache.remove(server_id);
        assert_eq!(mgr.webhook_url_for(server_id), None);
    }
}
