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

use super::pattern_match::{RuleIndex, RuleSpec};
use super::{MatchMode, Result, VIEW_AS_RULES_TABLE, error::Error, get_database};
#[cfg(target_family = "wasm")]
use crate::mem_store::{ReadableDatabase, ReadableTable};
#[cfg(not(target_family = "wasm"))]
use redb::{ReadableDatabase, ReadableTable};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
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

type CompiledViewAs = (ViewAsRule, DecodeFormat);
type ViewAsSpec = RuleSpec<ViewAsRule, CompiledViewAs>;

static VIEW_AS_INDEX: LazyLock<RuleIndex<ViewAsRule, CompiledViewAs>> = LazyLock::new(RuleIndex::new);
static CACHE_LOADED: AtomicBool = AtomicBool::new(false);
static NEXT_ID_SEQ: AtomicU64 = AtomicU64::new(1);
static STORE_LOCK: Mutex<()> = Mutex::new(());

fn lock_store() -> MutexGuard<'static, ()> {
    STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn to_spec(id: String, rule: ViewAsRule) -> ViewAsSpec {
    let payload = if rule.server_id.is_empty() || rule.match_pattern.is_empty() {
        None
    } else {
        rule.decode_format().map(|fmt| (rule.clone(), fmt))
    };
    RuleSpec {
        id,
        server_id: rule.server_id.clone(),
        mode: rule.mode.clone(),
        pattern: rule.match_pattern.clone(),
        raw: rule,
        payload,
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
    while VIEW_AS_INDEX.contains_id(&candidate) {
        let next = NEXT_ID_SEQ.fetch_add(1, Ordering::Relaxed);
        candidate = format!("vr-{digest:016x}-{next}");
    }
    candidate
}

pub struct ViewAsRuleManager;

impl ViewAsRuleManager {
    fn ensure_loaded() {
        if CACHE_LOADED.load(Ordering::Acquire) || get_database().is_err() {
            return;
        }
        let guard = lock_store();
        Self::ensure_loaded_locked(&guard);
    }

    fn ensure_loaded_locked(guard: &MutexGuard<'_, ()>) {
        if !CACHE_LOADED.load(Ordering::Acquire) && get_database().is_ok() {
            let _ = Self::reload_locked(guard);
        }
    }

    fn reload_locked(_guard: &MutexGuard<'_, ()>) -> Result<()> {
        let mut skipped = 0usize;
        VIEW_AS_INDEX.replace_with_loader::<Error>(|| {
            let (specs, row_skipped) = Self::read_specs_from_db()?;
            skipped = row_skipped;
            Ok(specs)
        })?;
        CACHE_LOADED.store(true, Ordering::Release);
        info!(count = VIEW_AS_INDEX.len(), skipped, "load view-as rules success");
        Ok(())
    }

    fn read_specs_from_db() -> Result<(Vec<ViewAsSpec>, usize)> {
        let db = get_database()?;
        let read_txn = db.begin_read()?;
        let table = read_txn.open_table(VIEW_AS_RULES_TABLE)?;

        let mut specs = Vec::new();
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
            specs.push(to_spec(id.to_string(), rule));
        }
        Ok((specs, skipped))
    }

    pub fn init() -> Result<()> {
        let guard = lock_store();
        Self::reload_locked(&guard)
    }

    pub fn reload() -> Result<()> {
        let guard = lock_store();
        Self::reload_locked(&guard)
    }

    pub fn list_with_id() -> Vec<(String, ViewAsRule)> {
        Self::ensure_loaded();
        let mut items = VIEW_AS_INDEX.list_raw();
        items.sort_by(|(id_a, a), (id_b, b)| {
            (
                a.server_id.as_str(),
                Reverse(a.mode.rank()),
                a.match_pattern.as_str(),
                id_a.as_str(),
            )
                .cmp(&(
                    b.server_id.as_str(),
                    Reverse(b.mode.rank()),
                    b.match_pattern.as_str(),
                    id_b.as_str(),
                ))
        });
        items
    }

    /// Lists every persisted rule belonging to `server_id`, sorted by
    /// evaluation precedence (`Exact > Prefix|Suffix > Regex`, longest
    /// pattern first, then lexicographical pattern and `id`).
    pub fn list_for_server(server_id: &str) -> Vec<(String, ViewAsRule)> {
        if server_id.is_empty() {
            return Vec::new();
        }
        Self::ensure_loaded();
        let mut items = VIEW_AS_INDEX.filter_raw(|_, r| r.server_id == server_id);
        items.sort_by(|(id_a, a), (id_b, b)| {
            (
                Reverse(a.mode.rank()),
                Reverse(a.match_pattern.len()),
                a.match_pattern.as_str(),
                id_a.as_str(),
            )
                .cmp(&(
                    Reverse(b.mode.rank()),
                    Reverse(b.match_pattern.len()),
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
        VIEW_AS_INDEX.match_with(server_id, key, |rule| {
            (rule.id.clone(), rule.payload.0.clone(), rule.payload.1)
        })
    }

    pub fn match_format(server_id: &str, key: &str) -> Option<DecodeFormat> {
        if server_id.is_empty() || key.is_empty() {
            return None;
        }
        Self::ensure_loaded();
        VIEW_AS_INDEX.match_with(server_id, key, |rule| rule.payload.1)
    }

    pub fn upsert(id: &str, rule: ViewAsRule) -> Result<()> {
        let format = validate_rule(id, &rule)?;
        let guard = lock_store();
        Self::ensure_loaded_locked(&guard);
        let db = get_database()?;
        let payload = serde_json::to_vec(&rule)?;
        let write_txn = db.begin_write()?;
        {
            let mut table = write_txn.open_table(VIEW_AS_RULES_TABLE)?;
            table.insert(id, payload.as_slice())?;
        }
        write_txn.commit()?;
        VIEW_AS_INDEX.upsert(RuleSpec {
            id: id.to_string(),
            server_id: rule.server_id.clone(),
            mode: rule.mode.clone(),
            pattern: rule.match_pattern.clone(),
            payload: Some((rule.clone(), format)),
            raw: rule,
        });
        Ok(())
    }

    /// Creates or replaces the persisted rule matching the exact tuple
    /// `(server_id, mode, match_pattern)` and returns its store `id`.
    pub fn upsert_rule(server_id: &str, mode: MatchMode, match_pattern: &str, format: DecodeFormat) -> Result<String> {
        Self::save_rule(None, server_id, mode, match_pattern, format)
    }

    /// Creates or updates a persisted rule, returning its store `id`.
    ///
    /// When `existing_id` is `Some(id)` (referring to an existing rule on
    /// `server_id`), updates that rule record in place instead of leaving the
    /// old rule behind to shadow a widened `(mode, match_pattern)`. Any other
    /// rule on `server_id` already carrying the new `(mode, match_pattern)` is
    /// removed in the same write transaction so duplicates cannot shadow the
    /// update.
    pub fn save_rule(
        existing_id: Option<&str>,
        server_id: &str,
        mode: MatchMode,
        match_pattern: &str,
        format: DecodeFormat,
    ) -> Result<String> {
        let guard = lock_store();
        Self::ensure_loaded_locked(&guard);
        let rule = ViewAsRule {
            server_id: server_id.to_string(),
            match_pattern: match_pattern.to_string(),
            mode: mode.clone(),
            format: format.id().to_string(),
        };
        let replace_id = existing_id.filter(|id| {
            !id.is_empty()
                && !VIEW_AS_INDEX
                    .filter_raw(|entry_id, r| entry_id == *id && r.server_id == server_id)
                    .is_empty()
        });
        let duplicate_ids: Vec<String> = VIEW_AS_INDEX
            .filter_raw(|_, r| r.server_id == server_id && r.mode == mode && r.match_pattern == match_pattern)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let target_id = replace_id
            .map(str::to_string)
            .or_else(|| duplicate_ids.iter().min().cloned())
            .unwrap_or_else(|| allocate_rule_id(server_id, &mode, match_pattern));
        let validated_format = validate_rule(&target_id, &rule)?;
        let superseded_ids: Vec<String> = duplicate_ids.into_iter().filter(|id| id != &target_id).collect();

        let db = get_database()?;
        let payload = serde_json::to_vec(&rule)?;
        let write_txn = db.begin_write()?;
        {
            let mut table = write_txn.open_table(VIEW_AS_RULES_TABLE)?;
            for id in &superseded_ids {
                table.remove(id.as_str())?;
            }
            table.insert(target_id.as_str(), payload.as_slice())?;
        }
        write_txn.commit()?;

        VIEW_AS_INDEX.apply_mutations(&superseded_ids, vec![to_spec(target_id.clone(), rule)]);
        let _ = validated_format;
        Ok(target_id)
    }

    pub fn delete(id: &str) -> Result<()> {
        let guard = lock_store();
        Self::ensure_loaded_locked(&guard);
        let db = get_database()?;
        let write_txn = db.begin_write()?;
        {
            let mut table = write_txn.open_table(VIEW_AS_RULES_TABLE)?;
            table.remove(id)?;
        }
        write_txn.commit()?;
        VIEW_AS_INDEX.remove(id);
        Ok(())
    }

    /// Follows key renames for `MatchMode::Exact` bindings on `server_id`.
    pub fn rename_exact_key(server_id: &str, old_key: &str, new_key: &str) -> Result<()> {
        if server_id.is_empty() || old_key.is_empty() || new_key.is_empty() || old_key == new_key {
            return Ok(());
        }
        let guard = lock_store();
        Self::ensure_loaded_locked(&guard);
        let mut source_rules = VIEW_AS_INDEX
            .filter_raw(|_, r| r.server_id == server_id && r.mode == MatchMode::Exact && r.match_pattern == old_key);
        if source_rules.is_empty() {
            return Ok(());
        }
        let superseded_target_ids: Vec<String> = VIEW_AS_INDEX
            .filter_raw(|_, r| r.server_id == server_id && r.mode == MatchMode::Exact && r.match_pattern == new_key)
            .into_iter()
            .map(|(id, _)| id)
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

        let upserts = source_rules.into_iter().map(|(id, rule)| to_spec(id, rule)).collect();
        VIEW_AS_INDEX.apply_mutations(&superseded_target_ids, upserts);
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
        let good_id =
            ViewAsRuleManager::upsert_rule("vr-srv-init", MatchMode::Prefix, "user:", DecodeFormat::MessagePack)
                .expect("upsert");
        VIEW_AS_INDEX.remove(&good_id);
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

    #[test]
    fn deterministic_tie_breaking_by_id_and_reload_sync_across_insert_orders() {
        setup();
        let srv = "vr-tie-srv";
        let rules = [
            ("vr-tie-re", "^user:.*", MatchMode::Regex, DecodeFormat::Xml),
            ("vr-tie-short", "user:", MatchMode::Prefix, DecodeFormat::Json),
            (
                "vr-tie-long",
                "user:profile:",
                MatchMode::Prefix,
                DecodeFormat::Hessian2,
            ),
            ("vr-tie-b", ":item", MatchMode::Suffix, DecodeFormat::Cbor),
            ("vr-tie-a", "item:", MatchMode::Prefix, DecodeFormat::MessagePack),
            ("vr-tie-exact", "user:admin", MatchMode::Exact, DecodeFormat::Float32Le),
        ];

        for (id, pattern, mode, format) in &rules {
            let rule = ViewAsRule {
                server_id: srv.to_string(),
                match_pattern: pattern.to_string(),
                mode: mode.clone(),
                format: format.id().to_string(),
            };
            ViewAsRuleManager::upsert(id, rule).expect("upsert");
        }
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:admin"),
            Some(DecodeFormat::Float32Le)
        );
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:profile:42"),
            Some(DecodeFormat::Hessian2)
        );
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:guest"),
            Some(DecodeFormat::Json)
        );
        assert_eq!(
            ViewAsRuleManager::match_rule(srv, "item::item").map(|(id, _, fmt)| (id, fmt)),
            Some(("vr-tie-a".to_string(), DecodeFormat::MessagePack))
        );

        // Re-insert in reverse order and confirm identical resolution.
        for (id, _, _, _) in &rules {
            ViewAsRuleManager::delete(id).expect("delete");
        }
        for (id, pattern, mode, format) in rules.iter().rev() {
            let rule = ViewAsRule {
                server_id: srv.to_string(),
                match_pattern: pattern.to_string(),
                mode: mode.clone(),
                format: format.id().to_string(),
            };
            ViewAsRuleManager::upsert(id, rule).expect("upsert rev");
        }
        assert_eq!(
            ViewAsRuleManager::match_rule(srv, "item::item").map(|(id, _, fmt)| (id, fmt)),
            Some(("vr-tie-a".to_string(), DecodeFormat::MessagePack))
        );
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:admin"),
            Some(DecodeFormat::Float32Le)
        );

        // Reload and re-init keep index synchronized.
        ViewAsRuleManager::reload().expect("reload");
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:profile:42"),
            Some(DecodeFormat::Hessian2)
        );
        VIEW_AS_INDEX.remove("vr-tie-exact");
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:admin"),
            Some(DecodeFormat::Json)
        );
        ViewAsRuleManager::init().expect("re-init");
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:admin"),
            Some(DecodeFormat::Float32Le)
        );

        // Deleting prefix falls back deterministically to regex.
        ViewAsRuleManager::delete("vr-tie-short").expect("delete short");
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:guest"),
            Some(DecodeFormat::Xml)
        );

        for (id, _, _, _) in &rules {
            let _ = ViewAsRuleManager::delete(id);
        }
    }

    #[test]
    fn list_for_server_filters_and_sorts_by_specificity() {
        setup();
        let srv_a = "vr-list-srv-a";
        let srv_b = "vr-list-srv-b";
        let re_id = ViewAsRuleManager::upsert_rule(srv_a, MatchMode::Regex, "^user:.*", DecodeFormat::Xml).expect("re");
        let short_id =
            ViewAsRuleManager::upsert_rule(srv_a, MatchMode::Prefix, "user:", DecodeFormat::Json).expect("short");
        let long_id =
            ViewAsRuleManager::upsert_rule(srv_a, MatchMode::Prefix, "user:vip:", DecodeFormat::Cbor).expect("long");
        let exact_id = ViewAsRuleManager::upsert_rule(srv_a, MatchMode::Exact, "user:vip:1", DecodeFormat::Float32Le)
            .expect("exact");
        let other_id =
            ViewAsRuleManager::upsert_rule(srv_b, MatchMode::Prefix, "other:", DecodeFormat::Json).expect("other");

        let listed: Vec<(String, MatchMode, String)> = ViewAsRuleManager::list_for_server(srv_a)
            .into_iter()
            .map(|(id, r)| (id, r.mode, r.match_pattern))
            .collect();
        assert_eq!(
            listed,
            vec![
                (exact_id.clone(), MatchMode::Exact, "user:vip:1".to_string()),
                (long_id.clone(), MatchMode::Prefix, "user:vip:".to_string()),
                (short_id.clone(), MatchMode::Prefix, "user:".to_string()),
                (re_id.clone(), MatchMode::Regex, "^user:.*".to_string()),
            ]
        );
        assert!(ViewAsRuleManager::list_for_server("").is_empty());
        assert_eq!(ViewAsRuleManager::list_for_server(srv_b).len(), 1);

        for id in [re_id, short_id, long_id, exact_id, other_id] {
            let _ = ViewAsRuleManager::delete(&id);
        }
    }

    #[test]
    fn save_rule_updates_existing_id_in_place_and_replaces_colliding_rule() {
        setup();
        let srv = "vr-save-in-place";
        let exact_id = ViewAsRuleManager::upsert_rule(srv, MatchMode::Exact, "user:vip:1", DecodeFormat::Float32Le)
            .expect("exact");
        let broad_id =
            ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "user:", DecodeFormat::Json).expect("broad");

        // Widening exact_id from Exact("user:vip:1") to Prefix("user:vip:") updates
        // that rule ID in place so no stale Exact rule remains to shadow it.
        let updated_id =
            ViewAsRuleManager::save_rule(Some(&exact_id), srv, MatchMode::Prefix, "user:vip:", DecodeFormat::Cbor)
                .expect("widen");
        assert_eq!(updated_id, exact_id);
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:vip:1"),
            Some(DecodeFormat::Cbor)
        );
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:vip:2"),
            Some(DecodeFormat::Cbor)
        );
        assert_eq!(ViewAsRuleManager::list_for_server(srv).len(), 2);

        // Invalid edit must fail without deleting either rule.
        assert!(ViewAsRuleManager::save_rule(Some(&exact_id), srv, MatchMode::Regex, "[", DecodeFormat::Cbor).is_err());
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:vip:1"),
            Some(DecodeFormat::Cbor)
        );

        // Widening further into an already-existing (mode, pattern) supersedes
        // the colliding duplicate instead of leaving two rules for "user:".
        let merged_id = ViewAsRuleManager::save_rule(
            Some(&exact_id),
            srv,
            MatchMode::Prefix,
            "user:",
            DecodeFormat::MessagePack,
        )
        .expect("merge into broad");
        assert_eq!(merged_id, exact_id);
        let remaining = ViewAsRuleManager::list_for_server(srv);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].0, exact_id);
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:vip:1"),
            Some(DecodeFormat::MessagePack)
        );
        assert_eq!(
            ViewAsRuleManager::match_format(srv, "user:std:1"),
            Some(DecodeFormat::MessagePack)
        );

        let _ = ViewAsRuleManager::delete(&exact_id);
        let _ = ViewAsRuleManager::delete(&broad_id);
    }

    #[test]
    fn concurrent_reloads_never_resurrect_deleted_rules_or_drop_matches() {
        use std::sync::Barrier;

        struct FinishOnDrop<'a>(&'a AtomicBool);
        impl Drop for FinishOnDrop<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        setup();
        let srv = "vr-concurrent-race-srv";
        let base_id =
            ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "user:", DecodeFormat::Json).expect("base prefix");
        let done = AtomicBool::new(false);
        let barrier = Barrier::new(6);

        std::thread::scope(|s| {
            let mut workers = Vec::with_capacity(5);
            for _ in 0..4 {
                workers.push(s.spawn(|| {
                    barrier.wait();
                    while !done.load(Ordering::Acquire) {
                        ViewAsRuleManager::init().expect("init");
                        std::thread::yield_now();
                    }
                }));
            }
            workers.push(s.spawn(|| {
                barrier.wait();
                while !done.load(Ordering::Acquire) {
                    assert_eq!(
                        ViewAsRuleManager::match_format(srv, "user:std:1"),
                        Some(DecodeFormat::Json)
                    );
                    ViewAsRuleManager::reload().expect("reload");
                }
            }));

            let writer = s.spawn(|| {
                let _finish = FinishOnDrop(&done);
                barrier.wait();
                for _ in 0..50 {
                    let id = ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "user:vip:", DecodeFormat::Cbor)
                        .expect("upsert");
                    assert_eq!(
                        ViewAsRuleManager::match_format(srv, "user:vip:2"),
                        Some(DecodeFormat::Cbor)
                    );
                    ViewAsRuleManager::delete(&id).expect("delete");
                    assert_eq!(
                        ViewAsRuleManager::match_format(srv, "user:vip:2"),
                        Some(DecodeFormat::Json)
                    );
                }
            });

            writer.join().expect("writer thread");
            for worker in workers {
                worker.join().expect("worker thread");
            }
        });

        let _ = ViewAsRuleManager::delete(&base_id);
    }
}
