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

//! The audit log: what went through this door, and by whom.
//!
//! One JSON object per line, appended to the file `--audit-log` names, for
//! the questions a shared gateway is asked afterwards: who signed in, who
//! was refused, who changed a server entry, who ran `CONFIG SET` or
//! `FLUSHDB` — and, with `--audit-writes`, who wrote which key by hand.
//!
//! What is kept is decided here once; the routes hand over facts they hold
//! anyway (ADR 11):
//!
//! - **Bridge events**: a login and a failed one (passwords are guessable,
//!   and a run of wrong ones shows nowhere else), a logout, a refusal by
//!   role.
//! - **Server entries**: added, edited — which settings changed and from
//!   what, which secrets changed and never to what, and a private entry
//!   made shared, which hands its credentials to every account — deleted.
//! - **Commands that administer the server** rather than its data
//!   (`zedis_connection::is_administration_command`), and every command a
//!   person had to confirm: what needed a confirmation needs a record, so
//!   the audit set contains the confirmation set by construction, and an
//!   entry with `require_confirm_writes` set logs every write it receives.
//! - **Data writes**, only with `--audit-writes`. The applications write
//!   more in a second than every GUI user in a day and none of it passes
//!   here, so this log cannot say who changed a key; it can say whether
//!   anyone did so by hand, which is the question actually asked. Off by
//!   default, with the per-entry setting above for the servers where
//!   by-hand matters.
//! - **Reads, never.** The key tree is a stream of `SCAN`s and every open
//!   tab a heartbeat of `INFO`s; a log that carried them would bury the rest.
//!
//! A line is written after the outcome is known, so it says what happened
//! rather than what was attempted, with `error` for an upstream failure.
//! Arguments are blanked of passwords (`zedis_connection::redact_secrets`)
//! and cut to a length — a `SET` carries a value, and an audit log is not a
//! backup. A line that cannot be written is reported and the request goes
//! on: refusing work when the disk is full would turn an audit failure into
//! an outage, and a bridge that stops is a bridge someone goes around.

use crate::policy::{Verdict, words};
use crate::presence::ClientKey;
use crate::prom_metrics::AuditCounters;
use crate::siem::SyslogSink;
use crate::store::{AuditEntry, AuditLog, AuditPage, AuditQuery, StoreFuture, blocking};
use crate::webhook::Webhook;

pub(crate) mod batched;
pub(crate) mod chain;
use axum::http::HeaderMap;
pub(crate) use batched::BatchedAudit;
use chain::LocalChainWriter;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{SystemTime, UNIX_EPOCH};
use zedis_connection::{
    ConfirmStrictness, DangerKind, RedisServer, is_administration_command, is_write_command, redact_secrets,
};

/// `--audit-log` for a deployment configured by its environment.
pub const LOG_ENV: &str = "ZEDIS_BRIDGE_AUDIT_LOG";
/// `--audit-writes` likewise; `1` / `true` switch it on.
pub const WRITES_ENV: &str = "ZEDIS_BRIDGE_AUDIT_WRITES";
/// `--audit-log off`: no audit, where a database would keep one (ADR 18).
pub const OFF: &str = "off";
/// How long a database keeps the audit, in days; `0` is for ever. A file
/// keeps everything — rotating it is the host's.
pub const RETENTION_DAYS_ENV: &str = "ZEDIS_BRIDGE_AUDIT_RETENTION_DAYS";
pub const RETENTION_DAYS: u32 = 365;

/// An argument longer than this is cut: a value is not what the log is for.
const MAX_ARG_CHARS: usize = 128;
/// A command with more arguments than this keeps the first of them and a
/// count: a `DEL` of a folder names hundreds of keys.
const MAX_ARGS: usize = 24;

/// Where the lines go: the log (`store::AuditLog` — the file, today), the
/// webhook (`crate::webhook`), both or neither. Cloned into the router
/// state; `off()` is a deployment with neither, where every `record` is a
/// no-op.
#[derive(Clone, Default)]
pub struct Audit {
    log: Option<Arc<dyn AuditLog>>,
    /// `--audit-writes`: plain data writes get a line too.
    writes: bool,
    webhook: Option<Webhook>,
    syslog: Option<SyslogSink>,
    counters: AuditCounters,
}

/// The audit log in the file `--audit-log` names, a JSON object a line,
/// appended: the local directory's `store::AuditLog` (ADR 17).
pub struct LocalAuditLog {
    path: PathBuf,
    writer: Mutex<LocalChainWriter>,
    dropped: AtomicU64,
}

impl LocalAuditLog {
    /// Open `path` for appending — created owner-only if it is new — and
    /// keep it.
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        restrict(path);
        let writer = LocalChainWriter::open(path, file)?;
        Ok(Self {
            path: path.to_path_buf(),
            writer: Mutex::new(writer),
            dropped: AtomicU64::default(),
        })
    }
}

/// How much of the file one page of a query reads at most, back from where
/// the last page stopped: the viewer answers "lately", and says when it
/// stopped short.
const QUERY_SCAN_BYTES: u64 = 16 * 1024 * 1024;

/// What a query reads of a line to decide whether it matches.
#[derive(Deserialize)]
struct Head {
    ts: String,
    account: String,
    event: String,
    #[serde(default)]
    server: Option<About>,
}

#[derive(Deserialize)]
struct About {
    id: String,
}

/// The server a line is about, by id — what the database files it under.
fn server_of(line: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct OnlyServer {
        #[serde(default)]
        server: Option<About>,
    }
    serde_json::from_slice::<OnlyServer>(line).ok()?.server.map(|s| s.id)
}

/// A line's `ts` as unix milliseconds — the inverse of [`rfc3339`], for the
/// one format it writes (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
pub(crate) fn ms_of_ts(ts: &str) -> Option<i64> {
    let bytes = ts.as_bytes();
    if bytes.len() != 24 || bytes[23] != b'Z' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| ts.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second, millis) = (number(11..13)?, number(14..16)?, number(17..19)?, number(20..23)?);
    // Howard Hinnant's days-from-civil.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(((days * 86_400 + hour * 3_600 + minute * 60 + second) * 1_000) + millis)
}

/// What `import-local` makes of a line of an audit file: the entry it would
/// have been, or `None` for a line that is not one.
pub(crate) fn entry_of(line: &[u8]) -> Option<AuditEntry> {
    let head: Head = serde_json::from_slice(line).ok()?;
    Some(AuditEntry {
        at_ms: ms_of_ts(&head.ts)?,
        account: head.account,
        event: head.event,
        server: head.server.map(|about| about.id),
        line: line.to_vec(),
    })
}

/// `ms` as a line's `ts`: the file is read by comparing the two as text,
/// which their one fixed format makes the same as comparing times.
fn ts_of(ms: i64) -> String {
    let ms = u64::try_from(ms).unwrap_or(0);
    rfc3339(ms / 1000, u32::try_from(ms % 1000).unwrap_or(0))
}

/// A page of the file at `path`, read back from `before` (a byte offset)
/// or its end, at most [`QUERY_SCAN_BYTES`] of it. The lines are in the order
/// they were written, so the first one older than `since` ends it.
fn query_file(path: &Path, query: &AuditQuery) -> std::io::Result<AuditPage> {
    query_file_within(path, query, QUERY_SCAN_BYTES)
}

/// [`query_file`], reading at most `scan` bytes.
fn query_file_within(path: &Path, query: &AuditQuery, scan: u64) -> std::io::Result<AuditPage> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(AuditPage::default()),
        Err(e) => return Err(e),
    };
    let len = file.metadata()?.len();
    let end = query
        .before
        .as_deref()
        .and_then(|at| at.parse::<u64>().ok())
        .map_or(len, |at| at.min(len));
    let floor = end.saturating_sub(scan);
    let mut window = vec![0u8; usize::try_from(end - floor).unwrap_or(0)];
    file.seek(SeekFrom::Start(floor))?;
    file.read_exact(&mut window)?;
    // A window that starts mid-line leaves that part for the next page.
    let skip = if floor == 0 {
        0
    } else {
        window
            .iter()
            .position(|b| *b == b'\n')
            .map_or(window.len(), |at| at + 1)
    };
    let since = query.since_ms.map(ts_of);
    let until = query.until_ms.map(ts_of);
    let limit = query.limit();
    let mut page = AuditPage::default();
    let mut line_end = window.len();
    while line_end > skip {
        let line_start = window[skip..line_end]
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(skip, |at| skip + at + 1);
        let line = &window[line_start..line_end];
        let offset = floor + line_start as u64;
        line_end = line_start.saturating_sub(1);
        let Ok(head) = serde_json::from_slice::<Head>(line) else {
            continue;
        };
        if since.as_ref().is_some_and(|since| head.ts < *since) {
            return Ok(page);
        }
        let matches = until.as_ref().is_none_or(|until| head.ts <= *until)
            && query.account.as_ref().is_none_or(|a| *a == head.account)
            && query.event.as_ref().is_none_or(|e| *e == head.event)
            && query
                .server
                .as_ref()
                .is_none_or(|s| head.server.as_ref().is_some_and(|about| about.id == *s));
        if !matches {
            continue;
        }
        let text = String::from_utf8_lossy(line).into_owned();
        if let Ok(raw) = RawValue::from_string(text) {
            page.lines.push(raw);
        }
        if page.lines.len() == limit {
            page.next = (offset > 0).then(|| offset.to_string());
            return Ok(page);
        }
    }
    if floor > 0 {
        page.stopped_early = true;
        // Before the line the window started inside — or, for a line
        // longer than a window, before the window, so the next page moves.
        let resume = floor + skip as u64;
        page.next = Some(if resume < end { resume } else { floor }.to_string());
    }
    Ok(page)
}

impl AuditLog for LocalAuditLog {
    fn append(&self, entry: AuditEntry) {
        // A poisoned lock means another writer panicked mid-line; the file
        // is still the file, and losing every later line over it is worse.
        let mut writer = self.writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Err(e) = writer.append_line(&entry.line) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            tracing::error!(error = %e, path = %self.path.display(), "audit line lost");
        }
    }

    fn query(&self, query: AuditQuery) -> StoreFuture<AuditPage> {
        let path = self.path.clone();
        let read = blocking(move || query_file(&path, &query));
        Box::pin(async move { read.await? })
    }

    fn prune(&self, _before_ms: i64) -> StoreFuture<u64> {
        Box::pin(async { Ok(0) })
    }

    fn dropped_count(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

impl Audit {
    pub fn off() -> Self {
        Self::default()
    }

    /// Open `path` for appending — created owner-only if it is new — and
    /// keep it. `writes` is `--audit-writes`.
    pub fn open(path: &Path, writes: bool) -> std::io::Result<Self> {
        Ok(Self::to(Arc::new(LocalAuditLog::open(path)?), writes))
    }

    /// Keep the lines in `log` — the database's (ADR 18).
    pub fn to(log: Arc<dyn AuditLog>, writes: bool) -> Self {
        Self {
            log: Some(log),
            writes,
            ..Self::default()
        }
    }

    /// Where the lines are kept, if anywhere: what the viewer reads and the
    /// sweeper prunes.
    pub fn log(&self) -> Option<&Arc<dyn AuditLog>> {
        self.log.as_ref()
    }

    /// Push the lines the webhook wants to it as well.
    pub fn with_webhook(mut self, webhook: Webhook) -> Self {
        self.webhook = Some(webhook);
        self
    }

    /// Stream recorded audit events to an RFC 5424 Syslog sink as well.
    pub fn with_syslog(mut self, syslog: SyslogSink) -> Self {
        self.syslog = Some(syslog);
        self
    }

    /// Whether plain data writes get a line too.
    pub fn logs_writes(&self) -> bool {
        self.log.is_some() && self.writes
    }

    /// Whether plain data writes get a line too, honoring an optional policy
    /// override (`BridgePolicy::force_audit_writes`).
    pub fn logs_writes_with(&self, force_audit_writes: Option<bool>) -> bool {
        self.log.is_some() && force_audit_writes.unwrap_or(self.writes)
    }

    /// Total `(recorded, dropped)` audit counts for operational metrics.
    pub(crate) fn metrics_counts(&self) -> (u64, u64) {
        let log_drops = self.log.as_ref().map_or(0, |l| l.dropped_count());
        let webhook_drops = self.webhook.as_ref().map_or(0, Webhook::dropped_count);
        let syslog_drops = self.syslog.as_ref().map_or(0, SyslogSink::dropped_count);
        (
            self.counters.events(),
            self.counters.dropped() + log_drops + webhook_drops + syslog_drops,
        )
    }

    /// Append one line, and push it where the webhook wants it. Never fails
    /// the caller: a line that could not be written is an error in the
    /// process log instead.
    pub fn record(&self, account: &str, origin: &Origin, event: Event) {
        if self.log.is_none() && self.webhook.is_none() && self.syslog.is_none() {
            return;
        }
        self.counters.record_event();
        let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let line = Line {
            ts: rfc3339(since.as_secs(), since.subsec_millis()),
            account,
            peer: origin.peer.as_deref(),
            forwarded_for: origin.forwarded_for.as_deref(),
            auth: origin.auth,
            token: origin.token.as_deref(),
            via: origin.via,
            event,
        };
        let wants_webhook = self
            .webhook
            .as_ref()
            .is_some_and(|w| w.wants(line.event.name()) && line.event.worth_pushing());
        if wants_webhook || self.syslog.is_some() {
            match serde_json::to_value(&line) {
                Ok(value) => {
                    if wants_webhook && let Some(webhook) = &self.webhook {
                        webhook.push(value.clone());
                    }
                    if let Some(syslog) = &self.syslog {
                        syslog.push(value);
                    }
                }
                Err(e) => tracing::error!(error = %e, "audit line could not be serialised for SIEM"),
            }
        }
        let Some(log) = &self.log else {
            return;
        };
        match serde_json::to_vec(&line) {
            Ok(bytes) => log.append(AuditEntry {
                at_ms: i64::try_from(since.as_millis()).unwrap_or(i64::MAX),
                account: account.to_string(),
                event: line.event.name().to_string(),
                server: server_of(&bytes),
                line: bytes,
            }),
            Err(e) => {
                self.counters.record_dropped();
                tracing::error!(error = %e, "audit line could not be serialised");
            }
        }
    }
}

/// Owner-only on unix: the file names who did what, and the keys they did
/// it to. On Windows it inherits its directory's ACL, as the logins file does.
#[cfg(unix)]
fn restrict(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
        tracing::warn!(error = %e, path = %path.display(), "could not restrict the audit log");
    }
}

#[cfg(not(unix))]
fn restrict(_path: &Path) {}

/// Where a request came from: the socket's peer, and what a proxy in front
/// wrote in `X-Forwarded-For`. Kept apart, not merged: the header is
/// whatever the previous hop said, and only the deployment knows whether
/// that hop is its own proxy or the open internet. The line carries both
/// and the reader decides.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Origin {
    pub peer: Option<String>,
    pub forwarded_for: Option<String>,
    /// The peer's address as an address, for the trusted-proxy check.
    pub peer_ip: Option<IpAddr>,
    /// How the caller was identified when it was not by a password of its
    /// own: `proxy` for an identity the reverse proxy asserted, `token` for
    /// an MCP token (ADR 15). Set by `authorize` / `authorize_mcp`, written
    /// into every line of that request.
    pub auth: Option<&'static str>,
    /// Which of the account's MCP tokens signed it in: the name the users
    /// file gives it, so the log tells one machine from another.
    pub token: Option<String>,
    /// Which door the request came through when it was not the page or a
    /// script at the API: `mcp` for a tool call by an AI assistant (ADR 15).
    /// Set by that handler, written into every line of that request.
    pub via: Option<&'static str>,
    /// Which client of the online list this is (`presence`), once
    /// `authorize` has said — so a route that names a server can note it
    /// against that client. Never written into a line.
    pub client: Option<ClientKey>,
}

impl Origin {
    pub fn new(peer: SocketAddr, headers: &HeaderMap) -> Self {
        Self {
            peer: Some(peer.to_string()),
            peer_ip: Some(peer.ip()),
            auth: None,
            token: None,
            via: None,
            client: None,
            forwarded_for: headers
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty()),
        }
    }
}

/// One line of the log.
#[derive(Serialize)]
struct Line<'a> {
    ts: String,
    account: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    peer: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forwarded_for: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auth: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    via: Option<&'static str>,
    #[serde(flatten)]
    event: Event,
}

/// What happened. The variant name is the line's `event` field.
#[derive(Serialize, Debug)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Login {
        remember: bool,
    },
    /// `account` is the name that was tried.
    LoginFailed,
    /// The reverse proxy signed in a name that is no account here;
    /// `account` is that name.
    NoAccount,
    Logout,
    /// A read-only account asked for something that changes the server list.
    Refused {
        action: &'static str,
    },
    Command(CommandLine),
    ServerAdded {
        server: ServerRef,
        shared: bool,
        settings: Map<String, Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    ServerUpdated {
        server: ServerRef,
        /// Setting → from, to. Empty for an edit that changed no setting
        /// (a reorder), which is still an edit.
        changed: BTreeMap<String, Change>,
        /// Which secrets were set, cleared or replaced. Never to what.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        secrets_changed: Vec<&'static str>,
        /// Present when the entry went private → shared or back.
        #[serde(skip_serializing_if = "Option::is_none")]
        shared: Option<Change>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    ServerDeleted {
        server: ServerRef,
    },
    /// The caller opened its write window on a locked entry (ADR 14).
    Unlocked {
        server: ServerRef,
        seconds: u64,
    },
    /// …and closed it before it ended.
    Locked {
        server: ServerRef,
    },
    /// A deleted key's value kept in the recycle bin — under
    /// `--audit-writes`, like the delete it follows (ADR 17).
    TrashPut {
        server: ServerRef,
        key: String,
        db: usize,
    },
    /// A key taken out of the recycle bin for good: restored — the
    /// `RESTORE` that did it is a write line of its own — or let go.
    TrashRemoved {
        server: ServerRef,
        key: String,
        db: usize,
    },
    /// The setup token seated an administrator (ADR 17): a new account, or
    /// an existing one `promoted`.
    SetupCompleted {
        promoted: bool,
    },
    /// An invitation made: to register an account with `role`, or to set
    /// `target`'s password anew.
    InviteCreated {
        invite: String,
        kind: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        role: Option<&'static str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        proxy: bool,
        expires_at: u64,
    },
    InviteRevoked {
        invite: String,
    },
    /// An account registered with an invitation; `account` is the new one.
    AccountRegistered {
        invite: String,
        role: &'static str,
    },
    /// Someone asked for an account (ADR 17, amended 2026-10-18); `account`
    /// is the name asked for, which is no account yet — or someone else's.
    SignupRequested {
        request: String,
    },
    /// An administrator made the account `target` a request asked for.
    SignupApproved {
        request: String,
        target: String,
        role: &'static str,
    },
    /// An administrator turned down `target`'s request.
    SignupRejected {
        request: String,
        target: String,
    },
    /// An administrator changed `target`: setting → from, to.
    AccountUpdated {
        target: String,
        changed: BTreeMap<String, Change>,
    },
    AccountDeleted {
        target: String,
        /// Where what it kept to itself went; absent when it kept nothing.
        #[serde(skip_serializing_if = "Option::is_none")]
        private: Option<Handover>,
    },
    /// What an account deleted before handovers existed had kept to itself,
    /// settled by an administrator (ADR 17).
    OrphansSettled {
        owner: String,
        private: Handover,
    },
    /// `target`'s password changed: by its owner, or with a reset link.
    PasswordChanged {
        target: String,
        reset: bool,
    },
    /// The caller confirmed TOTP setup and activated MFA.
    MfaEnabled,
    /// The caller disabled MFA on its own account.
    MfaDisabled,
    /// An administrator cleared `target`'s MFA state.
    MfaReset {
        target: String,
    },
    /// An MCP token issued for `target` (ADR 15), named — never itself.
    TokenIssued {
        target: String,
        token: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        expires_at: Option<u64>,
    },
    TokenRevoked {
        target: String,
        token: String,
    },
    /// An account read from a users file, once, on the upgrade to
    /// registration.
    AccountImported {
        target: String,
        role: &'static str,
    },
    /// A saved Lua script added or changed (ADR 17): a shared one is run by
    /// others, on production too.
    ScriptSaved {
        id: String,
        name: String,
        shared: bool,
        created: bool,
    },
    ScriptDeleted {
        id: String,
        name: String,
    },
    /// A tool call at the MCP entry point (ADR 15) — every one, whatever it
    /// read. The other lines keep what a person did that mattered; this
    /// door admits a program acting for someone, and reads are the whole
    /// of what it does.
    Tool {
        tool: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        server: Option<ServerRef>,
        #[serde(skip_serializing_if = "Option::is_none")]
        db: Option<usize>,
        /// The arguments as the caller gave them; a `read_command`'s
        /// command redacted and cut like a command line's.
        arguments: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

impl Event {
    /// The line's `event` field, as `--audit-webhook-events` names it.
    pub fn name(&self) -> &'static str {
        match self {
            Event::Login { .. } => "login",
            Event::LoginFailed => "login_failed",
            Event::NoAccount => "no_account",
            Event::Logout => "logout",
            Event::Refused { .. } => "refused",
            Event::Command(_) => "command",
            Event::ServerAdded { .. } => "server_added",
            Event::ServerUpdated { .. } => "server_updated",
            Event::ServerDeleted { .. } => "server_deleted",
            Event::Unlocked { .. } => "unlocked",
            Event::Locked { .. } => "locked",
            Event::TrashPut { .. } => "trash_put",
            Event::TrashRemoved { .. } => "trash_removed",
            Event::SetupCompleted { .. } => "setup_completed",
            Event::InviteCreated { .. } => "invite_created",
            Event::InviteRevoked { .. } => "invite_revoked",
            Event::AccountRegistered { .. } => "account_registered",
            Event::SignupRequested { .. } => "signup_requested",
            Event::SignupApproved { .. } => "signup_approved",
            Event::SignupRejected { .. } => "signup_rejected",
            Event::AccountUpdated { .. } => "account_updated",
            Event::AccountDeleted { .. } => "account_deleted",
            Event::OrphansSettled { .. } => "orphans_settled",
            Event::PasswordChanged { .. } => "password_changed",
            Event::MfaEnabled => "mfa_enabled",
            Event::MfaDisabled => "mfa_disabled",
            Event::MfaReset { .. } => "mfa_reset",
            Event::TokenIssued { .. } => "token_issued",
            Event::TokenRevoked { .. } => "token_revoked",
            Event::AccountImported { .. } => "account_imported",
            Event::ScriptSaved { .. } => "script_saved",
            Event::ScriptDeleted { .. } => "script_deleted",
            Event::Tool { .. } => "tool",
        }
    }

    /// Whether a line of a pushed event goes to the webhook: all of them
    /// but a plain data write (`--audit-writes`), which a chat cannot keep
    /// up with — a command goes when it administers the server or someone
    /// had to confirm it, or was refused.
    fn worth_pushing(&self) -> bool {
        match self {
            Event::Command(line) => {
                line.outcome != Outcome::Allowed || is_administration_command(&line.command, &line.args)
            }
            // A by-product of a plain delete, which is not pushed either.
            Event::TrashPut { .. } => false,
            _ => true,
        }
    }
}

/// The entry a line is about — enough to find it, and the name a reader
/// knows it by even after it is deleted.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct ServerRef {
    pub id: String,
    pub name: String,
}

impl From<&RedisServer> for ServerRef {
    fn from(server: &RedisServer) -> Self {
        Self {
            id: server.id.clone(),
            name: server.name.clone(),
        }
    }
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct Change {
    pub from: Value,
    pub to: Value,
}

/// Where a deleted account's own entries and scripts went (ADR 17).
#[derive(Serialize, Debug, PartialEq, Eq, Clone)]
pub struct Handover {
    /// `handed_to`, `shared` or `deleted`.
    pub action: &'static str,
    /// The account they went to, for `handed_to`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    pub servers: usize,
    pub scripts: usize,
}

/// One command, or several with the same name and outcome in one batch —
/// a folder deleted key by key is one line saying `DEL` with a count, not
/// a line per key.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct CommandLine {
    pub server: ServerRef,
    pub db: usize,
    pub command: String,
    /// Redacted and cut; the first command's, when several are collapsed.
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "is_one")]
    pub count: usize,
    pub outcome: Outcome,
    /// The `danger.*` kind without its prefix, for a confirmed or refused
    /// command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<&'static str>,
    /// How it was (or had to be) confirmed: `click` or `type_name`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn is_one(count: &usize) -> bool {
    *count == 1
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Forwarded, no confirmation involved: an administrative command, or a
    /// write with `--audit-writes`.
    Allowed,
    /// Forwarded after the caller confirmed.
    Confirmed,
    /// Refused: it needed a confirmation the caller did not give.
    ConfirmRequired,
    /// Refused: a read-only account.
    Denied,
}

/// The lines an exec request produces, from the verdict each of its commands
/// got. A command without a verdict of note (a read, or a write while
/// `--audit-writes` is off) produces none. Data commands with the same name
/// and outcome collapse into one line with a count; an administrative one
/// only with its exact arguments — a batch's second `CONFIG SET` changed
/// another setting, and a count on the first line's said nothing of which.
pub fn command_lines<'a>(
    server: &RedisServer,
    db: usize,
    judged: impl IntoIterator<Item = (&'a Vec<Vec<u8>>, &'a Verdict)>,
    logs_writes: bool,
) -> Vec<CommandLine> {
    let mut lines: Vec<CommandLine> = Vec::new();
    for (args, verdict) in judged {
        let Some((name, rest)) = words(args) else {
            continue;
        };
        let name = name.to_ascii_uppercase();
        let (outcome, kind, confirm) = match verdict {
            Verdict::Deny => (Outcome::Denied, None, None),
            Verdict::Confirm { kind, strictness } => (Outcome::ConfirmRequired, Some(kind), Some(strictness)),
            Verdict::Confirmed { kind, strictness } => (Outcome::Confirmed, Some(kind), Some(strictness)),
            Verdict::Allow => {
                if is_administration_command(&name, &rest) || (logs_writes && is_write_command(&name, &rest)) {
                    (Outcome::Allowed, None, None)
                } else {
                    continue;
                }
            }
        };
        let args = cut(redact_secrets(&name, &rest));
        let by_name = !is_administration_command(&name, &rest);
        if let Some(line) = lines
            .iter_mut()
            .find(|l| l.command == name && l.outcome == outcome && (by_name || l.args == args))
        {
            line.count += 1;
            continue;
        }
        lines.push(CommandLine {
            server: ServerRef::from(server),
            db,
            command: name.clone(),
            args,
            count: 1,
            outcome,
            kind: kind.map(kind_name),
            confirm: confirm.map(|s| match s {
                ConfirmStrictness::Click => "click",
                ConfirmStrictness::TypeName => "type_name",
            }),
            error: None,
        });
    }
    lines
}

/// `danger.flushall` → `flushall`.
fn kind_name(kind: &DangerKind) -> &'static str {
    let key = kind.i18n_key();
    key.strip_prefix("danger.").unwrap_or(key)
}

/// Arguments as a line keeps them: each cut at [`MAX_ARG_CHARS`], and the
/// list at [`MAX_ARGS`], with what was dropped counted.
pub(crate) fn cut(args: Vec<String>) -> Vec<String> {
    let total = args.len();
    let mut out: Vec<String> = args
        .into_iter()
        .take(MAX_ARGS)
        .map(|arg| {
            let chars = arg.chars().count();
            if chars <= MAX_ARG_CHARS {
                arg
            } else {
                let head: String = arg.chars().take(MAX_ARG_CHARS).collect();
                format!("{head}…(+{} chars)", chars - MAX_ARG_CHARS)
            }
        })
        .collect();
    if total > MAX_ARGS {
        out.push(format!("…(+{} args)", total - MAX_ARGS));
    }
    out
}

/// An entry's settings as a line carries them: what an export keeps — no
/// secrets, no certificates — less the owner, which the line states as
/// `shared` instead, and the id, which it states in `server` (the export
/// blanks it rather than dropping it).
pub fn settings(server: &RedisServer) -> Map<String, Value> {
    let mut map = server
        .to_export_json(false)
        .ok()
        .and_then(|text| serde_json::from_str::<Map<String, Value>>(&text).ok())
        .unwrap_or_default();
    map.remove("owner");
    map.remove("id");
    map
}

/// Every setting that differs between `before` and `after`, from → to.
pub fn changed(before: &RedisServer, after: &RedisServer) -> BTreeMap<String, Change> {
    let (before, after) = (settings(before), settings(after));
    let keys: std::collections::BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    keys.into_iter()
        .filter(|key| before.get(*key) != after.get(*key))
        .map(|key| {
            (
                key.clone(),
                Change {
                    from: before.get(key).cloned().unwrap_or(Value::Null),
                    to: after.get(key).cloned().unwrap_or(Value::Null),
                },
            )
        })
        .collect()
}

/// The names of the secrets whose value differs — set, cleared or replaced.
pub fn secrets_changed(before: &RedisServer, after: &RedisServer) -> Vec<&'static str> {
    let (mut before, mut after) = (before.clone(), after.clone());
    RedisServer::SECRET_FIELDS
        .into_iter()
        .filter(|name| {
            let was = before.secret_mut(name).and_then(|s| s.take()).filter(|s| !s.is_empty());
            let now = after.secret_mut(name).and_then(|s| s.take()).filter(|s| !s.is_empty());
            was != now
        })
        .collect()
}

/// Shared is the absence of an owner (`api::visible_to` reads it the same way).
pub fn is_shared(server: &RedisServer) -> bool {
    server.owner.as_deref().is_none_or(str::is_empty)
}

/// `secs` since the epoch as `YYYY-MM-DDTHH:MM:SS.mmmZ`, without a date
/// crate: the bridge's dependency list is short on purpose, and this is the
/// one place it needs a calendar (Howard Hinnant's civil-from-days).
pub(crate) fn rfc3339(secs: u64, millis: u32) -> String {
    let days = (secs / 86_400) as i64;
    let second_of_day = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        second_of_day / 3600,
        (second_of_day % 3600) / 60,
        second_of_day % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webhook::{EVENTS, WebhookConfig};
    use zedis_connection::DangerKind;

    fn args(parts: &[&str]) -> Vec<Vec<u8>> {
        parts.iter().map(|p| p.as_bytes().to_vec()).collect()
    }

    fn server() -> RedisServer {
        RedisServer {
            id: "srv-1".to_string(),
            name: "prod".to_string(),
            host: "10.0.0.5".to_string(),
            port: 6379,
            password: Some("hunter2".to_string()),
            ..Default::default()
        }
    }

    fn command(name: &str, args: &[&str], outcome: Outcome) -> Event {
        Event::Command(CommandLine {
            server: ServerRef::from(&server()),
            db: 0,
            command: name.to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
            count: 1,
            outcome,
            kind: None,
            confirm: None,
            error: None,
        })
    }

    #[test]
    fn a_line_s_time_reads_back_as_it_was_written() {
        for ms in [
            0_i64,
            1_700_000_000_123,
            1_792_314_421_999,
            951_782_400_000,
            4_102_444_799_999,
        ] {
            let ts = ts_of(ms);
            assert_eq!(ms_of_ts(&ts), Some(ms), "{ts}");
        }
        assert_eq!(ms_of_ts("2026-10-18T07:14:58Z"), None, "not the one format");
    }

    /// The administrators' viewer reads the file back newest first, narrowed
    /// and a page at a time; a read that does not reach the start says so
    /// and goes on from where it stopped (ADR 18).
    #[test]
    fn the_file_is_read_back_newest_first_narrowed_and_in_pages() {
        let dir = std::env::temp_dir().join(format!("zedis-audit-read-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("audit.log");
        let audit = Audit::open(&path, false).expect("open");
        let origin = Origin::default();
        audit.record("alice", &origin, Event::Login { remember: false });
        audit.record("bob", &origin, Event::Logout);
        audit.record(
            "alice",
            &origin,
            Event::ServerDeleted {
                server: ServerRef::from(&server()),
            },
        );
        audit.record("alice", &origin, Event::Logout);
        let read = |query: AuditQuery| query_file(&path, &query).expect("read");
        let events = |page: &AuditPage| -> Vec<String> {
            page.lines
                .iter()
                .map(|line| {
                    let value: Value = serde_json::from_str(line.get()).expect("json");
                    value["event"].as_str().expect("event").to_string()
                })
                .collect()
        };

        let all = read(AuditQuery::default());
        assert_eq!(events(&all), ["logout", "server_deleted", "logout", "login"]);
        assert!(all.next.is_none() && !all.stopped_early);
        let alice = read(AuditQuery {
            account: Some("alice".to_string()),
            ..AuditQuery::default()
        });
        assert_eq!(events(&alice), ["logout", "server_deleted", "login"]);
        let about = read(AuditQuery {
            server: Some("srv-1".to_string()),
            ..AuditQuery::default()
        });
        assert_eq!(events(&about), ["server_deleted"]);
        let future = read(AuditQuery {
            since_ms: Some(32_503_680_000_000),
            ..AuditQuery::default()
        });
        assert!(future.lines.is_empty() && future.next.is_none());

        let first = read(AuditQuery {
            limit: Some(2),
            ..AuditQuery::default()
        });
        assert_eq!(events(&first), ["logout", "server_deleted"]);
        let rest = read(AuditQuery {
            limit: Some(2),
            before: first.next.clone(),
            ..AuditQuery::default()
        });
        assert_eq!(events(&rest), ["logout", "login"]);
        assert!(rest.next.is_none(), "the first line ends it");

        // A read of half the file at a time still finds every line, in order.
        let scan = std::fs::metadata(&path).expect("size").len() / 2;
        let mut found = Vec::new();
        let mut before = None;
        for _ in 0..10 {
            let page = query_file_within(
                &path,
                &AuditQuery {
                    before: before.clone(),
                    ..AuditQuery::default()
                },
                scan,
            )
            .expect("read");
            found.extend(events(&page));
            before = page.next;
            if before.is_none() {
                break;
            }
        }
        assert_eq!(found, ["logout", "server_deleted", "logout", "login"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The webhook gets what a team wants to hear of at once — a failed
    /// sign-in, a command that administers the server, a confirmed write —
    /// and not what happens all day: a sign-in, a plain write.
    #[test]
    fn the_webhook_gets_what_matters_and_never_a_plain_write() {
        let config = WebhookConfig::new("https://hooks.example/x", None, None, None).expect("config");
        let (webhook, mut queue) = Webhook::queued(config);
        let audit = Audit::off().with_webhook(webhook);
        let origin = Origin::default();
        audit.record("alice", &origin, Event::Login { remember: false });
        audit.record("alice", &origin, command("SET", &["k", "v"], Outcome::Allowed));
        audit.record(
            "alice",
            &origin,
            command("CONFIG", &["SET", "maxmemory", "1gb"], Outcome::Allowed),
        );
        audit.record("alice", &origin, command("SET", &["k", "v"], Outcome::Confirmed));
        audit.record("mallory", &origin, Event::LoginFailed);
        let mut pushed = Vec::new();
        while let Ok(line) = queue.try_recv() {
            pushed.push(format!(
                "{} {}",
                line["event"].as_str().unwrap_or_default(),
                line["command"].as_str().unwrap_or_default()
            ));
        }
        assert_eq!(pushed, ["command CONFIG", "command SET", "login_failed "]);
    }

    /// `--audit-webhook-events` filters by `name()` and the list it accepts
    /// is `webhook::EVENTS`, while the line spells its `event` through
    /// serde: one of each event has to agree on all three, or a new event
    /// is neither pushed by default nor nameable.
    #[test]
    fn every_event_is_named_as_its_line_spells_it_and_the_webhook_knows_it() {
        let at = || ServerRef::from(&server());
        let every = [
            Event::Login { remember: false },
            Event::LoginFailed,
            Event::NoAccount,
            Event::Logout,
            Event::Refused { action: "server_add" },
            command("CONFIG", &["SET", "maxmemory", "1gb"], Outcome::Allowed),
            Event::ServerAdded {
                server: at(),
                shared: false,
                settings: Map::new(),
                error: None,
            },
            Event::ServerUpdated {
                server: at(),
                changed: BTreeMap::new(),
                secrets_changed: Vec::new(),
                shared: None,
                error: None,
            },
            Event::ServerDeleted { server: at() },
            Event::Unlocked {
                server: at(),
                seconds: 900,
            },
            Event::Locked { server: at() },
            Event::TrashPut {
                server: at(),
                key: "user:1".to_string(),
                db: 0,
            },
            Event::TrashRemoved {
                server: at(),
                key: "user:1".to_string(),
                db: 0,
            },
            Event::SetupCompleted { promoted: false },
            Event::InviteCreated {
                invite: "i".to_string(),
                kind: "register",
                role: Some("full"),
                target: None,
                proxy: false,
                expires_at: 0,
            },
            Event::InviteRevoked {
                invite: "i".to_string(),
            },
            Event::AccountRegistered {
                invite: "i".to_string(),
                role: "full",
            },
            Event::SignupRequested {
                request: "r".to_string(),
            },
            Event::SignupApproved {
                request: "r".to_string(),
                target: "dana".to_string(),
                role: "read_only",
            },
            Event::SignupRejected {
                request: "r".to_string(),
                target: "dana".to_string(),
            },
            Event::AccountUpdated {
                target: "bob".to_string(),
                changed: BTreeMap::new(),
            },
            Event::AccountDeleted {
                target: "bob".to_string(),
                private: None,
            },
            Event::OrphansSettled {
                owner: "carol".to_string(),
                private: Handover {
                    action: "shared",
                    to: None,
                    servers: 1,
                    scripts: 0,
                },
            },
            Event::PasswordChanged {
                target: "bob".to_string(),
                reset: false,
            },
            Event::MfaEnabled,
            Event::MfaDisabled,
            Event::MfaReset {
                target: "bob".to_string(),
            },
            Event::TokenIssued {
                target: "ai".to_string(),
                token: "claude".to_string(),
                expires_at: None,
            },
            Event::TokenRevoked {
                target: "ai".to_string(),
                token: "claude".to_string(),
            },
            Event::AccountImported {
                target: "bob".to_string(),
                role: "full",
            },
            Event::ScriptSaved {
                id: "s".to_string(),
                name: "top keys".to_string(),
                shared: true,
                created: true,
            },
            Event::ScriptDeleted {
                id: "s".to_string(),
                name: "top keys".to_string(),
            },
            Event::Tool {
                tool: "scan_keys".to_string(),
                server: None,
                db: None,
                arguments: Value::Null,
                error: None,
            },
        ];
        let names: Vec<&str> = every.iter().map(Event::name).collect();
        for event in &every {
            let line = serde_json::to_value(event).expect("serialize");
            assert_eq!(line["event"].as_str(), Some(event.name()));
        }
        assert_eq!(names, EVENTS);
    }

    fn lines(judged: &[(Vec<Vec<u8>>, Verdict)], writes: bool) -> Vec<CommandLine> {
        command_lines(&server(), 2, judged.iter().map(|(a, v)| (a, v)), writes)
    }

    #[test]
    fn the_calendar_is_right_on_the_days_that_catch_a_wrong_one() {
        assert_eq!(rfc3339(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(rfc3339(946_684_799, 999), "1999-12-31T23:59:59.999Z");
        assert_eq!(rfc3339(946_684_800, 0), "2000-01-01T00:00:00.000Z");
        // A leap day in a century year that is a leap year.
        assert_eq!(rfc3339(951_782_400, 0), "2000-02-29T00:00:00.000Z");
        assert_eq!(rfc3339(951_868_800, 0), "2000-03-01T00:00:00.000Z");
        assert_eq!(rfc3339(1_790_294_400, 5), "2026-09-25T00:00:00.005Z");
        assert_eq!(rfc3339(1_790_294_400 + 3_661, 0), "2026-09-25T01:01:01.000Z");
    }

    #[test]
    fn an_administrative_command_is_kept_and_a_read_is_not() {
        let kept = lines(
            &[
                (args(&["GET", "k"]), Verdict::Allow),
                (args(&["CONFIG", "SET", "maxmemory", "1gb"]), Verdict::Allow),
                (args(&["SCAN", "0"]), Verdict::Allow),
            ],
            false,
        );
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].command, "CONFIG");
        assert_eq!(kept[0].args, vec!["SET", "maxmemory", "1gb"]);
        assert_eq!(kept[0].outcome, Outcome::Allowed);
        assert_eq!(kept[0].db, 2);
        assert_eq!(kept[0].server.name, "prod");
    }

    #[test]
    fn a_data_write_is_kept_only_when_asked_for() {
        let write = [(args(&["SET", "k", "v"]), Verdict::Allow)];
        assert!(lines(&write, false).is_empty(), "writes are off by default");
        let kept = lines(&write, true);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].command, "SET");
        // Even then a read stays out.
        assert!(lines(&[(args(&["GET", "k"]), Verdict::Allow)], true).is_empty());
    }

    #[test]
    fn a_confirmed_or_refused_command_is_always_kept_with_how() {
        let confirmed = Verdict::Confirmed {
            kind: DangerKind::FlushDb,
            strictness: ConfirmStrictness::TypeName,
        };
        let kept = lines(&[(args(&["FLUSHDB"]), confirmed)], false);
        assert_eq!(
            (kept[0].outcome, kept[0].kind, kept[0].confirm),
            (Outcome::Confirmed, Some("flushdb"), Some("type_name"))
        );

        let required = Verdict::Confirm {
            kind: DangerKind::GenericWrite,
            strictness: ConfirmStrictness::Click,
        };
        // A plain write with a verdict is kept even with writes off: what
        // needed a confirmation needs a record.
        let kept = lines(&[(args(&["SET", "k", "v"]), required)], false);
        assert_eq!(
            (kept[0].outcome, kept[0].kind, kept[0].confirm),
            (Outcome::ConfirmRequired, Some("generic_write"), Some("click"))
        );

        let kept = lines(&[(args(&["DEL", "k"]), Verdict::Deny)], false);
        assert_eq!((kept[0].outcome, kept[0].kind), (Outcome::Denied, None));
    }

    #[test]
    fn each_administrative_change_in_a_batch_keeps_its_arguments() {
        let kept = lines(
            &[
                (args(&["CONFIG", "SET", "maxmemory", "1gb"]), Verdict::Allow),
                (args(&["CONFIG", "SET", "appendonly", "no"]), Verdict::Allow),
                (args(&["CONFIG", "SET", "maxmemory", "1gb"]), Verdict::Allow),
            ],
            false,
        );
        let seen: Vec<(Vec<String>, usize)> = kept.iter().map(|l| (l.args.clone(), l.count)).collect();
        assert_eq!(
            seen,
            [
                (vec!["SET".to_string(), "maxmemory".into(), "1gb".into()], 2),
                (vec!["SET".to_string(), "appendonly".into(), "no".into()], 1),
            ]
        );
    }

    #[test]
    fn a_batch_of_the_same_command_is_one_line_with_a_count() {
        let judged: Vec<_> = (0..300)
            .map(|i| (args(&["UNLINK", &format!("user:{i}")]), Verdict::Allow))
            .collect();
        let kept = lines(&judged, true);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].count, 300);
        assert_eq!(kept[0].args, vec!["user:0"], "the first command's arguments");
        // Different outcomes do not merge.
        let mixed = [
            (args(&["DEL", "a"]), Verdict::Allow),
            (
                args(&["DEL", "b"]),
                Verdict::Confirmed {
                    kind: DangerKind::GenericWrite,
                    strictness: ConfirmStrictness::Click,
                },
            ),
        ];
        assert_eq!(lines(&mixed, true).len(), 2);
    }

    #[test]
    fn arguments_are_redacted_and_cut() {
        let kept = lines(&[(args(&["AUTH", "hunter2"]), Verdict::Allow)], false);
        assert_eq!(kept[0].args, vec!["***"]);

        let long = "v".repeat(500);
        let kept = lines(&[(args(&["SET", "k", &long]), Verdict::Allow)], true);
        assert!(kept[0].args[1].starts_with(&"v".repeat(MAX_ARG_CHARS)));
        assert!(kept[0].args[1].ends_with("…(+372 chars)"), "{}", kept[0].args[1]);

        let keys: Vec<String> = (0..40).map(|i| format!("k{i}")).collect();
        let mut many = vec!["DEL".to_string()];
        many.extend(keys);
        let many: Vec<Vec<u8>> = many.into_iter().map(String::into_bytes).collect();
        let kept = lines(&[(many, Verdict::Allow)], true);
        assert_eq!(kept[0].args.len(), MAX_ARGS + 1);
        assert_eq!(kept[0].args[MAX_ARGS], "…(+16 args)");
    }

    #[test]
    fn a_line_is_one_json_object_with_the_event_flattened_in() {
        let path = std::env::temp_dir().join(format!("zedis-audit-{}.log", uuid::Uuid::new_v4()));
        let audit = Audit::open(&path, true).expect("open");
        assert!(audit.logs_writes());
        let origin = Origin {
            peer: Some("10.0.0.7:5000".to_string()),
            auth: Some("proxy"),
            ..Default::default()
        };
        audit.record("alice", &origin, Event::Login { remember: true });
        audit.record(
            "bob",
            &Origin::default(),
            Event::Command(CommandLine {
                server: ServerRef::from(&server()),
                db: 0,
                command: "FLUSHDB".to_string(),
                args: vec![],
                count: 1,
                outcome: Outcome::Confirmed,
                kind: Some("flushdb"),
                confirm: Some("click"),
                error: Some("upstream said no".to_string()),
            }),
        );
        let text = std::fs::read_to_string(&path).expect("read back");
        let _ = std::fs::remove_file(&path);
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).expect("one json object per line"))
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["event"], "login");
        assert_eq!(lines[0]["account"], "alice");
        assert_eq!(lines[0]["peer"], "10.0.0.7:5000");
        assert_eq!(lines[0]["remember"], true);
        assert_eq!(lines[0]["auth"], "proxy");
        assert!(lines[0].get("forwarded_for").is_none());
        assert!(lines[0]["ts"].as_str().is_some_and(|ts| ts.ends_with('Z')));
        assert_eq!(lines[1]["event"], "command");
        assert_eq!(lines[1]["command"], "FLUSHDB");
        assert_eq!(lines[1]["server"]["name"], "prod");
        assert_eq!(lines[1]["outcome"], "confirmed");
        assert_eq!(lines[1]["error"], "upstream said no");
        assert!(lines[1].get("count").is_none(), "a count of one is not written");
        assert!(lines[1].get("peer").is_none() && lines[1].get("auth").is_none());

        // Off: nothing is written, nothing is opened.
        let off = Audit::off();
        assert!(!off.logs_writes());
        off.record("x", &Origin::default(), Event::Logout);
    }

    #[test]
    fn an_entry_line_carries_settings_and_never_a_secret() {
        let map = settings(&server());
        assert_eq!(map["host"], "10.0.0.5");
        assert!(map.get("password").is_none() && map.get("owner").is_none() && map.get("id").is_none());
        let text = serde_json::to_string(&map).expect("json");
        assert!(!text.contains("hunter2"));
    }

    #[test]
    fn an_edit_is_the_settings_that_changed_and_the_names_of_the_secrets_that_did() {
        let before = server();
        let mut after = server();
        after.port = 6380;
        after.tls = Some(true);
        after.password = Some("new".to_string());
        after.ssh_key = Some("-----BEGIN".to_string());
        let diff = changed(&before, &after);
        assert_eq!(diff.len(), 2, "{diff:?}");
        assert_eq!(
            diff["port"],
            Change {
                from: 6379.into(),
                to: 6380.into()
            }
        );
        assert_eq!(
            diff["tls"],
            Change {
                from: Value::Null,
                to: true.into()
            }
        );
        assert_eq!(secrets_changed(&before, &after), vec!["password", "ssh_key"]);
        assert!(changed(&before, &before).is_empty());
        assert!(secrets_changed(&before, &before).is_empty());
        // Cleared counts; an empty string is a cleared one.
        let mut cleared = server();
        cleared.password = Some(String::new());
        assert_eq!(secrets_changed(&before, &cleared), vec!["password"]);
    }

    #[test]
    fn shared_is_the_absence_of_an_owner() {
        let mut s = server();
        assert!(is_shared(&s));
        s.owner = Some(String::new());
        assert!(is_shared(&s));
        s.owner = Some("alice".to_string());
        assert!(!is_shared(&s));
    }

    #[test]
    fn the_origin_keeps_the_peer_and_the_header_apart() {
        let peer: SocketAddr = "10.0.0.7:5000".parse().expect("addr");
        let mut headers = HeaderMap::new();
        assert_eq!(
            Origin::new(peer, &headers),
            Origin {
                peer: Some("10.0.0.7:5000".to_string()),
                peer_ip: Some(peer.ip()),
                ..Default::default()
            }
        );
        headers.insert("x-forwarded-for", " 203.0.113.9, 10.0.0.1 ".parse().expect("value"));
        assert_eq!(
            Origin::new(peer, &headers).forwarded_for.as_deref(),
            Some("203.0.113.9, 10.0.0.1")
        );
    }
}
