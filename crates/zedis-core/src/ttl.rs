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

/// Threshold below which a live TTL is rendered with the warning colour
/// (`Expiring`). Two minutes is the smallest window that still leaves
/// enough time for the user to spot the chip, open the key, and run
/// `EXPIRE` or copy the value before it vanishes.
pub const TTL_EXPIRING_THRESHOLD_SECS: i64 = 120;

const SECS_PER_HOUR: i64 = 3600;
const SECS_PER_DAY: i64 = 86400;
const SECS_PER_WEEK: i64 = 7 * SECS_PER_DAY;

/// Relative jitter presets applied around a base TTL when expiring a batch of
/// keys so they do not all vanish at the same second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TtlJitter {
    #[default]
    Off,
    Pct10,
    Pct20,
    Pct30,
}

impl TtlJitter {
    pub const ALL: [TtlJitter; 4] = [Self::Off, Self::Pct10, Self::Pct20, Self::Pct30];

    /// Compact badge label for non-zero presets (`±10%`, `±20%`, `±30%`).
    pub fn short_label(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Pct10 => Some("±10%"),
            Self::Pct20 => Some("±20%"),
            Self::Pct30 => Some("±30%"),
        }
    }

    /// Inclusive `(min_secs, max_secs)` bounds around `base_secs`, floored at
    /// 1 second so `EXPIRE` never receives `0`.
    pub fn apply(self, base_secs: u64) -> (u64, u64) {
        let base = base_secs.max(1);
        match self {
            Self::Off => (base, base),
            Self::Pct10 => (
                (base.saturating_mul(90) / 100).max(1),
                base.saturating_mul(110).div_ceil(100).max(1),
            ),
            Self::Pct20 => (
                (base.saturating_mul(80) / 100).max(1),
                base.saturating_mul(120).div_ceil(100).max(1),
            ),
            Self::Pct30 => (
                (base.saturating_mul(70) / 100).max(1),
                base.saturating_mul(130).div_ceil(100).max(1),
            ),
        }
    }
}

/// Key-tree TTL range filter applied **locally** on the already-loaded
/// `key_ttls` cache (no extra Redis round-trips). Presets align with the
/// memory-analyzer histogram buckets plus an ops-oriented "expiring soon".
///
/// Wire form (`as_str` / `from_name`) is used by the key-tree action payload
/// so the colour/type enums stay free of gpui `Action` bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TtlFilter {
    /// No TTL constraint — every key passes this dimension.
    #[default]
    All,
    /// Permanent keys (`TTL` == `-1`).
    NoTtl,
    /// About to expire: `0 ≤ ttl < TTL_EXPIRING_THRESHOLD_SECS`.
    Expiring,
    /// Live expiry within an hour: `0 ≤ ttl < 3600`.
    Lt1h,
    /// Live expiry within a day: `0 ≤ ttl < 86400`.
    Lt1d,
    /// Live expiry within a week: `0 ≤ ttl < 7d`.
    Lt7d,
    /// Long-lived keys: `ttl ≥ 7d`.
    Gte7d,
}

impl TtlFilter {
    /// Stable id for menus / action payloads.
    pub fn as_str(self) -> &'static str {
        match self {
            TtlFilter::All => "all",
            TtlFilter::NoTtl => "no_ttl",
            TtlFilter::Expiring => "expiring",
            TtlFilter::Lt1h => "lt_1h",
            TtlFilter::Lt1d => "lt_1d",
            TtlFilter::Lt7d => "lt_7d",
            TtlFilter::Gte7d => "gte_7d",
        }
    }

    /// Parse a wire id; unknown values fall back to [`TtlFilter::All`].
    pub fn from_name(s: &str) -> Self {
        match s {
            "no_ttl" => TtlFilter::NoTtl,
            "expiring" => TtlFilter::Expiring,
            "lt_1h" => TtlFilter::Lt1h,
            "lt_1d" => TtlFilter::Lt1d,
            "lt_7d" => TtlFilter::Lt7d,
            "gte_7d" => TtlFilter::Gte7d,
            _ => TtlFilter::All,
        }
    }

    /// Whether a cached TTL value matches this filter.
    ///
    /// `None` (not yet loaded) and `-2` (key vanished between SCAN and TTL)
    /// never match a non-`All` filter — the UI filters only on already-known
    /// TTL samples, never triggers a full-keyspace TTL pass.
    pub fn matches(self, ttl_secs: Option<i64>) -> bool {
        if matches!(self, TtlFilter::All) {
            return true;
        }
        let Some(ttl) = ttl_secs else {
            return false;
        };
        match self {
            TtlFilter::All => true,
            TtlFilter::NoTtl => ttl == -1,
            TtlFilter::Expiring => (0..TTL_EXPIRING_THRESHOLD_SECS).contains(&ttl),
            TtlFilter::Lt1h => (0..SECS_PER_HOUR).contains(&ttl),
            TtlFilter::Lt1d => (0..SECS_PER_DAY).contains(&ttl),
            TtlFilter::Lt7d => (0..SECS_PER_WEEK).contains(&ttl),
            TtlFilter::Gte7d => ttl >= SECS_PER_WEEK,
        }
    }
}

/// Semantic classification of a key's TTL for chip rendering. The view
/// layer maps this to actual theme colours — keeping the mapping out of
/// the helper avoids dragging the `gpui` theme into a pure-logic module
/// and lets dark/light themes pick their own palettes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtlChipKind {
    /// `-1`: no expiry. Rendered in a neutral / muted colour.
    Perm,
    /// `0..TTL_EXPIRING_THRESHOLD_SECS`: about to expire. Rendered as
    /// a single warning colour so the user can spot keys that won't
    /// outlast the current session.
    Expiring,
    /// `>= TTL_EXPIRING_THRESHOLD_SECS`: comfortably live. Healthy colour.
    Live,
}

/// Decide whether a chip should be rendered for this TTL and what kind.
/// `-2` (key vanished between SCAN and TTL) returns `None` — that's a
/// transient race we don't surface.
pub fn ttl_chip_kind(ttl_secs: i64) -> Option<TtlChipKind> {
    match ttl_secs {
        -2 => None,
        -1 => Some(TtlChipKind::Perm),
        s if s < TTL_EXPIRING_THRESHOLD_SECS => Some(TtlChipKind::Expiring),
        _ => Some(TtlChipKind::Live),
    }
}

/// The most years the tree's chip counts; past them it reads `>99y`.
const TTL_CHIP_MAX_YEARS: i64 = 99;

/// Compact TTL chip label used in the Key Tree. Two-digit cap on the
/// number, then a unit letter — `12s`, `4m`, `23h`, `7d`, `52w`, `3y` —
/// and `>99y` for a century or more. `∞` is used for perm keys.
///
/// Returns `None` only for `-2` (missing key — no chip rendered).
pub fn format_ttl_chip(ttl_secs: i64) -> Option<String> {
    if ttl_secs == -2 {
        return None;
    }
    if ttl_secs == -1 {
        return Some("∞".into());
    }
    // Every tier stays within three characters (two digits + unit) so the
    // fixed-width tree chip fits — precision degrades with magnitude, but
    // the chip never lies: ≥100 days climbs to weeks, then years, instead
    // of the old clamp that showed a year-long TTL as "99d".
    let s = if ttl_secs < 60 {
        format!("{ttl_secs}s")
    } else if ttl_secs < 3600 {
        format!("{}m", ttl_secs / 60)
    } else if ttl_secs < 86400 {
        format!("{}h", ttl_secs / 3600)
    } else if ttl_secs < 100 * 86400 {
        format!("{}d", ttl_secs / 86400)
    } else if ttl_secs < 700 * 86400 {
        // 100–699 days: 14w–99w, still two digits.
        format!("{}w", ttl_secs / (7 * 86400))
    } else {
        // Years have no tier above them, and a TTL can be any number of
        // them: milliseconds handed to `EXPIRE` as seconds is 56,831 years,
        // which wrapped in the chip's fixed width, made the row two lines
        // tall and laid it over the next (#190). How many is the key bar's
        // to say; here "more than a lifetime" is enough.
        match ttl_secs / (365 * 86400) {
            years if years > TTL_CHIP_MAX_YEARS => format!(">{TTL_CHIP_MAX_YEARS}y"),
            years => format!("{years}y"),
        }
    };
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::{TtlChipKind, TtlFilter, format_ttl_chip, ttl_chip_kind};

    fn chip(s: Option<String>) -> Option<String> {
        s
    }

    #[test]
    fn kind_dispatch() {
        assert_eq!(ttl_chip_kind(-2), None);
        assert_eq!(ttl_chip_kind(-1), Some(TtlChipKind::Perm));
        // Below 2 minutes ⇒ Expiring
        assert_eq!(ttl_chip_kind(0), Some(TtlChipKind::Expiring));
        assert_eq!(ttl_chip_kind(59), Some(TtlChipKind::Expiring));
        assert_eq!(ttl_chip_kind(119), Some(TtlChipKind::Expiring));
        // The 2-minute boundary itself is Live — strictly less-than.
        assert_eq!(ttl_chip_kind(120), Some(TtlChipKind::Live));
        assert_eq!(ttl_chip_kind(3600), Some(TtlChipKind::Live));
    }

    #[test]
    fn filter_all_passes_everything() {
        assert!(TtlFilter::All.matches(None));
        assert!(TtlFilter::All.matches(Some(-2)));
        assert!(TtlFilter::All.matches(Some(-1)));
        assert!(TtlFilter::All.matches(Some(30)));
    }

    #[test]
    fn filter_no_ttl_and_expiring() {
        assert!(TtlFilter::NoTtl.matches(Some(-1)));
        assert!(!TtlFilter::NoTtl.matches(Some(0)));
        assert!(!TtlFilter::NoTtl.matches(None));
        assert!(TtlFilter::Expiring.matches(Some(0)));
        assert!(TtlFilter::Expiring.matches(Some(119)));
        assert!(!TtlFilter::Expiring.matches(Some(120)));
        assert!(!TtlFilter::Expiring.matches(Some(-1)));
        // Unknown / missing never match a constrained filter.
        assert!(!TtlFilter::Expiring.matches(None));
        assert!(!TtlFilter::Expiring.matches(Some(-2)));
    }

    #[test]
    fn filter_hour_day_week_buckets() {
        assert!(TtlFilter::Lt1h.matches(Some(3599)));
        assert!(!TtlFilter::Lt1h.matches(Some(3600)));
        assert!(TtlFilter::Lt1d.matches(Some(3600)));
        assert!(!TtlFilter::Lt1d.matches(Some(86400)));
        assert!(TtlFilter::Lt7d.matches(Some(86400)));
        assert!(!TtlFilter::Lt7d.matches(Some(7 * 86400)));
        assert!(TtlFilter::Gte7d.matches(Some(7 * 86400)));
        assert!(!TtlFilter::Gte7d.matches(Some(7 * 86400 - 1)));
    }

    #[test]
    fn filter_roundtrip_wire_ids() {
        for f in [
            TtlFilter::All,
            TtlFilter::NoTtl,
            TtlFilter::Expiring,
            TtlFilter::Lt1h,
            TtlFilter::Lt1d,
            TtlFilter::Lt7d,
            TtlFilter::Gte7d,
        ] {
            assert_eq!(TtlFilter::from_name(f.as_str()), f);
        }
        assert_eq!(TtlFilter::from_name("nope"), TtlFilter::All);
    }

    #[test]
    fn chip_seconds_minutes_hours_days() {
        assert_eq!(chip(format_ttl_chip(0)).as_deref(), Some("0s"));
        assert_eq!(chip(format_ttl_chip(59)).as_deref(), Some("59s"));
        assert_eq!(chip(format_ttl_chip(60)).as_deref(), Some("1m"));
        assert_eq!(chip(format_ttl_chip(3599)).as_deref(), Some("59m"));
        assert_eq!(chip(format_ttl_chip(3600)).as_deref(), Some("1h"));
        assert_eq!(chip(format_ttl_chip(86399)).as_deref(), Some("23h"));
        assert_eq!(chip(format_ttl_chip(86400)).as_deref(), Some("1d"));
    }

    #[test]
    fn chip_climbs_to_weeks_then_years_past_99_days() {
        // Boundary: 99 days is the last day-denominated chip.
        assert_eq!(chip(format_ttl_chip(99 * 86400)).as_deref(), Some("99d"));
        // 100–699 days read in weeks (14w–99w) — never the old "99d" lie.
        assert_eq!(chip(format_ttl_chip(100 * 86400)).as_deref(), Some("14w"));
        assert_eq!(chip(format_ttl_chip(365 * 86400)).as_deref(), Some("52w"));
        assert_eq!(chip(format_ttl_chip(699 * 86400)).as_deref(), Some("99w"));
        // From 700 days on, years — still at most two digits + unit.
        assert_eq!(chip(format_ttl_chip(700 * 86400)).as_deref(), Some("1y"));
        assert_eq!(chip(format_ttl_chip(3 * 365 * 86400)).as_deref(), Some("3y"));
    }

    /// The chip is a fixed width, and years are the last unit: past 99 of
    /// them it says so instead of growing a digit per order of magnitude.
    #[test]
    fn chip_stops_counting_years_at_a_century() {
        let years = |n: i64| chip(format_ttl_chip(n * 365 * 86400));
        assert_eq!(years(99).as_deref(), Some("99y"));
        assert_eq!(years(100).as_deref(), Some(">99y"));
        // A Unix time in milliseconds, given to `EXPIRE` as seconds (#190).
        assert_eq!(chip(format_ttl_chip(1_792_222_416_000)).as_deref(), Some(">99y"));
        // And the furthest a TTL goes.
        assert_eq!(chip(format_ttl_chip(i64::MAX)).as_deref(), Some(">99y"));
    }

    #[test]
    fn chip_perm_uses_infinity_glyph() {
        assert_eq!(chip(format_ttl_chip(-1)).as_deref(), Some("∞"));
    }

    #[test]
    fn chip_missing_renders_nothing() {
        assert!(format_ttl_chip(-2).is_none());
    }

    #[test]
    fn jitter_bounds_clamp_minimum_to_one_second() {
        use super::TtlJitter;

        assert_eq!(TtlJitter::Off.apply(3600), (3600, 3600));
        assert_eq!(TtlJitter::Pct10.apply(3600), (3240, 3960));
        assert_eq!(TtlJitter::Pct20.apply(3600), (2880, 4320));
        assert_eq!(TtlJitter::Pct30.apply(3600), (2520, 4680));
        assert_eq!(TtlJitter::Pct10.apply(1), (1, 2));
        assert_eq!(TtlJitter::Pct30.apply(5), (3, 7));
    }
}
