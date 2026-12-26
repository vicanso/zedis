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

//! Headless budget/resume scan runner for [`super::ZedisValueSearch`]. Zero `gpui` types.

use crate::connection::{ServerDb, ValueMatch, ValueSearchRound, ValueSearchSpec, scan_values_round};
use crate::error::Error;
use async_channel::Sender;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use web_time::Instant;

/// Values larger than this (bytes) are skipped, not read.
pub(super) const MAX_VALUE_BYTES: u64 = 1024 * 1024;
/// Containers (hash/list/set/zset) with more than this many elements are
/// skipped, not read whole.
pub(super) const MAX_CONTAINER_ELEMS: u64 = 10_000;
/// `SCAN COUNT` per master per round — kept modest so cancellation / the time
/// check stay responsive between rounds.
pub(super) const PAGE_COUNT: u64 = 128;

/// Why a search loop stopped — drives the honest summary line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StopReason {
    /// Whole (prefix-scoped) keyspace covered.
    Done,
    /// Scanned as many keys as one run may.
    ScanCapped,
    /// Listed as many matches as one run may — that number. The keys
    /// scanned can be far under their own cap then, and a continue lists
    /// more matches rather than scanning further (#230).
    MatchCapped(usize),
    /// Ran out the time budget.
    Timeout,
    /// User pressed Stop.
    Cancelled,
}

/// The guardrails one run of a search is held to, each counted from the
/// run's start.
#[derive(Clone, Copy)]
pub(super) struct SearchBudget {
    pub(super) scan_cap: usize,
    pub(super) time_budget_secs: u64,
    pub(super) max_matches: usize,
}

impl SearchBudget {
    /// Whether a round ends the run, and why. The match cap comes first:
    /// the hits past it are held for a continue, so even the end of the
    /// keyspace is not the end of the list.
    pub(super) fn stop_after_round(
        &self,
        truncated: bool,
        done: bool,
        scanned: usize,
        elapsed: Duration,
    ) -> Option<StopReason> {
        if truncated {
            Some(StopReason::MatchCapped(self.max_matches))
        } else if done {
            Some(StopReason::Done)
        } else if scanned >= self.scan_cap {
            Some(StopReason::ScanCapped)
        } else if elapsed.as_secs() >= self.time_budget_secs {
            Some(StopReason::Timeout)
        } else {
            None
        }
    }
}

/// Where a stopped search can go on from: what it was asked, as typed, and
/// the cursors past the last page whose hits are on screen.
pub(super) struct Resume {
    pub(super) prefix: String,
    pub(super) query: String,
    pub(super) spec: ValueSearchSpec,
    /// `None` until a first round has answered.
    pub(super) cursors: Option<Vec<u64>>,
    /// Hits of the round that reached the match cap, past it: the cursors
    /// are already beyond their page, so a continue starts with them.
    pub(super) held: Vec<ValueMatch>,
}

impl Resume {
    /// Whether anything is left to read: keys past the cursors, or hits held.
    pub(super) fn has_more(&self) -> bool {
        !self.held.is_empty() || !self.cursors.as_ref().is_some_and(|c| c.iter().all(|&c| c == 0))
    }
}

/// Single `SCAN` + value-read batch emitted by [`run_value_search_rounds`].
#[derive(Debug, Clone)]
pub(super) struct ValueSearchRoundBatch {
    pub(super) next_cursors: Vec<u64>,
    pub(super) matches: Vec<ValueMatch>,
    pub(super) scanned: usize,
    pub(super) skipped_oversized: usize,
}

/// Parameters for one background run of [`run_value_search_rounds`].
pub(super) struct ValueSearchRunRequest {
    pub(super) at: ServerDb,
    pub(super) spec: ValueSearchSpec,
    pub(super) initial_cursors: Option<Vec<u64>>,
    pub(super) budget: SearchBudget,
    pub(super) match_room: usize,
    pub(super) cancel: Arc<AtomicBool>,
}

/// Runs `scan_values_round` batches until done, cancelled, or a budget limit
/// (matches, scanned keys, or elapsed seconds) is reached.
pub(super) async fn run_value_search_rounds(
    req: ValueSearchRunRequest,
    tx: Sender<ValueSearchRoundBatch>,
) -> Result<StopReason, Error> {
    let start = Instant::now();
    let mut cursors = req.initial_cursors;
    let mut scanned_here = 0usize;
    let mut found_here = 0usize;

    loop {
        if req.cancel.load(Ordering::Acquire) {
            return Ok(StopReason::Cancelled);
        }
        let ValueSearchRound {
            cursors: next_cursors,
            matches,
            scanned,
            skipped_oversized,
            done,
        } = scan_values_round(&req.at, &req.spec, cursors).await?;

        scanned_here += scanned;
        found_here += matches.len();
        let truncated = found_here > req.match_room;
        let elapsed = start.elapsed();

        let batch = ValueSearchRoundBatch {
            next_cursors: next_cursors.clone(),
            matches,
            scanned,
            skipped_oversized,
        };
        if tx.send(batch).await.is_err() {
            return Ok(StopReason::Cancelled);
        }
        if let Some(reason) = req.budget.stop_after_round(truncated, done, scanned_here, elapsed) {
            return Ok(reason);
        }
        cursors = Some(next_cursors);
    }
}

/// Move `found` onto `matches` until it holds `limit`, and answer the rest.
pub(super) fn admit_up_to(matches: &mut Vec<ValueMatch>, found: Vec<ValueMatch>, limit: usize) -> Vec<ValueMatch> {
    let room = limit.saturating_sub(matches.len());
    let mut found = found.into_iter();
    matches.extend(found.by_ref().take(room));
    found.collect()
}
