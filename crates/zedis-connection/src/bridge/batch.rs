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

//! Splitting large non-transactional pipelines and targeted node fan-outs so
//! no single `/v1/exec` HTTP payload exceeds [`super::BRIDGE_MAX_REQUEST_BYTES`].

use super::BRIDGE_MAX_REQUEST_BYTES;
use std::ops::Range;

/// Wire budget per `/v1/exec` request chunk, leaving `128 KiB` of headroom for
/// the JSON envelope (`server`, `db`, `desc` capped at 32 items, `pipeline`,
/// `confirm`, `session`).
pub(super) const BRIDGE_BATCH_WIRE_BUDGET: usize = BRIDGE_MAX_REQUEST_BYTES - 128 * 1024;

/// Conservative upper-bound estimate of a single command's contribution to the
/// serialized `/v1/exec` JSON body: Base64 (`4 * ceil(n / 3)`), quotes/commas,
/// and any per-command `fanout_nodes` label.
fn command_wire_estimate(cmd: &[u8], node_len: usize) -> usize {
    cmd.len().div_ceil(3) * 4 + node_len + 16
}

/// Partition `0..commands.len()` into contiguous non-empty ranges whose
/// estimated JSON payload stays within [`BRIDGE_BATCH_WIRE_BUDGET`].
///
/// Always emits at least one command per range so a single oversized command
/// (`> BRIDGE_MAX_REQUEST_BYTES`) still reaches the transport and triggers
/// `BridgeErrorKind::TooLarge` rather than looping infinitely.
pub(super) fn batch_ranges(commands: &[Vec<u8>], node_len_at: impl Fn(usize) -> usize) -> Vec<Range<usize>> {
    if commands.is_empty() {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut used = 0usize;

    for (idx, cmd) in commands.iter().enumerate() {
        let est = command_wire_estimate(cmd, node_len_at(idx));
        if idx > start && used.saturating_add(est) > BRIDGE_BATCH_WIRE_BUDGET {
            ranges.push(start..idx);
            start = idx;
            used = est;
        } else {
            used = used.saturating_add(est);
        }
    }
    ranges.push(start..commands.len());
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_batches_stay_in_one_range() {
        let cmds = vec![b"*2\r\n$4\r\nTYPE\r\n$3\r\nfoo\r\n".to_vec(); 100];
        assert_eq!(batch_ranges(&cmds, |_| 14), vec![0..100]);
    }

    #[test]
    fn oversized_single_command_still_forms_a_unit_range() {
        let cmds = vec![vec![b'x'; BRIDGE_MAX_REQUEST_BYTES], b"*1\r\n$4\r\nPING\r\n".to_vec()];
        assert_eq!(batch_ranges(&cmds, |_| 0), vec![0..1, 1..2]);
    }

    #[test]
    fn sixty_thousand_cluster_enrichment_commands_split_under_budget() {
        let cmd = b"*2\r\n$4\r\nTYPE\r\n$36\r\nuser:session:00000000-0000-0000-0000\r\n".to_vec();
        let cmds = vec![cmd; 60_000];
        let ranges = batch_ranges(&cmds, |_| "10.0.0.12:6379".len());
        assert!(ranges.len() >= 3, "expected >=3 chunks, got {}", ranges.len());
        assert_eq!(ranges.first().map(|r| r.start), Some(0));
        assert_eq!(ranges.last().map(|r| r.end), Some(60_000));
        for pair in ranges.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
        }
    }
}
