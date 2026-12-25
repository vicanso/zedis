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

//! Pure key-tree construction: SCAN snapshot + local metadata in,
//! ordered `KeyTreeItem` rows out. No gpui entities — everything here
//! is unit-tested at the bottom of the file.

use super::*;
use imbl::{ordmap::Iter as OrdMapIter, shared_ptr::DefaultSharedPtr};
use regex::Regex;
use zedis_core::string::natural_cmp;

/// When a tag-colour filter is active, derive the input key list
/// **directly from local metadata** rather than from the SCAN snapshot.
/// SCAN is paginated and bounded — until it completes, the snapshot is
/// a strict subset of the server's keyspace, so filtering after the
/// scan would silently hide tagged keys that haven't been scanned yet.
///
/// For each tagged key we try to recover its `KeyType` from the SCAN
/// snapshot (a lookup in the loaded map). Keys outside the snapshot fall back to `KeyType::Unknown` —
/// the subsequent local AND with a type filter drops those (so tag
/// rows cannot bypass `SCAN TYPE`). Keys that have been deleted on the
/// server but still carry local metadata also show up this way when no
/// type filter is set; that's intentional, since the loud "this key is
/// gone" feedback helps the user spot dangling annotations.
pub(super) fn build_tagged_keys_list(
    color: TagColor,
    snapshot_keys: &LoadedKeys,
    metadata: &std::collections::HashMap<String, KeyMetadata>,
) -> Vec<(SharedString, KeyType)> {
    // A lookup in the snapshot per tagged key, O(log N) each — the loaded
    // set is a map already, so there is no index of all N keys to build.
    let mut tagged: Vec<(SharedString, KeyType)> = metadata
        .iter()
        .filter(|(_, m)| m.tag == Some(color))
        .map(|(key, _)| {
            let key_type = snapshot_keys.get(key.as_str()).copied().unwrap_or(KeyType::Unknown);
            (SharedString::from(key.clone()), key_type)
        })
        .collect();
    // `new_key_tree_items` requires sorted input (the snapshot path is
    // pre-sorted at cache time); HashMap iteration order is not. Cheap:
    // only this colour's tagged keys, dozens-to-hundreds.
    tagged.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
    tagged
}

pub(super) enum KeyTreeSource<'a> {
    Snapshot(&'a LoadedKeys),
    Filtered(Vec<(SharedString, KeyType)>),
}

pub(super) enum KeyTreeSourceIter<'a> {
    Snapshot(OrdMapIter<'a, SharedString, KeyType, DefaultSharedPtr>),
    Filtered(std::slice::Iter<'a, (SharedString, KeyType)>),
}

impl<'a> Iterator for KeyTreeSourceIter<'a> {
    type Item = (&'a SharedString, KeyType);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Snapshot(iter) => iter.next().map(|(k, t)| (k, *t)),
            Self::Filtered(iter) => iter.next().map(|(k, t)| (k, *t)),
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Snapshot(iter) => iter.size_hint(),
            Self::Filtered(iter) => iter.size_hint(),
        }
    }
}

impl<'a> KeyTreeSource<'a> {
    fn is_sorted(&self) -> bool {
        match self {
            KeyTreeSource::Snapshot(_) => true,
            KeyTreeSource::Filtered(keys) => keys.is_sorted_by(|(a, _), (b, _)| a <= b),
        }
    }

    #[inline]
    fn iter(&self) -> KeyTreeSourceIter<'_> {
        match self {
            KeyTreeSource::Snapshot(keys) => KeyTreeSourceIter::Snapshot(keys.iter()),
            KeyTreeSource::Filtered(keys) => KeyTreeSourceIter::Filtered(keys.iter()),
        }
    }

    /// Yields only keys starting with one of the sorted, mutually disjoint
    /// `prefixes`, using `O(log N)` range seeks instead of a full keyspace walk.
    fn iter_under_prefixes<'b>(&'a self, prefixes: &'b [String]) -> Vec<&'a str> {
        let mut out = Vec::new();
        for pfx in prefixes {
            let pfx_str = pfx.as_str();
            match self {
                KeyTreeSource::Snapshot(keys) => {
                    let start_key = SharedString::from(pfx.clone());
                    for (k, _) in keys.range(start_key..).take_while(|(k, _)| k.starts_with(pfx_str)) {
                        out.push(k.as_ref());
                    }
                }
                KeyTreeSource::Filtered(keys) => {
                    let start = keys.partition_point(|(k, _)| k.as_ref() < pfx_str);
                    for (k, _) in keys[start..].iter().take_while(|(k, _)| k.starts_with(pfx_str)) {
                        out.push(k.as_ref());
                    }
                }
            }
        }
        out
    }
}

impl From<Vec<(SharedString, KeyType)>> for KeyTreeSource<'_> {
    fn from(keys: Vec<(SharedString, KeyType)>) -> Self {
        Self::Filtered(keys)
    }
}

fn matches_local_filters(
    key: &SharedString,
    key_type: KeyType,
    type_filter: Option<KeyType>,
    tag_filter: Option<TagColor>,
    ttl_filter: TtlFilter,
    key_ttls: &LoadedKeyTtls,
    metadata: &std::collections::HashMap<String, KeyMetadata>,
) -> bool {
    if let Some(want) = type_filter
        && !key_type.matches_filter(want)
    {
        return false;
    }
    if let Some(want) = tag_filter {
        let tag = metadata.get(key.as_ref()).and_then(|m| m.tag);
        if tag != Some(want) {
            return false;
        }
    }
    if !matches!(ttl_filter, TtlFilter::All) {
        let ttl = key_ttls.get(key).copied();
        if !ttl_filter.matches(ttl) {
            return false;
        }
    }
    true
}

/// Streams from the sorted `LoadedKeys` snapshot with zero cloning whenever no
/// tag filter is active and no local type/TTL narrowing is required; otherwise
/// collects only the matching `(SharedString, KeyType)` pairs.
pub(super) fn build_key_tree_source<'a>(
    keys_snapshot: &'a LoadedKeys,
    type_filter: Option<KeyType>,
    tag_filter: Option<TagColor>,
    ttl_filter: TtlFilter,
    key_ttls: &LoadedKeyTtls,
    metadata: &std::collections::HashMap<String, KeyMetadata>,
) -> KeyTreeSource<'a> {
    if let Some(color) = tag_filter {
        let tagged = build_tagged_keys_list(color, keys_snapshot, metadata);
        return KeyTreeSource::Filtered(apply_local_key_filters(
            tagged,
            type_filter,
            tag_filter,
            ttl_filter,
            key_ttls,
            metadata,
        ));
    }
    if type_filter.is_none() && matches!(ttl_filter, TtlFilter::All) {
        return KeyTreeSource::Snapshot(keys_snapshot);
    }
    let filtered = keys_snapshot
        .iter()
        .filter(|(key, key_type)| {
            matches_local_filters(key, **key_type, type_filter, None, ttl_filter, key_ttls, metadata)
        })
        .map(|(key, key_type)| (key.clone(), *key_type))
        .collect();
    KeyTreeSource::Filtered(filtered)
}

/// Local AND over the candidate key list (already obtained from SCAN
/// and/or the local tag index). Does **not** issue Redis commands —
/// type may still have been narrowed server-side via `SCAN TYPE`.
///
/// Dimensions (any `None` / `All` is a no-op for that axis):
/// - `type_filter`: exact `KeyType` match (one probabilistic filter
///   matches every sketch kind); `Unknown` never matches
/// - `tag_filter`: exact local metadata tag colour
/// - `ttl_filter`: cached TTL range (missing / `-2` never match)
pub(super) fn apply_local_key_filters(
    keys: Vec<(SharedString, KeyType)>,
    type_filter: Option<KeyType>,
    tag_filter: Option<TagColor>,
    ttl_filter: TtlFilter,
    key_ttls: &LoadedKeyTtls,
    metadata: &std::collections::HashMap<String, KeyMetadata>,
) -> Vec<(SharedString, KeyType)> {
    if type_filter.is_none() && tag_filter.is_none() && matches!(ttl_filter, TtlFilter::All) {
        return keys;
    }
    keys.into_iter()
        .filter(|(key, key_type)| {
            matches_local_filters(key, *key_type, type_filter, tag_filter, ttl_filter, key_ttls, metadata)
        })
        .collect()
}

/// Index into [`TagColor::ALL`] / a fixed 6-slot histogram.
pub(super) fn tag_color_index(color: TagColor) -> usize {
    TagColor::ALL.iter().position(|&c| c == color).unwrap_or(0)
}

/// How many keys carry each tag colour present, in `TagColor::ALL` order.
pub(super) type TagCounts = Vec<(TagColor, u32)>;

/// Resolve a per-colour histogram into (mode colour, is_mixed, the counts).
/// `None` when no tagged descendants.
pub(super) fn resolve_folder_tag_histogram(counts: &[u32; 6]) -> Option<(TagColor, bool, TagCounts)> {
    let total: u32 = counts.iter().sum();
    if total == 0 {
        return None;
    }
    let mut best_ix = 0usize;
    let mut best = 0u32;
    let mut distinct = 0u32;
    for (i, &c) in counts.iter().enumerate() {
        if c > 0 {
            distinct += 1;
        }
        if c > best {
            best = c;
            best_ix = i;
        }
    }
    let mode = TagColor::ALL[best_ix];
    let mixed = distinct > 1;
    // Stable display order follows TagColor::ALL.
    let present = counts
        .iter()
        .enumerate()
        .filter(|&(_, &c)| c > 0)
        .map(|(i, &c)| (TagColor::ALL[i], c))
        .collect();
    Some((mode, mixed, present))
}

/// Stamp folder rows with aggregated tag colours derived from **local**
/// metadata (not Redis). Only folders present in `items` are updated.
/// Statistics cover every tagged key whose path falls under that folder
/// prefix — including keys not yet in the SCAN page — so the bar matches
/// the tag-filter's "local metadata" philosophy.
pub(super) fn stamp_folder_tag_aggregates(
    items: &mut AHashMap<SharedString, KeyTreeItem>,
    metadata: &std::collections::HashMap<String, KeyMetadata>,
    separator: &str,
    max_key_tree_depth: usize,
) {
    if items.is_empty() || metadata.is_empty() {
        return;
    }
    let mut counts: AHashMap<String, [u32; 6]> = AHashMap::new();
    for (key, meta) in metadata {
        let Some(tag) = meta.tag else {
            continue;
        };
        let ix = tag_color_index(tag);
        for prefix in folder_prefixes(key, separator, max_key_tree_depth) {
            // Skip prefixes that are not folders in this tree (or not loaded).
            let Some(item) = items.get(prefix.as_str()) else {
                continue;
            };
            if !item.is_folder {
                continue;
            }
            counts.entry(prefix).or_insert([0; 6])[ix] += 1;
        }
    }
    for (folder_id, hist) in counts {
        let Some((mode, mixed, present)) = resolve_folder_tag_histogram(&hist) else {
            continue;
        };
        if let Some(item) = items.get_mut(folder_id.as_str())
            && item.is_folder
        {
            item.tag = Some(mode);
            item.tag_mixed = mixed;
            item.folder_tag_counts = present;
        }
    }
}

/// How sibling rows are ordered. Folders always come before leaves; this
/// decides the order inside each group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum KeySort {
    #[default]
    NameAsc,
    NameDesc,
    /// Soonest expiry first. Keys that never expire — and keys whose TTL
    /// the tree has not loaded — sort last in **both** directions: "never"
    /// is not a small number, and putting it at one end would bury the
    /// keys the order is for.
    TtlAsc,
    TtlDesc,
}

impl KeySort {
    pub(super) const ALL: [KeySort; 4] = [KeySort::NameAsc, KeySort::NameDesc, KeySort::TtlAsc, KeySort::TtlDesc];

    /// Wire id carried by the action payload.
    pub(super) fn as_str(self) -> &'static str {
        match self {
            KeySort::NameAsc => "name_asc",
            KeySort::NameDesc => "name_desc",
            KeySort::TtlAsc => "ttl_asc",
            KeySort::TtlDesc => "ttl_desc",
        }
    }

    pub(super) fn from_name(name: &str) -> Self {
        KeySort::ALL
            .into_iter()
            .find(|sort| sort.as_str() == name)
            .unwrap_or_default()
    }

    /// Key in the `key_tree` i18n section.
    pub(super) fn i18n_key(self) -> &'static str {
        match self {
            KeySort::NameAsc => "sort_name_asc",
            KeySort::NameDesc => "sort_name_desc",
            KeySort::TtlAsc => "sort_ttl_asc",
            KeySort::TtlDesc => "sort_ttl_desc",
        }
    }

    /// Ordering for one pair of sibling rows, folders first.
    fn compare(self, a: &KeyTreeItem, b: &KeyTreeItem) -> std::cmp::Ordering {
        b.is_folder.cmp(&a.is_folder).then_with(|| match self {
            KeySort::NameAsc => natural_cmp(a.label.as_ref(), b.label.as_ref()),
            KeySort::NameDesc => natural_cmp(b.label.as_ref(), a.label.as_ref()),
            KeySort::TtlAsc => {
                let (group_a, ttl_a) = ttl_rank(a);
                let (group_b, ttl_b) = ttl_rank(b);
                group_a
                    .cmp(&group_b)
                    .then(ttl_a.cmp(&ttl_b))
                    .then_with(|| natural_cmp(a.label.as_ref(), b.label.as_ref()))
            }
            KeySort::TtlDesc => {
                let (group_a, ttl_a) = ttl_rank(a);
                let (group_b, ttl_b) = ttl_rank(b);
                group_a
                    .cmp(&group_b)
                    .then(ttl_b.cmp(&ttl_a))
                    .then_with(|| natural_cmp(a.label.as_ref(), b.label.as_ref()))
            }
        })
    }
}

/// `(group, ttl)` — group 0 is a key with a live expiry, group 1 everything
/// else (no expiry, unknown, folders), so the second group always trails
/// whichever direction the TTL sort runs in.
fn ttl_rank(item: &KeyTreeItem) -> (u8, i64) {
    match item.ttl_secs {
        Some(ttl) if ttl >= 0 => (0, ttl),
        _ => (1, 0),
    }
}

/// How the keyword narrows the already-loaded keys during the build.
pub(super) enum KeywordMatch {
    /// Everything passes — no keyword, or a regex that would not compile.
    All,
    /// Substring, the same test the server-side `SCAN MATCH *kw*` makes.
    Contains(SharedString),
    /// A regex over the whole key name. Local only: `SCAN` has no regex, so
    /// the scan that produced this list ran unfiltered.
    Regex(Box<Regex>),
}

impl KeywordMatch {
    fn matches(&self, key: &str) -> bool {
        match self {
            KeywordMatch::All => true,
            KeywordMatch::Contains(keyword) => key.contains(keyword.as_str()),
            KeywordMatch::Regex(regex) => regex.is_match(key),
        }
    }

    /// The substring the folder passes use to keep a path visible. A regex
    /// has no such prefix, so those passes fall back to "no keyword".
    fn substring(&self) -> SharedString {
        match self {
            KeywordMatch::Contains(keyword) => keyword.clone(),
            _ => SharedString::default(),
        }
    }
}

/// Inputs for [`new_key_tree_items`] — keeps the builder signature under
/// clippy's argument limit without losing the per-concern docs.
pub(super) struct KeyTreeBuildInput<'a> {
    /// **Must be sorted by key** (see [`new_key_tree_items`]'s contract).
    pub keys: KeyTreeSource<'a>,
    pub keyword: KeywordMatch,
    /// Order of sibling rows.
    pub sort: KeySort,
    /// Flat mode: one row per key, full name as the label, no folders. The
    /// separator still groups nothing, so a deep namespace reads as a plain
    /// list instead of a tree.
    pub flat: bool,
    pub expanded_items: AHashSet<SharedString>,
    pub suppressed: AHashSet<SharedString>,
    pub separator: &'a str,
    pub max_key_tree_depth: usize,
    pub key_ttls: &'a LoadedKeyTtls,
    /// Pre-loaded client-side annotations for the current server.
    /// Looked up by exact key name when building leaf items so each
    /// row carries its own tag/note copy and `render_item` doesn't
    /// have to touch the manager per frame. Empty map is fine — no
    /// metadata simply means no badges. Tag / type / TTL filtering
    /// happens upstream via [`apply_local_key_filters`].
    pub metadata: &'a std::collections::HashMap<String, KeyMetadata>,
}

/// Build the tree rows. **`input.keys` must be sorted by key** — both
/// producers guarantee it (the snapshot is sorted once per key-set change
/// in `update_key_tree`, the tag union sorts its own output), so the
/// per-rebuild O(N log N) sort that used to live here is gone: an
/// expand/collapse or filter change now only pays the linear passes.
///
/// Answers the rows and how many keys they stand for — the ones that passed
/// the keyword. The rows are no measure of that: a closed folder is one row
/// for all the keys under it.
pub(super) fn new_key_tree_items(input: KeyTreeBuildInput<'_>) -> (Vec<KeyTreeItem>, usize) {
    let KeyTreeBuildInput {
        keys,
        keyword,
        sort,
        flat,
        expanded_items,
        suppressed,
        separator,
        max_key_tree_depth,
        key_ttls,
        metadata,
    } = input;
    debug_assert!(keys.is_sorted(), "new_key_tree_items requires key-sorted input");
    if flat {
        let items = flat_key_items(keys, &keyword, sort, key_ttls, metadata);
        let listed = items.len();
        return (items, listed);
    }
    // The folder passes reason about a literal prefix; a regex has none, so
    // they see "no keyword" and the per-key test below does the filtering.
    let keyword_substring = keyword.substring();
    // Effective expansion = the user-expanded folders plus any single-child
    // folder chains hanging off them, so drilling into a deep single-child
    // namespace (`app:user` → `profile` → leaves) opens straight through in
    // one click instead of one click per level.
    // The pass itself is pure `&str` work and lives in `zedis-core`, where
    // it is benched and tested; this is the `SharedString` boundary.
    let effective_expanded = if expanded_items.is_empty() || max_key_tree_depth <= 1 || separator.is_empty() {
        AHashSet::new()
    } else {
        let root_prefixes =
            crate::helpers::dedup_expanded_prefixes(expanded_items.iter().map(SharedString::as_ref), separator);
        let scoped_keys = keys.iter_under_prefixes(&root_prefixes);
        single_child_expanded_set(
            scoped_keys,
            expanded_items.iter().map(SharedString::as_ref),
            suppressed.iter().map(SharedString::as_ref),
            &keyword_substring,
            separator,
            max_key_tree_depth,
        )
    };
    let expanded_items_set = effective_expanded
        .iter()
        .map(|s| s.as_str())
        .collect::<AHashSet<&str>>();
    let mut items: AHashMap<SharedString, KeyTreeItem> = AHashMap::with_capacity(100);
    // Tracks standalone keys whose HashMap slot was taken over by a folder
    // with the same name (e.g. key "test" exists alongside "test:key1").
    // These are re-inserted as **siblings** of the folder so both remain
    // visible at the same tree level.
    let mut promoted_leaves: Vec<(SharedString, KeyType, SharedString, usize)> = Vec::new();
    let sep_len = separator.len();

    let mut listed = 0_usize;
    for (key, key_type) in keys.iter() {
        let key_str = key.as_ref();
        if !keyword.matches(key_str) {
            continue;
        }
        listed += 1;
        let segments = split_key_segments(key_str, separator, max_key_tree_depth);
        if segments.len() <= 1 {
            let ttl_for_leaf = key_ttls.get(key).copied();
            let (tag_for_leaf, note_for_leaf) = match metadata.get(key_str) {
                Some(m) => (m.tag, SharedString::from(m.note.as_str())),
                None => (None, SharedString::default()),
            };
            items.insert(
                key.clone(),
                KeyTreeItem {
                    id: key.clone(),
                    label: key.clone(),
                    key_type,
                    ttl_secs: ttl_for_leaf,
                    tag: tag_for_leaf,
                    note: note_for_leaf,
                    ..Default::default()
                },
            );
            continue;
        }

        // Track folder prefix bounds inside `key_str` instead of building and
        // allocating a fresh `dir: String` for every key in the keyspace.
        let mut dir_len = 0usize;
        let mut pending: Option<(usize, usize, usize, bool)> = None;
        for (index, k) in segments.into_iter().enumerate() {
            let expanded = index == 0 || expanded_items_set.contains(&key_str[..dir_len]);
            if let Some((id_len, label_len, depth, _)) = pending.take() {
                let path = &key_str[..id_len];
                if let Some(existing) = items.get_mut(path) {
                    if !existing.is_folder {
                        promoted_leaves.push((
                            existing.id.clone(),
                            existing.key_type,
                            existing.label.clone(),
                            existing.depth,
                        ));
                    }
                    existing.is_folder = true;
                    existing.children_count += 1;
                    existing.expanded = expanded;
                } else {
                    let id = SharedString::from(path);
                    let label = SharedString::from(&key_str[id_len - label_len..id_len]);
                    items.insert(
                        id.clone(),
                        KeyTreeItem {
                            id,
                            label,
                            key_type,
                            depth,
                            expanded,
                            is_folder: true,
                            children_count: 1,
                            ..Default::default()
                        },
                    );
                }
            }

            if !expanded {
                break;
            }
            if index != 0 {
                dir_len += sep_len;
            }
            dir_len += k.len();
            pending = Some((dir_len, k.len(), index, expanded));
        }
        if let Some((id_len, label_len, depth, expanded)) = pending.take() {
            // This is the deepest level for this key — guaranteed a leaf
            // since no further segment was promoted. `dir_len` now equals the
            // full key, so the id reuses the key's `SharedString` (an Arc
            // bump for heap-backed keys) instead of allocating a copy.
            debug_assert_eq!(id_len, key_str.len());
            let label = SharedString::from(&key_str[id_len - label_len..id_len]);
            let ttl_for_leaf = key_ttls.get(key).copied();
            let (tag_for_leaf, note_for_leaf) = match metadata.get(key_str) {
                Some(m) => (m.tag, SharedString::from(m.note.as_str())),
                None => (None, SharedString::default()),
            };
            items.insert(
                key.clone(),
                KeyTreeItem {
                    id: key.clone(),
                    label,
                    key_type,
                    depth,
                    expanded,
                    ttl_secs: ttl_for_leaf,
                    tag: tag_for_leaf,
                    note: note_for_leaf,
                    ..Default::default()
                },
            );
        }
    }

    // After all leaves/folders exist, derive folder left-bar colours from
    // local tag metadata (mode + mixed summary). Leaves already stamped.
    stamp_folder_tag_aggregates(&mut items, metadata, separator, max_key_tree_depth);

    let mut children_map: AHashMap<String, Vec<KeyTreeItem>> = AHashMap::new();

    for item in items.into_values() {
        let size = item.id.len() - item.label.len();
        let parent_id = if size == 0 { "" } else { &item.id[..(size - 1)] };
        // `entry(parent_id.to_string())` would allocate the key for every
        // item; allocate only when the bucket doesn't exist yet (folders
        // are a small fraction of items).
        match children_map.get_mut(parent_id) {
            Some(bucket) => bucket.push(item),
            None => {
                children_map.insert(parent_id.to_string(), vec![item]);
            }
        }
    }

    for (key_id, key_type, label, depth) in promoted_leaves {
        let size = key_id.len() - label.len();
        let parent_id = if size == 0 { "" } else { &key_id[..(size - 1)] };
        let ttl_secs = key_ttls.get(&key_id).copied();
        // Same lookup as the main leaf path; promoted leaves are
        // standalone keys displaced from their slot by a same-named
        // folder, so they still want their own annotation.
        let (tag, note) = match metadata.get(key_id.as_ref()) {
            Some(m) => (m.tag, SharedString::from(m.note.clone())),
            None => (None, SharedString::default()),
        };
        let leaf = KeyTreeItem {
            // Clone (an Arc bump) — `parent_id` still borrows `key_id` for
            // the bucket lookup below.
            id: key_id.clone(),
            label,
            depth,
            key_type,
            ttl_secs,
            tag,
            note,
            ..Default::default()
        };
        match children_map.get_mut(parent_id) {
            Some(bucket) => bucket.push(leaf),
            None => {
                children_map.insert(parent_id.to_string(), vec![leaf]);
            }
        }
    }

    let mut result = Vec::with_capacity(children_map.values().map(|v| v.len()).sum());

    fn build_sorted_list(
        parent_id: &str,
        map: &mut AHashMap<String, Vec<KeyTreeItem>>,
        result: &mut Vec<KeyTreeItem>,
        sort: KeySort,
    ) {
        if let Some(mut children) = map.remove(parent_id) {
            children.sort_unstable_by(|a, b| sort.compare(a, b));

            for child in children {
                // SharedString clone instead of `to_string` — the id only
                // needs to outlive the recursive call below.
                let child_id = child.id.clone();
                result.push(child);
                build_sorted_list(child_id.as_ref(), map, result, sort);
            }
        }
    }

    build_sorted_list("", &mut children_map, &mut result, sort);

    (result, listed)
}

/// Flat mode: every key is one depth-0 row labelled with its full name.
/// None of the folder machinery runs, so the later folder passes
/// (`fill_parent_indices`, tag aggregates, "Load more") find nothing to do.
fn flat_key_items(
    keys: KeyTreeSource<'_>,
    keyword: &KeywordMatch,
    sort: KeySort,
    key_ttls: &LoadedKeyTtls,
    metadata: &std::collections::HashMap<String, KeyMetadata>,
) -> Vec<KeyTreeItem> {
    let mut items: Vec<KeyTreeItem> = keys
        .iter()
        .filter(|(key, _)| keyword.matches(key.as_ref()))
        .map(|(key, key_type)| {
            let (tag, note) = match metadata.get(key.as_ref()) {
                Some(meta) => (meta.tag, SharedString::from(meta.note.as_str())),
                None => (None, SharedString::default()),
            };
            KeyTreeItem {
                id: key.clone(),
                label: key.clone(),
                key_type,
                ttl_secs: key_ttls.get(key).copied(),
                tag,
                note,
                ..Default::default()
            }
        })
        .collect();
    items.sort_unstable_by(|a, b| sort.compare(a, b));
    items
}

/// Appends a synthetic "Load more" row after the visible children of any
/// expanded folder whose prefix scan stopped at the page cap (tracked in
/// `incomplete`). Clicking that row resumes the scan. No-op when nothing is
/// incomplete. `incomplete` holds prefixes in `"{folder_id}:"` form — the same
/// shape `scan_prefix` receives.
pub(super) fn append_load_more_rows(
    items: Vec<KeyTreeItem>,
    incomplete: &AHashSet<SharedString>,
    label: &SharedString,
    separator: &str,
) -> Vec<KeyTreeItem> {
    if incomplete.is_empty() {
        return items;
    }
    let len = items.len();
    // For each incomplete + expanded folder: the index just past its last
    // descendant (where the row belongs) and the row to insert there.
    let mut inserts: Vec<(usize, KeyTreeItem)> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if !(item.is_folder && item.expanded) {
            continue;
        }
        let prefix = SharedString::from(format!("{}{separator}", item.id));
        if !incomplete.contains(&prefix) {
            continue;
        }
        // A folder's subtree is contiguous and strictly deeper; it ends at the
        // first later row whose depth is not greater (or the end of the list).
        let mut end = i + 1;
        while end < len && items[end].depth > item.depth {
            end += 1;
        }
        let row = KeyTreeItem {
            id: SharedString::from(format!("{prefix}\u{1}load_more")),
            // Suffix the folder name so stacked rows from nested incomplete
            // folders ("bench:" and a deeper "…:rank:" both ending at the same
            // list position) are tellable apart.
            label: SharedString::from(format!("{label} · {}", item.label)),
            depth: item.depth + 1,
            load_more_prefix: Some(prefix),
            // Loaded-so-far count, rendered right-aligned exactly like the
            // folder rows' own count — same column, same meaning, so no
            // localized wording ("300 loaded") is needed.
            children_count: item.children_count,
            ..Default::default()
        };
        inserts.push((end, row));
    }
    if inserts.is_empty() {
        return items;
    }
    let mut result: Vec<KeyTreeItem> = Vec::with_capacity(len + inserts.len());
    for (i, item) in items.into_iter().enumerate() {
        // Nested folders share their subtree-end index with their ancestors;
        // the deeper row was generated later, and must be emitted first so it
        // sits inside the parent's subtree (right under its own folder's
        // children) with the ancestor's row below it.
        for (end, row) in inserts.iter().rev() {
            if *end == i {
                result.push(row.clone());
            }
        }
        result.push(item);
    }
    // Folders whose subtree runs to the very end of the list — reversed for
    // the same deepest-first ordering as above.
    for (end, row) in inserts.into_iter().rev() {
        if end == len {
            result.push(row);
        }
    }
    result
}

/// True when `prefix` (form `"{folder_id}{separator}"`) or an ancestor was
/// scanned completely via `scan_prefix`.
pub(super) fn prefix_is_fully_loaded(prefix: &str, loaded_prefixes: &AHashSet<SharedString>) -> bool {
    loaded_prefixes
        .iter()
        .any(|loaded| prefix == loaded.as_ref() || prefix.starts_with(loaded.as_ref()))
}

/// Marks folders whose child count is still incomplete because either their own
/// lazy prefix scan paused at the page cap or the root scan is incomplete and
/// the prefix has not been fully loaded yet.
pub(super) fn stamp_incomplete_folders(
    items: &mut [KeyTreeItem],
    scan_completed: bool,
    incomplete_prefixes: &AHashSet<SharedString>,
    loaded_prefixes: &AHashSet<SharedString>,
    separator: &str,
) {
    for item in items.iter_mut() {
        if !item.is_folder {
            continue;
        }
        let prefix = SharedString::from(format!("{}{separator}", item.id));
        if incomplete_prefixes.contains(&prefix)
            || (!scan_completed && !prefix_is_fully_loaded(prefix.as_ref(), loaded_prefixes))
        {
            item.is_incomplete_folder = true;
        }
    }
}

/// Appends a top-level synthetic "Load more" row at the bottom of the tree
/// when the root scan paused at a page boundary and more keys remain on the server.
pub(super) fn append_top_level_load_more(items: &mut Vec<KeyTreeItem>, label: SharedString) {
    items.push(KeyTreeItem {
        id: "\u{1}top_load_more".into(),
        label,
        depth: 0,
        load_more_prefix: Some(SharedString::default()),
        children_count: 0,
        ..Default::default()
    });
}

/// Number of rows occupied by the folder at `folder_ix` and all of its
/// descendants (inclusive of the folder row itself).
pub(super) fn subtree_row_count(items: &[KeyTreeItem], folder_ix: usize) -> usize {
    let Some(folder) = items.get(folder_ix) else {
        return 0;
    };
    let folder_depth = folder.depth;
    let end = items
        .iter()
        .enumerate()
        .skip(folder_ix + 1)
        .find(|(_, item)| item.depth <= folder_depth)
        .map_or(items.len(), |(ix, _)| ix);
    end.saturating_sub(folder_ix)
}

/// Fills each row's `parent_ix` with the index of its nearest ancestor folder,
/// walking the flattened depth-first list once with a depth stack. O(n).
pub(super) fn fill_parent_indices(items: &mut [KeyTreeItem]) {
    let mut stack: Vec<usize> = Vec::new();
    for i in 0..items.len() {
        let depth = items[i].depth;
        while stack.last().is_some_and(|&top| items[top].depth >= depth) {
            stack.pop();
        }
        items[i].parent_ix = stack.last().copied();
        if items[i].is_folder {
            stack.push(i);
        }
    }
}

#[derive(Clone, Copy, Default)]
struct FolderLeafStats {
    leaf_count: usize,
    uniform_type: Option<KeyType>,
    mixed_or_unknown: bool,
}

/// Hoists a single neutral type label onto expanded folders whose visible direct
/// leaf children (`>= 2`) all share one known [`KeyType`], and suppresses the
/// redundant per-row type label on those direct leaf rows.
pub(super) fn stamp_uniform_folder_types(items: &mut [KeyTreeItem]) {
    for item in items.iter_mut() {
        item.uniform_leaf_type = None;
        item.hide_type_badge = false;
    }

    let mut stats = vec![FolderLeafStats::default(); items.len()];
    for item in items.iter() {
        if item.is_folder || item.load_more_prefix.is_some() {
            continue;
        }
        let Some(parent_ix) = item.parent_ix else {
            continue;
        };
        let Some(entry) = stats.get_mut(parent_ix) else {
            continue;
        };
        if !items[parent_ix].is_folder {
            continue;
        }
        entry.leaf_count += 1;
        if entry.mixed_or_unknown || item.key_type == KeyType::Unknown {
            entry.mixed_or_unknown = true;
            entry.uniform_type = None;
            continue;
        }
        match entry.uniform_type {
            None => entry.uniform_type = Some(item.key_type),
            Some(existing) if existing == item.key_type => {}
            Some(_) => {
                entry.mixed_or_unknown = true;
                entry.uniform_type = None;
            }
        }
    }

    for (ix, stat) in stats.into_iter().enumerate() {
        if stat.leaf_count >= 2 && !stat.mixed_or_unknown {
            items[ix].uniform_leaf_type = stat.uniform_type;
        }
    }

    for i in 0..items.len() {
        if items[i].is_folder || items[i].load_more_prefix.is_some() {
            continue;
        }
        if let Some(parent_ix) = items[i].parent_ix
            && items
                .get(parent_ix)
                .is_some_and(|parent| parent.uniform_leaf_type.is_some())
        {
            items[i].hide_type_badge = true;
        }
    }
}

#[cfg(test)]
mod sort_and_flat_tests {
    use super::*;

    fn leaf(label: &str, ttl: Option<i64>) -> KeyTreeItem {
        KeyTreeItem {
            id: label.into(),
            label: label.into(),
            ttl_secs: ttl,
            ..Default::default()
        }
    }

    fn ordered(sort: KeySort, mut items: Vec<KeyTreeItem>) -> Vec<String> {
        items.sort_unstable_by(|a, b| sort.compare(a, b));
        items.into_iter().map(|item| item.label.to_string()).collect()
    }

    #[test]
    fn folders_lead_every_order() {
        let folder = KeyTreeItem {
            id: "zzz".into(),
            label: "zzz".into(),
            is_folder: true,
            ..Default::default()
        };
        for sort in KeySort::ALL {
            let order = ordered(sort, vec![leaf("aaa", Some(1)), folder.clone()]);
            assert_eq!(order.first().map(String::as_str), Some("zzz"), "{sort:?}");
        }
    }

    #[test]
    fn ttl_orders_put_the_ones_that_never_expire_last_either_way() {
        let items = || {
            vec![
                leaf("soon", Some(10)),
                leaf("later", Some(1000)),
                leaf("never", Some(-1)),
                leaf("unknown", None),
            ]
        };
        assert_eq!(
            ordered(KeySort::TtlAsc, items()),
            vec!["soon", "later", "never", "unknown"]
        );
        // Reversed among the keys that do expire; the other two still trail,
        // in a stable order of their own.
        assert_eq!(
            ordered(KeySort::TtlDesc, items()),
            vec!["later", "soon", "never", "unknown"]
        );
    }

    #[test]
    fn name_orders_are_plain_reverses() {
        let items = || vec![leaf("b", None), leaf("a", None), leaf("c", None)];
        assert_eq!(ordered(KeySort::NameAsc, items()), vec!["a", "b", "c"]);
        assert_eq!(ordered(KeySort::NameDesc, items()), vec!["c", "b", "a"]);
    }

    #[test]
    fn name_sort_uses_natural_order_in_tree_and_flat_modes() {
        let mut keys: Vec<(SharedString, KeyType)> = [
            "DATA-CACHE-STAFF:3:1000",
            "DATA-CACHE-STAFF:3:1099",
            "DATA-CACHE-STAFF:3:11",
            "DATA-CACHE-STAFF:3:19",
            "DATA-CACHE-STAFF:3:198",
            "DATA-CACHE-STAFF:3:78",
            "DATA-CACHE-STAFF:10:1",
            "DATA-CACHE-STAFF:2:1",
        ]
        .into_iter()
        .map(|k| (SharedString::from(k), KeyType::Json))
        .collect();
        keys.sort_by(|(a, _), (b, _)| a.cmp(b));

        let expanded: AHashSet<SharedString> = [
            SharedString::from("DATA-CACHE-STAFF"),
            SharedString::from("DATA-CACHE-STAFF:3"),
        ]
        .into_iter()
        .collect();

        let build = |sort: KeySort, flat: bool| {
            let (items, _) = new_key_tree_items(KeyTreeBuildInput {
                keys: keys.clone().into(),
                keyword: KeywordMatch::All,
                sort,
                flat,
                expanded_items: expanded.clone(),
                suppressed: AHashSet::new(),
                separator: ":",
                max_key_tree_depth: 5,
                key_ttls: &LoadedKeyTtls::default(),
                metadata: &std::collections::HashMap::new(),
            });
            items
        };

        let asc = build(KeySort::NameAsc, false);
        let folder_labels: Vec<String> = asc
            .iter()
            .filter(|item| item.is_folder && item.depth == 1)
            .map(|item| item.label.to_string())
            .collect();
        assert_eq!(folder_labels, vec!["2", "3", "10"]);

        let leaf_labels: Vec<String> = asc
            .iter()
            .filter(|item| !item.is_folder && item.depth == 2)
            .map(|item| item.label.to_string())
            .collect();
        assert_eq!(leaf_labels, vec!["11", "19", "78", "198", "1000", "1099"]);

        let desc = build(KeySort::NameDesc, false);
        let desc_leaves: Vec<String> = desc
            .iter()
            .filter(|item| !item.is_folder && item.depth == 2)
            .map(|item| item.label.to_string())
            .collect();
        assert_eq!(desc_leaves, vec!["1099", "1000", "198", "78", "19", "11"]);

        let flat_asc: Vec<String> = build(KeySort::NameAsc, true)
            .into_iter()
            .map(|item| item.label.to_string())
            .collect();
        assert_eq!(
            flat_asc,
            vec![
                "DATA-CACHE-STAFF:2:1",
                "DATA-CACHE-STAFF:3:11",
                "DATA-CACHE-STAFF:3:19",
                "DATA-CACHE-STAFF:3:78",
                "DATA-CACHE-STAFF:3:198",
                "DATA-CACHE-STAFF:3:1000",
                "DATA-CACHE-STAFF:3:1099",
                "DATA-CACHE-STAFF:10:1",
            ]
        );
    }

    #[test]
    fn sort_ids_round_trip_and_an_unknown_one_falls_back() {
        for sort in KeySort::ALL {
            assert_eq!(KeySort::from_name(sort.as_str()), sort);
        }
        assert_eq!(KeySort::from_name("nope"), KeySort::NameAsc);
    }

    #[test]
    fn the_keyword_matcher_covers_substring_and_regex() {
        assert!(KeywordMatch::All.matches("anything"));
        assert!(KeywordMatch::All.substring().is_empty());

        let contains = KeywordMatch::Contains("ser".into());
        assert!(contains.matches("user:1"));
        assert!(!contains.matches("order:1"));
        assert_eq!(contains.substring().as_ref(), "ser");

        let regex = KeywordMatch::Regex(Box::new(Regex::new(r"^user:\d+$").expect("regex")));
        assert!(regex.matches("user:42"));
        assert!(!regex.matches("user:abc"));
        // A regex has no literal prefix for the folder passes to reason about.
        assert!(regex.substring().is_empty());
    }

    #[test]
    fn flat_mode_is_one_row_per_key_with_no_folders() {
        let keys = vec![
            ("user:1".into(), KeyType::String),
            ("user:2".into(), KeyType::String),
            ("order:9".into(), KeyType::Hash),
        ];
        let mut ttls = LoadedKeyTtls::default();
        ttls.insert("user:2".into(), 5);
        let metadata = std::collections::HashMap::new();
        let items = flat_key_items(keys.into(), &KeywordMatch::All, KeySort::NameAsc, &ttls, &metadata);
        assert_eq!(
            items.iter().map(|i| i.label.to_string()).collect::<Vec<_>>(),
            vec!["order:9", "user:1", "user:2"],
            "full key names, no folder rows"
        );
        assert!(items.iter().all(|i| !i.is_folder && i.depth == 0));
        // The TTL order reaches across what would have been folders.
        let keys = vec![
            ("user:1".into(), KeyType::String),
            ("user:2".into(), KeyType::String),
            ("order:9".into(), KeyType::Hash),
        ];
        let by_ttl = flat_key_items(keys.into(), &KeywordMatch::All, KeySort::TtlAsc, &ttls, &metadata);
        assert_eq!(by_ttl.first().map(|i| i.label.to_string()), Some("user:2".to_string()));
    }
}

#[cfg(test)]
mod folder_tag_aggregate_tests {
    use super::*;

    #[test]
    fn histogram_mode_and_mixed() {
        let mut counts = [0u32; 6];
        counts[tag_color_index(TagColor::Red)] = 3;
        counts[tag_color_index(TagColor::Blue)] = 1;
        let (mode, mixed, present) = resolve_folder_tag_histogram(&counts).expect("some");
        assert_eq!(mode, TagColor::Red);
        assert!(mixed);
        assert_eq!(present, vec![(TagColor::Red, 3), (TagColor::Blue, 1)]);
    }

    #[test]
    fn stamp_sets_folder_mode_from_metadata() {
        let mut items: AHashMap<SharedString, KeyTreeItem> = AHashMap::new();
        items.insert(
            "user".into(),
            KeyTreeItem {
                id: "user".into(),
                label: "user".into(),
                is_folder: true,
                children_count: 2,
                ..Default::default()
            },
        );
        items.insert(
            "user:1".into(),
            KeyTreeItem {
                id: "user:1".into(),
                label: "1".into(),
                depth: 1,
                tag: Some(TagColor::Red),
                ..Default::default()
            },
        );
        let mut meta = std::collections::HashMap::new();
        meta.insert(
            "user:1".into(),
            KeyMetadata {
                tag: Some(TagColor::Red),
                note: String::new(),
            },
        );
        meta.insert(
            "user:2".into(),
            KeyMetadata {
                tag: Some(TagColor::Red),
                note: String::new(),
            },
        );
        // user:2 not in items (not scanned) still counts for folder aggregate.
        stamp_folder_tag_aggregates(&mut items, &meta, ":", 10);
        let folder = items.get("user").expect("folder");
        assert_eq!(folder.tag, Some(TagColor::Red));
        assert!(!folder.tag_mixed);
        assert_eq!(folder.folder_tag_counts, vec![(TagColor::Red, 2)]);
    }
}

#[cfg(test)]
mod local_filter_tests {
    use super::*;

    fn keys(items: &[(&str, KeyType)]) -> Vec<(SharedString, KeyType)> {
        items.iter().map(|(k, t)| ((*k).into(), *t)).collect()
    }

    /// The tag filter's rows come from the local tags, typed from the loaded
    /// keys where they are loaded, and sorted as the build requires.
    #[test]
    fn tagged_rows_take_their_type_from_the_loaded_keys() {
        let loaded: LoadedKeys = keys(&[("user:1", KeyType::Hash), ("user:9", KeyType::Set)])
            .into_iter()
            .collect();
        let tag = |color| KeyMetadata {
            tag: Some(color),
            note: String::new(),
        };
        let meta = std::collections::HashMap::from([
            ("user:2".to_string(), tag(TagColor::Red)),
            ("user:1".to_string(), tag(TagColor::Red)),
            ("user:9".to_string(), tag(TagColor::Blue)),
        ]);
        assert_eq!(
            build_tagged_keys_list(TagColor::Red, &loaded, &meta),
            keys(&[("user:1", KeyType::Hash), ("user:2", KeyType::Unknown)])
        );
    }

    #[test]
    fn type_and_drops_unknown_and_mismatches() {
        let input = keys(&[("a", KeyType::String), ("b", KeyType::Hash), ("c", KeyType::Unknown)]);
        let out = apply_local_key_filters(
            input,
            Some(KeyType::String),
            None,
            TtlFilter::All,
            &LoadedKeyTtls::default(),
            &std::collections::HashMap::new(),
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0.as_ref(), "a");
    }

    #[test]
    fn one_probabilistic_filter_matches_every_sketch_kind() {
        use crate::states::ProbKind;
        let input = keys(&[
            ("bf", KeyType::Probabilistic(ProbKind::Bloom)),
            ("topk", KeyType::Probabilistic(ProbKind::TopK)),
            ("json", KeyType::Json),
            ("str", KeyType::String),
        ]);
        let out = apply_local_key_filters(
            input,
            // The menu's single "Probabilistic" entry dispatches Bloom as
            // the representative kind.
            Some(KeyType::Probabilistic(ProbKind::Bloom)),
            None,
            TtlFilter::All,
            &LoadedKeyTtls::default(),
            &std::collections::HashMap::new(),
        );
        let names: Vec<&str> = out.iter().map(|(k, _)| k.as_ref()).collect();
        assert_eq!(names, ["bf", "topk"]);
    }

    #[test]
    fn tag_and_type_and_ttl_intersection() {
        let input = keys(&[
            ("red-hash-live", KeyType::Hash),
            ("red-str-live", KeyType::String),
            ("blue-hash-live", KeyType::Hash),
            ("red-hash-perm", KeyType::Hash),
            ("red-hash-expiring", KeyType::Hash),
        ]);
        let mut ttls = LoadedKeyTtls::default();
        ttls.insert("red-hash-live".into(), 3600);
        ttls.insert("red-str-live".into(), 3600);
        ttls.insert("blue-hash-live".into(), 3600);
        ttls.insert("red-hash-perm".into(), -1);
        ttls.insert("red-hash-expiring".into(), 30);

        let mut meta = std::collections::HashMap::new();
        for k in ["red-hash-live", "red-str-live", "red-hash-perm", "red-hash-expiring"] {
            meta.insert(
                k.to_string(),
                KeyMetadata {
                    tag: Some(TagColor::Red),
                    note: String::new(),
                },
            );
        }
        meta.insert(
            "blue-hash-live".into(),
            KeyMetadata {
                tag: Some(TagColor::Blue),
                note: String::new(),
            },
        );

        let out = apply_local_key_filters(
            input,
            Some(KeyType::Hash),
            Some(TagColor::Red),
            TtlFilter::Lt1h,
            &ttls,
            &meta,
        );
        // red-hash-live (3600 is NOT < 3600) → out
        // red-hash-expiring (30) → in
        // red-hash-perm (-1) → out of Lt1h
        // red-str-live wrong type
        // blue wrong tag
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0.as_ref(), "red-hash-expiring");
    }

    #[test]
    fn missing_ttl_never_matches_constrained_filter() {
        let input = keys(&[("x", KeyType::String)]);
        let out = apply_local_key_filters(
            input,
            None,
            None,
            TtlFilter::NoTtl,
            &LoadedKeyTtls::default(),
            &std::collections::HashMap::new(),
        );
        assert!(out.is_empty());
    }
}

#[cfg(test)]
mod listed_count_tests {
    use super::*;

    /// What the status bar counts is the keys the tree lists, not its rows:
    /// with every folder closed three keys are one row, and a keyword that
    /// one of them fails leaves two — the bar read 25/25 beside a tree of
    /// one key (#189).
    #[test]
    fn the_build_counts_the_keys_it_lists() {
        let build = |keyword: KeywordMatch, flat: bool| {
            let keys: Vec<(SharedString, KeyType)> = ["user:1", "user:2", "user:30"]
                .into_iter()
                .map(|key| (SharedString::from(key), KeyType::String))
                .collect();
            new_key_tree_items(KeyTreeBuildInput {
                keys: keys.into(),
                keyword,
                sort: KeySort::NameAsc,
                flat,
                expanded_items: AHashSet::new(),
                suppressed: AHashSet::new(),
                separator: ":",
                max_key_tree_depth: 5,
                key_ttls: &LoadedKeyTtls::default(),
                metadata: &std::collections::HashMap::new(),
            })
        };

        let (rows, listed) = build(KeywordMatch::All, false);
        assert_eq!((rows.len(), listed), (1, 3), "one closed folder, three keys");
        let (_, listed) = build(KeywordMatch::Contains("user:3".into()), false);
        assert_eq!(listed, 1);
        let (rows, listed) = build(KeywordMatch::Contains("user:3".into()), true);
        assert_eq!((rows.len(), listed), (1, 1), "a flat list is a row a key");
        let (_, listed) = build(KeywordMatch::Contains("order".into()), false);
        assert_eq!(listed, 0);
    }
}

#[cfg(test)]
mod load_more_tests {
    use super::*;

    fn folder(id: &str, label: &str, depth: usize) -> KeyTreeItem {
        KeyTreeItem {
            id: id.into(),
            label: label.into(),
            depth,
            is_folder: true,
            expanded: true,
            ..Default::default()
        }
    }
    fn leaf(id: &str, depth: usize) -> KeyTreeItem {
        KeyTreeItem {
            id: id.into(),
            label: id.into(),
            depth,
            ..Default::default()
        }
    }

    /// Nested incomplete folders whose subtrees end at the same (tail)
    /// position: the deeper folder's row must come first, right under its own
    /// children, with the ancestor's row below it — and each row's label names
    /// its folder.
    #[test]
    fn nested_tail_rows_are_deepest_first_and_named() {
        let mut rank = folder("bench:rank", "rank", 1);
        rank.children_count = 300;
        let items = vec![folder("bench", "bench", 0), rank, leaf("bench:rank:1", 2)];
        let incomplete: AHashSet<SharedString> = ["bench:".into(), "bench:rank:".into()].into_iter().collect();
        let label = SharedString::from("Load more");
        let out = append_load_more_rows(items, &incomplete, &label, ":");
        let rows: Vec<_> = out.iter().filter(|i| i.load_more_prefix.is_some()).collect();
        assert_eq!(rows.len(), 2, "one row per incomplete expanded folder");
        assert_eq!(rows[0].load_more_prefix.as_deref(), Some("bench:rank:"));
        assert_eq!(rows[0].label.as_ref(), "Load more · rank");
        assert_eq!(rows[0].depth, 2);
        assert_eq!(rows[0].children_count, 300, "loaded count carried onto the row");
        assert_eq!(rows[1].load_more_prefix.as_deref(), Some("bench:"));
        assert_eq!(rows[1].label.as_ref(), "Load more · bench");
        assert_eq!(rows[1].depth, 1);
    }

    /// Each row's `parent_ix` points at its nearest ancestor folder; siblings
    /// after a nested subtree pop back to the right ancestor.
    #[test]
    fn parent_indices_follow_depth_stack() {
        let mut items = vec![
            folder("bench", "bench", 0),
            folder("bench:rank", "rank", 1),
            leaf("bench:rank:1", 2),
            leaf("bench:x", 1),
            folder("other", "other", 0),
            leaf("other:1", 1),
        ];
        fill_parent_indices(&mut items);
        let parents: Vec<Option<usize>> = items.iter().map(|i| i.parent_ix).collect();
        assert_eq!(parents, vec![None, Some(0), Some(1), Some(0), None, Some(4)]);
    }

    /// Sticky trimming: measure each folder's total subtree span (nested
    /// children included) up to the next sibling or ancestor boundary.
    #[test]
    fn subtree_end_visibility() {
        let items = vec![
            folder("bench", "bench", 0),
            folder("bench:sub", "sub", 1),
            leaf("bench:sub:1", 2),
            leaf("bench:2", 1),
            folder("other", "other", 0), // ends bench's subtree at index 4
            leaf("other:1", 1),
        ];
        assert_eq!(subtree_row_count(&items, 0), 4);
        assert_eq!(subtree_row_count(&items, 1), 2);
        // Trailing folder extends through the end of the list.
        assert_eq!(subtree_row_count(&items, 4), 2);
        assert_eq!(subtree_row_count(&items, 99), 0);
    }

    #[test]
    fn incomplete_folder_and_top_level_load_more_markers() {
        let mut items = vec![
            folder("user", "user", 0),
            folder("user:profile", "profile", 1),
            folder("orders", "orders", 0),
        ];
        let incomplete: AHashSet<SharedString> = ["orders:".into()].into_iter().collect();
        let loaded: AHashSet<SharedString> = ["user:".into()].into_iter().collect();
        stamp_incomplete_folders(&mut items, false, &incomplete, &loaded, ":");
        assert!(!items[0].is_incomplete_folder, "user: fully loaded");
        assert!(!items[1].is_incomplete_folder, "user:profile covered by ancestor user:");
        assert!(items[2].is_incomplete_folder, "orders: incomplete");

        append_top_level_load_more(&mut items, "Load more keys (1,000 / 10,000)".into());
        let last = items.last().expect("top load more appended");
        assert_eq!(last.load_more_prefix.as_deref(), Some(""));
        assert_eq!(last.depth, 0);
        assert_eq!(last.children_count, 0);
    }

    #[test]
    fn uniform_folder_types_hoist_only_for_homogeneous_multi_leaf_folders() {
        let leaf_of = |id: &str, depth: usize, key_type: KeyType| KeyTreeItem {
            key_type,
            ..leaf(id, depth)
        };
        let mut items = vec![
            // 0: parent folder with 0 direct leaves, contains nested homogeneous folder
            folder("cart", "cart", 0),
            // 1: homogeneous nested folder with 3 Hash leaves
            folder("cart:items", "items", 1),
            leaf_of("cart:items:a", 2, KeyType::Hash),
            leaf_of("cart:items:b", 2, KeyType::Hash),
            leaf_of("cart:items:c", 2, KeyType::Hash),
            // 5: mixed folder keeps per-row badges
            folder("mixed", "mixed", 0),
            leaf_of("mixed:a", 1, KeyType::Hash),
            leaf_of("mixed:b", 1, KeyType::String),
            // 8: single-leaf folder keeps its leaf badge
            folder("solo", "solo", 0),
            leaf_of("solo:a", 1, KeyType::Set),
            // 10: folder with an Unknown leaf keeps badges
            folder("unk", "unk", 0),
            leaf_of("unk:a", 1, KeyType::String),
            leaf_of("unk:b", 1, KeyType::Unknown),
            // 13: folder with subfolder + 2 uniform direct leaves
            folder("hybrid", "hybrid", 0),
            folder("hybrid:sub", "sub", 1),
            leaf_of("hybrid:sub:x", 2, KeyType::List),
            leaf_of("hybrid:s1", 1, KeyType::String),
            leaf_of("hybrid:s2", 1, KeyType::String),
            // 18: root-level leaf keeps its badge
            leaf_of("root_key", 0, KeyType::String),
        ];

        fill_parent_indices(&mut items);
        stamp_uniform_folder_types(&mut items);

        assert_eq!(items[0].uniform_leaf_type, None);
        assert_eq!(items[1].uniform_leaf_type, Some(KeyType::Hash));
        assert!(items[2].hide_type_badge && items[3].hide_type_badge && items[4].hide_type_badge);

        assert_eq!(items[5].uniform_leaf_type, None);
        assert!(!items[6].hide_type_badge && !items[7].hide_type_badge);

        assert_eq!(items[8].uniform_leaf_type, None);
        assert!(!items[9].hide_type_badge);

        assert_eq!(items[10].uniform_leaf_type, None);
        assert!(!items[11].hide_type_badge && !items[12].hide_type_badge);

        assert_eq!(items[13].uniform_leaf_type, Some(KeyType::String));
        assert_eq!(items[14].uniform_leaf_type, None);
        assert!(!items[15].hide_type_badge);
        assert!(items[16].hide_type_badge && items[17].hide_type_badge);

        assert!(!items[18].hide_type_badge);
    }
}
