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

//! Background housekeeping loop owned by the [`Zedis`] root window: periodic
//! connection-cache expiry, per-tab history & metrics pruning, active-alert
//! reconciliation, and hourly recycle-bin purges.

use super::Zedis;
use crate::connection::clear_expired_cache;
use crate::db::{TRASH_RETENTION_MS, purge_all_trash};
use crate::helpers::{pacing, unix_ts_millis};
use gpui::{AppContext, Context, Task};
use tracing::{error, info};

/// The root's housekeeping loop, for as long as the window is open.
pub(super) fn start_housekeeping(cx: &mut Context<Zedis>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        // 30s ticks. The recycle-bin sweep and the idle expiry of every
        // tab's key histories piggyback on this loop:
        // first run on the first tick (~30s after launch, so a previous
        // session's expired entries don't linger), then hourly — this
        // keeps the 24h retention honest even for a Zedis left running
        // for days. Off-thread: it's a full-table redb scan.
        // The tick and the hourly count are paced per target
        // (`helpers::pacing`): 30s × 120 on the desktop.
        const TRASH_SWEEP_EVERY_TICKS: u64 = pacing::HOUSEKEEPING_HOURLY_TICKS;
        let mut tick: u64 = 0;
        loop {
            cx.background_executor().timer(pacing::HOUSEKEEPING_TICK).await;
            clear_expired_cache();
            if tick.is_multiple_of(TRASH_SWEEP_EVERY_TICKS) {
                // A week-long expiry needs no finer check than hourly.
                let _ = this.update(cx, |root, cx| {
                    root.prune_closed_tab_metrics(cx);
                    root.sync_active_alerts(cx);
                    for tab in &root.tabs {
                        let state = tab.content.read(cx).server_state();
                        state.update(cx, |state, cx| state.sweep_expired_histories(cx));
                    }
                });
                cx.background_spawn(async {
                    match purge_all_trash(unix_ts_millis() - TRASH_RETENTION_MS) {
                        Ok(removed) if removed > 0 => info!(removed, "purged expired trash entries"),
                        Ok(_) => {}
                        Err(e) => error!(error = %e, "trash purge failed"),
                    }
                })
                .detach();
            }
            tick += 1;
        }
    })
}
