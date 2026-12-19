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

use crate::constants::{
    EDITOR_MIN_WIDTH, KEY_TREE_DEFAULT_MAX_RATIO, KEY_TREE_MAX_WIDTH, key_tree_default_width, key_tree_min_width,
};
use gpui::Pixels;

/// Effective width, minimum width, and maximum width for the key-tree pane.
///
/// When the user has not dragged the split (`saved_width <= 0`), the default
/// scales with `rem_size` and stays capped at [`KEY_TREE_DEFAULT_MAX_RATIO`]
/// of `content_width` (floored at `key_tree_min_width(rem_size)`) so narrow
/// windows leave adequate space for the value editor. When `content_width > 0`,
/// the maximum leaves at least [`EDITOR_MIN_WIDTH`] for the editor pane.
pub fn effective_key_tree_width(
    saved_width: Pixels,
    rem_size: Pixels,
    content_width: Pixels,
) -> (Pixels, Pixels, Pixels) {
    let min_width = key_tree_min_width(rem_size);
    let max_width = if content_width > Pixels::ZERO {
        KEY_TREE_MAX_WIDTH.min((content_width - EDITOR_MIN_WIDTH).max(min_width))
    } else {
        KEY_TREE_MAX_WIDTH
    };
    let preferred = if saved_width > Pixels::ZERO {
        saved_width.max(min_width)
    } else {
        let rem_default = key_tree_default_width(rem_size);
        if content_width > Pixels::ZERO {
            let proportional = (content_width * KEY_TREE_DEFAULT_MAX_RATIO).round().max(min_width);
            rem_default.min(proportional)
        } else {
            rem_default
        }
    };
    (preferred.min(max_width), min_width, max_width)
}

/// Compact human form for replication lag in bytes. Drops the unit when zero
/// so healthy replicas don't carry "0 B" noise. (Status bar and Topology.)
pub fn format_lag_bytes(bytes: i64) -> String {
    if bytes <= 0 {
        return "0".into();
    }
    humansize::format_size(bytes as u64, humansize::FormatSizeOptions::default().decimal_places(1))
}

/// Tiny stable hash so element IDs derived from a name compile to `u32`
/// (`ElementId` only accepts primitive tuple seconds).
pub fn djb2_hash(s: &str) -> u32 {
    let mut h: u32 = 5381;
    for b in s.bytes() {
        h = h.wrapping_mul(33).wrapping_add(b as u32);
    }
    h
}

/// Split a multi-line KEYS / ARGV field into trimmed non-empty entries.
pub fn parse_lines(s: &str) -> Vec<String> {
    s.lines()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

/// Whether a filter box that has just changed to `input` has to run its
/// query again, unfiltered: it is empty, and `applied` — the keyword the
/// rows on screen were fetched with — is not. That is the box's ×, Escape
/// (`clean_on_escape`) or deleting to empty after a filter ran. A box that
/// searches on Enter heard none of them: the field emptied and the rows
/// stayed filtered until Enter was pressed in it (#194). A draft never
/// submitted leaves `applied` empty, so typing and deleting it asks nothing.
pub fn clearing_an_applied_filter(input: &str, applied: &str) -> bool {
    input.is_empty() && !applied.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emptying_the_box_after_a_filter_ran_runs_it_unfiltered() {
        assert!(clearing_an_applied_filter("", "user"));
        // Already unfiltered: nothing to ask again.
        assert!(!clearing_an_applied_filter("", ""));
        // Text left in the box, or a draft never submitted.
        assert!(!clearing_an_applied_filter("u", "user"));
        assert!(!clearing_an_applied_filter("draft", ""));
    }

    #[test]
    fn the_small_shared_helpers_do_what_their_copies_did() {
        assert_eq!(format_lag_bytes(0), "0");
        assert_eq!(format_lag_bytes(-5), "0");
        assert_eq!(format_lag_bytes(1500), "1.5kB");
        assert_eq!(parse_lines(" a \n\n  b\n"), vec!["a".to_string(), "b".to_string()]);
        // Stable across runs and platforms: it names UI elements.
        assert_eq!(djb2_hash(""), 5381);
        assert_eq!(djb2_hash("a"), 5381u32.wrapping_mul(33).wrapping_add(97));
        assert_ne!(djb2_hash("lib-a"), djb2_hash("lib-b"));
    }

    #[test]
    fn effective_key_tree_width_scales_proportionally_on_narrow_windows() {
        use gpui::px;

        let base = px(14.0);
        // 960px window with collapsed sidebar (52px) -> content_width = 908 -> 30% = 272px,
        // floored at KEY_TREE_MIN_WIDTH (280px) so the filter input stays readable.
        let (w960, min960, _) = effective_key_tree_width(Pixels::ZERO, base, px(908.0));
        assert_eq!(min960, px(280.0));
        assert_eq!(w960, px(280.0));

        // 1200px window with expanded sidebar (180px) -> content_width = 1020 -> 30% = 306px.
        let (w1200, _, _) = effective_key_tree_width(Pixels::ZERO, base, px(1020.0));
        assert_eq!(w1200, px(306.0));

        // 1440px window -> content_width = 1260 -> capped at 330px default.
        let (w1440, _, _) = effective_key_tree_width(Pixels::ZERO, base, px(1260.0));
        assert_eq!(w1440, px(330.0));

        // 20px enlarged UI font -> content_width = 943 -> floored at key_tree_min_width(20) = 400px.
        let (w20, min20, _) = effective_key_tree_width(Pixels::ZERO, px(20.0), px(943.0));
        assert_eq!(min20, px(400.0));
        assert_eq!(w20, px(400.0));

        // Saved explicit user width is respected up to max_width (leaving EDITOR_MIN_WIDTH).
        let (saved, _, max_saved) = effective_key_tree_width(px(450.0), base, px(908.0));
        assert_eq!(saved, px(450.0));
        assert_eq!(max_saved, px(638.0));
    }
}
