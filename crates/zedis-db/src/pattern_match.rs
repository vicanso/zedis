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

//! Shared key-pattern matching modes and pre-compiled per-server rule indexing.

use dashmap::DashMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum MatchMode {
    #[default]
    Prefix,
    Suffix,
    Regex,
    Exact,
}

impl MatchMode {
    /// Specificity precedence rank: `Exact` (3) > `Prefix`/`Suffix` (2) > `Regex` (1).
    pub(crate) fn rank(&self) -> u8 {
        match self {
            MatchMode::Exact => 3,
            MatchMode::Prefix | MatchMode::Suffix => 2,
            MatchMode::Regex => 1,
        }
    }

    #[cfg(test)]
    pub(crate) fn matches(&self, pattern: &str, key: &str) -> bool {
        match self {
            MatchMode::Exact => key == pattern,
            MatchMode::Prefix => key.starts_with(pattern),
            MatchMode::Suffix => key.ends_with(pattern),
            MatchMode::Regex => Regex::new(pattern).ok().is_some_and(|re| re.is_match(key)),
        }
    }
}

impl From<usize> for MatchMode {
    fn from(value: usize) -> Self {
        match value {
            1 => MatchMode::Suffix,
            2 => MatchMode::Regex,
            3 => MatchMode::Exact,
            _ => MatchMode::Prefix,
        }
    }
}

impl From<MatchMode> for usize {
    fn from(value: MatchMode) -> Self {
        match value {
            MatchMode::Prefix => 0,
            MatchMode::Suffix => 1,
            MatchMode::Regex => 2,
            MatchMode::Exact => 3,
        }
    }
}

/// Pre-compiled rule entry kept inside a per-`server_id` sorted slice.
#[derive(Debug, Clone)]
pub(crate) struct CompiledRule<T> {
    pub id: String,
    pub mode: MatchMode,
    pub pattern: String,
    regex: Option<Regex>,
    pub payload: T,
}

impl<T> CompiledRule<T> {
    pub(crate) fn new(id: String, mode: MatchMode, pattern: String, payload: T) -> Self {
        let regex = (mode == MatchMode::Regex).then(|| Regex::new(&pattern).ok()).flatten();
        Self {
            id,
            mode,
            pattern,
            regex,
            payload,
        }
    }

    pub(crate) fn matches(&self, key: &str) -> bool {
        match self.mode {
            MatchMode::Exact => key == self.pattern,
            MatchMode::Prefix => key.starts_with(&self.pattern),
            MatchMode::Suffix => key.ends_with(&self.pattern),
            MatchMode::Regex => self.regex.as_ref().is_some_and(|re| re.is_match(key)),
        }
    }
}

/// Input specification for inserting or updating a rule inside [`RuleIndex`].
pub(crate) struct RuleSpec<R, T> {
    pub id: String,
    pub server_id: String,
    pub mode: MatchMode,
    pub pattern: String,
    pub raw: R,
    pub payload: Option<T>,
}

struct StoredEntry<R, T> {
    server_id: String,
    raw: R,
    compiled: Option<CompiledRule<T>>,
}

impl<R, T> RuleSpec<R, T> {
    fn into_entry(self) -> (String, StoredEntry<R, T>) {
        let compiled = self
            .payload
            .filter(|_| !self.server_id.is_empty())
            .map(|payload| CompiledRule::new(self.id.clone(), self.mode, self.pattern, payload));
        (
            self.id,
            StoredEntry {
                server_id: self.server_id,
                raw: self.raw,
                compiled,
            },
        )
    }
}

/// Thread-safe per-`server_id` rule index with pre-compiled regexes and
/// deterministic specificity ordering (`Exact > Prefix|Suffix > Regex`,
/// longest pattern, smallest `id`).
pub(crate) struct RuleIndex<R, T> {
    entries: Mutex<HashMap<String, StoredEntry<R, T>>>,
    by_server: DashMap<String, Arc<[CompiledRule<T>]>>,
}

impl<R, T> Default for RuleIndex<R, T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<R, T> RuleIndex<R, T> {
    pub(crate) fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            by_server: DashMap::new(),
        }
    }

    fn lock_entries(&self) -> MutexGuard<'_, HashMap<String, StoredEntry<R, T>>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Evaluates pre-sorted rules for `server_id` against `key` in O(1) server
    /// lookup without regex compilation or heap allocation on misses.
    pub(crate) fn match_with<U>(
        &self,
        server_id: &str,
        key: &str,
        map: impl FnOnce(&CompiledRule<T>) -> U,
    ) -> Option<U> {
        if server_id.is_empty() {
            return None;
        }
        let rules = self.by_server.get(server_id)?;
        rules.iter().find(|rule| rule.matches(key)).map(map)
    }

    pub(crate) fn clear(&self) {
        let mut entries = self.lock_entries();
        entries.clear();
        self.by_server.clear();
    }

    pub(crate) fn len(&self) -> usize {
        self.lock_entries().len()
    }

    pub(crate) fn contains_id(&self, id: &str) -> bool {
        self.lock_entries().contains_key(id)
    }
}

impl<R: Clone, T> RuleIndex<R, T> {
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn get_raw(&self, id: &str) -> Option<R> {
        self.lock_entries().get(id).map(|e| e.raw.clone())
    }

    pub(crate) fn list_raw(&self) -> Vec<(String, R)> {
        self.lock_entries()
            .iter()
            .map(|(id, e)| (id.clone(), e.raw.clone()))
            .collect()
    }

    pub(crate) fn filter_raw(&self, mut pred: impl FnMut(&str, &R) -> bool) -> Vec<(String, R)> {
        self.lock_entries()
            .iter()
            .filter(|(id, e)| pred(id.as_str(), &e.raw))
            .map(|(id, e)| (id.clone(), e.raw.clone()))
            .collect()
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn snapshot_values(&self) -> Vec<R> {
        self.lock_entries().values().map(|e| e.raw.clone()).collect()
    }
}

impl<R, T: Clone> RuleIndex<R, T> {
    pub(crate) fn upsert(&self, spec: RuleSpec<R, T>) {
        let (id, entry) = spec.into_entry();
        let mut entries = self.lock_entries();
        let mut affected = vec![entry.server_id.clone()];
        if let Some(prev) = entries.insert(id, entry) {
            affected.push(prev.server_id);
        }
        rebuild_servers(&entries, &self.by_server, affected);
    }

    pub(crate) fn remove(&self, id: &str) -> bool {
        let mut entries = self.lock_entries();
        let Some(removed) = entries.remove(id) else {
            return false;
        };
        rebuild_servers(&entries, &self.by_server, [removed.server_id]);
        true
    }

    pub(crate) fn apply_mutations(&self, remove_ids: &[String], upserts: Vec<RuleSpec<R, T>>) {
        let compiled: Vec<(String, StoredEntry<R, T>)> = upserts.into_iter().map(RuleSpec::into_entry).collect();
        let mut entries = self.lock_entries();
        let mut affected = Vec::with_capacity(remove_ids.len() + compiled.len() * 2);
        for id in remove_ids {
            if let Some(removed) = entries.remove(id.as_str()) {
                affected.push(removed.server_id);
            }
        }
        for (id, entry) in compiled {
            affected.push(entry.server_id.clone());
            if let Some(prev) = entries.insert(id, entry) {
                affected.push(prev.server_id);
            }
        }
        rebuild_servers(&entries, &self.by_server, affected);
    }

    pub(crate) fn upsert_batch(&self, upserts: Vec<RuleSpec<R, T>>) {
        self.apply_mutations(&[], upserts);
    }

    pub(crate) fn replace_with_loader<E>(
        &self,
        loader: impl FnOnce() -> Result<Vec<RuleSpec<R, T>>, E>,
    ) -> Result<(), E> {
        let mut entries = self.lock_entries();
        let specs = loader()?;
        let mut new_entries = HashMap::with_capacity(specs.len());
        let mut grouped: HashMap<String, Vec<CompiledRule<T>>> = HashMap::new();
        for spec in specs {
            let (id, entry) = spec.into_entry();
            if let Some(compiled) = &entry.compiled {
                grouped
                    .entry(entry.server_id.clone())
                    .or_default()
                    .push(compiled.clone());
            }
            new_entries.insert(id, entry);
        }
        *entries = new_entries;
        self.by_server.retain(|srv, _| grouped.contains_key(srv));
        for (srv, mut rules) in grouped {
            sort_compiled_rules(&mut rules);
            self.by_server.insert(srv, Arc::from(rules));
        }
        Ok(())
    }
}

fn sort_compiled_rules<T>(rules: &mut [CompiledRule<T>]) {
    rules.sort_by(|a, b| {
        (Reverse(a.mode.rank()), Reverse(a.pattern.len()), a.id.as_str()).cmp(&(
            Reverse(b.mode.rank()),
            Reverse(b.pattern.len()),
            b.id.as_str(),
        ))
    });
}

fn rebuild_servers<R, T: Clone>(
    entries: &HashMap<String, StoredEntry<R, T>>,
    by_server: &DashMap<String, Arc<[CompiledRule<T>]>>,
    servers: impl IntoIterator<Item = String>,
) {
    let unique_servers: HashSet<String> = servers.into_iter().filter(|s| !s.is_empty()).collect();
    if unique_servers.is_empty() {
        return;
    }
    let mut grouped: HashMap<String, Vec<CompiledRule<T>>> = HashMap::new();
    for entry in entries.values() {
        if unique_servers.contains(&entry.server_id)
            && let Some(compiled) = &entry.compiled
        {
            grouped
                .entry(entry.server_id.clone())
                .or_default()
                .push(compiled.clone());
        }
    }
    for server_id in unique_servers {
        match grouped.remove(&server_id) {
            Some(mut rules) if !rules.is_empty() => {
                sort_compiled_rules(&mut rules);
                by_server.insert(server_id, Arc::from(rules));
            }
            _ => {
                by_server.remove(&server_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(id: &str, server_id: &str, mode: MatchMode, pattern: &str) -> RuleSpec<&'static str, &'static str> {
        RuleSpec {
            id: id.to_string(),
            server_id: server_id.to_string(),
            mode,
            pattern: pattern.to_string(),
            raw: "raw",
            payload: Some("ok"),
        }
    }

    #[test]
    fn deterministic_precedence_and_tie_breaking_across_insertion_orders() {
        let rules = [
            ("r-regex-short", MatchMode::Regex, "^user:.*"),
            ("r-regex-long", MatchMode::Regex, "^user:admin.*"),
            ("r-prefix-short", MatchMode::Prefix, "user:"),
            ("r-prefix-long", MatchMode::Prefix, "user:profile:"),
            ("r-suffix-tie-b", MatchMode::Suffix, ":admin"),
            ("r-prefix-tie-a", MatchMode::Prefix, "user:a"),
            ("r-exact", MatchMode::Exact, "user:admin"),
        ];

        for order in [
            vec![0, 1, 2, 3, 4, 5, 6],
            vec![6, 5, 4, 3, 2, 1, 0],
            vec![2, 6, 0, 5, 3, 1, 4],
        ] {
            let index = RuleIndex::new();
            for idx in order {
                let (id, mode, pattern) = &rules[idx];
                index.upsert(spec(id, "srv-1", mode.clone(), pattern));
            }

            assert_eq!(
                index.match_with("srv-1", "user:admin", |r| r.id.clone()).as_deref(),
                Some("r-exact")
            );
            assert_eq!(
                index
                    .match_with("srv-1", "user:profile:42", |r| r.id.clone())
                    .as_deref(),
                Some("r-prefix-long")
            );
            assert_eq!(
                index
                    .match_with("srv-1", "user:alice:admin", |r| r.id.clone())
                    .as_deref(),
                Some("r-prefix-tie-a")
            );
            assert_eq!(
                index.match_with("srv-1", "user:bob", |r| r.id.clone()).as_deref(),
                Some("r-prefix-short")
            );
            assert_eq!(index.match_with("srv-2", "user:admin", |r| r.id.clone()), None);
        }

        // Tie-break equal mode rank and pattern length by lexicographically smallest id.
        let tie_index = RuleIndex::new();
        tie_index.upsert(spec("id-b", "srv-tie", MatchMode::Prefix, "user:"));
        tie_index.upsert(spec("id-a", "srv-tie", MatchMode::Suffix, ":item"));
        assert_eq!(
            tie_index
                .match_with("srv-tie", "user:item", |r| r.id.clone())
                .as_deref(),
            Some("id-a")
        );
    }

    #[test]
    fn mutations_moves_deletes_and_reload_keep_index_synced() {
        let index = RuleIndex::new();
        index.upsert(spec("r1", "srv-a", MatchMode::Prefix, "k:"));
        index.upsert(spec("r2", "srv-a", MatchMode::Regex, "[unclosed"));
        assert_eq!(
            index.match_with("srv-a", "k:1", |r| r.id.clone()).as_deref(),
            Some("r1")
        );
        assert_eq!(index.match_with("srv-a", "other", |r| r.id.clone()), None);

        // Moving r1 to srv-b removes it from srv-a.
        index.upsert(spec("r1", "srv-b", MatchMode::Prefix, "k:"));
        assert_eq!(index.match_with("srv-a", "k:1", |r| r.id.clone()), None);
        assert_eq!(
            index.match_with("srv-b", "k:1", |r| r.id.clone()).as_deref(),
            Some("r1")
        );

        assert!(index.remove("r1"));
        assert!(!index.remove("r1"));
        assert_eq!(index.match_with("srv-b", "k:1", |r| r.id.clone()), None);

        index
            .replace_with_loader(|| Ok::<_, ()>(vec![spec("r3", "srv-c", MatchMode::Exact, "exact:k")]))
            .expect("replace");
        assert!(!index.contains_id("r2"));
        assert_eq!(
            index.match_with("srv-c", "exact:k", |r| r.id.clone()).as_deref(),
            Some("r3")
        );

        index.clear();
        assert_eq!(index.len(), 0);
        assert_eq!(index.match_with("srv-c", "exact:k", |r| r.id.clone()), None);
    }
}
