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

//! How often the app polls a server on its own — the one place the desktop
//! and the browser differ in *pace*.
//!
//! On the desktop a beat is a command on a pooled socket, and 2s keeps the
//! status bar's chips live. In the browser the same beat is two or three
//! HTTP requests through the bridge, from every open page of every account,
//! against a bridge and a Redis that are shared — so the browser build polls
//! about five times slower. Only the *unprompted* polls are paced here: a
//! refresh that follows something the user did (a failover, a reshard, the
//! Refresh button) still goes out at once, because `refresh_redis_info` is
//! called directly there and the pace only decides how often the metronome
//! ticks.
//!
//! Nothing downstream assumes the desktop values. Chart rates divide by the
//! gap between two samples' timestamps, the offline threshold counts misses
//! rather than seconds, and the backoff doubles from whatever the heartbeat
//! is. Each pair is two constants under their own gate, desktop first: the
//! desktop values are not derived from the browser's or the other way round,
//! so changing one cannot move the other (CLAUDE.md, *Desktop first*).

use std::time::Duration;

/// The status bar's metronome: `PING` + `INFO` per master. Also the first
/// wait of the reconnect backoff, and the Metrics panel's redraw tick (it
/// only re-reads the cache this beat fills).
#[cfg(not(target_family = "wasm"))]
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(2);
#[cfg(target_family = "wasm")]
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);

/// A workspace tab that is not the active one still beats, this far apart
/// (seconds).
#[cfg(not(target_family = "wasm"))]
pub const BACKGROUND_REFRESH_SECS: i64 = 30;
#[cfg(target_family = "wasm")]
pub const BACKGROUND_REFRESH_SECS: i64 = 60;

/// The status bar's key total: one `DBSIZE` at most this often (seconds).
#[cfg(not(target_family = "wasm"))]
pub const DBSIZE_REFRESH_SECS: i64 = 60;
#[cfg(target_family = "wasm")]
pub const DBSIZE_REFRESH_SECS: i64 = 300;

/// The slow-log sample behind the status bar's badge (seconds).
#[cfg(not(target_family = "wasm"))]
pub const SLOW_LOG_CHECK_SECS: i64 = 60;
#[cfg(target_family = "wasm")]
pub const SLOW_LOG_CHECK_SECS: i64 = 300;

/// The Latency tab's `LATENCY LATEST` poll, while that tab is showing.
#[cfg(not(target_family = "wasm"))]
pub const LATENCY_POLL_INTERVAL: Duration = Duration::from_secs(5);
#[cfg(target_family = "wasm")]
pub const LATENCY_POLL_INTERVAL: Duration = Duration::from_secs(15);

/// The size / top-commands log's `COMMANDLOG GET`, while one of them is the
/// log the Slow Log panel shows (the slow log itself rides the heartbeat).
#[cfg(not(target_family = "wasm"))]
pub const COMMANDLOG_POLL_INTERVAL: Duration = Duration::from_secs(30);
#[cfg(target_family = "wasm")]
pub const COMMANDLOG_POLL_INTERVAL: Duration = Duration::from_secs(60);

/// The Topology page's per-master load sample, while its Load tab is open.
#[cfg(not(target_family = "wasm"))]
pub const CLUSTER_LOAD_POLL_INTERVAL: Duration = Duration::from_secs(5);
#[cfg(target_family = "wasm")]
pub const CLUSTER_LOAD_POLL_INTERVAL: Duration = Duration::from_secs(15);

/// The Reshard tab's atomic slot migration status, while it is open.
#[cfg(not(target_family = "wasm"))]
pub const SLOT_MIGRATION_POLL_INTERVAL: Duration = Duration::from_secs(2);
#[cfg(target_family = "wasm")]
pub const SLOT_MIGRATION_POLL_INTERVAL: Duration = Duration::from_secs(10);

/// The tray menu's memory / ops line. Local only — it reads the metrics the
/// heartbeat already gathered — and the desktop's alone.
#[cfg(not(target_family = "wasm"))]
pub const TRAY_REFRESH_INTERVAL: Duration = Duration::from_secs(5);

/// The Server Load panel's `INFO commandstats` sample, while it is open (a
/// payload that grows with the number of distinct commands). Seconds, because
/// the panel prints it ("sampled Ns ago · every Ns").
#[cfg(not(target_family = "wasm"))]
pub const SERVER_LOAD_POLL_SECS: u64 = 3;
#[cfg(target_family = "wasm")]
pub const SERVER_LOAD_POLL_SECS: u64 = 10;

/// The Server Load panel's `INFO commandstats` poll interval (`Duration`).
#[cfg(not(target_family = "wasm"))]
pub const SERVER_LOAD_POLL_INTERVAL: Duration = Duration::from_secs(SERVER_LOAD_POLL_SECS);
#[cfg(target_family = "wasm")]
pub const SERVER_LOAD_POLL_INTERVAL: Duration = Duration::from_secs(SERVER_LOAD_POLL_SECS);

/// The Hot Keys panel's report, while it is open (seconds).
#[cfg(not(target_family = "wasm"))]
pub const HOTKEYS_POLL_SECS: u64 = 2;
#[cfg(target_family = "wasm")]
pub const HOTKEYS_POLL_SECS: u64 = 10;

/// The Hot Keys panel's report poll interval (`Duration`).
#[cfg(not(target_family = "wasm"))]
pub const HOTKEYS_POLL_INTERVAL: Duration = Duration::from_secs(HOTKEYS_POLL_SECS);
#[cfg(target_family = "wasm")]
pub const HOTKEYS_POLL_INTERVAL: Duration = Duration::from_secs(HOTKEYS_POLL_SECS);

/// The Key Timeline dialog's change-detection poll, while that dialog is open
/// and not paused. Complements keyspace push notifications so mutations are
/// still captured on servers where `notify-keyspace-events` is disabled.
#[cfg(not(target_family = "wasm"))]
pub const KEY_TIMELINE_POLL_INTERVAL: Duration = Duration::from_secs(2);
#[cfg(target_family = "wasm")]
pub const KEY_TIMELINE_POLL_INTERVAL: Duration = Duration::from_secs(10);

/// The Live Monitor's `CLIENT LIST`, while it runs: which addresses are
/// Zedis's own connections, so their commands can be left out of the feed.
/// Our connections come and go — a pooled one expires after five idle
/// minutes and is dialed again on another port — so the set is read again
/// this often; a line from a connection newer than the last read shows for
/// at most this long.
#[cfg(not(target_family = "wasm"))]
pub const MONITOR_OWN_CLIENTS_REFRESH: Duration = Duration::from_secs(10);
#[cfg(target_family = "wasm")]
pub const MONITOR_OWN_CLIENTS_REFRESH: Duration = Duration::from_secs(30);

/// The root's housekeeping tick: expired connection caches on every one, and
/// once an hour the idle key histories and the recycle bin. The browser has
/// no SSH sessions, no socket pool and no bin, so only the hourly part means
/// anything there — it ticks once an hour and sweeps on every tick.
#[cfg(not(target_family = "wasm"))]
pub const HOUSEKEEPING_TICK: Duration = Duration::from_secs(30);
#[cfg(target_family = "wasm")]
pub const HOUSEKEEPING_TICK: Duration = Duration::from_secs(3600);
/// How many housekeeping ticks make the hourly sweep.
#[cfg(not(target_family = "wasm"))]
pub const HOUSEKEEPING_HOURLY_TICKS: u64 = 120;
#[cfg(target_family = "wasm")]
pub const HOUSEKEEPING_HOURLY_TICKS: u64 = 1;

/// Whether nobody is looking: a browser page in a background tab, or a
/// desktop window that has not been the active one for [`WINDOW_IDLE_AFTER`].
/// An unattended app polls like a background workspace tab instead of at the
/// heartbeat — `ZedisServerState::is_background()` ORs this in, and the
/// panels that pause on `is_background()` pause with it.
///
/// Why it matters on the desktop too: a beat is commands sent to the server,
/// and on a Redis billed per command (Upstash and the like) a window left
/// open over a weekend is tens of thousands of them that nobody saw the
/// result of. The browser sets this from the page's `visibilitychange`
/// (`zedis-web`'s `set_page_visible`); the desktop from the main window's
/// activation (`root/desktop.rs`), after a grace period so that a glance at
/// another window changes nothing.
pub fn unattended() -> bool {
    UNATTENDED.load(std::sync::atomic::Ordering::Relaxed)
}
static UNATTENDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn set_unattended(unattended: bool) {
    UNATTENDED.store(unattended, std::sync::atomic::Ordering::Relaxed);
}

/// How long the desktop's main window may be inactive before the app counts
/// as unattended. Long enough to read a document, answer a message or use
/// Zedis's own Settings window without the status bar going stale.
#[cfg(not(target_family = "wasm"))]
pub const WINDOW_IDLE_AFTER: Duration = Duration::from_secs(120);

/// How long the desktop waits for the user to answer an SSH host-key
/// confirmation dialog before declining the connection.
#[cfg(not(target_family = "wasm"))]
pub const HOST_KEY_PROMPT_TIMEOUT: Duration = Duration::from_secs(120);

/// Quiet window before persisting desktop window placement to `zedis.toml`
/// after a resize or move.
#[cfg(not(target_family = "wasm"))]
pub const WINDOW_PLACEMENT_SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

/// How often the Pub/Sub panel repaints its elapsed-time status line while a
/// subscription is active (UI-only repaint, sends no commands).
#[cfg(not(target_family = "wasm"))]
pub const PUBSUB_STATUS_TICK_INTERVAL: Duration = Duration::from_secs(5);
#[cfg(target_family = "wasm")]
pub const PUBSUB_STATUS_TICK_INTERVAL: Duration = Duration::from_secs(5);

/// Coalescing window for `KeyTreeUpdated` bursts while a `SCAN` streams pages
/// in, preventing hundreds of full-tree rebuilds per scan.
#[cfg(not(target_family = "wasm"))]
pub const KEY_TREE_UPDATE_COALESCE: Duration = Duration::from_millis(100);
#[cfg(target_family = "wasm")]
pub const KEY_TREE_UPDATE_COALESCE: Duration = Duration::from_millis(100);

/// Minimum yield between memory-analysis `SCAN` rounds.
#[cfg(not(target_family = "wasm"))]
pub const MEMORY_SAMPLER_MIN_YIELD: Duration = Duration::from_micros(500);
#[cfg(target_family = "wasm")]
pub const MEMORY_SAMPLER_MIN_YIELD: Duration = Duration::from_micros(500);

/// Maximum yield cap between memory-analysis `SCAN` rounds.
#[cfg(not(target_family = "wasm"))]
pub const MEMORY_SAMPLER_MAX_YIELD: Duration = Duration::from_millis(20);
#[cfg(target_family = "wasm")]
pub const MEMORY_SAMPLER_MAX_YIELD: Duration = Duration::from_millis(20);

/// Grace period before the editor reveals a loading skeleton for a newly
/// selected key, avoiding a flash on fast local `GET`s.
#[cfg(not(target_family = "wasm"))]
pub const EDITOR_LOADING_REVEAL_DELAY: Duration = Duration::from_millis(300);
#[cfg(target_family = "wasm")]
pub const EDITOR_LOADING_REVEAL_DELAY: Duration = Duration::from_millis(300);

/// How often a browser page asks the bridge for the server list again.
///
/// The desktop owns its list and needs no such poll, so this is the browser's
/// alone, the way [`WINDOW_IDLE_AFTER`] is the desktop's. The list is shared:
/// an entry added by another account, another tab, a script against
/// `/v1/servers`, or a `redis://` link opened elsewhere reaches this page only
/// through this poll — until it existed, only a reload did. A minute, because
/// the reply is the whole list with no secrets, one request a page, and a
/// page nobody is looking at skips it (`unattended`) rather than polling a
/// shared bridge on behalf of a hidden tab.
#[cfg(target_family = "wasm")]
pub const SERVER_LIST_REFRESH: Duration = Duration::from_secs(60);

/// How often a browser page asks the bridge again for the page data other
/// accounts change — key tags and notes, saved scripts (ADR 17). The same
/// minute as the server list, skipped the same way while nobody looks, and
/// asked at once besides when a server or the script library is opened or
/// the page is looked at again; an unchanged answer is a `304`.
#[cfg(target_family = "wasm")]
pub const PAGE_DATA_REFRESH: Duration = Duration::from_secs(60);

/// How soon a page-data refresh is tried again when it was not taken in
/// because this page changed something while it was on its way.
#[cfg(target_family = "wasm")]
pub const PAGE_DATA_RETRY: Duration = Duration::from_secs(2);

/// How often a browser page connected to a Sentinel deployment refreshes
/// `SENTINEL MASTERS` and checks for master failovers while the tab is active
/// (the desktop subscribes to Sentinel Pub/Sub channels instead).
#[cfg(target_family = "wasm")]
pub const SENTINEL_TOPOLOGY_REFRESH: Duration = Duration::from_secs(15);

/// How often a paused key-transfer worker polls its pause flag.
#[cfg(not(target_family = "wasm"))]
pub const TRANSFER_PAUSE_POLL: Duration = Duration::from_millis(100);
#[cfg(target_family = "wasm")]
pub const TRANSFER_PAUSE_POLL: Duration = Duration::from_millis(100);

/// Frame-pace window for foreground UI repaints during streaming batch tasks
/// (key transfer, prefix comparison, value search).
#[cfg(not(target_family = "wasm"))]
pub const BATCH_PROGRESS_PACE: Duration = Duration::from_millis(16);
#[cfg(target_family = "wasm")]
pub const BATCH_PROGRESS_PACE: Duration = Duration::from_millis(50);

/// Live UI countdown tick for open keys whose remaining TTL is within
/// [`SHORT_TTL_COUNTDOWN_MAX_SECS`]. Purely local (`cx.notify()`); issues no commands.
#[cfg(not(target_family = "wasm"))]
pub const SHORT_TTL_COUNTDOWN_INTERVAL: Duration = Duration::from_secs(1);
#[cfg(target_family = "wasm")]
pub const SHORT_TTL_COUNTDOWN_INTERVAL: Duration = Duration::from_secs(1);

/// Open keys with remaining TTL up to one hour tick live every second in the toolbar.
pub const SHORT_TTL_COUNTDOWN_MAX_SECS: i64 = 3_600;

/// The longest a cluster's heartbeat is stretched to, however many masters.
const HEARTBEAT_STRETCH_CAP: Duration = Duration::from_secs(30);

/// The heartbeat interval for a server with `masters` master nodes.
///
/// A beat sends one `INFO` to *every* master, so at a fixed interval a
/// cluster's heartbeat grows with its size — thirty masters at 2s is fifteen
/// `INFO`s a second, for a status bar. The interval is stretched in whole
/// beats so the rate stays at or under two `INFO`s a second: up to four
/// masters beat at the plain interval (a standalone, a Sentinel pair and the
/// common three-master cluster are untouched), 5–8 at twice it, 9–12 at three
/// times, capped at [`HEARTBEAT_STRETCH_CAP`]. In the browser the base is
/// 10s, so the same rule starts stretching at twenty-one masters.
pub fn heartbeat_interval(masters: usize) -> Duration {
    // Masters one beat may cover at two INFOs a second.
    let per_beat = (HEARTBEAT_INTERVAL.as_secs() * 2).max(1) as usize;
    let beats = masters.div_ceil(per_beat).max(1) as u32;
    HEARTBEAT_INTERVAL
        .saturating_mul(beats)
        .min(HEARTBEAT_STRETCH_CAP.max(HEARTBEAT_INTERVAL))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The desktop's pace is part of its behaviour, and this file is where a
    /// change meant for the browser would land by mistake — so the native
    /// values are pinned. (The test binary is native; the browser's values
    /// are not visible here, which is the point.)
    #[test]
    fn the_desktop_pace_is_unchanged() {
        assert_eq!(HEARTBEAT_INTERVAL, Duration::from_secs(2));
        assert_eq!(BACKGROUND_REFRESH_SECS, 30);
        assert_eq!(DBSIZE_REFRESH_SECS, 60);
        assert_eq!(SLOW_LOG_CHECK_SECS, 60);
        assert_eq!(LATENCY_POLL_INTERVAL, Duration::from_secs(5));
        assert_eq!(COMMANDLOG_POLL_INTERVAL, Duration::from_secs(30));
        assert_eq!(CLUSTER_LOAD_POLL_INTERVAL, Duration::from_secs(5));
        assert_eq!(SLOT_MIGRATION_POLL_INTERVAL, Duration::from_secs(2));
        assert_eq!(TRAY_REFRESH_INTERVAL, Duration::from_secs(5));
        assert_eq!(SERVER_LOAD_POLL_SECS, 3);
        assert_eq!(SERVER_LOAD_POLL_INTERVAL, Duration::from_secs(3));
        assert_eq!(HOTKEYS_POLL_SECS, 2);
        assert_eq!(HOTKEYS_POLL_INTERVAL, Duration::from_secs(2));
        assert_eq!(KEY_TIMELINE_POLL_INTERVAL, Duration::from_secs(2));
        assert_eq!(MONITOR_OWN_CLIENTS_REFRESH, Duration::from_secs(10));
        assert_eq!(HOUSEKEEPING_TICK, Duration::from_secs(30));
        assert_eq!(HOUSEKEEPING_HOURLY_TICKS, 120);
        assert_eq!(WINDOW_IDLE_AFTER, Duration::from_secs(120));
        assert_eq!(HOST_KEY_PROMPT_TIMEOUT, Duration::from_secs(120));
        assert_eq!(WINDOW_PLACEMENT_SAVE_DEBOUNCE, Duration::from_millis(500));
        assert_eq!(PUBSUB_STATUS_TICK_INTERVAL, Duration::from_secs(5));
        assert_eq!(KEY_TREE_UPDATE_COALESCE, Duration::from_millis(100));
        assert_eq!(MEMORY_SAMPLER_MIN_YIELD, Duration::from_micros(500));
        assert_eq!(MEMORY_SAMPLER_MAX_YIELD, Duration::from_millis(20));
        assert_eq!(EDITOR_LOADING_REVEAL_DELAY, Duration::from_millis(300));
        assert_eq!(TRANSFER_PAUSE_POLL, Duration::from_millis(100));
        assert_eq!(BATCH_PROGRESS_PACE, Duration::from_millis(16));
        assert_eq!(SHORT_TTL_COUNTDOWN_INTERVAL, Duration::from_secs(1));
        assert_eq!(SHORT_TTL_COUNTDOWN_MAX_SECS, 3_600);
    }

    #[test]
    fn a_cluster_heartbeat_stretches_with_its_masters_and_nothing_smaller_does() {
        // Standalone, Sentinel and the usual small cluster: the plain beat.
        for masters in [0, 1, 2, 3, 4] {
            assert_eq!(heartbeat_interval(masters), Duration::from_secs(2), "{masters} masters");
        }
        assert_eq!(heartbeat_interval(5), Duration::from_secs(4));
        assert_eq!(heartbeat_interval(8), Duration::from_secs(4));
        assert_eq!(heartbeat_interval(9), Duration::from_secs(6));
        assert_eq!(heartbeat_interval(30), Duration::from_secs(16));
        // Capped: a status bar older than half a minute is not a status bar.
        assert_eq!(heartbeat_interval(60), Duration::from_secs(30));
        assert_eq!(heartbeat_interval(500), Duration::from_secs(30));
        // Never more than two INFOs a second below the cap.
        for masters in 1..=60usize {
            let rate = masters as f64 / heartbeat_interval(masters).as_secs_f64();
            assert!(rate <= 2.0, "{masters} masters beat at {rate:.2} INFO/s");
        }
    }
}
