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

//! Per-server persisted `"View as"` key-pattern decoder bindings stored in
//! `view_as_rules`, reusing [`MatchMode`] from [`crate::protos`].

use super::{MatchMode, Result, VIEW_AS_RULES_TABLE, error::Error, get_database};
#[cfg(target_family = "wasm")]
use crate::mem_store::{ReadableDatabase, ReadableTable};
use dashmap::DashMap;
#[cfg(not(target_family = "wasm"))]
use redb::{ReadableDatabase, ReadableTable};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tracing::{info, warn};
use zedis_core::codec::DecodeFormat;

/// One persisted `"View as"` rule binding matching keys on `server_id` to a
/// [`DecodeFormat::id`] decoder.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ViewAsRule {
    pub server_id: String,
    pub match_pattern: String,
    pub mode: MatchMode,
    pub format: String,
}

impl ViewAsRule {
    /// Parses [`Self::format`] into a non-`Auto` [`DecodeFormat`].
    pub fn decode_format(&self) -> Option<DecodeFormat> {
        DecodeFormat::from_id(&self.format).filter(|fmt| *fmt != DecodeFormat::Auto)
    }
}

static VIEW_AS_RULES_CACHE: LazyLock<DashMap<String, ViewAsRule>> = LazyLock::new(DashMap::new);
static CACHE_LOADED: AtomicBool = AtomicBool::new(false);
static NEXT_ID_SEQ: AtomicU64 = AtomicU64::new(1);

fn mode_rank(mode: &MatchMode) -> u8 {
    match mode {
        MatchMode::Exact => 3,
        MatchMode::Prefix | MatchMode::Suffix => 2,
        MatchMode::Regex => 1,
    }
}

fn validate_rule(id: &str, rule: &ViewAsRule) -> Result<DecodeFormat> {
    if id.is_empty() {
        return Err(Error::Invalid {
            message: "view-as rule id is empty".to_string(),
        });
    }
    if rule.server_id.is_empty() {
        return Err(Error::Invalid {
            message: "view-as rule server_id is empty".to_string(),
        });
    }
    if rule.match_pattern.is_empty() {
        return Err(Error::Invalid {
            message: "view-as rule pattern is empty".to_string(),
        });
    }
    let Some(format) = rule.decode_format() else {
        return Err(Error::Invalid {
            message: format!("unsupported view-as rule format '{}'", rule.format),
        });
    };
    if rule.mode == MatchMode::Regex
        && let Err(e) = Regex::new(&rule.match_pattern)
    {
        return Err(Error::Invalid {
            message: format!("invalid regex pattern: {e}"),
        });
    }
    Ok(format)
}

fn fnv1a_64(parts: &[&[u8]]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for chunk in parts {
        for &byte in *chunk {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn allocate_rule_id(server_id: &str, mode: &MatchMode, match_pattern: &str) -> String {
    let mode_tag = [usize::from(mode.clone()) as u8];
    let digest = fnv1a_64(&[server_id.as_bytes(), &mode_tag, match_pattern.as_bytes()]);
    let seq = NEXT_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut candidate = format!("vr-{digest:016x}-{seq}");
    while VIEW_AS_RULES_CACHE.contains_key(&candidate) {
        let next = NEXT_ID_SEQ.fetch_add(1, Ordering::Relaxed);
        candidate = format!("vr-{digest:016x}-{next}");
    }
    candidate
}

pub struct ViewAsRuleManager;

impl ViewAsRuleManager {
    fn ensure_loaded() {
        if !CACHE_LOADED.load(Ordering::Acquire) && get_database().is_ok() {
            let _ = Self::init();
        }
    }

    pub fn init() -> Result<()> {
        let db = get_database()?;
        let read_txn = db.begin_read()?;
        let table = read_txn.open_table(VIEW_AS_RULES_TABLE)?;

        let mut skipped = 0usize;
        for item in table.iter()? {
            let (key, value) = item?;
            let id = key.value();
            // Unreadable rows are skipped and kept on disk (never deleted) so
            // a newer schema or transient field addition never hides user rules.
            let rule: ViewAsRule = match serde_json::from_slice(value.value()) {
                Ok(r) => r,
                Err(e) => {
                    warn!(id, error = %e, "unreadable view-as rule entry, skipped");
                    skipped += 1;
                    continue;
                }
            };
            if rule.server_id.is_empty() || rule.match_pattern.is_empty() || rule.format.is_empty() {
                warn!(id, "incomplete view-as rule entry, skipped");
                skipped += 1;
                continue;
            }
            VIEW_AS_RULES_CACHE.insert(id.to_string(), rule);
        }
        CACHE_LOADED.store(true, Ordering::Release);
        info!(count = VIEW_AS_RULES_CACHE.len(), skipped, "load view-as rules success");
        Ok(())
    }

    pub fn reload() -> Result<()> {
        Self::forget_cached();
        Self::init()
    }

    pub fn forget_cached() {
        CACHE_LOADED.store(false, Ordering::Release);
        VIEW_AS_RULES_CACHE.clear();
    }

    pub fn list_with_id() -> Vec<(String, ViewAsRule)> {
        Self::ensure_loaded();
        let mut items: Vec<(String, ViewAsRule)> = VIEW_AS_RULES_CACHE
            .iter()
            .map(|entry| (entry.key().clone(), entry.value().clone()))
            .collect();
        items.sort_by(|(id_a, a), (id_b, b)| {
            (
                a.server_id.as_str(),
                Reverse(mode_rank(&a.mode)),
                a.match_pattern.as_str(),
                id_a.as_str(),
            )
                .cmp(&(
                    b.server_id.as_str(),
                    Reverse(mode_rank(&b.mode)),
                    b.match_pattern.as_str(),
                    id_b.as_str(),
                ))
        });
        items
    }

    pub fn get(id: &str) -> Result<ViewAsRule> {
        let db = get_database()?;
        let read_txn = db.begin_read()?;
        let table = read_txn.open_table(VIEW_AS_RULES_TABLE)?;
        let Some(value) = table.get(id)? else {
            return Err(Error::Invalid {
                message: "view-as rule not found".to_string(),
            });
        };
        Ok(serde_json::from_slice(value.value())?)
    }

    /// Returns the most specific matching rule `(rule_id, rule, format)` for
    /// `(server_id, key)`: `Exact > Prefix/Suffix > Regex`, then longest pattern,
    /// then smallest `rule_id`.
    pub fn match_rule(server_id: &str, key: &str) -> Option<(String, ViewAsRule, DecodeFormat)> {
        if server_id.is_empty() || key.is_empty() {
            return None;
        }
        Self::ensure_loaded();
        VIEW_AS_RULES_CACHE
            .iter()
            .filter_map(|entry| {
                let rule = entry.value();
                if rule.server_id != server_id || rule.match_pattern.is_empty() {
                    return None;
                }
                let format = rule.decode_format()?;
                rule.mode
                    .matches(&rule.match_pattern, key)
                    .then(|| (entry.key().clone(), rule.clone(), format))
            })
            .max_by(|(id_a, a, _), (id_b, b, _)| {
                (mode_rank(&a.mode), a.match_pattern.len(), Reverse(id_a.as_str())).cmp(&(
                    mode_rank(&b.mode),
                    b.match_pattern.len(),
                    Reverse(id_b.as_str()),
                ))
            })
    }

    pub fn match_format(server_id: &str, key: &str) -> Option<DecodeFormat> {
        Self::match_rule(server_id, key).map(|(_, _, format)| format)
    }

    pub fn upsert(id: &str, rule: ViewAsRule) -> Result<()> {
        validate_rule(id, &rule)?;
        Self::ensure_loaded();
        let db = get_database()?;
        let payload = serde_json::to_vec(&rule)?;
        let write_txn = db.begin_write()?;
        {
            let mut table = write_txn.open_table(VIEW_AS_RULES_TABLE)?;
            table.insert(id, payload.as_slice())?;
        }
        write_txn.commit()?;
        VIEW_AS_RULES_CACHE.insert(id.to_string(), rule);
        Ok(())
    }

    /// Creates or replaces the persisted rule matching the exact tuple
    /// `(server_id, mode, match_pattern)` and returns its store `id`.
    pub fn upsert_rule(server_id: &str, mode: MatchMode, match_pattern: &str, format: DecodeFormat) -> Result<String> {
        Self::ensure_loaded();
        let existing_id = VIEW_AS_RULES_CACHE
            .iter()
            .filter(|entry| {
                let r = entry.value();
                r.server_id == server_id && r.mode == mode && r.match_pattern == match_pattern
            })
            .map(|entry| entry.key().clone())
            .min();
        let id = existing_id.unwrap_or_else(|| allocate_rule_id(server_id, &mode, match_pattern));
        let rule = ViewAsRule {
            server_id: server_id.to_string(),
            match_pattern: match_pattern.to_string(),
            mode,
            format: format.id().to_string(),
        };
        Self::upsert(&id, rule)?;
        Ok(id)
    }

    pub fn delete(id: &str) -> Result<()> {
        Self::ensure_loaded();
        let db = get_database()?;
        let write_txn = db.begin_write()?;
        {
            let mut table = write_txn.open_table(VIEW_AS_RULES_TABLE)?;
            table.remove(id)?;
        }
        write_txn.commit()?;
        VIEW_AS_RULES_CACHE.remove(id);
        Ok(())
    }

    /// Follows key renames for `MatchMode::Exact` bindings on `server_id`.
    pub fn rename_exact_key(server_id: &str, old_key: &str, new_key: &str) -> Result<()> {
        if server_id.is_empty() || old_key.is_empty() || new_key.is_empty() || old_key == new_key {
            return Ok(());
        }
        Self::ensure_loaded();
        let mut source_rules: Vec<(String, ViewAsRule)> = VIEW_AS_RULES_CACHE
            .iter()
            .filter(|entry| {
                let r = entry.value();
                r.server_id == server_id && r.mode == MatchMode::Exact && r.match_pattern == old_key
            })
            .map(|entry| (entry.key().clone(), entry.value().clone()))
            .collect();
        if source_rules.is_empty() {
            return Ok(());
        }
        let superseded_target_ids: Vec<String> = VIEW_AS_RULES_CACHE
            .iter()
            .filter(|entry| {
                let r = entry.value();
                r.server_id == server_id && r.mode == MatchMode::Exact && r.match_pattern == new_key
            })
            .map(|entry| entry.key().clone())
            .collect();

        let db = get_database()?;
        let write_txn = db.begin_write()?;
        {
            let mut table = write_txn.open_table(VIEW_AS_RULES_TABLE)?;
            for id in &superseded_target_ids {
                table.remove(id.as_str())?;
            }
            for (id, rule) in &mut source_rules {
                rule.match_pattern = new_key.to_string();
                let payload = serde_json::to_vec(rule)?;
                table.insert(id.as_str(), payload.as_slice())?;
            }
        }
        write_txn.commit()?;

        for id in &superseded_target_ids {
            VIEW_AS_RULES_CACHE.remove(id);
        }
        for (id, rule) in source_rules {
            VIEW_AS_RULES_CACHE.insert(id, rule);
        }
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

    fn write_raw(id: &str, value: &[u8]) {
        let db = get_database().expect("db");
        let txn = db.begin_write().expect("begin write");
        {
            let mut table = txn.open_table(VIEW_AS_RULES_TABLE).expect("open table");
            table.insert(id, value).expect("insert");
        }
        txn.commit().expect("commit");
    }

    fn raw_exists(id: &str) -> bool {
        let db = get_database().expect("db");
        let txn = db.begin_read().expect("begin read");
        let table = txn.open_table(VIEW_AS_RULES_TABLE).expect("open table");
        table.get(id).expect("get").is_some()
    }

    #[test]
    fn old_schema_defaults_and_skips_unreadable_rows_without_deleting() {
        setup();
        let legacy = br#"{"server_id":"vr-legacy","match_pattern":"user:","format":"json"}"#;
        let parsed: ViewAsRule = serde_json::from_slice(legacy).expect("legacy parses");
        assert_eq!(parsed.mode, MatchMode::Prefix);
        assert_eq!(parsed.decode_format(), Some(DecodeFormat::Json));

        write_raw("vr-1-broken", b"{not valid json");
        ViewAsRuleManager::upsert_rule("vr-srv-init", MatchMode::Prefix, "user:", DecodeFormat::MessagePack)
            .expect("upsert");
        ViewAsRuleManager::forget_cached();
        ViewAsRuleManager::init().expect("init");

        assert_eq!(
            ViewAsRuleManager::match_format("vr-srv-init", "user:42"),
            Some(DecodeFormat::MessagePack)
        );
        assert!(raw_exists("vr-1-broken"));
    }

    #[test]
    fn specificity_precedence_prefers_exact_over_longest_prefix_suffix_over_regex() {
        setup();
        let srv = "vr-spec-srv";
        ViewAsRuleManager::upsert_rule(srv, MatchMode::Regex, "^user:.*", DecodeFormat::Xml).expect("regex");
        ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "user:", DecodeFormat::Json).expect("short prefix");
        ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "user:vip:", DecodeFormat::Hessian2)
            .expect("long prefix");
        ViewAsRuleManager::upsert_rule(srv, MatchMode::Exact, "user:vip:1", DecodeFormat::Float32Le).expect("exact");

        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:vip:1"),
            Some(DecodeFormat::Float32Le)
        );
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:vip:2"),
            Some(DecodeFormat::Hessian2)
        );
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:std:2"),
            Some(DecodeFormat::Json)
        );
        assert_eq!(ViewAsRuleManager::match_format("other-srv", "user:vip:1"), None);

        // Upserting same (server, mode, pattern) replaces format instead of duplicating.
        let id1 =
            ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "user:vip:", DecodeFormat::Cbor).expect("replace");
        let matching_count = ViewAsRuleManager::list_with_id()
            .into_iter()
            .filter(|(_, r)| r.server_id == srv && r.mode == MatchMode::Prefix && r.match_pattern == "user:vip:")
            .count();
        assert_eq!(matching_count, 1);
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:vip:2"),
            Some(DecodeFormat::Cbor)
        );

        ViewAsRuleManager::delete(&id1).expect("delete");
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:vip:2"),
            Some(DecodeFormat::Json)
        );
    }

    #[test]
    fn rename_exact_key_updates_exact_rules_and_keeps_patterns_untouched() {
        setup();
        let srv = "vr-rename-srv";
        ViewAsRuleManager::upsert_rule(srv, MatchMode::Exact, "blob:old", DecodeFormat::Float32Le).expect("exact");
        ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "blob:", DecodeFormat::ProtobufRaw).expect("prefix");

        ViewAsRuleManager::rename_exact_key(srv, "blob:old", "renamed:new").expect("rename");

        assert_eq!(
            ViewAsRuleManager::match_format(srv, "renamed:new"),
            Some(DecodeFormat::Float32Le)
        );
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "blob:old"),
            Some(DecodeFormat::ProtobufRaw)
        );
    }

    #[test]
    fn rejects_invalid_regex_empty_pattern_and_auto_format() {
        setup();
        assert!(ViewAsRuleManager::upsert_rule("s", MatchMode::Prefix, "", DecodeFormat::Json).is_err());
        assert!(ViewAsRuleManager::upsert_rule("s", MatchMode::Prefix, "k:", DecodeFormat::Auto).is_err());
        assert!(ViewAsRuleManager::upsert_rule("s", MatchMode::Regex, "[", DecodeFormat::Json).is_err());
    }
}
