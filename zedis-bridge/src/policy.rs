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

//! Which commands need a confirmation before the bridge will forward them.
//!
//! The rules are not written here. They are `zedis_connection::danger`, the
//! same classifier the desktop confirm dialog uses, so a command that makes
//! the desktop ask makes the bridge ask, and a server tagged production
//! escalates in both places. The web client renders the returned
//! [`DangerKind`]'s i18n key exactly as the desktop dialog does. The bridge
//! asks one question the desktop does not — a script to a guarded entry
//! (`classify_guarded_script`) — and that rule lives in the same module, so
//! the page can ask it first.
//!
//! This costs the bridge its perfect ignorance of Redis: to classify, it has
//! to read the command name and arguments out of the frame. It still learns
//! no *semantics* — every judgement is delegated — so adding a Redis feature
//! to Zedis still changes nothing here.

use crate::extensions::BridgePolicy;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zedis_connection::{
    ConfirmStrictness, DangerKind, RedisServer, WRITE_UNLOCK_SECS, classify_dangerous, classify_guarded_script,
    confirm_strictness, is_administration_command, is_read_only_command, is_write_command, requires_write_confirm,
    reveals_secrets,
};

/// Commands that change or hold the connection they run on.
///
/// Without a session the bridge runs a caller's commands on a connection it
/// shares: the pooled one for that server and database, or each master's
/// cached one for a fan-out. Every account, the page's own reads and the MCP
/// tools use the same one. So a `SELECT` there moves everyone's later
/// commands to another database, `AUTH` or `RESET` re-signs it, `MULTI` turns
/// everyone's next commands into `QUEUED`, a blocking pop or `WAIT` stalls
/// every reply queued behind it, and a `SUBSCRIBE` takes it over. Most of these
/// are reads to the allowlist, which is why this is a separate question.
/// They are fine on a session, whose connection is the caller's alone.
const CONNECTION_STATE: [&str; 33] = [
    "AUTH",
    "HELLO",
    "SELECT",
    "RESET",
    "QUIT",
    "READONLY",
    "READWRITE",
    "ASKING",
    "MULTI",
    "EXEC",
    "DISCARD",
    "WATCH",
    "UNWATCH",
    "WAIT",
    "WAITAOF",
    "BLPOP",
    "BRPOP",
    "BRPOPLPUSH",
    "BLMOVE",
    "BLMPOP",
    "BZPOPMIN",
    "BZPOPMAX",
    "BZMPOP",
    "MONITOR",
    "SUBSCRIBE",
    "PSUBSCRIBE",
    "SSUBSCRIBE",
    "UNSUBSCRIBE",
    "PUNSUBSCRIBE",
    "SUNSUBSCRIBE",
    "SYNC",
    "PSYNC",
    "DEBUG",
];

/// The `CLIENT` subcommands that set something on the connection.
const CLIENT_STATE: [&str; 7] = [
    "SETNAME", "SETINFO", "NO-EVICT", "NO-TOUCH", "TRACKING", "CACHING", "REPLY",
];

/// The command name of `args`, upper-cased.
pub(crate) fn command_name(args: &[Vec<u8>]) -> String {
    args.first()
        .map(|name| String::from_utf8_lossy(name).to_ascii_uppercase())
        .unwrap_or_default()
}

/// Whether `args` would change or hold the connection it runs on — see
/// [`CONNECTION_STATE`]. `CLIENT` is judged by its subcommand, so `CLIENT
/// LIST` stays a read worth having; `XREAD` / `XREADGROUP` hold the
/// connection only with `BLOCK`, which comes before `STREAMS`.
pub(crate) fn holds_connection(args: &[Vec<u8>]) -> bool {
    let name = command_name(args);
    if CONNECTION_STATE.contains(&name.as_str()) {
        return true;
    }
    let word = |arg: &Vec<u8>| String::from_utf8_lossy(arg).to_ascii_uppercase();
    match name.as_str() {
        "CLIENT" => args
            .get(1)
            .map(word)
            .is_some_and(|sub| CLIENT_STATE.contains(&sub.as_str())),
        "XREAD" | "XREADGROUP" => args
            .iter()
            .skip(1)
            .map(word)
            .take_while(|arg| arg != "STREAMS")
            .any(|arg| arg == "BLOCK"),
        _ => false,
    }
}

/// What the bridge will do with a command.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Forward it.
    Allow,
    /// Forward it: it needed a confirmation and the caller gave one. Kept
    /// apart from [`Verdict::Allow`] for the audit log alone — a command a
    /// person had to confirm is a command the log keeps (ADR 11), and the
    /// forwarding treats the two the same.
    Confirmed {
        kind: DangerKind,
        strictness: ConfirmStrictness,
    },
    /// Refuse until the caller repeats the request with a confirmation that
    /// satisfies `strictness`.
    Confirm {
        kind: DangerKind,
        strictness: ConfirmStrictness,
    },
    /// Refuse, full stop. A read-only account asked for something that is
    /// not a read, and unlike [`Verdict::Confirm`] there is nothing the
    /// caller can send back to get past it — that is the whole difference
    /// between a question and a permission.
    Deny,
}

/// Decide whether `args` may be forwarded to `server`.
///
/// `read_only` is the caller's account, and it is checked **first and
/// separately**: the confirmation machinery below asks a question a caller
/// answers, which is exactly what a permission must not be. A read-only
/// account never reaches it.
///
/// The read test is an allowlist (`zedis_connection::is_read_only_command`),
/// not the inverse of the danger classifier — a command nobody has
/// classified is refused for a read-only account and merely unconfirmed for
/// a full one, which is the right way round for each.
///
/// `confirm` is what the caller sent back after being refused once: any
/// non-empty string satisfies [`ConfirmStrictness::Click`], while
/// [`ConfirmStrictness::TypeName`] — what a production-tagged server demands
/// for a destructive command — is satisfied only by the server's own name.
/// That mirrors the desktop dialog, where the same escalation makes the user
/// type the name rather than click once.
///
/// `unlocked` is whether this caller has an open write window on this entry
/// (`Unlocks`). An entry whose writes are locked (`RedisServer::write_locked`)
/// refuses every non-read outside such a window with
/// [`DangerKind::WriteLocked`] — a question, like the rest, so a script that
/// answers it (with the name, on production) gets that one command through,
/// while the page opens the window once and stops being asked (ADR 14).
///
/// `typed` is whether the request runs on a session — the terminal's, where
/// a person types the command — because that is where *Confirm Writes*
/// (`require_confirm_writes`) applies on the desktop: its dialog gates typed
/// lines and not the editors' writes, and the bridge keeps the same shape
/// rather than asking a question the page's editors have no way to answer.
pub fn check(
    server: &RedisServer,
    args: &[Vec<u8>],
    confirm: Option<&str>,
    read_only: bool,
    unlocked: bool,
    typed: bool,
) -> Verdict {
    if read_only && (!reads_only(args) || reveals(args)) {
        return Verdict::Deny;
    }
    let kind = match classify(server, args, typed) {
        Some(kind) => kind,
        None if server.write_locked() && !unlocked && !reads_only(args) => DangerKind::WriteLocked,
        None => return Verdict::Allow,
    };
    let strictness = confirm_strictness(server, &kind);
    let satisfied = match (strictness, confirm) {
        (_, None) => false,
        (ConfirmStrictness::Click, Some(token)) => !token.trim().is_empty(),
        (ConfirmStrictness::TypeName, Some(token)) => token.trim() == server.name.trim(),
    };
    if satisfied {
        Verdict::Confirmed { kind, strictness }
    } else {
        Verdict::Confirm { kind, strictness }
    }
}

/// Whether `args` read a credential back (`zedis_connection::reveals_secrets`).
fn reveals(args: &[Vec<u8>]) -> bool {
    let Some((name, rest)) = words(args) else {
        return false;
    };
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    reveals_secrets(&name, &rest)
}

/// Whether this command only reads. An empty frame is not a read: the
/// decoder refuses it anyway, and a gate must not be the place that lets an
/// unnameable command through.
fn reads_only(args: &[Vec<u8>]) -> bool {
    let Some((name, rest)) = words(args) else {
        return false;
    };
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    is_read_only_command(&name, &rest)
}

/// The desktop's rule, in the desktop's order: the specific classifier first,
/// then the per-server "confirm every write" setting as a catch-all — for a
/// typed command, which is where the desktop applies it. Between the two,
/// the one question the bridge adds: a script to a guarded entry
/// (`classify_guarded_script`), asked of every caller, typed or not, and
/// inside an unlock window as well.
fn classify(server: &RedisServer, args: &[Vec<u8>], typed: bool) -> Option<DangerKind> {
    let (name, rest) = words(args)?;
    if let Some(kind) = classify_dangerous(&name, &rest) {
        return Some(kind);
    }
    if let Some(kind) = classify_guarded_script(server, &name) {
        return Some(kind);
    }
    if typed && requires_write_confirm(server) && is_write_command(&name, &rest) {
        return Some(DangerKind::GenericWrite);
    }
    None
}

/// Same as [`check`], additionally applying dynamic [`BridgePolicy`] overrides
/// (`global_read_only`).
pub fn check_with_policy(
    server: &RedisServer,
    args: &[Vec<u8>],
    confirm: Option<&str>,
    account_read_only: bool,
    unlocked: bool,
    typed: bool,
    policy: &BridgePolicy,
) -> Verdict {
    check(
        server,
        args,
        confirm,
        account_read_only || policy.global_read_only,
        unlocked,
        typed,
    )
}

/// Whether `args` is a write or administrative command that must consult
/// [`crate::extensions::ApprovalHook::before_command`].
pub(crate) fn requires_approval_check(args: &[Vec<u8>]) -> bool {
    let Some((name, rest)) = words(args) else {
        return false;
    };
    let rest_refs: Vec<&str> = rest.iter().map(String::as_str).collect();
    is_write_command(&name, &rest_refs) || is_administration_command(&name, &rest)
}

/// Returns the built-in danger classification for `args` on `server`, if any.
pub(crate) fn danger_kind(server: &RedisServer, args: &[Vec<u8>], typed: bool) -> Option<DangerKind> {
    classify(server, args, typed)
}

/// Effective write-unlock window duration, capping [`WRITE_UNLOCK_SECS`] when a
/// stricter `max_unlock_window` is configured in [`BridgePolicy`].
pub fn effective_unlock_window(max_unlock_window: Option<Duration>) -> Duration {
    let default = Duration::from_secs(WRITE_UNLOCK_SECS);
    match max_unlock_window {
        Some(cap) => default.min(cap),
        None => default,
    }
}

#[derive(Clone, Copy, Debug)]
struct UnlockWindow {
    opened_at: Instant,
    until: Instant,
}

/// The open write windows: which account has unlocked which entry, until
/// when. Shared by the routes and swept with the sessions; a window that
/// has ended is one that was never there.
#[derive(Clone, Default)]
pub struct Unlocks(Arc<Mutex<HashMap<(String, String), UnlockWindow>>>);

impl Unlocks {
    pub fn new() -> Self {
        Self::default()
    }

    /// Open (or extend) the window for `account` on `server_id`, answering
    /// how long it is.
    pub fn unlock(&self, account: &str, server_id: &str) -> Duration {
        self.unlock_with(account, server_id, None)
    }

    /// Open (or extend) the window for `account` on `server_id`, capped by
    /// `max_unlock_window`.
    pub fn unlock_with(&self, account: &str, server_id: &str, max_unlock_window: Option<Duration>) -> Duration {
        let window = effective_unlock_window(max_unlock_window);
        let now = Instant::now();
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(
            (account.to_string(), server_id.to_string()),
            UnlockWindow {
                opened_at: now,
                until: now + window,
            },
        );
        window
    }

    /// Close the window; `true` when there was one to close.
    pub fn lock(&self, account: &str, server_id: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&(account.to_string(), server_id.to_string()))
            .is_some_and(|window| window.until > Instant::now())
    }

    pub fn active(&self, account: &str, server_id: &str) -> bool {
        self.active_with(account, server_id, None)
    }

    /// Whether an open write window is still active under `max_unlock_window`.
    pub fn active_with(&self, account: &str, server_id: &str, max_unlock_window: Option<Duration>) -> bool {
        let now = Instant::now();
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&(account.to_string(), server_id.to_string()))
            .is_some_and(|window| {
                window.until > now
                    && max_unlock_window
                        .is_none_or(|cap| !cap.is_zero() && now.saturating_duration_since(window.opened_at) < cap)
            })
    }

    /// Drop the windows that have ended; how many.
    pub fn sweep(&self) -> usize {
        let mut windows = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let before = windows.len();
        let now = Instant::now();
        windows.retain(|_, window| window.until > now);
        before - windows.len()
    }
}

/// The command name and its arguments as text, for the classifier and the
/// audit log only.
///
/// Lossy on purpose: a key can be arbitrary bytes, and the classifier reads
/// argument text (`DEBUG SLEEP`, `KEYS <pattern>`). The bytes that reach
/// Redis are never these — the forwarded command is rebuilt from the raw
/// arguments.
pub(crate) fn words(args: &[Vec<u8>]) -> Option<(String, Vec<String>)> {
    let (name, rest) = args.split_first()?;
    Some((
        String::from_utf8_lossy(name).into_owned(),
        rest.iter().map(|a| String::from_utf8_lossy(a).into_owned()).collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<Vec<u8>> {
        parts.iter().map(|p| p.as_bytes().to_vec()).collect()
    }

    #[test]
    fn what_would_change_a_shared_connection_is_named() {
        // Transactions and blocking commands change what every other caller
        // of the connection gets back, however they read to the allowlist.
        for cmd in [
            vec!["MULTI"],
            vec!["exec"],
            vec!["WATCH", "k"],
            vec!["BLPOP", "q", "0"],
            vec!["BZPOPMIN", "z", "0"],
            vec!["XREAD", "BLOCK", "0", "STREAMS", "s", "$"],
            vec!["XREADGROUP", "GROUP", "g", "c", "block", "10", "STREAMS", "s", ">"],
            vec!["SELECT", "3"],
            vec!["CLIENT", "REPLY", "OFF"],
        ] {
            assert!(holds_connection(&args(&cmd)), "{cmd:?}");
        }
        // A non-blocking read stays a read — including one whose *key* is
        // spelled BLOCK, which comes after STREAMS.
        for cmd in [
            vec!["XREAD", "COUNT", "10", "STREAMS", "s", "0"],
            vec!["XREAD", "STREAMS", "BLOCK", "0"],
            vec!["LPOP", "q"],
            vec!["CLIENT", "LIST"],
            vec!["GET", "MULTI"],
        ] {
            assert!(!holds_connection(&args(&cmd)), "{cmd:?}");
        }
    }

    fn plain() -> RedisServer {
        RedisServer {
            id: "s1".to_string(),
            name: "staging".to_string(),
            ..Default::default()
        }
    }

    /// A production-tagged entry, where a destructive command has to be
    /// confirmed by typing the name.
    fn prod() -> RedisServer {
        RedisServer {
            id: "s2".to_string(),
            name: "production".to_string(),
            tag_color: Some("red".to_string()),
            ..Default::default()
        }
    }

    /// A read-only account is refused, and cannot talk its way out: unlike a
    /// confirmation, there is no token that turns the answer round.
    #[test]
    fn a_read_only_account_may_read_and_nothing_else() {
        assert_eq!(
            check(&plain(), &args(&["GET", "k"]), None, true, false, true),
            Verdict::Allow
        );
        assert_eq!(
            check(&plain(), &args(&["SCAN", "0"]), None, true, false, true),
            Verdict::Allow
        );
        assert_eq!(
            check(&plain(), &args(&["INFO"]), None, true, false, true),
            Verdict::Allow
        );
        assert_eq!(
            check(&plain(), &args(&["SET", "k", "v"]), None, true, false, true),
            Verdict::Deny
        );
        assert_eq!(
            check(&plain(), &args(&["DEL", "k"]), None, true, false, true),
            Verdict::Deny
        );
        assert_eq!(
            check(&plain(), &args(&["FLUSHALL"]), None, true, false, true),
            Verdict::Deny
        );
        // Feature probe on connect (`ACL LOG 0`) is a read; RESET is not.
        assert_eq!(
            check(&plain(), &args(&["ACL", "LOG", "0"]), None, true, false, true),
            Verdict::Allow
        );
        assert_eq!(
            check(&plain(), &args(&["ACL", "LOG", "RESET"]), None, true, false, true),
            Verdict::Deny
        );
        // Reads, but of the server's passwords: not for a read-only account,
        // and still for a full one.
        for line in [
            &["CONFIG", "GET", "requirepass"][..],
            &["CONFIG", "GET", "*"],
            &["ACL", "GETUSER", "default"],
        ] {
            assert_eq!(
                check(&plain(), &args(line), None, true, false, true),
                Verdict::Deny,
                "{line:?}"
            );
            assert_eq!(
                check(&plain(), &args(line), None, false, false, false),
                Verdict::Allow,
                "{line:?}"
            );
        }
        assert_eq!(
            check(
                &plain(),
                &args(&["CONFIG", "GET", "maxmemory"]),
                None,
                true,
                false,
                true
            ),
            Verdict::Allow
        );
    }

    /// The confirmation is a question and the role is a permission, so the
    /// answer to the question must not reach the permission. A confirmed
    /// destructive command from a read-only account is still refused.
    #[test]
    fn a_confirmation_does_not_buy_a_read_only_account_a_write() {
        for confirm in [None, Some(""), Some("yes"), Some("staging")] {
            assert_eq!(
                check(&plain(), &args(&["FLUSHALL"]), confirm, true, false, true),
                Verdict::Deny,
                "confirm={confirm:?}"
            );
        }
        // And on a production server, where the strict token is the name.
        assert_eq!(
            check(&prod(), &args(&["FLUSHALL"]), Some("production"), true, false, true),
            Verdict::Deny
        );
    }

    /// The commands a denylist of writes would have waved through. This is
    /// the test that says why `is_read_only_command` is an allowlist.
    #[test]
    fn a_read_only_account_cannot_reach_a_write_that_reads_like_one() {
        for cmd in [
            vec!["EVAL", "return redis.call('set', KEYS[1], '1')", "1", "k"],
            vec!["BITFIELD", "k", "SET", "u8", "0", "1"],
            vec!["GETDEL", "k"],
            vec!["GETEX", "k", "EX", "1"],
            vec!["JSON.SET", "doc", "$", "1"],
            vec!["TS.ADD", "series", "*", "1"],
            vec!["SOMETHING.NEW", "k"],
        ] {
            assert_eq!(
                check(&plain(), &args(&cmd), Some("yes"), true, false, true),
                Verdict::Deny,
                "{cmd:?}"
            );
        }
    }

    /// A full account is unchanged by any of this: the role only ever
    /// subtracts, so every existing verdict has to survive it.
    #[test]
    fn a_full_account_is_judged_exactly_as_before() {
        assert_eq!(
            check(&plain(), &args(&["GETDEL", "k"]), None, false, false, true),
            Verdict::Allow
        );
        assert_eq!(
            check(&plain(), &args(&["EVAL", "x", "0"]), None, false, false, true),
            Verdict::Allow
        );
        assert!(matches!(
            check(&plain(), &args(&["FLUSHALL"]), None, false, false, true),
            Verdict::Confirm { .. }
        ));
    }

    /// An empty frame is not a read. The decoder refuses it anyway, but a
    /// gate that answered "allow" to a command with no name would be the
    /// wrong thing to have behind it.
    #[test]
    fn an_empty_command_is_not_a_read() {
        assert_eq!(check(&plain(), &[], None, true, false, true), Verdict::Deny);
    }

    #[test]
    fn a_read_goes_straight_through() {
        assert_eq!(
            check(&plain(), &args(&["GET", "k"]), None, false, false, true),
            Verdict::Allow
        );
        assert_eq!(
            check(&plain(), &args(&["PING"]), None, false, false, true),
            Verdict::Allow
        );
    }

    #[test]
    fn a_destructive_command_is_refused_until_confirmed() {
        let server = plain();
        let refused = check(&server, &args(&["FLUSHALL"]), None, false, false, true);
        let Verdict::Confirm { kind, .. } = refused else {
            panic!("FLUSHALL must be gated, got {refused:?}");
        };
        assert_eq!(kind, DangerKind::FlushAll);
        // The same command with a confirmation goes through — as *confirmed*,
        // which is how the audit log tells it from a plain read.
        assert_eq!(
            check(&server, &args(&["FLUSHALL"]), Some("yes"), false, false, true),
            Verdict::Confirmed {
                kind: DangerKind::FlushAll,
                strictness: ConfirmStrictness::Click
            }
        );
        assert_eq!(
            check(&prod(), &args(&["FLUSHALL"]), Some("production"), false, false, true),
            Verdict::Confirmed {
                kind: DangerKind::FlushAll,
                strictness: ConfirmStrictness::TypeName
            }
        );
    }

    #[test]
    fn an_empty_confirmation_does_not_count() {
        assert!(matches!(
            check(&plain(), &args(&["FLUSHALL"]), Some("   "), false, false, true),
            Verdict::Confirm { .. }
        ));
    }

    #[test]
    fn a_binary_key_does_not_break_classification() {
        let server = plain();
        let mut a = args(&["GET"]);
        a.push(vec![0xff, 0x00, 0xfe]);
        assert_eq!(check(&server, &a, None, false, false, true), Verdict::Allow);
    }

    #[test]
    fn an_empty_command_is_allowed_here_and_refused_by_the_decoder() {
        // `resp::decode_command` rejects an empty frame before policy runs;
        // this only pins that policy itself does not panic on one.
        assert_eq!(check(&plain(), &[], None, false, false, true), Verdict::Allow);
    }

    #[test]
    fn the_write_confirm_setting_gates_plain_writes() {
        let mut server = plain();
        assert_eq!(
            check(&server, &args(&["SET", "k", "v"]), None, false, false, true),
            Verdict::Allow
        );
        server.require_confirm_writes = Some(true);
        assert!(
            matches!(
                check(&server, &args(&["SET", "k", "v"]), None, false, false, true),
                Verdict::Confirm {
                    kind: DangerKind::GenericWrite,
                    ..
                }
            ),
            "require_confirm_writes must gate an ordinary write"
        );
        // Reads stay free even then, and so is a write the page's editors
        // send — Confirm Writes is the terminal's rule on the desktop too.
        assert_eq!(
            check(&server, &args(&["GET", "k"]), None, false, false, true),
            Verdict::Allow
        );
        assert_eq!(
            check(&server, &args(&["SET", "k", "v"]), None, false, false, false),
            Verdict::Allow
        );
    }

    /// A locked entry refuses a write until unlocked — as a question, so a
    /// script that answers it gets the one command through — and reads are
    /// never asked. A window opened for the caller stops the question.
    #[test]
    fn a_locked_entry_asks_for_every_write_until_it_is_unlocked() {
        let mut locked = plain();
        locked.write_lock = Some(true);
        assert_eq!(
            check(&locked, &args(&["GET", "k"]), None, false, false, true),
            Verdict::Allow
        );
        assert!(matches!(
            check(&locked, &args(&["SET", "k", "v"]), None, false, false, true),
            Verdict::Confirm {
                kind: DangerKind::WriteLocked,
                strictness: ConfirmStrictness::Click
            }
        ));
        assert!(matches!(
            check(&locked, &args(&["SET", "k", "v"]), Some("yes"), false, false, true),
            Verdict::Confirmed {
                kind: DangerKind::WriteLocked,
                ..
            }
        ));
        assert_eq!(
            check(&locked, &args(&["SET", "k", "v"]), None, false, true, true),
            Verdict::Allow
        );
        // A destructive command keeps its own question inside the window.
        assert!(matches!(
            check(&locked, &args(&["FLUSHDB"]), None, false, true, true),
            Verdict::Confirm {
                kind: DangerKind::FlushDb,
                ..
            }
        ));
        // A read-only account is refused before the lock is consulted.
        assert_eq!(
            check(&locked, &args(&["SET", "k", "v"]), Some("yes"), true, true, true),
            Verdict::Deny
        );
    }

    /// Production is locked by its tag alone, and unlocking it asks for the
    /// name; an entry may say otherwise either way.
    #[test]
    fn production_is_locked_by_default_and_unlocked_by_name() {
        let production = prod();
        assert!(production.write_locked());
        assert!(matches!(
            check(&production, &args(&["SET", "k", "v"]), Some("yes"), false, false, true),
            Verdict::Confirm {
                kind: DangerKind::WriteLocked,
                strictness: ConfirmStrictness::TypeName
            }
        ));
        assert!(matches!(
            check(
                &production,
                &args(&["SET", "k", "v"]),
                Some("production"),
                false,
                false,
                true
            ),
            Verdict::Confirmed { .. }
        ));
        let mut opted_out = prod();
        opted_out.write_lock = Some(false);
        assert_eq!(
            check(&opted_out, &args(&["SET", "k", "v"]), None, false, false, true),
            Verdict::Allow
        );
        assert!(!plain().write_locked());
    }

    /// A script hides what it runs, so on a guarded entry it is asked about
    /// every time — the unlock window that lets a plain write through does
    /// not let `EVAL "return redis.call('FLUSHALL')" 0` through — and on
    /// production only the name answers. The `_RO` forms cannot write.
    #[test]
    fn a_script_to_a_guarded_entry_is_asked_about_inside_the_window_too() {
        let flush = ["EVAL", "return redis.call('FLUSHALL')", "0"];
        let mut locked = plain();
        locked.write_lock = Some(true);
        for unlocked in [false, true] {
            for typed in [false, true] {
                assert!(
                    matches!(
                        check(&locked, &args(&flush), None, false, unlocked, typed),
                        Verdict::Confirm {
                            kind: DangerKind::Script,
                            strictness: ConfirmStrictness::Click
                        }
                    ),
                    "unlocked: {unlocked}, typed: {typed}"
                );
            }
        }
        assert!(matches!(
            check(&locked, &args(&flush), Some("yes"), false, true, false),
            Verdict::Confirmed {
                kind: DangerKind::Script,
                ..
            }
        ));
        assert_eq!(
            check(&locked, &args(&["EVAL_RO", "return 1", "0"]), None, false, true, false),
            Verdict::Allow
        );
        assert!(matches!(
            check(&locked, &args(&["FCALL", "f", "0"]), None, false, true, false),
            Verdict::Confirm {
                kind: DangerKind::Script,
                ..
            }
        ));

        let production = prod();
        assert!(matches!(
            check(
                &production,
                &args(&["EVALSHA", "abc", "0"]),
                Some("yes"),
                false,
                true,
                false
            ),
            Verdict::Confirm {
                kind: DangerKind::Script,
                strictness: ConfirmStrictness::TypeName
            }
        ));
        assert!(matches!(
            check(
                &production,
                &args(&["EVALSHA", "abc", "0"]),
                Some("production"),
                false,
                true,
                false
            ),
            Verdict::Confirmed { .. }
        ));
        // A read-only account is refused before any question.
        assert_eq!(
            check(&production, &args(&flush), Some("production"), true, true, false),
            Verdict::Deny
        );
    }

    #[test]
    fn a_window_is_per_account_and_entry_and_ends() {
        let unlocks = Unlocks::new();
        assert!(!unlocks.active("alice", "s1"));
        assert_eq!(unlocks.unlock("alice", "s1"), Duration::from_secs(WRITE_UNLOCK_SECS));
        assert!(unlocks.active("alice", "s1"));
        assert!(!unlocks.active("alice", "s2"), "another entry");
        assert!(!unlocks.active("bob", "s1"), "another account");
        assert!(unlocks.lock("alice", "s1"), "there was a window to close");
        assert!(!unlocks.active("alice", "s1"));
        assert!(!unlocks.lock("alice", "s1"), "and now there is not");
        // An ended window is swept, and was already inactive.
        let past = Instant::now() - Duration::from_secs(1);
        unlocks.0.lock().expect("lock").insert(
            ("alice".to_string(), "s3".to_string()),
            UnlockWindow {
                opened_at: past,
                until: past,
            },
        );
        assert!(!unlocks.active("alice", "s3"));
        assert_eq!(unlocks.sweep(), 1);
    }
}
