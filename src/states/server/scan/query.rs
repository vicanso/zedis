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

use std::sync::Arc;

use ahash::AHashSet;
use gpui::SharedString;
use regex::Regex;

use crate::helpers::escape_glob;
use crate::states::{KeyType, QueryMode};

/// How the active query narrows already-loaded keys during tree construction.
#[derive(Clone, Debug, Default)]
pub enum KeywordMatch {
    /// Every key passes — empty keyword, or a regex that failed to compile.
    #[default]
    All,
    /// Literal substring match (`QueryMode::All` / `*kw*`).
    Contains(SharedString),
    /// Literal prefix match (`QueryMode::Prefix` / `kw*`).
    StartsWith(SharedString),
    /// Compiled regex over the whole key name (`regex_mode == true`).
    Regex(Arc<Regex>),
}

impl KeywordMatch {
    /// Returns `true` when `key` satisfies the active keyword filter.
    pub fn matches(&self, key: &str) -> bool {
        match self {
            Self::All => true,
            Self::Contains(keyword) => key.contains(keyword.as_str()),
            Self::StartsWith(keyword) => key.starts_with(keyword.as_str()),
            Self::Regex(regex) => regex.is_match(key),
        }
    }

    /// Returns the literal filter text used by single-child folder expansion,
    /// or an empty string when filtering by regex or unfiltered.
    pub fn substring(&self) -> SharedString {
        match self {
            Self::Contains(keyword) | Self::StartsWith(keyword) => keyword.clone(),
            Self::All | Self::Regex(_) => SharedString::default(),
        }
    }
}

/// Identifies which cursor track a "Load more" row in the key tree advances.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadMoreTarget {
    /// Advance the root `SCAN` cursors (`SCAN <cursor> MATCH ...`).
    Root,
    /// Advance a folder-scoped `SCAN` cursor for the canonical folder ID
    /// (without trailing separator, e.g. `"bench:rank"`).
    Folder(SharedString),
}

/// Canonical folder-scan visibility snapshot exposed across the `ZedisKeyTree`
/// seam using separator-free folder IDs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderScanSnapshot {
    scanning: AHashSet<SharedString>,
    incomplete: AHashSet<SharedString>,
    loaded: AHashSet<SharedString>,
    separator: String,
    scan_completed: bool,
}

impl FolderScanSnapshot {
    /// Creates a snapshot from canonical folder IDs and the connection's key
    /// separator.
    pub fn new(
        scanning: AHashSet<SharedString>,
        incomplete: AHashSet<SharedString>,
        loaded: AHashSet<SharedString>,
        separator: String,
        scan_completed: bool,
    ) -> Self {
        Self {
            scanning,
            incomplete,
            loaded,
            separator,
            scan_completed,
        }
    }

    /// Returns `true` when at least one lazy folder scan is currently active.
    pub fn has_scanning(&self) -> bool {
        !self.scanning.is_empty()
    }

    /// Returns `true` when any expanded/scanned folder stopped with an open
    /// cursor.
    pub fn has_incomplete(&self) -> bool {
        !self.incomplete.is_empty()
    }

    /// Returns `true` while `folder_id` has an active lazy folder scan in flight.
    pub fn is_folder_scanning(&self, folder_id: &str) -> bool {
        self.scanning.contains(folder_id)
    }

    /// Returns `true` when `folder_id` has remaining server cursors to page.
    pub fn has_load_more(&self, folder_id: &str) -> bool {
        self.incomplete.contains(folder_id)
    }

    /// Returns `true` when `folder_id` or one of its ancestor folders has been
    /// scanned to cursor `0`.
    pub fn is_folder_fully_loaded(&self, folder_id: &str) -> bool {
        self.loaded
            .iter()
            .any(|ancestor| folder_covers(ancestor.as_ref(), folder_id, &self.separator))
    }

    /// Returns `true` when the visible child count of `folder_id` is incomplete
    /// — either its own folder scan paused at the page cap or the root scan is
    /// incomplete and no ancestor folder scan completed it.
    pub fn is_folder_incomplete(&self, folder_id: &str) -> bool {
        self.incomplete.contains(folder_id) || (!self.scan_completed && !self.is_folder_fully_loaded(folder_id))
    }
}

/// Returns `true` when canonical `ancestor` covers canonical `candidate` (either
/// equal or a strict ancestor segment boundary under `separator`).
pub(super) fn folder_covers(ancestor: &str, candidate: &str, separator: &str) -> bool {
    if ancestor.is_empty() {
        return false;
    }
    candidate == ancestor
        || (!separator.is_empty()
            && candidate
                .strip_prefix(ancestor)
                .is_some_and(|rest| rest.starts_with(separator)))
}

/// Returns `true` when Redis key `key` falls inside canonical `folder_id`
/// under `separator` (matches keys prefixed by `"{folder_id}{separator}"`).
pub(super) fn folder_owns_key(folder_id: &str, key: &str, separator: &str) -> bool {
    if folder_id.is_empty() {
        return false;
    }
    if separator.is_empty() {
        return key.starts_with(folder_id);
    }
    key.strip_prefix(folder_id)
        .is_some_and(|rest| rest.starts_with(separator))
}

/// Query specification owned exclusively by [`super::KeyScan`]. Keeps keyword,
/// mode, regex toggle, native type filter, and compiled regex state coherent
/// in one place.
#[derive(Clone, Debug, Default)]
pub struct KeyQuerySpec {
    keyword: SharedString,
    query_mode: QueryMode,
    regex_mode: bool,
    type_filter: Option<KeyType>,
    compiled_regex: Option<Arc<Regex>>,
    regex_error: Option<SharedString>,
}

impl PartialEq for KeyQuerySpec {
    fn eq(&self, other: &Self) -> bool {
        self.keyword == other.keyword
            && self.query_mode == other.query_mode
            && self.regex_mode == other.regex_mode
            && self.type_filter == other.type_filter
    }
}

impl Eq for KeyQuerySpec {}

impl KeyQuerySpec {
    /// Builds a query specification and compiles any regex pattern once.
    pub fn new(keyword: SharedString, query_mode: QueryMode, regex_mode: bool, type_filter: Option<KeyType>) -> Self {
        let mut spec = Self {
            keyword,
            query_mode,
            regex_mode,
            type_filter,
            compiled_regex: None,
            regex_error: None,
        };
        spec.recompile_regex();
        spec
    }

    fn recompile_regex(&mut self) {
        if !self.regex_mode || self.keyword.is_empty() {
            self.compiled_regex = None;
            self.regex_error = None;
            return;
        }
        match Regex::new(self.keyword.as_ref()) {
            Ok(regex) => {
                self.compiled_regex = Some(Arc::new(regex));
                self.regex_error = None;
            }
            Err(err) => {
                self.compiled_regex = None;
                self.regex_error = Some(SharedString::from(err.to_string()));
            }
        }
    }

    /// Updates the keyword and recompiles the regex if regex mode is active.
    /// Returns `true` if the keyword changed.
    pub fn set_keyword(&mut self, keyword: SharedString) -> bool {
        if self.keyword == keyword {
            return false;
        }
        self.keyword = keyword;
        if self.regex_mode {
            self.recompile_regex();
        } else {
            self.compiled_regex = None;
            self.regex_error = None;
        }
        true
    }

    /// Updates the query mode. Returns `true` if it changed.
    pub fn set_query_mode(&mut self, query_mode: QueryMode) -> bool {
        if self.query_mode == query_mode {
            return false;
        }
        self.query_mode = query_mode;
        true
    }

    /// Toggles regex mode and updates the compiled regex. Returns `true` if it
    /// changed.
    pub fn set_regex_mode(&mut self, regex_mode: bool) -> bool {
        if self.regex_mode == regex_mode {
            return false;
        }
        self.regex_mode = regex_mode;
        self.recompile_regex();
        true
    }

    /// Updates the native Redis `SCAN ... TYPE` filter. Returns `true` if it
    /// changed.
    pub fn set_type_filter(&mut self, type_filter: Option<KeyType>) -> bool {
        if self.type_filter == type_filter {
            return false;
        }
        self.type_filter = type_filter;
        true
    }

    /// Clears transient server-scoped filters (`keyword`, `regex_mode`,
    /// `type_filter`) while keeping the connection's `query_mode`.
    pub fn clear_filters(&mut self) {
        self.keyword = SharedString::default();
        self.regex_mode = false;
        self.type_filter = None;
        self.compiled_regex = None;
        self.regex_error = None;
    }

    /// Returns a copy with `keyword` replaced and regex recompiled if needed.
    pub fn with_keyword(&self, keyword: SharedString) -> Self {
        Self::new(keyword, self.query_mode, self.regex_mode, self.type_filter)
    }

    /// Active search keyword text.
    pub fn keyword(&self) -> SharedString {
        self.keyword.clone()
    }

    /// Active search keyword text as `&str`.
    pub fn keyword_str(&self) -> &str {
        self.keyword.as_ref()
    }

    /// Selected query mode before regex override.
    pub fn query_mode(&self) -> QueryMode {
        self.query_mode
    }

    /// Mode under which queries actually execute: regex keywords scan `All`
    /// with `*` because Redis `SCAN` has no regex matcher.
    pub fn effective_mode(&self) -> QueryMode {
        if self.regex_mode {
            QueryMode::All
        } else {
            self.query_mode
        }
    }

    /// Whether regex keyword matching is enabled.
    pub fn regex_mode(&self) -> bool {
        self.regex_mode
    }

    /// Active Redis native key type filter, if any.
    pub fn type_filter(&self) -> Option<KeyType> {
        self.type_filter
    }

    /// Compiled regex error when `regex_mode` is on and `keyword` is invalid.
    pub fn regex_error(&self) -> Option<&SharedString> {
        self.regex_error.as_ref()
    }

    /// Precompiled regex for client-side filtering during `SCAN` and tree
    /// builds, if regex mode is active and valid.
    pub fn compiled_regex(&self) -> Option<&Arc<Regex>> {
        self.compiled_regex.as_ref()
    }

    /// Native Redis `TYPE` argument for `SCAN`, if one is selected.
    pub fn scan_type_arg(&self) -> Option<&'static str> {
        self.type_filter.and_then(|kind| kind.scan_type_name())
    }

    /// Glob pattern passed to root `SCAN ... MATCH`:
    /// - empty keyword or regex mode -> `*`
    /// - `QueryMode::Prefix` -> `{escaped}*`
    /// - `QueryMode::All` -> `*{escaped}*`
    pub fn scan_pattern(&self) -> String {
        if self.regex_mode || self.keyword.is_empty() {
            return "*".to_string();
        }
        let escaped = escape_glob(self.keyword.as_ref());
        if self.effective_mode() == QueryMode::Prefix {
            format!("{escaped}*")
        } else {
            format!("*{escaped}*")
        }
    }

    /// Returns `true` when any keyword, regex, or type filter narrows the
    /// keyspace scan.
    pub fn is_filtered(&self) -> bool {
        !self.keyword.is_empty() || self.type_filter.is_some()
    }

    /// Builds the [`KeywordMatch`] used by tree construction to filter
    /// loaded keys locally.
    pub fn keyword_match(&self) -> KeywordMatch {
        if self.keyword.is_empty() {
            return KeywordMatch::All;
        }
        if self.regex_mode {
            return match &self.compiled_regex {
                Some(regex) => KeywordMatch::Regex(regex.clone()),
                None => KeywordMatch::All,
            };
        }
        if self.effective_mode() == QueryMode::Prefix {
            KeywordMatch::StartsWith(self.keyword.clone())
        } else {
            KeywordMatch::Contains(self.keyword.clone())
        }
    }
}
