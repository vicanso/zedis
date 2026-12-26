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

//! Core state enums, snapshots, type aliases, and link/write-gate decision
//! helpers for [`super::ZedisServerState`].

use super::value::KeyType;
use crate::connection::AccessMode;
use crate::error::ConnectionErrorKind;
use ahash::RandomState;
use gpui::SharedString;
use imbl::{GenericHashMap, OrdMap, shared_ptr::DefaultSharedPtr};

// Constants for state management
pub(super) const MAX_ERROR_MESSAGES: usize = 10; // Maximum error messages to keep in memory

/// How many times in a row the heartbeat runs a failed load again before it
/// is left for the user's Reconnect.
pub(super) const MAX_LOAD_RETRIES: u8 = 3;

/// Error message with categorization and timestamp
#[derive(Debug, Clone)]
pub struct ErrorMessage {
    /// Category of error (e.g., task name like "ping", "scan_keys")
    pub category: SharedString,

    /// User-friendly error message
    pub message: SharedString,

    /// Optional raw/technical detail preserved for inspection and copy
    pub detail: SharedString,
}

/// Redis server connection status
#[derive(Clone, PartialEq, Default, Debug)]
pub enum RedisServerStatus {
    /// Server is idle and ready for operations
    #[default]
    Idle,

    /// Server is loading initial data (connecting, fetching metadata)
    Loading,

    /// The last connection / metadata load failed (e.g. network down).
    /// Tracked separately from `Idle` so a later re-select of the *same*
    /// server retries the load instead of being swallowed by the
    /// same-server guard in [`super::ZedisServerState::select`].
    Failed,
}

/// A frozen `(section, field, value)` capture of the Server Info panel's
/// parsed `INFO` rows, kept for before/after comparison. Stored on the
/// server state so it survives the panel being dropped on navigation;
/// scoped to the connection session (cleared by `ZedisServerState::reset`).
#[derive(Debug, Clone, Default)]
pub struct InfoSnapshot {
    /// `(section, field, value)` rows exactly as the panel displayed them
    /// (section carries the node address on clusters).
    pub rows: Vec<(SharedString, SharedString, SharedString)>,
    /// Wall-clock `HH:MM:SS` the capture was taken, for the banner.
    pub taken_at: SharedString,
}

/// Health of the live connection, derived purely from the status-bar
/// heartbeat's `PING` outcome (see `note_ping_result`). Distinct from
/// [`RedisServerStatus`], which only tracks the *initial* connect/load and
/// drives retry-on-reselect; this reflects the *ongoing* link so the UI can
/// show an online / reconnecting / offline dot.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum ConnectionHealth {
    /// No heartbeat result yet (just selected / still doing the first load).
    #[default]
    Unknown,
    /// Last heartbeat PING succeeded.
    Connected,
    /// Recent PING(s) failed but still inside the retry window.
    Reconnecting,
    /// PING has failed past the threshold — treat the link as down.
    Offline,
}

/// The loaded key set: every key the scans brought in, with its type, in
/// key order.
///
/// A persistent B-tree rather than a hash map, for the key tree. It rebuilds
/// about every 100ms while a scan runs, and each rebuild used to copy every
/// loaded key out of this map on the UI thread — 11ms at a million keys —
/// because the build runs on another thread and the map belongs to an
/// entity; the build then sorted the copy, another 76ms of a worker. A clone
/// of this map is a pointer copy, a write while a build still holds one
/// copies only the path it touches (a 1,000-key page: 0.16ms), and it
/// iterates in order, so the build sorts nothing. `Arc<AHashMap>` would not
/// do: a scan page landing while a build holds the snapshot would copy the
/// whole map right there, on the UI thread.
pub type LoadedKeys = OrdMap<SharedString, KeyType>;

/// Persistent HAMT of per-key TTLs (`-1` = persistent, `-2` = missing), paired
/// with [`LoadedKeys`]. Cloning a snapshot for a background tree build is an
/// `O(1)` root-pointer copy, and a `SCAN` page landing while a build is still
/// running path-copies only the touched HAMT nodes (`O(B log_32 N)`) instead of
/// `Arc::make_mut`-cloning a 1M-entry `AHashMap` on the UI thread.
pub type LoadedKeyTtls = GenericHashMap<SharedString, i64, RandomState, DefaultSharedPtr>;

/// Why a workspace has nothing to show: the link, not an empty database.
/// The editor draws this in place of its "no key selected" screen, whose
/// "New key" buttons promise what an unreachable server cannot do.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum LinkProblem {
    /// The user took the connection offline.
    Disconnected,
    /// It could not be reached, or it stopped answering.
    Failed {
        kind: ConnectionErrorKind,
        /// The error as the driver or the server worded it; empty when a
        /// beat failed without one being kept.
        detail: SharedString,
        /// Another attempt is running now.
        retrying: bool,
    },
}

/// The decision behind [`super::ZedisServerState::link_problem`], on plain values.
pub(super) fn link_problem_for(
    status: &RedisServerStatus,
    health: ConnectionHealth,
    manual: bool,
    failure: Option<&(ConnectionErrorKind, SharedString)>,
) -> Option<LinkProblem> {
    if manual {
        return Some(LinkProblem::Disconnected);
    }
    let retrying = matches!(status, RedisServerStatus::Loading);
    let down = matches!(status, RedisServerStatus::Failed)
        || matches!(health, ConnectionHealth::Offline | ConnectionHealth::Reconnecting)
        // A retry of a connect that failed: still down until it lands.
        || (retrying && failure.is_some());
    if !down {
        return None;
    }
    let (kind, detail) = failure.cloned().unwrap_or_default();
    Some(LinkProblem::Failed { kind, detail, retrying })
}

/// What a write the user types — a terminal line — meets on a connection.
/// The editors ask [`super::ZedisServerState::can`] per button; a typed command has
/// no button to grey out, so it asks this before it is sent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WriteGate {
    /// Writes go through.
    Open,
    /// Refused: read-only for the session or by the entry, a read-only ACL
    /// user, a read-only account.
    ReadOnly,
    /// A write-locked entry outside its window (ADR 14): the lock's question
    /// first, as the status bar's lock button asks it.
    Locked,
}

/// `SafeMode` is two things under one name: the window of a write-locked
/// entry, which the user opens, and plain read-only, which is refused.
pub(super) fn write_gate_for(mode: AccessMode, write_locked: bool) -> WriteGate {
    match mode {
        AccessMode::ReadWrite => WriteGate::Open,
        AccessMode::StrictReadOnly => WriteGate::ReadOnly,
        AccessMode::SafeMode if write_locked => WriteGate::Locked,
        AccessMode::SafeMode => WriteGate::ReadOnly,
    }
}

/// Whether a load that failed this way is worth running again by itself once
/// the server answers: the link was down, slow or tunnelled through something
/// that was, or the server was not ready — loading, busy, without its master.
/// A wrong password, a missing permission or a TLS mismatch is the same on the
/// next attempt.
pub(super) fn heals_with_the_link(kind: ConnectionErrorKind) -> bool {
    use ConnectionErrorKind as K;
    matches!(
        kind,
        K::Network | K::Timeout | K::Tunnel | K::Loading | K::Busy | K::ClusterDown | K::MasterDown
    )
}
