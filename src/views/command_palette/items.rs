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

//! Candidate item types, scope sigils, and bounded loaded-key scoring for [`super::ZedisCommandPalette`].

use crate::helpers::{fuzzy_score_prepared, prepare_fuzzy_query};
use crate::states::{LoadedKeys, MetricsTab, Route, ServerToolsAction};
use gpui::SharedString;
use std::cmp::Ordering;
use std::collections::BinaryHeap;

/// Cap on loaded-key matches shown in the palette. Keeps a non-empty query
/// on a large keyspace from turning tens of thousands of loaded keys into
/// palette rows (and from scoring/sorting an unbounded list per keystroke).
pub(super) const KEY_RESULT_CAP: usize = 50;

/// Leading sigils that switch the palette's scope (VS Code style): `>` lists
/// navigation commands/pages, `*` lists the active server's favorites. With
/// neither, the palette searches servers + the active connection's loaded keys.
pub(super) const CMD_SIGIL: char = '>';
pub(super) const FAV_SIGIL: char = '*';

/// Orders candidate keys in `BinaryHeap` so the *worst* entry sits at the
/// root (lowest fuzzy score first, or lexicographically largest key on a tie),
/// letting a bounded heap of `KEY_RESULT_CAP` replace the 50th-best candidate
/// in O(log K) without allocating a full match vector across 100k+ keys.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ScoredKey<'a> {
    score: i32,
    key: &'a SharedString,
    type_hint: &'static str,
}

impl Ord for ScoredKey<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        other.score.cmp(&self.score).then_with(|| self.key.cmp(other.key))
    }
}

impl PartialOrd for ScoredKey<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub(super) fn top_matching_keys<'a>(keys: &'a LoadedKeys, query: &str) -> Vec<(i32, &'a SharedString, &'static str)> {
    let prepared = prepare_fuzzy_query(query);
    let mut heap: BinaryHeap<ScoredKey<'a>> = BinaryHeap::with_capacity(KEY_RESULT_CAP);
    for (key, key_type) in keys.iter() {
        let Some(score) = fuzzy_score_prepared(&prepared, key) else {
            continue;
        };
        let cand = ScoredKey {
            score,
            key,
            type_hint: key_type.as_str(),
        };
        if heap.len() < KEY_RESULT_CAP {
            heap.push(cand);
        } else if let Some(mut worst) = heap.peek_mut()
            && (cand.score > worst.score || (cand.score == worst.score && cand.key < worst.key))
        {
            *worst = cand;
        }
    }
    let mut out = heap.into_vec();
    out.sort_unstable_by(|a, b| b.score.cmp(&a.score).then_with(|| a.key.cmp(b.key)));
    out.into_iter().map(|s| (s.score, s.key, s.type_hint)).collect()
}

/// Which slice of candidates the palette shows, selected by a leading sigil.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Scope {
    /// No sigil: configured servers + (when typing) loaded keys and commands.
    General,
    /// `>`: navigation commands / pages + the shortcuts reference.
    Commands,
    /// `*`: the active server's favorited keys.
    Favorites,
}

/// Section headings used when `⌘K` opens with an empty query.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum PaletteSection {
    RecentKeys,
    QuickActions,
    Servers,
}

impl PaletteSection {
    pub(super) fn i18n_key(self) -> &'static str {
        match self {
            Self::RecentKeys => "section_recent_keys",
            Self::QuickActions => "section_quick_actions",
            Self::Servers => "section_servers",
        }
    }
}

/// What activating a palette row does.
#[derive(Clone)]
pub(super) enum PaletteCommand {
    /// Connect to / switch to a configured server (by id).
    Server(String),
    /// Open a fresh empty workspace tab.
    NewTab,
    /// Navigate to a route.
    Route(Route),
    /// Jump to a sub-tab inside [`crate::states::ServerView::Metrics`].
    MetricsTab(MetricsTab),
    /// Jump to a loaded key on the active server (select it + open the
    /// editor). Only built for a non-empty query or recent-key defaults.
    Key(SharedString),
    /// Switch the active server connection to database `usize`.
    SwitchDatabase(usize),
    /// Open the manual database index prompt ("Switch database…").
    OpenSwitchDatabaseDialog,
    /// Open the keyboard-shortcuts reference overlay (⌘/). Handed off
    /// to the global `ShortcutsAction` handler so the palette stays
    /// decoupled from the overlay entity.
    ShowShortcuts,
    /// Open the Settings window. Handed to the global `SettingsAction`
    /// handler like the shortcuts reference: Settings is a window of its
    /// own, and `Route::Settings` draws the connections page — going
    /// there is what "Open Settings" used to do instead.
    OpenSettings,
    /// Toggle the bottom Redis terminal pane (navigates to Editor when needed).
    ToggleTerminal,
    /// Collapse or expand the left workspace sidebar.
    ToggleSidebar,
    /// Open the modal New Connection dialog over the current view.
    NewConnection,
    /// Open the modal Edit Connection dialog for the active server.
    EditConnection,
    /// Lock writes, confirm temporary unlock, or toggle session read-only mode.
    WriteAccess(WriteAccessCommand),
    /// Open the Multi-Database Search dialog (⌘⇧F).
    MultiSearch,
    /// Open the Protobuf schemas window/dialog.
    OpenProtos,
    /// Open the Custom decoders window (desktop only).
    OpenScripts,
    /// A Tools-menu entry that opens a dialog or a window rather than a
    /// page — the recycle bin, import, export, compare, the capability
    /// matrix. Handed to the root's `ServerToolsAction` handler, the same
    /// one the status bar's menu dispatches to (#221).
    Tool(ServerToolsAction),
    /// The title-bar menu's application items — About, the update check,
    /// the logs folder, the diagnostics bundle — handed to the handlers the
    /// menu dispatches to. The desktop's alone: a page has no second window
    /// to open and no installed program to update, so the browser build has
    /// neither the variant nor the rows (#240).
    #[cfg(not(target_family = "wasm"))]
    AppChore(AppChore),
}

/// Write-access action available for the active connection.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum WriteAccessCommand {
    LockWrites,
    UnlockWrites,
    EnableReadOnly,
    DisableReadOnly,
}

/// The application items of the title-bar menu, as the palette lists them.
#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum AppChore {
    About,
    CheckUpdates,
    OpenLogs,
    ExportDiagnostics,
}

pub(super) struct PaletteItem {
    pub(super) label: SharedString,
    /// Secondary muted text (host:port for servers, empty for commands).
    pub(super) hint: SharedString,
    /// Optional hotkey id from `HOT_KEYS` drawn as a trailing keycap hint.
    pub(super) shortcut: Option<&'static str>,
    /// String the fuzzy query is scored against.
    pub(super) search: String,
    /// Score already computed against the *current* query during
    /// `build_items` (key rows are scored there to cap them) — `ranked`
    /// reuses it instead of scoring the same string a second time.
    pub(super) prescore: Option<i32>,
    pub(super) section: Option<PaletteSection>,
    pub(super) command: PaletteCommand,
}
