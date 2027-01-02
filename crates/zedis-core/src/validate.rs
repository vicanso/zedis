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

use crate::duration::parse_human_duration;
use crate::ttl::TtlJitter;

pub fn validate_ttl(s: &str) -> bool {
    if s.is_empty() || s.parse::<usize>().is_ok() {
        return true;
    }
    parse_human_duration(s).is_ok()
}

/// Whether `s` asks the TTL field to remove a key's expiration (`-1` or `persist`).
pub fn is_persist_ttl_input(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed == "-1" || trimmed.eq_ignore_ascii_case("persist")
}

/// Whether a single keystroke in the inline TTL edit box should be accepted
/// (empty, `-` on the way to `-1`, `-1`, prefixes of `persist`, or any valid duration).
pub fn is_ttl_edit_keystroke_valid(s: &str, formatted_duration: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed == "-" || is_persist_ttl_input(trimmed) {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if "persist".starts_with(&lower) {
        return true;
    }
    validate_ttl(formatted_duration)
}

/// The whole seconds a TTL field asks for: a bare number is seconds, anything
/// else a human-readable duration (`90s`, `1h30m`, `7d`). `None` when it asks for
/// nothing `EXPIRE` should be sent — blank, unparsable, or under one second.
///
/// Zero is refused on purpose: `EXPIRE key 0` is a TTL already in the past,
/// so the server *deletes* the key, and `500ms` truncates to that. A TTL
/// field is never where a key gets deleted; that has its own confirmed path.
/// [`validate_ttl`] stays the looser keystroke filter, so typing is not
/// blocked on the way to a valid value.
pub fn ttl_secs(s: &str) -> Option<u64> {
    let s = s.trim();
    let secs = match s.parse::<u64>() {
        Ok(secs) => secs,
        Err(_) => parse_human_duration(s).ok()?.as_secs(),
    };
    (secs > 0).then_some(secs)
}

/// Parses a batch TTL expression: either an explicit `min..max` range (such as
/// `1h..2h` or `3600..7200`, ignoring `jitter`) or a single duration adjusted
/// by `jitter`.
pub fn ttl_secs_range(input: &str, jitter: TtlJitter) -> Option<(u64, u64)> {
    let trimmed = input.trim();
    if let Some((lo_str, hi_str)) = trimmed.split_once("..") {
        let lo = ttl_secs(lo_str)?;
        let hi = ttl_secs(hi_str)?;
        return (hi >= lo).then_some((lo, hi));
    }
    let base = ttl_secs(trimmed)?;
    Some(jitter.apply(base))
}

pub fn validate_long_string(s: &str) -> bool {
    s.len() <= 4096
}

/// Normalise one end of a sorted-set score range into what `ZRANGEBYSCORE`
/// accepts: a number, `-inf` / `+inf`, or either prefixed with `(` for an
/// exclusive bound. Returns `None` when the text is none of those.
///
/// Validating client-side rather than letting the server answer "min or max
/// is not a float": by the time that error arrives the panel has already
/// cleared its rows for a query that was never going to run.
///
/// Blank is deliberately *not* an error — the caller decides what an empty
/// end means (the filter reads it as the open end) — so it maps to `-inf` /
/// `+inf` there, not here.
pub fn normalize_score_bound(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (prefix, number) = match trimmed.strip_prefix('(') {
        Some(rest) => ("(", rest.trim()),
        None => ("", trimmed),
    };
    let lower = number.to_ascii_lowercase();
    if matches!(lower.as_str(), "-inf" | "+inf" | "inf") {
        // Redis spells the open ends `-inf` / `+inf`; a bare `inf` is the
        // upper one, and normalising it here keeps the sent command
        // literal rather than hoping the server is lenient.
        let canonical = if lower == "-inf" { "-inf" } else { "+inf" };
        return Some(format!("{prefix}{canonical}"));
    }
    let value: f64 = lower.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    Some(format!("{prefix}{number}"))
}

#[cfg(test)]
mod ttl_secs_tests {
    use super::ttl_secs;

    #[test]
    fn a_ttl_is_whole_seconds_and_at_least_one() {
        assert_eq!(ttl_secs("3600"), Some(3600));
        assert_eq!(ttl_secs(" 90s "), Some(90));
        assert_eq!(ttl_secs("1h30m"), Some(5400));
        assert_eq!(ttl_secs("7d"), Some(604_800));
        assert_eq!(ttl_secs("1.5s"), Some(1));
    }

    #[test]
    fn nothing_that_would_delete_the_key_is_a_ttl() {
        // `EXPIRE key 0` deletes the key; so does anything that truncates to 0.
        assert_eq!(ttl_secs("0"), None);
        assert_eq!(ttl_secs("0s"), None);
        assert_eq!(ttl_secs("500ms"), None);
        assert_eq!(ttl_secs("0.5s"), None);
        assert_eq!(ttl_secs(""), None);
        assert_eq!(ttl_secs("soon"), None);
    }

    #[test]
    fn range_parses_explicit_bounds_or_applies_jitter() {
        use super::super::ttl::TtlJitter;
        use super::ttl_secs_range;

        assert_eq!(ttl_secs_range("1h..2h", TtlJitter::Off), Some((3600, 7200)));
        assert_eq!(ttl_secs_range(" 3600 .. 7200 ", TtlJitter::Pct20), Some((3600, 7200)));
        assert_eq!(ttl_secs_range("1h", TtlJitter::Pct10), Some((3240, 3960)));
        assert_eq!(ttl_secs_range("2h..1h", TtlJitter::Off), None);
        assert_eq!(ttl_secs_range("0..100", TtlJitter::Off), None);
        assert_eq!(ttl_secs_range("1h..2h..3h", TtlJitter::Off), None);
    }

    #[test]
    fn persist_ttl_inputs_and_keystrokes_are_accepted() {
        use super::{is_persist_ttl_input, is_ttl_edit_keystroke_valid};

        assert!(is_persist_ttl_input("-1"));
        assert!(is_persist_ttl_input(" -1 "));
        assert!(is_persist_ttl_input("persist"));
        assert!(is_persist_ttl_input(" PERSIST "));
        assert!(!is_persist_ttl_input("-2"));
        assert!(!is_persist_ttl_input("0"));
        assert!(!is_persist_ttl_input("per"));

        assert!(is_ttl_edit_keystroke_valid("", ""));
        assert!(is_ttl_edit_keystroke_valid("-", "-"));
        assert!(is_ttl_edit_keystroke_valid("-1", "-1"));
        assert!(is_ttl_edit_keystroke_valid("p", "p"));
        assert!(is_ttl_edit_keystroke_valid("PerS", "PerS"));
        assert!(is_ttl_edit_keystroke_valid("persist", "persist"));
        assert!(!is_ttl_edit_keystroke_valid("-2", "-2s"));
        assert!(!is_ttl_edit_keystroke_valid("abc", "abc"));
    }
}

#[cfg(test)]
mod score_bound_tests {
    use super::normalize_score_bound;

    #[test]
    fn plain_numbers_and_infinities_pass_through() {
        assert_eq!(normalize_score_bound("10").as_deref(), Some("10"));
        assert_eq!(normalize_score_bound(" -2.5 ").as_deref(), Some("-2.5"));
        assert_eq!(normalize_score_bound("-inf").as_deref(), Some("-inf"));
        assert_eq!(normalize_score_bound("+inf").as_deref(), Some("+inf"));
        // A bare `inf` is the upper end, and is spelled the way Redis wants.
        assert_eq!(normalize_score_bound("inf").as_deref(), Some("+inf"));
        assert_eq!(normalize_score_bound("INF").as_deref(), Some("+inf"));
    }

    #[test]
    fn the_exclusive_prefix_is_kept() {
        assert_eq!(normalize_score_bound("(5").as_deref(), Some("(5"));
        assert_eq!(normalize_score_bound("( 5").as_deref(), Some("(5"));
        assert_eq!(normalize_score_bound("(-inf").as_deref(), Some("(-inf"));
    }

    #[test]
    fn anything_the_server_would_reject_is_refused_here() {
        assert_eq!(normalize_score_bound(""), None);
        assert_eq!(normalize_score_bound("   "), None);
        assert_eq!(normalize_score_bound("abc"), None);
        assert_eq!(normalize_score_bound("nan"), None);
        assert_eq!(normalize_score_bound("1..2"), None);
        assert_eq!(normalize_score_bound("[5"), None);
        // A stray prefix with nothing after it.
        assert_eq!(normalize_score_bound("("), None);
    }
}
