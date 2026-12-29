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

//! Feature floors that decide **both** flavors.
//!
//! Valkey forked from Redis 7.2.4 and numbers its own releases (7.2 → 8.0
//! → 8.1 → 9.0) on a track that runs *ahead* of Redis's. A bare `>= x.y.z`
//! written for a Redis feature therefore passes on a Valkey that never
//! shipped it (HOTKEYS, `INFO keysizes`, XACKDEL) or shipped it at another
//! version (`SET IFEQ`: Redis 8.4 vs Valkey 8.1; hash field TTL: Redis 7.4
//! vs Valkey 9.0). Every version gate in the app goes through a [`Floor`]
//! from this table, so the Valkey side is always written down —
//! `Some(version)` or `None` (never shipped) — and reviewable in one place.
//!
//! Command *availability* on proxies / managed clouds is a different axis:
//! that is probed (`probe.rs`), not versioned.

use semver::Version;
use zedis_core::features::ServerFlavor;

/// Valkey forked at Redis 7.2.4: every Valkey release is at least this, so
/// a feature Redis had by 7.2 is "all of Valkey".
pub const VALKEY_BASELINE: &str = "7.2.0";

/// First Redis version that ships a feature, and the Valkey side of the
/// same question — both written down, so a gate cannot forget one flavor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Floor {
    /// `Some(first Redis version)`, or `None` when Redis never shipped it.
    pub redis: Option<&'static str>,
    /// `Some(first Valkey version)`, or `None` when Valkey never shipped it.
    pub valkey: Option<&'static str>,
}

impl Floor {
    /// Redis and Valkey adopted the feature at different versions.
    const fn both(redis: &'static str, valkey: &'static str) -> Self {
        Self {
            redis: Some(redis),
            valkey: Some(valkey),
        }
    }

    /// Redis had it by the fork point, so every Valkey release has it.
    const fn since_fork(redis: &'static str) -> Self {
        Self {
            redis: Some(redis),
            valkey: Some(VALKEY_BASELINE),
        }
    }

    /// Valkey never shipped it.
    const fn redis_only(redis: &'static str) -> Self {
        Self {
            redis: Some(redis),
            valkey: None,
        }
    }

    /// Valkey shipped it and Redis never did.
    const fn valkey_only(valkey: &'static str) -> Self {
        Self {
            redis: None,
            valkey: Some(valkey),
        }
    }

    /// Whether a server of this flavor and version clears the floor. A
    /// malformed floor literal never clears — a typo fails closed.
    pub fn met_by(self, is_valkey: bool, version: &Version) -> bool {
        let floor = if is_valkey { self.valkey } else { self.redis };
        floor
            .and_then(|f| Version::parse(f).ok())
            .is_some_and(|f| *version >= f)
    }
}

/// `MEMORY USAGE` (Redis 4.0).
pub const MEMORY_USAGE: Floor = Floor::since_fork("4.0.0");
/// `UNLINK` (Redis 4.0) — bulk deletes fall back to `DEL` below it; the
/// Windows 3.0 / 3.2 ports still in use answer `unknown command 'UNLINK'`.
pub const UNLINK: Floor = Floor::since_fork("4.0.0");
/// `SET … KEEPTTL` (Redis 6.0).
pub const SET_KEEPTTL: Floor = Floor::since_fork("6.0.0");
/// `BITFIELD_RO` — read-only bitfield `GET` (Redis 6.0).
pub const BITFIELD_RO: Floor = Floor::since_fork("6.0.0");
/// `LCS` — longest common subsequence of two strings (Redis 7.0).
pub const LCS: Floor = Floor::since_fork("7.0.0");
/// `LMPOP` — pop elements from the first non-empty list (Redis 7.0).
pub const LMPOP: Floor = Floor::since_fork("7.0.0");
/// `ZMPOP` — pop members from the first non-empty sorted set (Redis 7.0).
pub const ZMPOP: Floor = Floor::since_fork("7.0.0");
/// `SCAN … TYPE` (Redis 6.0).
pub const SCAN_TYPE: Floor = Floor::since_fork("6.0.0");
/// The ACL family — `ACL USERS / GETUSER / SETUSER / WHOAMI` (Redis 6.0).
pub const ACL: Floor = Floor::since_fork("6.0.0");
/// ACL v2 — `ACL DRYRUN` and `(…)` selectors (Redis 7.0).
pub const ACL_V2: Floor = Floor::since_fork("7.0.0");
/// Functions — `FUNCTION LIST / LOAD / DELETE / FCALL` (Redis 7.0).
pub const FUNCTIONS: Floor = Floor::since_fork("7.0.0");
/// Sharded Pub/Sub — `SSUBSCRIBE` / `SPUBLISH` (Redis 7.0).
pub const SHARDED_PUBSUB: Floor = Floor::since_fork("7.0.0");
/// `EXPIRE … NX | XX | GT | LT` (Redis 7.0).
pub const EXPIRE_CONDITIONS: Floor = Floor::since_fork("7.0.0");
/// `EVAL_RO` / `EVALSHA_RO` — read-only script execution (Redis 7.0).
pub const EVAL_RO: Floor = Floor::since_fork("7.0.0");

/// `GETEX` — read a value and change its expiry in one command. Redis 6.2;
/// Valkey forked from 7.2, so every Valkey has it.
pub const GETEX: Floor = Floor::since_fork("6.2.0");

/// `XAUTOCLAIM` — claim a batch of idle pending entries (Redis 6.2).
pub const XAUTOCLAIM: Floor = Floor::since_fork("6.2.0");

/// `entries-read` and `lag` in `XINFO GROUPS` — how far a consumer group is
/// behind (Redis 7.0). An older server omits the fields entirely, which the
/// lenient `XINFO` reader shows as a blank, not as a zero it measured.
pub const STREAM_GROUP_LAG: Floor = Floor::since_fork("7.0.0");

/// The `count` argument of `LPOP` / `RPOP`. Redis 6.2 — the commands
/// themselves are ancient, so only popping *several* is gated.
pub const POP_COUNT: Floor = Floor::since_fork("6.2.0");
/// `CLIENT SETINFO LIB-NAME / LIB-VER` (Redis 7.2; every Valkey release).
pub const CLIENT_SETINFO: Floor = Floor::since_fork("7.2.0");
/// `FAILOVER [TO host port [FORCE]] [TIMEOUT ms] [ABORT]` — the coordinated
/// standalone primary switch (Redis 6.2; every Valkey release).
pub const FAILOVER: Floor = Floor::since_fork("6.2.0");
/// `CLIENT PAUSE timeout WRITE|ALL` and `CLIENT UNPAUSE` (Redis 6.2).
pub const CLIENT_PAUSE_WRITE: Floor = Floor::since_fork("6.2.0");
/// `CLIENT KILL … USER name` (Redis 6.0, with ACL).
pub const CLIENT_KILL_USER: Floor = Floor::since_fork("6.0.0");
/// `CLIENT KILL … LADDR ip:port` (Redis 6.2).
pub const CLIENT_KILL_LADDR: Floor = Floor::since_fork("6.2.0");
/// `CLIENT KILL … MAXAGE seconds` — Redis 7.4 (redis/redis#12299 landed
/// after the 7.2 branch; 7.2 answers `syntax error`); Valkey 8.0 (its
/// `client-kill.json` marks the token `since 8.0.0`).
pub const CLIENT_KILL_MAXAGE: Floor = Floor::both("7.4.0", "8.0.0");
/// Hash field TTL — `HEXPIRE / HTTL / HPERSIST` (Redis 7.4; Valkey 9.0).
pub const HASH_FIELD_TTL: Floor = Floor::both("7.4.0", "9.0.0");
/// Atomic slot migration — `CLUSTER MIGRATESLOTS` / `GETSLOTMIGRATIONS` /
/// `CANCELSLOTMIGRATIONS`, whole slots moved server-side instead of the
/// `SETSLOT` + `MIGRATE` loop (Valkey 9.0) — and Redis 8.4's own spelling
/// of the same job, `CLUSTER MIGRATION IMPORT / STATUS / CANCEL`, told to
/// the target rather than the source (`manager/slot_migration.rs`,
/// `SlotMigrationDialect`). The legacy path still works on both.
pub const ATOMIC_SLOT_MIGRATION: Floor = Floor::both("8.4.0", "9.0.0");
/// `COMMANDLOG` — the slow log generalised into slow / large-request /
/// large-reply logs (Valkey 8.1; Redis has no equivalent).
pub const COMMANDLOG: Floor = Floor::valkey_only("8.1.0");
/// `INFO keysizes` per-type histograms (Redis 8.0; not in Valkey).
pub const INFO_KEYSIZES: Floor = Floor::redis_only("8.0.0");
/// `CLUSTER SLOT-STATS` — Valkey 8.0 shipped it first; Redis 8.2 adopted
/// the same reply format.
pub const CLUSTER_SLOT_STATS: Floor = Floor::both("8.2.0", "8.0.0");
/// `XACKDEL` / `XDELEX` and the `XTRIM`/`XADD` KEEPREF / DELREF / ACKED
/// words (Redis 8.2; not in Valkey).
pub const STREAM_REF_POLICIES: Floor = Floor::redis_only("8.2.0");
/// `XNACK` — release a pending entry without acking (Redis 8.8; not in
/// Valkey).
pub const STREAM_NACK: Floor = Floor::redis_only("8.8.0");
/// `XGROUP CREATECONSUMER` (Redis 6.2).
pub const STREAM_CREATE_CONSUMER: Floor = Floor::since_fork("6.2.0");
/// `SET … IFEQ` compare-and-set (Redis 8.4; Valkey 8.1, valkey-io/valkey#1324).
pub const SET_IFEQ: Floor = Floor::both("8.4.0", "8.1.0");
/// `SET … IFDEQ` digest compare-and-set for large strings (Redis 8.4; not in Valkey, which has `IFEQ`/`IFNE` only).
pub const SET_IFDEQ: Floor = Floor::redis_only("8.4.0");
/// `DELEX key IFDEQ <digest>` — conditional delete of a string key matching its
/// XXH3-64 hex digest (Redis 8.4; Valkey 9.0 has `DELIFEQ` and 9.2 has
/// `DELEX IFEQ|IFNE` without `IFDEQ`, out of scope for v1).
pub const DELEX: Floor = Floor::redis_only("8.4.0");
/// `DIGEST key` — 64-bit XXH3 string digest (Redis 8.4; not in Valkey, which only has `ACL DIGEST`).
pub const DIGEST: Floor = Floor::redis_only("8.4.0");
/// `HOTKEYS START / GET / STOP / RESET` (Redis 8.6; not in Valkey).
pub const HOTKEYS: Floor = Floor::redis_only("8.6.0");
/// `maxmemory-policy allkeys-lrm` / `volatile-lrm` — least recently
/// *modified* eviction (Redis 8.6; not in Valkey).
pub const MAXMEMORY_LRM: Floor = Floor::redis_only("8.6.0");
/// `VSIM … WITHATTRIBS` — neighbour attributes inline (Redis 8.2; vector
/// sets exist only in Redis).
pub const VSIM_WITHATTRIBS: Floor = Floor::redis_only("8.2.0");
/// Redis 8 module/data-structure ACL categories (`@search`, `@json`,
/// `@timeseries`, `@bloom`, `@cuckoo`, `@topk`, `@cms`, `@tdigest`,
/// `@vectorset`).
pub const REDIS8_ACL_CATEGORIES: Floor = Floor::redis_only("8.0.0");
/// `FT.HYBRID` hybrid full-text + vector search (Redis 8.4; not in Valkey).
pub const FT_HYBRID: Floor = Floor::redis_only("8.4.0");
/// Stream idempotent producer configuration and IDs — `XCFGSET` and
/// `XADD … IDMP / IDMPAUTO` (Redis 8.6; not in Valkey).
pub const STREAM_IDMP: Floor = Floor::redis_only("8.6.0");
/// TimeSeries `NaN` counting aggregators — `countnan` / `countall`
/// (Redis 8.6; not in Valkey).
pub const TS_NAN_AGGREGATORS: Floor = Floor::redis_only("8.6.0");
/// Native `array` data type — `AR*` commands and `@array` ACL category
/// (Redis 8.8; not in Valkey).
pub const ARRAY: Floor = Floor::redis_only("8.8.0");
/// Subkey space/event notifications — `notify-keyspace-events` `S/T/I/V`
/// channels (Redis 8.8; not in Valkey).
pub const SUBKEY_NOTIFICATIONS: Floor = Floor::redis_only("8.8.0");
/// `FT.PROFILE index HYBRID …` (Redis 8.8; not in Valkey).
pub const FT_PROFILE_HYBRID: Floor = Floor::redis_only("8.8.0");
/// Multi-aggregator `TS.RANGE` / `TS.MRANGE` (Redis 8.8; not in Valkey).
pub const TS_MULTI_AGGREGATION: Floor = Floor::redis_only("8.8.0");
/// `SCRIPT SHOW sha` — the source of a cached script (Valkey 8.0; Redis has
/// no such command, its cache is write-only).
pub const SCRIPT_SHOW: Floor = Floor::valkey_only("8.0.0");
/// `BGSAVE CANCEL` — stop the snapshot in progress, or drop the one
/// scheduled behind an AOF rewrite (Valkey 8.1; Redis has no way to cancel
/// a `BGSAVE` once it has forked).
pub const BGSAVE_CANCEL: Floor = Floor::valkey_only("8.1.0");
/// `LATENCY LATEST` carrying a running sum and count behind each event
/// (Valkey 8.1; Redis answers four fields). Nothing is gated on it — the
/// parser goes by the field count and falls back to `LATENCY HISTORY` —
/// it names the divergence for the tests and the matrix.
pub const LATENCY_STATS: Floor = Floor::valkey_only("8.1.0");

/// Whether `CLIENT NO-TOUCH ON` is safe to send to this server.
///
/// Not a [`Floor`], and it cannot be one: this is a *regression window*, not
/// an adoption point. `NO-TOUCH` arrived in Redis 7.2 and works there, then
/// Redis 8.0 refactored the command path and `lookupKey()` began reading
/// `server.executing_client` — which is NULL while a blocked client is being
/// served. So a client that has `NO-TOUCH` set and runs a command that
/// *unblocks* another client segfaults the server. Upstream #14415,
/// "Potential crash in `lookupKey()` when `executing_client` is NULL", fixed
/// in **8.2.7** and never backported: the 8.0 branch is still affected at
/// 8.0.6, its newest release.
///
/// The blocked client needs no flag of its own, which is what makes this
/// ours to avoid rather than the user's: one `XADD` from Zedis, while any
/// consumer anywhere is blocked on `XREAD`, takes the server down. Verified
/// against a locally built 8.0.0 — with the flag the server dies in
/// `lookupKey`, without it the same sequence is clean.
///
/// Valkey has the same fault in its **8.0** line, and it was found the same
/// way the Redis one was: the stream-tail live test crashed
/// `valkey/valkey:8.0` (8.0.11, signal 11 in `lookupKey+0xb8` under
/// `handleClientsBlockedOnKey` — the stack valkey-io/valkey#2110 reports,
/// closed there as a duplicate with no fix named), and by hand
/// `CLIENT NO-TOUCH ON` + `XADD` against a blocked `XREAD` kills 8.0.11
/// while 8.1.10, 9.0.6 and 9.1.2 answer PONG. 8.1.10 is the earliest 8.1
/// verified here, so the window closes at 8.1.0 on the strength of that.
/// "Forked before the refactor" was this function's earlier belief and it
/// was wrong twice over: the belief itself, and the fact that the version
/// it was handed was Valkey's `redis_version:7.2.4` compatibility line
/// (`no_touch_is_safe_per`), so the window could never have been reached.
/// The lane pinned to `valkey/valkey:8.0` is what keeps it honest now.
pub fn no_touch_is_safe(is_valkey: bool, version: &Version) -> bool {
    let (affected_from, fixed_in) = if is_valkey {
        (Version::new(8, 0, 0), Version::new(8, 1, 0))
    } else {
        (Version::new(8, 0, 0), Version::new(8, 2, 7))
    };
    *version < affected_from || *version >= fixed_in
}

/// Whether `SET … KEEPTTL` can be sent to this product without losing the
/// key. The second thing a [`Floor`] cannot say, after [`no_touch_is_safe`]:
/// the option is there and it is broken.
///
/// **Garnet** accepts it, answers `+OK`, and — where the key has an expiry
/// and the new *value* needs more room than its record has — the key is gone
/// (`EXISTS` 0, `TTL` -2, not in `DBSIZE`). Measured against 2.2.1:
///
/// | key        | `SET` with                    | afterwards     |
/// |------------|-------------------------------|----------------|
/// | has a TTL  | a value that outgrows the record, `KEEPTTL` | **no key** |
/// | has a TTL  | one that still fits, `KEEPTTL` | kept, TTL kept |
/// | no TTL     | any size, `KEEPTTL`           | kept           |
/// | has a TTL  | any size, `PX` / `EX`         | kept, TTL as given |
/// | has a TTL  | any size, no option           | kept, TTL cleared |
///
/// How much a record has room for is its own padding: under a 2-byte key a
/// value growing from 2 bytes to 6 is kept and to 8 is not, under a 22-byte
/// key 2 to 3 already is not, and 100 to 101 is kept where 100 to 200 is
/// not. Three commands show it: `SET k ab`, `EXPIRE k 120`,
/// `SET k abcdefgh KEEPTTL`.
///
/// That first row is how the editor saves a string (`string_ops::string_set`),
/// so editing a value with an expiry into a longer one could delete it, with
/// a success notice. Garnet claims Redis 7.4.3, which is why [`SET_KEEPTTL`]
/// alone says yes; it was the collections live test, run on the Garnet lane
/// the day that lane was added, that said otherwise.
///
/// Every Garnet is treated as affected: no release is known to keep the
/// key. When one is verified to, bound this by the product's own version
/// (`RedisClient`'s `flavor_version`) with that release named here — and
/// until then the save falls back to re-applying the expiry with `PX`, as
/// it does on a server older than the option.
pub fn set_keepttl_is_safe(flavor: ServerFlavor) -> bool {
    flavor != ServerFlavor::Garnet
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Garnet has the option and loses the key with it; everyone else keeps
    /// the option they have.
    #[test]
    fn set_keepttl_is_withheld_from_garnet_alone() {
        assert!(!set_keepttl_is_safe(ServerFlavor::Garnet));
        for flavor in [
            ServerFlavor::Redis,
            ServerFlavor::Valkey,
            ServerFlavor::Dragonfly,
            ServerFlavor::KeyDb,
            ServerFlavor::Kvrocks,
            ServerFlavor::KiviDb,
        ] {
            assert!(set_keepttl_is_safe(flavor), "{flavor:?}");
        }
    }

    fn v(s: &str) -> Version {
        Version::parse(s).expect("test version")
    }

    #[test]
    fn redis_floor_is_a_plain_comparison() {
        assert!(SET_IFEQ.met_by(false, &v("8.4.0")));
        assert!(SET_IFEQ.met_by(false, &v("8.6.1")));
        assert!(!SET_IFEQ.met_by(false, &v("8.2.9")));
    }

    #[test]
    fn unlink_is_missing_on_the_windows_ports() {
        // MSOpenTech / tporadowski builds report 3.0.504 and 3.2.100.
        assert!(!UNLINK.met_by(false, &v("3.0.504")));
        assert!(!UNLINK.met_by(false, &v("3.2.100")));
        assert!(UNLINK.met_by(false, &v("4.0.0")));
        assert!(UNLINK.met_by(true, &v("7.2.4")));
    }

    #[test]
    fn valkey_uses_its_own_floor() {
        // Earlier than Redis's 8.4 — the whole point of the second column.
        assert!(SET_IFEQ.met_by(true, &v("8.1.0")));
        assert!(!SET_IFEQ.met_by(true, &v("8.0.3")));
        // Later than Redis's 7.4: a Valkey 8.x would pass a bare floor.
        assert!(!HASH_FIELD_TTL.met_by(true, &v("8.1.0")));
        assert!(HASH_FIELD_TTL.met_by(true, &v("9.0.0")));
    }

    /// The 7.2 CI run answered `syntax error`: MAXAGE landed in 7.4, and
    /// Valkey picked it up in 8.0 — not "since the fork".
    #[test]
    fn client_kill_maxage_is_a_7_4_and_valkey_8_feature() {
        assert!(!CLIENT_KILL_MAXAGE.met_by(false, &v("7.2.11")));
        assert!(CLIENT_KILL_MAXAGE.met_by(false, &v("7.4.0")));
        assert!(!CLIENT_KILL_MAXAGE.met_by(true, &v("7.2.9")));
        assert!(CLIENT_KILL_MAXAGE.met_by(true, &v("8.0.0")));
    }

    #[test]
    fn failover_is_a_6_2_feature_every_valkey_has() {
        assert!(!FAILOVER.met_by(false, &v("6.0.16")));
        assert!(FAILOVER.met_by(false, &v("6.2.0")));
        assert!(FAILOVER.met_by(true, &v("7.2.4")));
    }

    #[test]
    fn redis_only_features_never_clear_on_valkey() {
        for floor in [
            SET_IFDEQ,
            DELEX,
            DIGEST,
            INFO_KEYSIZES,
            REDIS8_ACL_CATEGORIES,
            STREAM_REF_POLICIES,
            STREAM_NACK,
            STREAM_IDMP,
            HOTKEYS,
            MAXMEMORY_LRM,
            VSIM_WITHATTRIBS,
            FT_HYBRID,
            FT_PROFILE_HYBRID,
            TS_NAN_AGGREGATORS,
            TS_MULTI_AGGREGATION,
            ARRAY,
            SUBKEY_NOTIFICATIONS,
        ] {
            assert!(!floor.met_by(true, &v("99.0.0")), "{floor:?}");
            assert!(floor.met_by(false, &v("99.0.0")), "{floor:?}");
        }
    }

    #[test]
    fn digest_requires_redis_8_4_and_never_valkey() {
        for floor in [DIGEST, SET_IFDEQ, DELEX] {
            assert!(!floor.met_by(false, &v("8.2.0")));
            assert!(floor.met_by(false, &v("8.4.0")));
            assert!(!floor.met_by(true, &v("8.4.0")));
        }
    }

    #[test]
    fn redis_8_feature_floors_match_expected_versions() {
        assert!(!REDIS8_ACL_CATEGORIES.met_by(false, &v("7.4.5")));
        assert!(REDIS8_ACL_CATEGORIES.met_by(false, &v("8.0.0")));

        assert!(!FT_HYBRID.met_by(false, &v("8.2.9")));
        assert!(FT_HYBRID.met_by(false, &v("8.4.0")));

        for floor in [STREAM_IDMP, TS_NAN_AGGREGATORS] {
            assert!(!floor.met_by(false, &v("8.4.9")), "{floor:?}");
            assert!(floor.met_by(false, &v("8.6.0")), "{floor:?}");
        }

        for floor in [ARRAY, SUBKEY_NOTIFICATIONS, FT_PROFILE_HYBRID, TS_MULTI_AGGREGATION] {
            assert!(!floor.met_by(false, &v("8.6.9")), "{floor:?}");
            assert!(floor.met_by(false, &v("8.8.0")), "{floor:?}");
        }
    }

    #[test]
    fn valkey_only_features_never_clear_on_redis() {
        assert!(SCRIPT_SHOW.met_by(true, &v("8.0.0")));
        assert!(!SCRIPT_SHOW.met_by(true, &v("7.2.9")));
        assert!(!SCRIPT_SHOW.met_by(false, &v("99.0.0")));
        assert!(BGSAVE_CANCEL.met_by(true, &v("8.1.0")));
        assert!(!BGSAVE_CANCEL.met_by(true, &v("8.0.11")));
        assert!(!BGSAVE_CANCEL.met_by(false, &v("99.0.0")));
        assert!(LATENCY_STATS.met_by(true, &v("8.1.0")));
        assert!(!LATENCY_STATS.met_by(false, &v("99.0.0")));
        assert!(COMMANDLOG.met_by(true, &v("8.1.0")));
        assert!(!COMMANDLOG.met_by(true, &v("8.0.4")));
        assert!(!COMMANDLOG.met_by(false, &v("99.0.0")));
    }

    /// Atomic slot migration is one job in two dialects: Valkey 9.0's
    /// `MIGRATESLOTS`, Redis 8.4's `CLUSTER MIGRATION`.
    #[test]
    fn atomic_slot_migration_is_valkey_9_and_redis_8_4() {
        assert!(ATOMIC_SLOT_MIGRATION.met_by(true, &v("9.0.0")));
        assert!(!ATOMIC_SLOT_MIGRATION.met_by(true, &v("8.1.10")));
        assert!(ATOMIC_SLOT_MIGRATION.met_by(false, &v("8.4.0")));
        assert!(!ATOMIC_SLOT_MIGRATION.met_by(false, &v("8.2.7")));
    }

    #[test]
    fn since_fork_covers_every_valkey_release() {
        assert!(EXPIRE_CONDITIONS.met_by(true, &v("7.2.4")));
        assert!(MEMORY_USAGE.met_by(true, &v("8.0.0")));
        assert!(!MEMORY_USAGE.met_by(false, &v("3.2.0")));
    }

    #[test]
    fn a_malformed_floor_fails_closed() {
        let broken = Floor {
            redis: Some("eight"),
            valkey: None,
        };
        assert!(!broken.met_by(false, &v("99.0.0")));
    }

    #[test]
    fn no_touch_is_refused_only_inside_the_regression_windows() {
        // 7.x has the flag and none of the bug.
        assert!(no_touch_is_safe(false, &v("7.2.0")));
        assert!(no_touch_is_safe(false, &v("7.4.5")));
        // 8.0.0 through 8.2.6 crash in lookupKey when a blocked client is
        // served — including 8.0.6, the newest 8.0 release, which never got
        // the backport.
        assert!(!no_touch_is_safe(false, &v("8.0.0")));
        assert!(!no_touch_is_safe(false, &v("8.0.6")));
        assert!(!no_touch_is_safe(false, &v("8.1.0")));
        assert!(!no_touch_is_safe(false, &v("8.2.6")));
        // Fixed in 8.2.7.
        assert!(no_touch_is_safe(false, &v("8.2.7")));
        assert!(no_touch_is_safe(false, &v("8.6.1")));
        // Valkey's 8.0 line has the same fault (valkey-io/valkey#2110): 8.0.11,
        // its newest release, still crashes; 8.1.0 and later do not.
        for valkey in ["7.2.4", "7.2.10", "8.1.0", "8.1.10", "9.0.0", "9.0.6", "9.1.2"] {
            assert!(no_touch_is_safe(true, &v(valkey)), "valkey {valkey}");
        }
        for valkey in ["8.0.0", "8.0.6", "8.0.11"] {
            assert!(!no_touch_is_safe(true, &v(valkey)), "valkey {valkey}");
        }
    }
}
