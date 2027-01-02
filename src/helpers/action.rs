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

use crate::helpers::keybinding_overrides;
use crate::states::SettingsAction;
use gpui::Action;
use gpui::App;
use gpui::KeyBinding;
use gpui::SharedString;
// `input::Copy` and not an import of it: the name would shadow the trait.
#[cfg(target_family = "wasm")]
use gpui_kit::component::input;
#[cfg(any(target_os = "macos", target_family = "wasm"))]
use gpui_kit::component::input::Replace;
use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::HashMap;
#[cfg(target_family = "wasm")]
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum MemuAction {
    Quit,
    About,
    /// Close the window via `cmd-w`, mirroring the red close button. On macOS
    /// that hides the app (see `on_window_should_close` in `main.rs`).
    Close,
    /// Reveal the logs directory (`<config_dir>/logs/`) in the OS file manager,
    /// so users can grab logs for bug reports.
    OpenLogs,
    /// File → New Connection…: the connections page with a blank form.
    NewConnection,
    /// The Mac app menu's Hide / Hide Others / Show All.
    Hide,
    HideOthers,
    ShowAll,
    /// End the bridge login and return to its sign-in form — what the web
    /// version's menu offers in the place of Quit, which a tab cannot do.
    SignOut,
    /// The bridge's account page — password, MCP tokens and, for an
    /// administrator, the accounts and invitations (ADR 17) — in a tab of
    /// its own. The web version's alone, beside Sign Out.
    Account,
}

/// Navigation. `Back` (bound to `escape`) mirrors the "back to editor"
/// button on the tool pages (Metrics, Memory, ACL, Search, ...). It is
/// bound globally, but gpui's deepest-context-wins keybinding
/// resolution means a focused input / open dialog / command palette
/// (each of which consumes `escape` in its own context) is handled
/// first — so `Back` only fires on the bare tool page. The handler
/// (in `main.rs`) is a no-op on Home / Editor / Settings, which have no
/// back affordance.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum NavAction {
    Back,
}

/// What the sidebar's menu on a connection does (#204). Handled on the
/// window root: it is on every focus path, so the menu's action reaches it
/// wherever the focus was, and it holds the workspace tabs a disconnect
/// goes to.
#[derive(Clone, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum SidebarServerAction {
    Open(SharedString),
    OpenInNewTab(SharedString),
    Edit(SharedString),
    Clone(SharedString),
    /// The staged connection diagnosis — run here on the desktop, by the
    /// bridge for a page.
    Diagnose(SharedString),
    /// Export the single server configuration JSON dialog.
    Export(SharedString),
    /// Into `group`; empty for no group.
    MoveToGroup {
        id: SharedString,
        group: SharedString,
    },
    /// Into a group named in a dialog that opens for it (#219).
    MoveToNewGroup(SharedString),
    /// Every workspace tab on the connection.
    Disconnect(SharedString),
    Reconnect(SharedString),
    Delete(SharedString),
}

/// Workspace tab actions: `New` opens an empty Home tab (⌘⇧T / Ctrl+Shift+T,
/// desktop File menu, ⌘K palette); `Select` jumps to a tab by 0-based index
/// (⌘1–⌘8 / Ctrl+1–8).
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum WorkspaceTabAction {
    New,
    Select(usize),
}

/// Command palette (⌘K). `Toggle` opens it (or closes if already open).
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum PaletteAction {
    Toggle,
}

/// Toggle the navigation sidebar between expanded and icon-only rail (`⌘B` / `Ctrl+B`).
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub struct ToggleSidebar;

/// Multi-database search palette (⌘⇧F): search a key across a selected
/// set of connections. Global, focus-independent — mirrors `PaletteAction`.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum MultiSearchAction {
    Toggle,
}

/// Recent-keys palette (⌘P). Opens a Quick-Open style picker for the
/// current connection's MRU keys. Handled by a global, focus-independent
/// handler in `main.rs` (same model as [`PaletteAction`]).
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum RecentKeysAction {
    Toggle,
}

/// Keyboard-shortcuts reference overlay (⌘/). `Toggle` opens it (or
/// closes if already open). Like `PaletteAction` it is handled by a
/// global, focus-independent handler in `main.rs` so the hotkey works
/// regardless of what is focused.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum ShortcutsAction {
    Toggle,
}

/// Export the diagnostics bundle (logs + redacted config + connection
/// state) as one zip in Downloads — the title-bar menu entry next to
/// "Open Logs Folder". Handled on the `Zedis` root, which knows the active
/// tab's connection.
/// The terminal output pane's commands beyond the editor's own Copy /
/// Select All: offered by its right-click menu and handled on the
/// `ZedisTerminal` root, where the menu's dispatch (from the focused pane)
/// bubbles up.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum TerminalAction {
    /// Copy the whole output, not just the selection.
    CopyAll,
    Save,
    Clear,
    /// Dismiss terminal overlays/suggestions first, or close the terminal pane when unconsumed.
    Escape,
}

/// UI zoom (⌘+ / ⌘- / ⌘0): steps the UI font size Settings also drives, so
/// the two never disagree.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum ZoomAction {
    In,
    Out,
    Reset,
}

/// The macOS Window menu's commands, handled on the `Zedis` root with the
/// window in hand.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum WindowAction {
    Minimize,
    Zoom,
    ToggleFullscreen,
}

#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum DiagnosticsAction {
    Export,
}

/// In-app update check. `Check` queries GitHub for a newer release; handled by
/// a global, focus-independent handler in `main.rs`, dispatched from the app
/// menu "Check for Updates". No keybinding — menu-only.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum UpdateAction {
    /// Run an update check now (app menu "Check for Updates").
    Check,
    /// Title-bar chip click: check again, then open the chip's popover with
    /// the release notes (or just open it while a download is running).
    OpenPrompt,
    /// The popover's "Update and restart": download, install, restart.
    Install,
    /// The popover's "Skip this version": never offer this version again
    /// unasked.
    Skip,
}

/// JSONPath query bar. `AcceptCompletion` is bound to `tab` in the
/// `JsonPathBar` key context: it accepts the highlighted completion
/// when the menu is open, otherwise it propagates so `tab` keeps its
/// normal focus-movement behaviour. Needed because gpui-component
/// binds `tab` → focus-next as an *action* at the Root, which is
/// dispatched before any key-down listener.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum JsonPathAction {
    AcceptCompletion,
}

#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum EditorAction {
    Create,
    Save,
    Reload,
    UpdateTtl,
    Cmd,
    Search,
    /// Re-scan the key tree with the current keyword/query mode
    /// (manual on-demand refresh; `cmd-r`).
    ReloadKeyTree,
    AutoRefresh(u32),
    /// Restore the value at the given history index (0 = most recent)
    /// into the bytes editor. The user still has to Save to push to Redis.
    LoadHistory(u32),
    /// Open the side-by-side diff view with the given history index
    /// (0 = most recent) on the left and the current editor value on
    /// the right. Both panes are read-only — user closes diff before
    /// editing again.
    DiffHistory(u32),
    /// Export the current string value's raw bytes to a file.
    ExportValue,
    /// Overwrite the current string value with a chosen file's bytes.
    ImportValue,
    /// Switch the current string into the bitmap grid view.
    ViewBitmap,
    /// Delete the selected key (routes through the confirm dialog).
    Delete,
    /// Delete the selected key without a confirmation prompt on non-PROD
    /// servers (`delete_key = "...!"` in `keybindings.toml`).
    DeleteWithoutConfirm,
    /// Open the rename dialog for the selected key.
    Rename,
    /// Open the cross-server "copy to…" dialog for the selected key.
    CopyTo,
    /// Copy a `zedis://open?...` deep link for the selected key to the clipboard.
    CopyKeyLink,
    /// Open the cross-server "diff with…" dialog for the selected key.
    DiffWithServer,
    /// Open the same-DB `LCS` dialog comparing two String keys.
    StringLcs,
    /// Open the TTL editor expecting a duration (`EXPIRE`) — what the TTL
    /// button itself does, listed so the dropdown can name both modes.
    EditTtlDuration,
    /// Open the TTL editor expecting an absolute instant (`EXPIREAT`).
    EditTtlAbsolute,
    /// Drop the selected key's expiry (`PERSIST`).
    PersistTtl,
    /// Open the value editor's search panel in replace mode.
    FindReplace,
    /// Open the session change log for the selected collection key.
    ChangeLog,
    /// Open the live Key Timeline / Watch dialog for the selected key.
    WatchTimeline,
    /// Re-indent the JSON in the value editor.
    FormatJson,
    /// Put the JSON in the value editor on one line.
    MinifyJson,
}

/// The type-native key operations the editors offer beyond add / edit /
/// delete. Each opens the shared form in `views::key_op_dialog`, which
/// knows the fields each one needs; the dialog builds the
/// `connection::KeyOp` and the server state runs it.
///
/// Dispatched by `ZedisKvTable` for the collection types and by the editor
/// key bar for String, because those are the two places whose menu already
/// knows which key is selected.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum KeyOpAction {
    /// `LTRIM` — keep a window, drop the rest.
    ListTrim,
    /// `LPOP` — take from the head.
    ListPopHead,
    /// `RPOP` — take from the tail.
    ListPopTail,
    /// `ZINCRBY` — move one member's score.
    ZsetIncrBy,
    /// `ZPOPMIN` — take the lowest scores.
    ZsetPopMin,
    /// `ZPOPMAX` — take the highest scores.
    ZsetPopMax,
    /// `HINCRBY` — move one field's counter.
    HashIncrBy,
    /// `INCRBY` / `INCRBYFLOAT` — move a string counter.
    StringIncrBy,
    /// `APPEND` — add to the end of a string.
    StringAppend,
    /// `GETEX` — change the expiry while reading the value.
    StringGetEx,
    /// `JSON.SET` — write a value at a path.
    JsonSet,
    /// `JSON.DEL` — remove the value at a path.
    JsonDel,
    /// `JSON.NUMINCRBY` — add to a number at a path.
    JsonNumIncrBy,
    /// `JSON.TOGGLE` — flip a boolean at a path.
    JsonToggle,
    /// `JSON.ARRAPPEND` — push a value onto an array at a path.
    JsonArrAppend,
    /// `JSON.STRAPPEND` — extend a string at a path.
    JsonStrAppend,
    /// `JSON.CLEAR` — empty a container or zero a number at a path.
    JsonClear,
}

/// Actions scoped to the side-by-side value diff view.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum ValueDiffAction {
    /// Close the diff and return to the editor (mirrors the Close button).
    Close,
    /// Scroll to the next change (F7, as in a code editor's diff view).
    NextChange,
    /// Scroll to the previous change (Shift+F7).
    PreviousChange,
}

/// Actions scoped to the config editor while a parameter is being edited.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum ConfigEditAction {
    /// Cancel the in-progress edit (mirrors the Cancel button / Esc).
    Cancel,
}

/// Cancel editing inside `ZedisProtoEditor` / `ZedisScriptEditor` (`ViewMode::Edit -> ViewMode::Table`).
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum SubEditorEditAction {
    Cancel,
}

/// Close a secondary window (`Settings`, `About`, `Protos`, `Scripts`) when no inner consumer took Esc.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum SecondaryWindowAction {
    Close,
}

/// Navigation and selection actions scoped to the key tree (`KeyTree` context).
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum KeyTreeNavAction {
    /// Move tree selection to the previous row.
    Up,
    /// Move tree selection to the next row.
    Down,
    /// Open the selected key, toggle the selected folder, or load more rows.
    Confirm,
    /// Toggle the multi-select pick on the selected leaf key.
    TogglePick,
    /// Delete the active picks, selected folder, or open key when writable.
    Delete,
    /// Clear active multi-selection or restore focus to the key tree list.
    Escape,
}

/// Navigation and entry-panel actions scoped to collection tables (`KvTable` context).
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum KvTableAction {
    /// Select the previous table row.
    Up,
    /// Select the next table row.
    Down,
    /// Open the selected row in the entry panel.
    OpenRow,
    /// Toggle the batch-selection checkbox on the selected row.
    ToggleSelectRow,
    /// Close the entry panel and restore table focus without shifting scroll.
    Escape,
}

/// Save and exit-edit/search actions scoped to the string/bytes value editor (`ValueEditor` context).
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum ValueEditorAction {
    /// Save the active value when writable and modified.
    Save,
    /// Exit active search/JSONPath/edit bars and restore focus cleanly.
    Escape,
}

/// Slow-log panel export actions, dispatched by the toolbar "Export"
/// dropdown and handled by the panel's own `.on_action` (same pattern
/// as `EditorAction`). They export the currently-filtered rows.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum SlowlogAction {
    /// Export the filtered slow-log rows to a CSV file.
    ExportCsv,
    /// Export the filtered slow-log rows to a JSON file.
    ExportJson,
    /// Toggle one command in the command filter, by its index into the panel's
    /// `available_commands`. An index rather than the name keeps the action
    /// `Copy`, which the derive requires.
    ToggleCommand(u32),
    /// Drop every command from the filter — back to "all commands".
    ClearCommands,
}

/// Live Monitor panel export actions, dispatched by the toolbar "Export"
/// dropdown and handled by the panel's own `.on_action` (same pattern
/// as [`SlowlogAction`]). They export the currently-visible rows.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum MonitorAction {
    /// Export the visible monitor rows to a CSV file.
    ExportCsv,
    /// Export the visible monitor rows to a JSON file.
    ExportJson,
    /// Export the aggregate sample summary to a CSV file.
    ExportSummaryCsv,
    /// Export the aggregate sample summary to a JSON file.
    ExportSummaryJson,
    /// Run MONITOR for this many seconds and count what it saw.
    Sample(u64),
    /// Run MONITOR until this many commands are captured (or 60s timeout) and count what it saw.
    SampleCount(u64),
}

/// Memory-analysis panel export actions, dispatched by the toolbar
/// "Export" dropdown and handled by the panel's own `.on_action`.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum MemoryAnalysisAction {
    /// Export the prefix-group table to a CSV file.
    ExportPrefixesCsv,
    /// Export the single-key Top-N table to a CSV file.
    ExportKeysCsv,
    /// Export the inferred Data Dictionary to a Markdown file.
    ExportDataDictionaryMd,
    /// Export the inferred Data Dictionary to a JSON file.
    ExportDataDictionaryJson,
}

/// The value-search panel's type choice, dispatched by its type dropdown
/// and handled by the panel's own `.on_action`.
#[derive(Clone, Copy, PartialEq, Debug, Deserialize, JsonSchema, Action)]
pub enum ValueSearchTypeFilter {
    All,
    String,
    Hash,
    List,
    Set,
    Zset,
}

/// Whether the command key here is ⌘ (and the other modifiers are drawn as
/// ⌃ ⌥ ⇧) rather than Ctrl.
///
/// A compile-time fact on the desktop. Not in a browser: one wasm module runs
/// on a Mac and on a Windows laptop alike, and `cfg!(target_os = "macos")` is
/// false in both, which is why the page used to say Ctrl+K to someone whose
/// hands say ⌘K. There the page tells the entry which keyboard it is on
/// ([`set_web_command_key`]).
#[cfg(not(target_family = "wasm"))]
pub fn uses_command_key() -> bool {
    cfg!(target_os = "macos")
}
#[cfg(target_family = "wasm")]
pub fn uses_command_key() -> bool {
    WEB_COMMAND_KEY.load(Ordering::Relaxed)
}

#[cfg(target_family = "wasm")]
static WEB_COMMAND_KEY: AtomicBool = AtomicBool::new(false);

/// The browser is on an Apple keyboard. Set by the web entry before
/// `launch`, from the page's `navigator`. It decides how shortcuts are drawn
/// — both spellings of ours are bound either way ([`web_twin`]) — and whether
/// a text input also answers the Mac set of its own ([`apple_input_keys`]).
#[cfg(target_family = "wasm")]
pub fn set_web_command_key(apple_keyboard: bool) {
    WEB_COMMAND_KEY.store(apple_keyboard, Ordering::Relaxed);
}

pub fn humanize_keystroke(keystroke: &str) -> String {
    // A range in the ⌘/ overlay (`secondary-1 … secondary-8`) is two
    // keystrokes. Treating it as one splits on the last `-` and prints
    // "Ctrl+1 … CMD+8" on Linux.
    if let Some((start, end)) = keystroke.split_once(" … ")
        && !start.is_empty()
        && !end.is_empty()
    {
        return format!("{} … {}", humanize_keystroke(start), humanize_keystroke(end));
    }

    let mac = uses_command_key();
    // A space between the symbols on a Mac keyboard: the bundled mono face
    // draws ⌘ ⇧ ⌥ ⌃ across a whole cell, so "⌘F" in a key chip read as one
    // glyph. A plain space, not a thin one — neither JetBrains Mono nor the
    // browser build's two fonts carry U+2009.
    let separator = if mac { " " } else { "+" };
    let mut display_text = String::new();

    for (i, part) in keystroke_parts(keystroke).into_iter().enumerate() {
        if i > 0 {
            display_text.push_str(separator);
        }

        // Names folded: a keybindings.toml entry may spell them `Cmd-8`.
        let lower = part.to_ascii_lowercase();
        let symbol = match (lower.as_str(), mac) {
            // `secondary` and `cmd` both render as the platform command key:
            // ⌘ on macOS, Ctrl elsewhere. Bindings use `secondary` (so they map
            // to Ctrl on Linux/Windows); display strings may use either.
            ("cmd" | "secondary", true) => "⌘",
            ("cmd" | "secondary", false) => "Ctrl",
            ("ctrl", true) => "⌃",
            ("ctrl", false) => "Ctrl",
            ("alt", true) => "⌥",
            ("alt", false) => "Alt",
            ("shift", true) => "⇧",
            ("shift", false) => "Shift",
            ("enter", _) => "Enter",
            ("space", _) => "Space",
            ("escape", _) => "Esc",
            ("backspace", true) => "⌫",
            ("backspace", false) => "Backspace",
            (c, _) => {
                display_text.push_str(&c.to_uppercase());
                continue;
            }
        };
        display_text.push_str(symbol);
    }

    display_text
}

/// A keystroke's modifiers and key. The key may itself be `-` (zoom out is
/// `secondary--`), which a plain split on `-` turned into two empty parts —
/// the label read `Ctrl++`.
fn keystroke_parts(keystroke: &str) -> Vec<&str> {
    let (modifiers, key) = if keystroke == "-" {
        ("", "-")
    } else if let Some(modifiers) = keystroke.strip_suffix("--") {
        (modifiers, "-")
    } else {
        keystroke.rsplit_once('-').unwrap_or(("", keystroke))
    };
    modifiers
        .split('-')
        .filter(|part| !part.is_empty())
        .chain(std::iter::once(key))
        .collect()
}

/// The ⌘ spelling of a `secondary-…` keystroke, for the browser only.
///
/// `KeyBinding::load` resolves `secondary` from the host OS, and the browser
/// backend reports the visitor's, so a Mac page gets ⌘ and every other page
/// gets Ctrl. The twin is still bound beside that, and bound first: a menu
/// draws the last keystroke of an action, and on a keyboard without a
/// command key the twin is the Windows / Super key, which the OS keeps. With
/// the `secondary` spelling last, the menu names the key that works there.
///
/// What no spelling can fix: a page never sees the combinations the browser
/// reserves for its own windows and tabs — ⌘N ⌘T ⌘W ⌘Q on a Mac, the Ctrl
/// forms on Windows and Linux. Those shortcuts work in the desktop app only.
fn web_twin(keystroke: &str) -> Option<String> {
    cfg!(target_family = "wasm")
        .then(|| command_key_spelling(keystroke))
        .flatten()
}

/// Whether the ⌘/ reference may list this shortcut. On the desktop, always.
#[cfg(not(target_family = "wasm"))]
const fn listed_in_reference(_hot_key: &HotKey) -> bool {
    true
}
/// In the browser, not the ones that cannot work there: a chord the browser
/// keeps for itself — listing ⌘N as "New key" teaches people to open a
/// browser window.
#[cfg(target_family = "wasm")]
fn listed_in_reference(hot_key: &HotKey) -> bool {
    !browser_keeps(hot_key.effective())
}

/// A chord a page never receives: ⌘N ⌘T ⌘W ⌘Q on a Mac, the Ctrl forms
/// elsewhere — new window, new tab, close tab, quit. Only the bare chord:
/// with Shift or Alt it is the page's again.
#[cfg(any(test, target_family = "wasm"))]
fn browser_keeps(keystroke: &str) -> bool {
    ["secondary-", "cmd-", "ctrl-"]
        .iter()
        .filter_map(|modifier| keystroke.strip_prefix(modifier))
        .any(|key| matches!(key, "n" | "t" | "w" | "q"))
}

/// `secondary-shift-k` → `cmd-shift-k`; `None` for a keystroke that has no
/// `secondary` in it and so needs no twin.
fn command_key_spelling(keystroke: &str) -> Option<String> {
    let mut twinned = false;
    let twin: Vec<&str> = keystroke
        .split('-')
        .map(|part| {
            if part == "secondary" {
                twinned = true;
                "cmd"
            } else {
                part
            }
        })
        .collect();
    twinned.then(|| twin.join("-"))
}

/// Splits a trailing `!` skip-prompt flag from a configured keystroke.
///
/// A literal `!` key (`"!"` or `"shift-!"`) is kept as the keystroke itself
/// rather than treated as the suffix.
pub fn strip_skip_prompt_suffix(raw: &str) -> (&str, bool) {
    if raw == "!" || raw.ends_with("-!") {
        return (raw, false);
    }
    match raw.strip_suffix('!') {
        Some(base) if !base.trim().is_empty() => (base.trim_end(), true),
        _ => (raw, false),
    }
}

/// One user-configurable shortcut. `id` is the key in `keybindings.toml`
/// (`helpers/keybindings.rs`); `reference` places it in the ⌘/ overlay as
/// `(group title key, description key)`, both under the `shortcuts.` i18n
/// section — `None` keeps a binding out of the overlay.
pub struct HotKey {
    pub id: &'static str,
    pub default: &'static str,
    pub reference: Option<(&'static str, &'static str)>,
    bind: fn(&str, &App) -> KeyBinding,
    bind_skip_prompt: Option<fn(&str, &App) -> KeyBinding>,
}

/// Bind one keystroke, resolving `secondary` for this machine.
///
/// `KeyBinding::new` takes a `'static` string of explicit modifiers and does
/// not resolve `secondary`. A user override and the browser's `cmd-` twin
/// are neither, so every row of [`HOT_KEYS`] goes through [`KeyBinding::load`].
fn bind_keystroke(keystroke: &str, action: impl Action, context: Option<&str>, cx: &App) -> KeyBinding {
    let context_predicate = context.map(|source| {
        gpui::KeyBindingContextPredicate::parse(source)
            .unwrap_or_else(|error| panic!("keybinding context `{source}`: {error}"))
            .into()
    });
    KeyBinding::load(keystroke, Box::new(action), context_predicate, false, None, cx)
        .unwrap_or_else(|error| panic!("keystroke `{keystroke}`: {error}"))
}

impl HotKey {
    /// Whether appending `!` to this shortcut in `keybindings.toml` skips a
    /// confirmation prompt.
    pub const fn supports_skip_prompt(&self) -> bool {
        self.bind_skip_prompt.is_some()
    }

    /// The keystroke in effect: the user's override (stripped of any trailing
    /// `!` skip-prompt marker), else the default.
    pub fn effective(&self) -> &str {
        self.effective_in(keybinding_overrides())
    }

    fn effective_in<'a>(&'a self, overrides: &'a HashMap<String, String>) -> &'a str {
        overrides
            .get(self.id)
            .map(|raw| strip_skip_prompt_suffix(raw.as_str()).0)
            .unwrap_or(self.default)
    }

    /// Whether the override for this shortcut opts into skipping confirmation.
    pub fn skips_prompt(&self) -> bool {
        self.skips_prompt_in(keybinding_overrides())
    }

    fn skips_prompt_in(&self, overrides: &HashMap<String, String>) -> bool {
        self.supports_skip_prompt()
            && overrides
                .get(self.id)
                .is_some_and(|raw| strip_skip_prompt_suffix(raw.as_str()).1)
    }
}

const GROUP_GENERAL: &str = "group_general";
const GROUP_EDITOR: &str = "group_editor";
const GROUP_NAVIGATION: &str = "group_navigation";

/// Every user-configurable shortcut, in overlay order. `secondary` = cmd on
/// macOS, ctrl on Linux / Windows, so `secondary-w` is ⌘W / Ctrl+W.
static HOT_KEYS: &[HotKey] = &[
    HotKey {
        id: "command_palette",
        default: "secondary-k",
        reference: Some((GROUP_GENERAL, "command_palette")),
        bind: |keystroke, cx| bind_keystroke(keystroke, PaletteAction::Toggle, None, cx),
        bind_skip_prompt: None,
    },
    // Quick-open recent keys (Zed/VS Code ⌘P style). Global so it works
    // from tool pages and after the picker closes (focus-independent).
    HotKey {
        id: "recent_keys",
        default: "secondary-p",
        reference: Some((GROUP_GENERAL, "recent_keys")),
        bind: |keystroke, cx| bind_keystroke(keystroke, RecentKeysAction::Toggle, None, cx),
        bind_skip_prompt: None,
    },
    // Multi-database search — ⌘⇧F, deliberately adjacent to the
    // key-tree filter's ⌘F ("search here" vs "search everywhere").
    HotKey {
        id: "multi_search",
        default: "secondary-shift-f",
        reference: Some((GROUP_GENERAL, "multi_search")),
        bind: |keystroke, cx| bind_keystroke(keystroke, MultiSearchAction::Toggle, None, cx),
        bind_skip_prompt: None,
    },
    HotKey {
        id: "keyboard_shortcuts",
        default: "secondary-/",
        reference: Some((GROUP_GENERAL, "keyboard_shortcuts")),
        bind: |keystroke, cx| bind_keystroke(keystroke, ShortcutsAction::Toggle, None, cx),
        bind_skip_prompt: None,
    },
    HotKey {
        id: "toggle_sidebar",
        default: "secondary-b",
        reference: Some((GROUP_GENERAL, "toggle_sidebar")),
        bind: |keystroke, cx| bind_keystroke(keystroke, ToggleSidebar, None, cx),
        bind_skip_prompt: None,
    },
    // ⌘, — where every Mac app keeps its settings.
    HotKey {
        id: "settings",
        default: "secondary-,",
        reference: Some((GROUP_GENERAL, "settings")),
        bind: |keystroke, cx| bind_keystroke(keystroke, SettingsAction::Editor, None, cx),
        bind_skip_prompt: None,
    },
    HotKey {
        id: "zoom_in",
        default: "secondary-=",
        reference: Some((GROUP_GENERAL, "zoom_in")),
        bind: |keystroke, cx| bind_keystroke(keystroke, ZoomAction::In, None, cx),
        bind_skip_prompt: None,
    },
    HotKey {
        id: "zoom_out",
        default: "secondary--",
        reference: Some((GROUP_GENERAL, "zoom_out")),
        bind: |keystroke, cx| bind_keystroke(keystroke, ZoomAction::Out, None, cx),
        bind_skip_prompt: None,
    },
    HotKey {
        id: "zoom_reset",
        default: "secondary-0",
        reference: Some((GROUP_GENERAL, "zoom_reset")),
        bind: |keystroke, cx| bind_keystroke(keystroke, ZoomAction::Reset, None, cx),
        bind_skip_prompt: None,
    },
    HotKey {
        id: "quit",
        default: "secondary-q",
        reference: Some((GROUP_GENERAL, "quit")),
        bind: |keystroke, cx| bind_keystroke(keystroke, MemuAction::Quit, None, cx),
        bind_skip_prompt: None,
    },
    HotKey {
        id: "new_key",
        default: "secondary-n",
        reference: Some((GROUP_EDITOR, "new_key")),
        bind: |keystroke, cx| bind_keystroke(keystroke, EditorAction::Create, None, cx),
        bind_skip_prompt: None,
    },
    HotKey {
        id: "save",
        default: "secondary-s",
        reference: Some((GROUP_EDITOR, "save")),
        bind: |keystroke, cx| bind_keystroke(keystroke, EditorAction::Save, None, cx),
        bind_skip_prompt: None,
    },
    // Key-tree refresh is the primary, high-frequency action so it owns
    // plain `cmd-r`; value reload is the rarer one and takes `cmd-shift-r`.
    HotKey {
        id: "reload_keys",
        default: "secondary-r",
        reference: Some((GROUP_EDITOR, "reload_keys")),
        bind: |keystroke, cx| bind_keystroke(keystroke, EditorAction::ReloadKeyTree, None, cx),
        bind_skip_prompt: None,
    },
    HotKey {
        id: "reload_value",
        default: "secondary-shift-r",
        reference: Some((GROUP_EDITOR, "reload_value")),
        bind: |keystroke, cx| bind_keystroke(keystroke, EditorAction::Reload, None, cx),
        bind_skip_prompt: None,
    },
    HotKey {
        id: "update_ttl",
        default: "secondary-t",
        reference: Some((GROUP_EDITOR, "update_ttl")),
        bind: |keystroke, cx| bind_keystroke(keystroke, EditorAction::UpdateTtl, None, cx),
        bind_skip_prompt: None,
    },
    // Delete the selected key (or selected folder in the key tree). A modifier
    // combo by default (not bare Backspace) so it can't fire accidentally while
    // navigating; `!Input` prevents custom bare bindings such as `delete` from
    // hijacking text editing inside any `Input`. Always asks before deleting a
    // folder; `!` skips the prompt only for keys on non-PROD connections.
    HotKey {
        id: "delete_key",
        default: "secondary-backspace",
        reference: Some((GROUP_EDITOR, "delete_key")),
        bind: |keystroke, cx| bind_keystroke(keystroke, EditorAction::Delete, Some("!Input"), cx),
        bind_skip_prompt: Some(|keystroke, cx| {
            bind_keystroke(keystroke, EditorAction::DeleteWithoutConfirm, Some("!Input"), cx)
        }),
    },
    // Rename the selected key. ⌘E is free on macOS text inputs (unlike
    // ⌘C/⌘V/⌘X), so it can be a global binding without stealing edit
    // keys; the rename flow routes through its own dialog with an
    // overwrite confirm, so a stray press is safe.
    HotKey {
        id: "rename_key",
        default: "secondary-e",
        reference: Some((GROUP_EDITOR, "rename_key")),
        bind: |keystroke, cx| bind_keystroke(keystroke, EditorAction::Rename, None, cx),
        bind_skip_prompt: None,
    },
    // Focus the active page's filter box — except while focus is inside
    // any gpui-component `Input`: a context-free binding out-ranks every
    // context-bound one (`binding_enabled` gives it the full stack
    // depth), so without `!Input` this would shadow the code editor's
    // own ⌘F search panel and searching inside a value/script editor
    // would be impossible.
    HotKey {
        id: "search",
        default: "secondary-f",
        reference: Some((GROUP_EDITOR, "search")),
        bind: |keystroke, cx| bind_keystroke(keystroke, EditorAction::Search, Some("!Input"), cx),
        bind_skip_prompt: None,
    },
    HotKey {
        id: "terminal",
        default: "secondary-j",
        reference: Some((GROUP_EDITOR, "terminal")),
        bind: |keystroke, cx| bind_keystroke(keystroke, EditorAction::Cmd, None, cx),
        bind_skip_prompt: None,
    },
    HotKey {
        id: "new_tab",
        default: "secondary-shift-t",
        reference: Some((GROUP_NAVIGATION, "new_tab")),
        bind: |keystroke, cx| bind_keystroke(keystroke, WorkspaceTabAction::New, None, cx),
        bind_skip_prompt: None,
    },
    // Close the window via ⌘W, mirroring the red close button (on macOS
    // that hides the app — `on_window_should_close` in `main.rs`). Not in
    // the overlay: it is the platform's own convention.
    HotKey {
        id: "close_window",
        default: "secondary-w",
        reference: None,
        bind: |keystroke, cx| bind_keystroke(keystroke, MemuAction::Close, None, cx),
        bind_skip_prompt: None,
    },
];

/// The user-configurable shortcuts — the ids `keybindings.toml` accepts.
pub fn hot_key_table() -> &'static [HotKey] {
    HOT_KEYS
}

/// The shortcut hot key `id` is bound to, drawn for this keyboard — the hint
/// in a tooltip, a placeholder, a toast or the welcome card. Read from the
/// table, never written at the call site: the hints used to spell out the
/// defaults and kept saying ⌘K after `keybindings.toml` had moved the
/// palette. `None` where the chord does not work — in the browser, ⌘N
/// ([`listed_in_reference`]) — so a hint never teaches a dead key.
pub fn hot_key_label(id: &str) -> Option<String> {
    hot_key_label_in(id, keybinding_overrides())
}

fn hot_key_label_in(id: &str, overrides: &HashMap<String, String>) -> Option<String> {
    HOT_KEYS
        .iter()
        .find(|hot_key| hot_key.id == id)
        .filter(|hot_key| listed_in_reference(hot_key))
        .map(|hot_key| humanize_keystroke(hot_key.effective_in(overrides)))
}

/// `text (⌘K)`: `text` followed by hot key `id`'s shortcut, or `text` alone
/// where [`hot_key_label`] has none. The id comes first, as in
/// `hot_key_label`, which is where the test that checks them looks.
pub fn with_hot_key(id: &str, text: &str) -> String {
    match hot_key_label(id) {
        Some(label) => format!("{text} ({label})"),
        None => text.to_string(),
    }
}

/// One section of the keyboard-shortcuts reference overlay.
pub struct ShortcutGroup {
    /// i18n key (under the `shortcuts.` section) for the group heading.
    pub title_key: &'static str,
    /// `(effective keystroke, i18n key for the human description)`. The
    /// keystroke is rendered through [`humanize_keystroke`] so it shows
    /// the right per-platform symbols (⌘ vs Ctrl, …).
    pub items: Vec<(String, &'static str)>,
}

/// The user-facing keyboard-shortcut reference shown by the ⌘/ overlay:
/// the configurable table (with the user's overrides applied) grouped by
/// section, plus the fixed navigation keys. The context-scoped internal
/// bindings (`tab` JSONPath completion, the `escape` back/close handlers)
/// stay out — they would only read as "global shortcuts".
pub fn shortcut_reference() -> Vec<ShortcutGroup> {
    let mut groups = vec![
        ShortcutGroup {
            title_key: GROUP_GENERAL,
            items: Vec::new(),
        },
        ShortcutGroup {
            title_key: GROUP_EDITOR,
            items: Vec::new(),
        },
        ShortcutGroup {
            title_key: GROUP_NAVIGATION,
            items: Vec::new(),
        },
    ];
    for hot_key in HOT_KEYS {
        let Some((group, desc_key)) = hot_key.reference else {
            continue;
        };
        if !listed_in_reference(hot_key) {
            continue;
        }
        if let Some(group) = groups.iter_mut().find(|candidate| candidate.title_key == group) {
            group.items.push((hot_key.effective().to_string(), desc_key));
        }
    }
    if let Some(nav) = groups.iter_mut().find(|group| group.title_key == GROUP_NAVIGATION) {
        nav.items.extend([
            ("escape".to_string(), "back"),
            ("secondary-1 … secondary-8".to_string(), "workspace_tab"),
        ]);
    }
    groups
}

/// macOS's text-input shortcuts, for a Mac keyboard in the browser.
///
/// A text input's shortcuts are gpui-base's, bound per platform when it is
/// compiled (`#[cfg(target_os = "macos")]`), and a wasm module is never
/// compiled for macOS: in the browser every input answers the Windows set —
/// Ctrl+F, Ctrl+Z, Ctrl+A — on every machine, and ⌘F, ⌘Z, ⌘A, ⌥← do nothing
/// on a Mac. [`web_twin`] does not reach them, being the kit's bindings and not
/// ours, so on an Apple keyboard the Mac set is bound beside them. Only there:
/// on Windows and Linux the Ctrl set already works and ⌥← is the browser's
/// Back. Left out are the emacs-style Ctrl keys (`ctrl-a` is Select All in the
/// set already bound) and adding a cursor, which the kit exports no action for.
#[cfg(not(target_family = "wasm"))]
fn apple_input_keys() -> Vec<KeyBinding> {
    Vec::new()
}
#[cfg(target_family = "wasm")]
fn apple_input_keys() -> Vec<KeyBinding> {
    if !uses_command_key() {
        return Vec::new();
    }
    let text = Some("Input");
    vec![
        KeyBinding::new("cmd-a", input::SelectAll, text),
        KeyBinding::new("cmd-c", input::Copy, text),
        KeyBinding::new("cmd-x", input::Cut, text),
        KeyBinding::new("cmd-v", input::Paste, text),
        KeyBinding::new("cmd-z", input::Undo, text),
        KeyBinding::new("cmd-shift-z", input::Redo, text),
        KeyBinding::new("cmd-f", input::Search, text),
        // Context-free, as on the desktop: `multi_search`'s ⌘⇧F twin has no
        // context, and one without a context out-ranks one scoped to `Input`.
        KeyBinding::new("cmd-shift-f", Replace, None),
        KeyBinding::new("cmd-.", input::ToggleCodeActions, text),
        KeyBinding::new("cmd-left", input::MoveHome, text),
        KeyBinding::new("cmd-right", input::MoveEnd, text),
        KeyBinding::new("cmd-up", input::MoveToStart, text),
        KeyBinding::new("cmd-down", input::MoveToEnd, text),
        KeyBinding::new("shift-cmd-left", input::SelectToStartOfLine, text),
        KeyBinding::new("shift-cmd-right", input::SelectToEndOfLine, text),
        KeyBinding::new("cmd-shift-up", input::SelectToStart, text),
        KeyBinding::new("cmd-shift-down", input::SelectToEnd, text),
        KeyBinding::new("alt-left", input::MoveToPreviousWord, text),
        KeyBinding::new("alt-right", input::MoveToNextWord, text),
        KeyBinding::new("cmd-backspace", input::DeleteToBeginningOfLine, text),
        KeyBinding::new("cmd-delete", input::DeleteToEndOfLine, text),
        KeyBinding::new("alt-backspace", input::DeleteToPreviousWordStart, text),
        KeyBinding::new("alt-delete", input::DeleteToNextWordEnd, text),
        KeyBinding::new("cmd-]", input::Indent, text),
        KeyBinding::new("cmd-[", input::Outdent, text),
    ]
}

pub fn new_hot_keys(cx: &App) -> Vec<KeyBinding> {
    let mut keys: Vec<KeyBinding> = Vec::new();
    // The twin goes in *first*. A menu draws the last keystroke bound to its
    // action. On a keyboard without a command key the twin is the Windows /
    // Super key, so the `secondary` spelling stays last and the menu names
    // the key that works there.
    for hot_key in HOT_KEYS {
        let keystroke = hot_key.effective();
        let bind = if hot_key.skips_prompt() {
            hot_key.bind_skip_prompt.unwrap_or(hot_key.bind)
        } else {
            hot_key.bind
        };
        if let Some(twin) = web_twin(keystroke) {
            keys.push(bind(&twin, cx));
        }
        keys.push(bind(keystroke, cx));
    }
    // `=` is the unshifted `+` key on every layout that has one, so both
    // spellings zoom in — unless the user moved zoom-in elsewhere.
    if !keybinding_overrides().contains_key("zoom_in") {
        if let Some(twin) = web_twin("secondary-shift-=") {
            keys.push(bind_keystroke(&twin, ZoomAction::In, None, cx));
        }
        keys.push(bind_keystroke("secondary-shift-=", ZoomAction::In, None, cx));
    }
    keys.extend([
        // Esc on a tool page returns to the editor (mirrors the page's
        // back button). Scoped to the `Workspace` context (the content
        // container) so it never reaches overlays that live outside it —
        // notably the command palette, which is a sibling of the content
        // view and handles Esc itself. Deeper `escape` consumers within
        // the workspace (focused inputs, dialogs) still win.
        KeyBinding::new("escape", NavAction::Back, Some("Workspace")),
        // Esc inside the open value-diff view closes it. Scoped to the
        // `ValueDiff` context, which is deeper than `Workspace`, so it wins
        // over the page-back binding above while the diff is focused.
        KeyBinding::new("escape", ValueDiffAction::Close, Some("ValueDiff")),
        // F7 / Shift+F7 walk the changes of an open diff — the keys a code
        // editor's diff view uses — and mean nothing anywhere else.
        KeyBinding::new("f7", ValueDiffAction::NextChange, Some("ValueDiff")),
        KeyBinding::new("shift-f7", ValueDiffAction::PreviousChange, Some("ValueDiff")),
        // Esc while editing a config parameter cancels the edit. Scoped to the
        // `ConfigEdit` context (only present on the config editor's root while
        // an edit is active), so it wins over the page-back binding then and
        // falls through to it otherwise.
        KeyBinding::new("escape", ConfigEditAction::Cancel, Some("ConfigEdit")),
        // Esc while adding/editing inside Proto or Custom Decoder settings
        // returns to the table instead of closing the dialog/window or
        // leaving the route.
        KeyBinding::new("escape", SubEditorEditAction::Cancel, Some("SubEditorEdit")),
        // Esc inside a secondary window closes it once inner dialogs,
        // popups, inputs, and sub-editor edit views have passed it up.
        KeyBinding::new("escape", SecondaryWindowAction::Close, Some("SecondaryWindow")),
        // Esc inside Terminal dismisses reverse search or command autocomplete first,
        // and closes the terminal pane when unconsumed.
        KeyBinding::new("escape", TerminalAction::Escape, Some("Terminal")),
        // Scoped to the JSONPath bar so it only overrides `tab` there;
        // the handler propagates when no completion menu is open, so
        // normal focus movement still works.
        KeyBinding::new("tab", JsonPathAction::AcceptCompletion, Some("JsonPathBar")),
        // Scoped to the key tree; `!Input` ensures typing Space, Backspace,
        // Delete, Enter, or arrow keys inside the filter box stays untouched.
        KeyBinding::new("up", KeyTreeNavAction::Up, Some("KeyTree && !Input")),
        KeyBinding::new("down", KeyTreeNavAction::Down, Some("KeyTree && !Input")),
        KeyBinding::new("enter", KeyTreeNavAction::Confirm, Some("KeyTree && !Input")),
        KeyBinding::new("space", KeyTreeNavAction::TogglePick, Some("KeyTree && !Input")),
        KeyBinding::new("delete", KeyTreeNavAction::Delete, Some("KeyTree && !Input")),
        KeyBinding::new("escape", KeyTreeNavAction::Escape, Some("KeyTree")),
        // Scoped to collection KV tables; `!Input` leaves filter inputs and
        // entry-panel editors untouched.
        KeyBinding::new("up", KvTableAction::Up, Some("KvTable && !Input")),
        KeyBinding::new("down", KvTableAction::Down, Some("KvTable && !Input")),
        KeyBinding::new("enter", KvTableAction::OpenRow, Some("KvTable && !Input")),
        KeyBinding::new("space", KvTableAction::ToggleSelectRow, Some("KvTable && !Input")),
        KeyBinding::new("escape", KvTableAction::Escape, Some("KvTable")),
        // Scoped to the value editor; `Escape` closes active bars or restores focus.
        KeyBinding::new("escape", ValueEditorAction::Escape, Some("ValueEditor")),
    ]);
    if let Some(twin) = web_twin("secondary-s") {
        keys.push(bind_keystroke(&twin, ValueEditorAction::Save, Some("ValueEditor"), cx));
    }
    keys.push(bind_keystroke(
        "secondary-s",
        ValueEditorAction::Save,
        Some("ValueEditor"),
        cx,
    ));
    // Workspace tabs: ⌘1–⌘8 / Ctrl+1–8 → activate that tab (1-based key,
    // 0-based index). Cap matches `MAX_TABS` (8) in `main.rs`.
    for index in 0..8 {
        let keystroke = format!("secondary-{}", index + 1);
        if let Some(twin) = web_twin(&keystroke) {
            keys.push(bind_keystroke(&twin, WorkspaceTabAction::Select(index), None, cx));
        }
        keys.push(bind_keystroke(&keystroke, WorkspaceTabAction::Select(index), None, cx));
    }
    // ⌘⇧F is two shortcuts on macOS: gpui-component's Replace in a
    // searchable editor (the value editor's menu names it) and multi-db
    // search everywhere else. A binding with no context outranks one scoped
    // to `Input`, so Replace never ran. Bound again here, context-free and
    // after the hot keys, it is tried first; a focused input that is not
    // searchable, and focus outside any input, leave it unhandled, and the
    // keystroke goes on to multi-db search.
    #[cfg(target_os = "macos")]
    keys.push(KeyBinding::new("cmd-shift-f", Replace, None));
    keys.extend(apple_input_keys());
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{KeyContext, TestAppContext};
    use std::path::Path;

    #[test]
    fn a_hint_follows_the_binding_the_user_chose() {
        let defaults = HashMap::new();
        assert_eq!(
            hot_key_label_in("command_palette", &defaults),
            Some(humanize_keystroke("secondary-k"))
        );
        let moved = HashMap::from([("command_palette".to_string(), "secondary-shift-p".to_string())]);
        assert_eq!(
            hot_key_label_in("command_palette", &moved),
            Some(humanize_keystroke("secondary-shift-p"))
        );
        assert_eq!(
            hot_key_label_in("recent_keys", &moved),
            Some(humanize_keystroke("secondary-p")),
            "only the moved shortcut moves"
        );
        assert_eq!(hot_key_label_in("no_such_shortcut", &defaults), None);
    }

    #[test]
    fn a_hint_strips_skip_prompt_suffix_and_flags_skip_prompt() {
        assert_eq!(
            strip_skip_prompt_suffix("secondary-backspace!"),
            ("secondary-backspace", true)
        );
        assert_eq!(strip_skip_prompt_suffix("delete !"), ("delete", true));
        assert_eq!(strip_skip_prompt_suffix("shift-!"), ("shift-!", false));
        assert_eq!(strip_skip_prompt_suffix("!"), ("!", false));

        let moved = HashMap::from([("delete_key".to_string(), "delete!".to_string())]);
        assert_eq!(hot_key_label_in("delete_key", &moved).as_deref(), Some("DELETE"));
        let delete_hk = HOT_KEYS
            .iter()
            .find(|hot_key| hot_key.id == "delete_key")
            .expect("delete_key exists");
        assert!(delete_hk.skips_prompt_in(&moved));
        assert!(!delete_hk.skips_prompt_in(&HashMap::new()));
    }

    /// A hint names its shortcut by id, and a misspelt id would quietly draw
    /// no hint at all — so every id written at a `hot_key_label` /
    /// `with_hot_key` call in the sources is looked up here.
    #[test]
    fn every_hint_names_a_hot_key() {
        // Spelled apart so this file's own text does not count as a call.
        let calls = [concat!("hot_key_label", "("), concat!("with_hot_key", "(")];
        let mut pending = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut checked = 0;
        while let Some(path) = pending.pop() {
            if path.is_dir() {
                for entry in std::fs::read_dir(&path).expect("read a source directory") {
                    pending.push(entry.expect("a directory entry").path());
                }
                continue;
            }
            if path.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("read a source file");
            for call in calls {
                for (at, _) in source.match_indices(call) {
                    // An id passed through a variable, or the definition.
                    let Some(literal) = source[at + call.len()..].trim_start().strip_prefix('"') else {
                        continue;
                    };
                    let id = literal.split('"').next().unwrap_or_default();
                    assert!(
                        HOT_KEYS.iter().any(|hot_key| hot_key.id == id),
                        "{}: no hot key `{id}`",
                        path.display()
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked >= 10, "only {checked} hints found — was the call renamed?");
    }

    #[test]
    fn the_chords_a_browser_keeps_are_the_bare_window_and_tab_ones() {
        for kept in [
            "secondary-n",
            "secondary-t",
            "secondary-w",
            "secondary-q",
            "cmd-n",
            "ctrl-w",
        ] {
            assert!(browser_keeps(kept), "{kept} never reaches a page");
        }
        // With Shift or Alt the chord is the page's again, and so is every
        // other letter.
        for free in [
            "secondary-shift-n",
            "secondary-alt-t",
            "secondary-k",
            "secondary-r",
            "shift-n",
            "n",
        ] {
            assert!(!browser_keeps(free), "{free} does reach a page");
        }
    }

    #[test]
    fn a_keystroke_is_drawn_for_the_keyboard_it_is_on() {
        let drawn = humanize_keystroke("secondary-shift-k");
        if uses_command_key() {
            assert_eq!(drawn, "⌘ ⇧ K");
        } else {
            assert_eq!(drawn, "Ctrl+Shift+K");
        }
        assert_eq!(humanize_keystroke("cmd-k"), humanize_keystroke("secondary-k"));
        // A `-` key, and a name spelled in capitals.
        let zoom_out = humanize_keystroke("secondary--");
        if uses_command_key() {
            assert_eq!(zoom_out, "⌘ -");
            assert_eq!(humanize_keystroke("Cmd-8"), "⌘ 8");
        } else {
            assert_eq!(zoom_out, "Ctrl+-");
            assert_eq!(humanize_keystroke("Cmd-8"), "Ctrl+8");
        }
        assert_eq!(keystroke_parts("-"), ["-"]);
        assert_eq!(keystroke_parts("secondary-shift--"), ["secondary", "shift", "-"]);
        // Two chords joined by an ellipsis stay two chords, same modifier name.
        if uses_command_key() {
            assert_eq!(humanize_keystroke("secondary-1 … secondary-8"), "⌘ 1 … ⌘ 8");
        } else {
            assert_eq!(humanize_keystroke("secondary-1 … secondary-8"), "Ctrl+1 … Ctrl+8");
            assert_eq!(humanize_keystroke("cmd-1 … cmd-8"), "Ctrl+1 … Ctrl+8");
        }
    }

    #[test]
    fn a_secondary_keystroke_has_a_command_key_spelling_and_only_the_browser_binds_it() {
        assert_eq!(command_key_spelling("secondary-k").as_deref(), Some("cmd-k"));
        assert_eq!(
            command_key_spelling("secondary-shift-=").as_deref(),
            Some("cmd-shift-=")
        );
        assert_eq!(command_key_spelling("escape"), None, "nothing to twin");
        assert_eq!(
            command_key_spelling("ctrl-k"),
            None,
            "an explicit ctrl stays what the user wrote"
        );
        // On the desktop `secondary` already *is* ⌘ on a Mac, so a twin would
        // bind the same keystroke twice.
        assert_eq!(web_twin("secondary-k"), None);
    }

    #[test]
    fn hot_key_ids_are_unique_and_every_reference_group_exists() {
        let mut ids: Vec<&str> = HOT_KEYS.iter().map(|hot_key| hot_key.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), HOT_KEYS.len());
        let groups = shortcut_reference();
        let titles: Vec<&str> = groups.iter().map(|group| group.title_key).collect();
        for hot_key in HOT_KEYS.iter().filter_map(|hot_key| hot_key.reference) {
            assert!(titles.contains(&hot_key.0), "{}", hot_key.0);
        }
        let listed: usize = groups.iter().map(|group| group.items.len()).sum();
        let referenced = HOT_KEYS.iter().filter(|hot_key| hot_key.reference.is_some()).count();
        // + the two fixed navigation rows.
        assert_eq!(listed, referenced + 2);
    }

    #[test]
    fn the_workspace_tab_range_uses_one_modifier_name() {
        let groups = shortcut_reference();
        let nav = groups
            .iter()
            .find(|group| group.title_key == GROUP_NAVIGATION)
            .expect("navigation group");
        let (keystroke, _) = nav
            .items
            .iter()
            .find(|(_, key)| *key == "workspace_tab")
            .expect("workspace tab row");
        let drawn = humanize_keystroke(keystroke);
        if uses_command_key() {
            assert_eq!(drawn, "⌘ 1 … ⌘ 8");
        } else {
            assert_eq!(drawn, "Ctrl+1 … Ctrl+8");
        }
    }

    #[gpui::test]
    fn delete_key_binds_outside_inputs(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let delete_hk = HOT_KEYS
                .iter()
                .find(|hot_key| hot_key.id == "delete_key")
                .expect("delete_key exists");
            let input_ctx = KeyContext::parse("Input").expect("input context");
            let workspace_ctx = KeyContext::parse("Workspace").expect("workspace context");
            let list_ctx = KeyContext::parse("List").expect("list context");
            for binding in [
                (delete_hk.bind)("delete", cx),
                (delete_hk.bind_skip_prompt.expect("skip prompt"))("delete", cx),
            ] {
                let predicate = binding.predicate().expect("delete_key has !Input context");
                assert!(!predicate.eval(std::slice::from_ref(&input_ctx)));
                assert!(!predicate.eval(&[workspace_ctx.clone(), input_ctx.clone()]));
                assert!(predicate.eval(std::slice::from_ref(&workspace_ctx)));
                assert!(predicate.eval(&[workspace_ctx.clone(), list_ctx.clone()]));
            }
        });
    }

    #[gpui::test]
    fn scoped_key_tree_kv_table_and_value_editor_bindings_respect_input_context(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let bindings = new_hot_keys(cx);
            let input_ctx = KeyContext::parse("Input").expect("input context");
            let key_tree_ctx = KeyContext::parse("KeyTree").expect("key tree context");
            let list_ctx = KeyContext::parse("List").expect("list context");
            let kv_table_ctx = KeyContext::parse("KvTable").expect("kv table context");
            let data_table_ctx = KeyContext::parse("DataTable").expect("data table context");
            let value_editor_ctx = KeyContext::parse("ValueEditor").expect("value editor context");

            let space_key_tree = bindings
                .iter()
                .find(|binding| binding.action().partial_eq(&KeyTreeNavAction::TogglePick))
                .expect("KeyTree TogglePick binding");
            let predicate = space_key_tree.predicate().expect("KeyTree TogglePick predicate");
            assert!(predicate.depth_of(&[key_tree_ctx.clone(), list_ctx]).is_some());
            assert!(predicate.depth_of(&[key_tree_ctx.clone(), input_ctx.clone()]).is_none());

            let space_kv_table = bindings
                .iter()
                .find(|binding| binding.action().partial_eq(&KvTableAction::ToggleSelectRow))
                .expect("KvTable ToggleSelectRow binding");
            let predicate = space_kv_table.predicate().expect("KvTable ToggleSelectRow predicate");
            assert!(predicate.depth_of(&[kv_table_ctx.clone(), data_table_ctx]).is_some());
            assert!(predicate.depth_of(&[kv_table_ctx, input_ctx]).is_none());

            let value_save = bindings
                .iter()
                .find(|binding| binding.action().partial_eq(&ValueEditorAction::Save))
                .expect("ValueEditor Save binding");
            let predicate = value_save.predicate().expect("ValueEditor Save predicate");
            assert!(predicate.depth_of(std::slice::from_ref(&value_editor_ctx)).is_some());
            assert!(predicate.depth_of(std::slice::from_ref(&key_tree_ctx)).is_none());
        });
    }
}
