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

//! Adaptive per-round `SCAN COUNT` pacing so key-tree scans start gently and
//! back off before tripping `slowlog-log-slower-than`.

use std::time::Duration;

/// Lower bound for adaptive `SCAN COUNT` so a slow link still makes forward progress.
pub const ADAPTIVE_SCAN_MIN_COUNT: u64 = 250;
/// Starting `SCAN COUNT` on a fresh connection before server latency is measured.
pub const ADAPTIVE_SCAN_INITIAL_COUNT: u64 = 1_000;
const DEFAULT_MAX_COUNT: u64 = 10_000;
const FALLBACK_LOW_WATER_US: u64 = 2_500;
const FALLBACK_HIGH_WATER_US: u64 = 6_000;

/// Dynamically tunes per-round `SCAN COUNT` between [`ADAPTIVE_SCAN_MIN_COUNT`]
/// and the user's configured maximum based on round-trip latency and the
/// server's `slowlog-log-slower-than` threshold when known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdaptiveScanCount {
    current: u64,
    min_count: u64,
    max_count: u64,
    slowlog_threshold_us: Option<u64>,
}

impl Default for AdaptiveScanCount {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_COUNT, None)
    }
}

impl AdaptiveScanCount {
    pub fn new(max_count: u64, slowlog_threshold_us: Option<u64>) -> Self {
        let min_count = ADAPTIVE_SCAN_MIN_COUNT;
        let max_count = max_count.max(min_count);
        Self {
            current: ADAPTIVE_SCAN_INITIAL_COUNT.min(max_count),
            min_count,
            max_count,
            slowlog_threshold_us: slowlog_threshold_us.filter(|&us| us > 0),
        }
    }

    pub fn set_slowlog_threshold_us(&mut self, slower_than_us: Option<i64>) {
        self.slowlog_threshold_us = slower_than_us.filter(|&us| us > 0).map(|us| us as u64);
    }

    pub fn set_max_count(&mut self, max_count: u64) {
        let max_count = max_count.max(self.min_count);
        self.max_count = max_count;
        self.current = self.current.clamp(self.min_count, self.max_count);
    }

    pub fn count(&self) -> u64 {
        self.current
    }

    /// Updates the paced `COUNT` from the observed `SCAN` round duration and
    /// returns the count to use on the next round.
    pub fn record_round(&mut self, elapsed: Duration) -> u64 {
        self.record_round_with_rtt(elapsed, None, 0)
    }

    /// Like [`Self::record_round`], subtracting estimated wire transit time
    /// (`baseline_rtt * round_trips`) so high-RTT WAN/SSH/Web links do not
    /// mistake network round-trip latency for Redis server CPU saturation.
    pub fn record_round_with_rtt(
        &mut self,
        elapsed: Duration,
        baseline_rtt: Option<Duration>,
        round_trips: u32,
    ) -> u64 {
        let server_elapsed = match baseline_rtt {
            Some(rtt) if round_trips > 0 => elapsed.saturating_sub(rtt.saturating_mul(round_trips)),
            _ => elapsed,
        };
        let (low_water_us, high_water_us) = match self.slowlog_threshold_us {
            Some(threshold_us) => (
                (threshold_us * 30 / 100).clamp(1_000, 8_000),
                (threshold_us * 75 / 100).clamp(2_000, 20_000),
            ),
            None => (FALLBACK_LOW_WATER_US, FALLBACK_HIGH_WATER_US),
        };
        let elapsed_us = u64::try_from(server_elapsed.as_micros()).unwrap_or(u64::MAX);
        if elapsed_us >= high_water_us {
            self.current = (self.current / 2).max(self.min_count);
        } else if elapsed_us <= low_water_us {
            self.current = (self.current.saturating_mul(3) / 2).min(self.max_count);
        }
        self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_at_initial_count_clamped_by_max() {
        let pace = AdaptiveScanCount::new(10_000, None);
        assert_eq!(pace.count(), ADAPTIVE_SCAN_INITIAL_COUNT);

        let small_max = AdaptiveScanCount::new(500, None);
        assert_eq!(small_max.count(), 500);

        let tiny_max = AdaptiveScanCount::new(100, None);
        assert_eq!(tiny_max.count(), ADAPTIVE_SCAN_MIN_COUNT);
    }

    #[test]
    fn ramps_up_on_fast_rounds_and_caps_at_max() {
        let mut pace = AdaptiveScanCount::new(5_000, Some(10_000));
        assert_eq!(pace.record_round(Duration::from_millis(2)), 1_500);
        assert_eq!(pace.record_round(Duration::from_millis(2)), 2_250);
        assert_eq!(pace.record_round(Duration::from_millis(2)), 3_375);
        assert_eq!(pace.record_round(Duration::from_millis(2)), 5_000);
        assert_eq!(pace.record_round(Duration::from_millis(1)), 5_000);
    }

    #[test]
    fn backs_off_when_approaching_slowlog_threshold_down_to_min() {
        let mut pace = AdaptiveScanCount::new(10_000, Some(10_000));
        pace.set_max_count(10_000);
        // 75% of 10ms = 7.5ms triggers halving.
        assert_eq!(pace.record_round(Duration::from_millis(8)), 500);
        assert_eq!(pace.record_round(Duration::from_millis(8)), 250);
        assert_eq!(pace.record_round(Duration::from_millis(15)), ADAPTIVE_SCAN_MIN_COUNT);
    }

    #[test]
    fn ignores_disabled_or_zero_slowlog_threshold_and_holds_middle_band() {
        let mut pace = AdaptiveScanCount::new(10_000, None);
        pace.set_slowlog_threshold_us(Some(-1));
        // Middle band (between 2.5ms and 6ms fallback) keeps current steady.
        assert_eq!(pace.record_round(Duration::from_millis(4)), 1_000);

        pace.set_slowlog_threshold_us(Some(0));
        assert_eq!(pace.record_round(Duration::from_millis(7)), 500);
    }

    #[test]
    fn high_rtt_link_ramps_up_once_network_transit_is_discounted() {
        let mut pace = AdaptiveScanCount::new(5_000, Some(10_000));
        let rtt = Some(Duration::from_millis(25));
        assert_eq!(pace.record_round_with_rtt(Duration::from_millis(52), rtt, 2), 1_500);
        assert_eq!(pace.record_round_with_rtt(Duration::from_millis(52), rtt, 2), 2_250);
        assert_eq!(pace.record_round_with_rtt(Duration::from_millis(60), rtt, 2), 1_125);
    }
}
