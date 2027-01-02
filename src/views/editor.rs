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

use crate::views::kv_table::KvTableEvent;
use crate::views::placeholders::Placeholders;
// The link panel's Diagnose button opens the desktop's diagnostics window.
use crate::{
    components::KeyTypeBadge,
    connection::HeatMetric,
    connection::{
        Capability, ConflictMode, CopyLoss, CopyPreflight, RestoreStatus, ServerDb, WRITE_UNLOCK_SECS, copy_key,
        copy_preflight, floors, get_server, get_servers, key_bytes, zset_looks_geo,
    },
    constants::editor_key_bar_height,
    db::get_favorites_manager,
    helpers::{
        DeepLink, EditorAction, KeyOpAction, PickFailure, card_background, format_duration, format_duration_units,
        format_human_duration, format_unix_secs, get_mono_font_family, hot_key_label, humanize_keystroke,
        is_persist_ttl_input, is_ttl_edit_keystroke_valid, pacing, ttl_secs, unix_ts, with_hot_key,
    },
    states::{
        ConnectionErrorKind, DataFormat, HINT_EDITOR_GUIDE, KeyType, LinkProblem, MAX_INLINE_VALUE_SIZE, ServerEvent,
        VALUE_PREVIEW_BYTES, ViewMode, ViewerKind, WriteGate, ZedisGlobalStore, ZedisServerState, dialog_button_props,
        i18n_bitmap, i18n_common, i18n_copy, i18n_editor, i18n_expire_at, i18n_key_ops, i18n_key_tree, i18n_shortcuts,
        i18n_status_bar, update_app_state_and_save_quiet,
    },
    views::{
        BitmapEvent, BytesEditorEvent, CopyDialogPurpose, DiffCloseCallback, GeoMapEvent, ZedisArrayEditor,
        ZedisBitmapEditor, ZedisBytesEditor, ZedisCopyKeyDialog, ZedisExpireAtDialog, ZedisGeoMap, ZedisHllEditor,
        ZedisKvTable, ZedisProbabilisticEditor, ZedisStreamEditor, ZedisTimeSeriesEditor, ZedisValueDiff,
        ZedisVectorSetEditor, confirm_delete_key, confirm_unlock_writes, export_to_file, geo_view_switch,
        is_bitmap_candidate, key_op_title_key, looks_like_hll, new_hash_kv_table, new_list_kv_table, new_set_kv_table,
        new_zset_kv_table, open_change_log_dialog, open_file, open_key_op_dialog, open_key_timeline_dialog,
        open_lcs_dialog,
    },
};
use crate::{
    states::i18n_servers,
    views::{bytes_editor::HistoryTextPayload, open_connection_diagnostics},
};
use bytes::Bytes;
use gpui::{
    ClipboardItem, Entity, FocusHandle, Focusable, Pixels, SharedString, Subscription, Task, Window, div, prelude::*,
    px,
};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable, StyledExt, WindowExt,
    alert::Alert,
    button::{Button, ButtonVariants, DropdownButton},
    h_flex,
    input::{Input, InputEvent, InputState},
    kbd::Kbd,
    label::Label,
    menu::{DropdownMenu, PopupMenuItem},
    notification::Notification,
    scroll::ScrollableElement,
    spinner::Spinner,
    tag::Tag,
    tooltip::Tooltip,
    v_flex,
};
use humansize::{DECIMAL, format_size};
use rust_i18n::t;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;
use tracing::{debug, info};
use web_time::Instant;
use zedis_ui::{ZedisDialog, ZedisSkeletonLoading};

mod dialogs;
mod guide;
mod more_menu;
mod render;
mod toolbar;
mod unsaved;

pub(crate) use unsaved::{
    UnsavedChecker, confirm_discard_unsaved_edits, confirm_discard_unsaved_edits_with_cancel, guard_unsaved_edits,
};

/// Events emitted by [`ZedisEditor`] when editor-level dirty state flips.
pub enum EditorEvent {
    DirtyChanged,
}

// Constants

/// A newly selected key with no payload yet: empty for the reveal delay so a
/// local GET does not flash grey bars, then the skeleton.
fn pending_load_shows_skeleton(recently_selected: bool) -> bool {
    !recently_selected
}
/// What the empty TTL field shows: a duration as it is typed, in every
/// locale. The sentence around it (`ttl_duration_hint`) does not fit
/// a field this wide and is the field's tooltip instead.
const TTL_DURATION_EXAMPLE: &str = "1h 30m";
/// Redis caps a string value at 512 MB; refuse to import anything bigger.
#[cfg(not(target_family = "wasm"))]
const MAX_IMPORT_VALUE_BYTES: u64 = 512 * 1024 * 1024;
#[cfg(not(target_family = "wasm"))]
const IMPORT_VALUE_TOO_LARGE: &str = "editor.import_value_too_large";
/// A page writes through the bridge, which takes a value only so large in
/// one request (`BRIDGE_MAX_VALUE_BYTES`); a larger file could never be saved.
#[cfg(target_family = "wasm")]
const MAX_IMPORT_VALUE_BYTES: u64 = crate::connection::BRIDGE_MAX_VALUE_BYTES as u64;
#[cfg(target_family = "wasm")]
const IMPORT_VALUE_TOO_LARGE: &str = "editor.import_value_too_large_web";

/// Active side-by-side diff session — captured snapshot of both panes
/// so the diff view stays stable while the user reads it, even if the
/// underlying history or live value mutates in the background.
///
/// Both sides are stored as raw bytes (not the rendered SharedString)
/// because the diff view re-renders them via the same formatting paths
/// the editor uses, so binary-safe round-trips work for non-UTF8 keys.
#[derive(Clone, Debug)]
pub struct DiffSession {
    /// History index used to look up the reference version. Kept so the
    /// view can render the same "vN (3 min ago)" label the toolbar
    /// dropdown shows.
    pub history_idx: u32,
    /// Bytes from `value_history_for(key)[history_idx]` — left pane.
    pub reference_bytes: bytes::Bytes,
    /// Unix-seconds capture time of the reference version, for the
    /// "(3 min ago)" relative label.
    pub reference_at: i64,
    /// Bytes from the bytes editor at the moment the diff was opened —
    /// right pane. Snapshotted instead of read live so that an in-flight
    /// reload doesn't yank the pane out from under the user.
    pub current_bytes: bytes::Bytes,
    /// True when the current key was detected as RedisJSON / JSON-format
    /// at session-open. Drives whether we also render the RFC 7396
    /// merge-patch block below the side-by-side panes.
    pub is_json: bool,
    /// Custom left-pane / title label. `None` for a history-version diff
    /// (which labels the reference as "vN (3 min ago)"); `Some` for a
    /// cross-server diff, where it carries the other server's "name / dbN".
    pub reference_label: Option<SharedString>,
}

/// Main editor component for displaying and editing Redis key values
/// Supports different key types (String, List, etc.) with type-specific editors
pub struct ZedisEditor {
    /// Reference to the server state containing Redis connection and data
    server_state: Entity<ZedisServerState>,

    /// Shared table editor for Hash, List, Set, and Zset collections
    collection_table: Option<(KeyType, Entity<ZedisKvTable>)>,
    bytes_editor: Option<Entity<ZedisBytesEditor>>,
    /// Dedicated read-only HyperLogLog card, shown in place of the bytes
    /// editor when a string key's value carries the HLL magic.
    hll_editor: Option<Entity<ZedisHllEditor>>,
    /// Bit-grid viewer for the current string, created lazily when the
    /// string editor enters Bitmap mode.
    bitmap_editor: Option<Entity<ZedisBitmapEditor>>,
    /// Explicit Raw/Bitmap choice for the current string. `None` defers to
    /// the small-binary heuristic; `Some(true/false)` is a user override.
    /// Reset to `None` on key change so each key re-decides.
    bitmap_override: Option<bool>,
    /// Geo "radar" map for the current sorted set, created lazily when
    /// the user flips the ZSET editor into Map mode.
    geo_map: Option<Entity<ZedisGeoMap>>,
    /// Whether the ZSET editor is showing the geo map instead of the table.
    zset_map_mode: bool,
    /// Whether the current sorted set looks like GEO data (probed via
    /// `GEOPOS` on the first members). `None` until probed; the Map toggle
    /// only appears when `Some(true)`.
    zset_is_geo: Option<bool>,
    /// In-flight GEOPOS probe task for the current sorted set.
    geo_probe_task: Option<Task<()>>,
    stream_editor: Option<Entity<ZedisStreamEditor>>,
    timeseries_editor: Option<Entity<ZedisTimeSeriesEditor>>,
    probabilistic_editor: Option<Entity<ZedisProbabilisticEditor>>,
    vector_set_editor: Option<Entity<ZedisVectorSetEditor>>,
    array_editor: Option<Entity<ZedisArrayEditor>>,

    /// TTL editing state
    should_enter_ttl_edit_mode: Option<bool>,
    ttl_edit_mode: bool,
    ttl_input_state: Entity<InputState>,
    /// The editor's own focus, which stays in the tree on every key: what
    /// the TTL field hands the focus to when it closes with it.
    focus_handle: FocusHandle,

    /// Rename dialog input — holds the proposed new key name.
    rename_input_state: Entity<InputState>,
    /// Re-words the placeholders above after a language change (#198).
    placeholders: Placeholders,
    /// Pending overwrite confirmation: `Some((old, new))` after a RENAMENX
    /// found the destination occupied. Consumed on the next render (which
    /// has a `Window`) to open the confirm dialog.
    pending_overwrite_confirm: Option<(SharedString, SharedString)>,
    /// Pending CAS save conflict: `Some((key, draft))` after a `SET … IFEQ`
    /// was refused. Consumed on the next render to open the overwrite
    /// dialog; `draft` is the exact byte payload the refused save carried.
    pending_save_conflict: Option<(SharedString, Bytes)>,
    /// Pending guarded delete conflict: `Some(key)` after `DELEX … IFDEQ`
    /// returned 0 because the key changed on the server. Consumed on the next
    /// render to push a warning notification with a "Delete anyway" action.
    pending_delete_conflict: Option<SharedString>,
    /// Set by the key tree's right-click "Rename" (the event subscription has
    /// no `Window`); the next render opens the rename dialog and clears it.
    pending_rename_dialog: bool,
    /// Set by `EditorAction::Reload` when unsaved edits exist (`EditionActionTriggered`
    /// has no `Window`); the next render opens the discard confirmation dialog.
    pending_reload_confirm: bool,
    last_dirty_emitted: bool,
    collection_dirty_subscription: Option<Subscription>,

    /// Track when a key was selected to handle loading states smoothly
    selected_key_at: Option<Instant>,
    /// Fires once the 300ms loading delay has elapsed so the skeleton can
    /// appear without waiting for GET. Dropped on `ValueLoaded` or the next
    /// `KeySelected`.
    loading_reveal_task: Option<Task<()>>,

    readonly: bool,

    auto_refresh_task: Option<Task<()>>,
    auto_refresh_interval_sec: u64,

    /// Zero-network 1s repaint task running while the open key has a short TTL
    /// (`0 <= ttl <= 3600s`). Dropped when the key switches or leaves that range.
    ttl_countdown_key: Option<(SharedString, Option<i64>)>,
    ttl_countdown_task: Option<Task<()>>,
    #[cfg(test)]
    ttl_countdown_ticks: usize,

    /// Active side-by-side diff session, when the user opened the
    /// "Diff vs version" view. `Some` swaps the body region from the
    /// bytes editor to the diff view until the user dismisses it.
    diff_session: Option<DiffSession>,
    /// Cached diff view entity — kept alive while `diff_session` is
    /// `Some` so re-renders don't tear it down. Both are taken in
    /// `close_diff_session` so we don't leak the view past the
    /// session it was built for.
    diff_view: Option<Entity<ZedisValueDiff>>,

    /// Measured width of the no-key guide viewport so the shortcut grid stacks
    /// to one column at narrow pane widths.
    guide_pane_width: Rc<Cell<Option<Pixels>>>,

    /// Event subscriptions for reactive updates
    _subscriptions: Vec<Subscription>,
}

fn format_ttl_string(ttl: &str) -> String {
    let trimmed = ttl.trim();
    if trimmed.is_empty() || is_persist_ttl_input(trimmed) {
        return trimmed.to_string();
    }

    if trimmed.ends_with('.') {
        return format!("{}0s", trimmed);
    }

    let ends_with_digit = trimmed.chars().last().is_some_and(|c| c.is_ascii_digit());

    if ends_with_digit {
        return format!("{}s", trimmed);
    }
    trimmed.to_string()
}

/// What the TTL field opens with: the time left in a form the field reads
/// back (`1h 30m 5s`), or nothing for a key without one. `chrono`'s own
/// `Display` is ISO 8601 (`PT5405S`), which the field cannot parse.
///
/// Past a day, humantime spells months (`11months 18days 12hours…`) which
/// this 120px field truncates to `11months 1`. Days and leftover hours
/// (`353d 12h`) still parse and fit.
fn ttl_field_text(ttl: Option<jiff::SignedDuration>) -> SharedString {
    match ttl.and_then(|ttl| u64::try_from(ttl.as_secs()).ok()) {
        Some(secs) if secs > 0 && secs < 86_400 => format_human_duration(Duration::from_secs(secs)).into(),
        Some(secs) if secs > 0 => {
            let days = secs / 86_400;
            let hours = (secs % 86_400) / 3_600;
            if hours == 0 {
                format!("{days}d").into()
            } else {
                format!("{days}d {hours}h").into()
            }
        }
        _ => SharedString::default(),
    }
}

/// The bitmap override a viewer picked on the status bar leaves: Plain or
/// Hex shows the bytes rather than the grid (`Some(false)`, what the grid's
/// ≡ button sets), Auto lets the small-binary heuristic decide again.
fn bitmap_override_for(mode: Option<&ViewMode>) -> Option<bool> {
    match mode {
        Some(ViewMode::Plain | ViewMode::Hex) => Some(false),
        Some(ViewMode::Auto) | None => None,
    }
}

/// File extension suggested when exporting a value, from its detected format.
fn value_export_extension(format: DataFormat) -> &'static str {
    match format {
        DataFormat::Json => "json",
        DataFormat::Svg => "svg",
        DataFormat::Jpeg => "jpg",
        DataFormat::Png => "png",
        DataFormat::Webp => "webp",
        DataFormat::Gif => "gif",
        DataFormat::Gzip => "gz",
        DataFormat::Zstd => "zst",
        DataFormat::Snappy => "snappy",
        DataFormat::MessagePack => "msgpack",
        DataFormat::Protobuf => "pb",
        DataFormat::Text | DataFormat::Base64 | DataFormat::UrlEncoded | DataFormat::PhpSerialized => "txt",
        DataFormat::Jwt => "jwt",
        DataFormat::Bson => "bson",
        DataFormat::Cbor => "cbor",
        DataFormat::Pickle => "pkl",
        DataFormat::JavaSerialized => "ser",
        DataFormat::Hessian2 => "hessian2",
        DataFormat::Xml => "xml",
        DataFormat::Yaml => "yaml",
        _ => "bin",
    }
}

/// Sanitized `<key>.<ext>` suggestion for the export save dialog (same
/// character policy as the migration window's dump filenames).
fn suggested_value_filename(key: &str, format: DataFormat) -> String {
    let safe: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{safe}.{}", value_export_extension(format))
}

/// Map a copy failure into a user-facing message: a cross-version
/// `DUMP` / `RESTORE` incompatibility (the target is an older Redis than the
/// source) gets the explanatory note; everything else shows the raw error.
fn copy_failure_message(cx: &gpui::App, raw: &str) -> SharedString {
    if raw.contains("version or checksum") || raw.contains("Bad data format") {
        i18n_copy(cx, "version_note")
    } else {
        format!("{}: {raw}", i18n_copy(cx, "failed")).into()
    }
}

/// Parameters for a cross-server key copy, bundled to keep `run_copy`
/// under the argument-count limit.
#[derive(Clone)]
struct CopyRequest {
    source_id: String,
    source_db: usize,
    target_id: SharedString,
    target_db: usize,
    key: SharedString,
    conflict: ConflictMode,
}

/// Open the connection's entry for editing — the link panel's way to fix a
/// wrong host or password without hunting for the card.
fn edit_connection(server_id: &str, cx: &mut gpui::App) {
    let store = cx.global::<ZedisGlobalStore>().clone();
    store.update(cx, |state, cx| state.edit_server(server_id, cx));
}

impl ZedisEditor {
    /// Create a new editor instance with event subscriptions
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![];

        // Initialize TTL input field with placeholder
        let ttl_input_state = cx.new(|cx| {
            InputState::new(window, cx)
                .validate(|s, _cx| is_ttl_edit_keystroke_valid(s, &format_ttl_string(s)))
                .clean_on_escape()
                .placeholder(i18n_common(cx, "ttl_placeholder"))
        });

        let rename_input_state = cx.new(|cx| InputState::new(window, cx).clean_on_escape());
        let mut placeholders = Placeholders::new(cx);
        placeholders.add(
            &rename_input_state,
            |cx| i18n_editor(cx, "rename_placeholder"),
            window,
            cx,
        );

        // Sync local 1s countdown when state values mutate directly (e.g. TTL updates).
        subscriptions.push(cx.observe(&server_state, |this, _state, cx| {
            this.sync_ttl_countdown(cx);
        }));

        // Subscribe to server events to track when keys are selected
        subscriptions.push(
            cx.subscribe(&server_state, |this, server_state, event, cx| match event {
                ServerEvent::KeySelected(_) => {
                    this.selected_key_at = Some(Instant::now());
                    this.ttl_countdown_key = None;
                    this.ttl_countdown_task = None;
                    this.schedule_loading_reveal(cx);
                    this.start_auto_refresh(None, cx);
                    // A new key re-decides Raw vs Bitmap via the heuristic,
                    // dropping any override the previous key carried.
                    this.bitmap_override = None;
                    // Auto-close any open diff — the reference bytes
                    // belong to the previous key and would be nonsense
                    // alongside the new key's editor.
                    this.close_diff_session(cx);
                }
                ServerEvent::ValueLoaded => {
                    this.loading_reveal_task = None;
                    // stream editor is different of each key, so we need to destroy it
                    this.stream_editor.take();
                    // Same for the time series editor — it snapshots the
                    // key at construction and drives its own per-key
                    // TS.INFO / TS.RANGE, so a fresh load must recreate it.
                    this.timeseries_editor.take();
                    // Likewise the probabilistic (RedisBloom) editor.
                    this.probabilistic_editor.take();
                    // ...and the vector set / array editors.
                    this.vector_set_editor.take();
                    this.array_editor.take();
                    // The HLL card and bitmap grid likewise snapshot the
                    // key + bytes at construction, so recreate them on a
                    // fresh load (else a key switch shows stale counts/bits).
                    this.hll_editor.take();
                    this.bitmap_editor.take();
                    // The geo map snapshots the key at construction and
                    // self-fetches GEOPOS, so recreate it on a fresh load
                    // and fall back to the table view.
                    this.geo_map.take();
                    this.zset_map_mode = false;
                    // Re-probe whether the freshly loaded value is GEO data
                    // so the Map toggle only shows for geospatial sorted sets.
                    this.zset_is_geo = None;
                    this.probe_zset_geo(cx);
                    // A fresh value load (reload, type change, server
                    // switch) invalidates the diff snapshot.
                    this.close_diff_session(cx);
                    this.sync_ttl_countdown(cx);
                    this.emit_dirty_changed_if_toggled(cx);
                }
                ServerEvent::ValueModeViewUpdated => {
                    // A viewer picked on the status bar is a request to see
                    // the bytes that way, so Plain or Hex leaves the bitmap
                    // grid the small-binary heuristic opened — as the grid's
                    // own ≡ button does — where it used to change nothing
                    // until that button was found (#224). Auto hands the
                    // choice back to the heuristic.
                    let mode = server_state
                        .read(cx)
                        .value()
                        .and_then(|value| value.bytes_value())
                        .map(|bytes| bytes.view_mode.clone());
                    this.bitmap_override = bitmap_override_for(mode.as_ref());
                    cx.notify();
                }
                ServerEvent::ValueUpdated => {
                    // After a successful Save the right-pane snapshot
                    // is stale (the bytes we captured are now an
                    // ex-version). Dismiss the diff so the user lands
                    // back on the live editor.
                    this.close_diff_session(cx);
                    this.sync_ttl_countdown(cx);
                }
                ServerEvent::RenameTargetExists(old, new) => {
                    // RENAMENX hit an existing destination — stash it so the
                    // next render (which has a Window) opens the overwrite
                    // confirm dialog.
                    this.pending_overwrite_confirm = Some((old.clone(), new.clone()));
                    cx.notify();
                }
                ServerEvent::ValueSaveConflict { key, draft } => {
                    // The CAS save was refused — same stash-then-render
                    // dance as the rename overwrite; the dialog re-sends
                    // the carried draft, not the (reloaded) editor text.
                    this.pending_save_conflict = Some((key.clone(), draft.clone()));
                    cx.notify();
                }
                ServerEvent::ValueDeleteConflict { key } => {
                    this.pending_delete_conflict = Some(key.clone());
                    cx.notify();
                }
                // The link went down or came back: the empty state and the
                // link panel trade places.
                ServerEvent::ConnectionHealthChanged => cx.notify(),
                ServerEvent::ServerInfoUpdated => {
                    // Read-only toggled — refresh the flag and re-render so the
                    // toolbar (Save / TTL disabled state, the size lock glyph)
                    // reflects it immediately instead of on the next paint. The
                    // bitmap editor caches read-only at construction, so drop it
                    // here to force a rebuild with the new flag on the next
                    // render (the kv-table editors re-read it themselves).
                    this.readonly = server_state.read(cx).readonly();
                    this.bitmap_editor.take();
                    this.sync_ttl_countdown(cx);
                    cx.notify();
                }
                ServerEvent::EditionActionTriggered(action) => match action {
                    EditorAction::UpdateTtl => {
                        this.should_enter_ttl_edit_mode = Some(true);
                        cx.notify();
                    }
                    EditorAction::Reload => {
                        if this.has_unsaved_edits(cx) {
                            this.pending_reload_confirm = true;
                            cx.notify();
                        } else {
                            this.reload(cx);
                        }
                    }
                    // From the key tree's right-click (already gated by
                    // Capability::RenameKey in emit_editor_action). No Window
                    // here — stash and open on the next render.
                    EditorAction::Rename => {
                        this.pending_rename_dialog = true;
                        cx.notify();
                    }
                    EditorAction::PersistTtl => {
                        this.persist_current_key_ttl(cx);
                    }
                    _ => {}
                },
                _ => {}
            }),
        );

        // Subscribe to TTL input events for Enter key and blur
        subscriptions.push(cx.subscribe_in(
            &ttl_input_state,
            window,
            |view, _state, event, window, cx| match &event {
                InputEvent::PressEnter { .. } => {
                    view.handle_update_ttl(window, cx);
                }
                InputEvent::Blur => {
                    view.ttl_edit_mode = false;
                    cx.notify();
                }
                _ => {}
            },
        ));

        let readonly = server_state.read(cx).readonly();
        info!("Creating new editor view");

        let mut editor = Self {
            auto_refresh_task: None,
            auto_refresh_interval_sec: 0,
            ttl_countdown_key: None,
            ttl_countdown_task: None,
            #[cfg(test)]
            ttl_countdown_ticks: 0,
            server_state,
            collection_table: None,
            bytes_editor: None,
            hll_editor: None,
            bitmap_editor: None,
            bitmap_override: None,
            geo_map: None,
            zset_map_mode: false,
            zset_is_geo: None,
            geo_probe_task: None,
            stream_editor: None,
            timeseries_editor: None,
            probabilistic_editor: None,
            vector_set_editor: None,
            array_editor: None,
            readonly,
            pending_save_conflict: None,
            pending_delete_conflict: None,
            ttl_edit_mode: false,
            ttl_input_state,
            focus_handle: cx.focus_handle(),
            rename_input_state,
            placeholders,
            pending_overwrite_confirm: None,
            pending_rename_dialog: false,
            pending_reload_confirm: false,
            last_dirty_emitted: false,
            collection_dirty_subscription: None,
            should_enter_ttl_edit_mode: None,
            _subscriptions: subscriptions,
            selected_key_at: None,
            loading_reveal_task: None,
            diff_session: None,
            diff_view: None,
            guide_pane_width: Rc::new(Cell::new(None)),
        };
        editor.sync_ttl_countdown(cx);
        editor
    }

    /// Open a diff session against the history version at `idx`. No-op
    /// if the index is out of bounds, the current key has no bytes
    /// editor, or the bytes editor is still loading — better to silently
    /// skip than show an empty diff that confuses the user.
    fn open_diff_session(&mut self, idx: u32, cx: &mut Context<Self>) {
        let Some(bytes_editor) = self.bytes_editor.clone() else {
            return;
        };
        let (raw_reference, reference_at, is_redis_json) = {
            let server_state = self.server_state.read(cx);
            let Some(key) = server_state.key() else { return };
            let entry = server_state
                .value_history_for(&key)
                .and_then(|history| history.get(idx as usize))
                .cloned();
            let Some(entry) = entry else { return };
            // Detect RedisJSON keys explicitly — for plain String keys
            // whose payload happens to be valid JSON, the diff view
            // re-checks by parsing the bytes itself, so we don't need
            // the bytes-editor's private `is_json_value` flag here.
            let is_redis_json = server_state.value().map(|v| v.is_redis_json()).unwrap_or(false);
            (entry.bytes, entry.at, is_redis_json)
        };

        // Snapshot the current editor bytes — going through
        // `value_bytes_for_save` would also pull pending hex-edit
        // changes, which is what we want for the right pane.
        let (reference_bytes, current_bytes) = bytes_editor.update(cx, |state, cx| {
            let current = match state.value_bytes_for_save(cx) {
                Some(Ok(b)) => bytes::Bytes::from(b),
                // Fall back to the rendered text on hex-parse errors —
                // the diff is still informative, just textually shaped.
                Some(Err(_)) | None => bytes::Bytes::from(state.value(cx).to_string()),
            };
            let reference = match state.decode_wrapped_history(raw_reference.as_ref(), cx) {
                HistoryTextPayload::Decoded(decoded) => Some(bytes::Bytes::from(decoded.to_string().into_bytes())),
                HistoryTextPayload::Incompatible => None,
                HistoryTextPayload::Raw => Some(raw_reference),
            };
            (reference, current)
        });
        let Some(reference_bytes) = reference_bytes else {
            self.server_state.update(cx, |state, cx| {
                state.emit_warning_notification(i18n_editor(cx, "wrapper_history_mismatch"), cx);
            });
            return;
        };

        let session = DiffSession {
            history_idx: idx,
            reference_bytes,
            reference_at,
            current_bytes,
            is_json: is_redis_json,
            reference_label: None,
        };

        // Build the view eagerly so the close-callback can capture a
        // WeakEntity of ZedisEditor (closure must outlive this fn).
        let editor_weak = cx.entity().downgrade();
        let on_close: DiffCloseCallback = std::sync::Arc::new(move |_w, cx| {
            if let Some(editor) = editor_weak.upgrade() {
                editor.update(cx, |this, cx| this.close_diff_session(cx));
            }
        });
        let view = cx.new(|cx| ZedisValueDiff::new(session.clone(), on_close, cx));

        self.diff_session = Some(session);
        self.diff_view = Some(view);
        cx.notify();
    }

    /// Close any active diff session. Safe to call when none is open.
    /// Triggered by the Close button in the diff view, by a save, and
    /// by key / server switches (via the existing subscriptions).
    fn close_diff_session(&mut self, cx: &mut Context<Self>) {
        let had_session = self.diff_session.take().is_some();
        let had_view = self.diff_view.take().is_some();
        if had_session || had_view {
            cx.notify();
        }
    }
    fn start_auto_refresh(&mut self, auto_refresh_interval_sec: Option<u64>, cx: &mut Context<Self>) {
        let auto_refresh_interval_sec = auto_refresh_interval_sec.unwrap_or(0);
        self.auto_refresh_interval_sec = auto_refresh_interval_sec;
        if auto_refresh_interval_sec == 0 {
            self.auto_refresh_task = None;
            cx.notify();
            return;
        }
        let server_state = self.server_state.clone();
        self.auto_refresh_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(auto_refresh_interval_sec))
                    .await;
                let Ok(paused) = this.read_with(cx, |editor, cx| editor.has_unsaved_edits(cx)) else {
                    break;
                };
                if paused {
                    continue;
                }
                server_state.update(cx, move |state, cx| {
                    // Nobody is looking: a background tab, or an app left
                    // unattended. The key tree's refresh, the heartbeat and
                    // the sampling panels wait then too (ADR 5).
                    if state.is_background() {
                        return;
                    }
                    let key = state.key().unwrap_or_default();
                    if key.is_empty() {
                        return;
                    }
                    info!(key = key.as_str(), "auto refresh value");
                    state.reload_value(key, cx);
                });
            }
        }));
        cx.notify();
    }

    /// Check if a key was selected recently (within threshold)
    /// Used to prevent showing loading indicator immediately after selection
    fn is_selected_key_recently(&self) -> bool {
        self.selected_key_at
            .map(|t| t.elapsed() < pacing::EDITOR_LOADING_REVEAL_DELAY)
            .unwrap_or(false)
    }

    /// Notify after the delay so a still-pending first load can show
    /// its skeleton. A faster GET drops this task on `ValueLoaded`.
    fn schedule_loading_reveal(&mut self, cx: &mut Context<Self>) {
        let delay = pacing::EDITOR_LOADING_REVEAL_DELAY;
        self.loading_reveal_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                this.loading_reveal_task.take();
                cx.notify();
            });
        }));
    }
    /// Handle TTL update when user submits new value
    fn handle_update_ttl(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.server_state.clone().read(cx).key().unwrap_or_default();
        if key.is_empty() {
            return;
        }

        let ttl = format_ttl_string(&self.ttl_input_state.read(cx).value());
        // `0` or `500ms` would reach `EXPIRE key 0`, which deletes the key.
        // Keep the field open with the reason instead of sending that; `-1` /
        // `persist` remove the expiry via `PERSIST`.
        if !ttl.is_empty() && !is_persist_ttl_input(&ttl) && ttl_secs(&ttl).is_none() {
            self.server_state.update(cx, |state, cx| {
                state.emit_error_notification(i18n_common(cx, "ttl_invalid"), cx);
            });
            return;
        }
        self.close_ttl_field(window, cx);

        self.server_state.update(cx, move |state, cx| {
            state.update_key_ttl(key, ttl.into(), cx);
        });
        cx.notify();
    }

    /// Starts or cancels the zero-network 1s repaint timer for open keys whose
    /// remaining TTL is at most [`pacing::SHORT_TTL_COUNTDOWN_MAX_SECS`].
    pub(super) fn sync_ttl_countdown(&mut self, cx: &mut Context<Self>) {
        let target = {
            let state = self.server_state.read(cx);
            state
                .key()
                .zip(state.value())
                .filter(|(_, value)| {
                    !value.is_pending_first_load()
                        && value.expire_at.is_some_and(|at| at > 0)
                        && value
                            .ttl()
                            .is_some_and(|ttl| (0..=pacing::SHORT_TTL_COUNTDOWN_MAX_SECS).contains(&ttl.as_secs()))
                })
                .map(|(key, value)| (key, value.expire_at))
        };
        if target == self.ttl_countdown_key && (target.is_none() || self.ttl_countdown_task.is_some()) {
            return;
        }
        self.ttl_countdown_key = target.clone();
        if target.is_none() {
            self.ttl_countdown_task = None;
            return;
        }
        self.ttl_countdown_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(pacing::SHORT_TTL_COUNTDOWN_INTERVAL)
                    .await;
                let keep_running = this
                    .update(cx, |this, cx| {
                        #[cfg(test)]
                        {
                            this.ttl_countdown_ticks += 1;
                        }
                        let remaining = this
                            .server_state
                            .read(cx)
                            .value()
                            .filter(|v| !v.is_pending_first_load())
                            .and_then(|v| v.ttl())
                            .map(|d| d.as_secs());
                        match remaining {
                            Some(secs) if (0..=pacing::SHORT_TTL_COUNTDOWN_MAX_SECS).contains(&secs) => {
                                cx.notify();
                                true
                            }
                            Some(-2) => {
                                cx.notify();
                                this.ttl_countdown_key = None;
                                this.ttl_countdown_task = None;
                                false
                            }
                            _ => {
                                this.ttl_countdown_key = None;
                                this.ttl_countdown_task = None;
                                false
                            }
                        }
                    })
                    .unwrap_or(false);
                if !keep_running {
                    break;
                }
            }
        }));
    }

    /// Leave TTL edit mode after a TTL was set. The field leaves the tree,
    /// and with it the focus if it held it — after which no shortcut reached
    /// its handler until something was clicked: ⌘N did nothing after a TTL
    /// set with Return. The editor takes the focus then; when the field
    /// closes because the focus went elsewhere (`Blur`), it stays there.
    fn close_ttl_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .ttl_input_state
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
        {
            self.focus_handle.focus(window, cx);
        }
        self.ttl_edit_mode = false;
    }

    /// Drop the selected key's expiry (`PERSIST`) from the TTL dropdown.
    fn persist_current_key_ttl(&mut self, cx: &mut Context<Self>) {
        let key = self.server_state.read(cx).key().unwrap_or_default();
        if key.is_empty() {
            return;
        }
        self.ttl_edit_mode = false;
        self.server_state.update(cx, |state, cx| {
            state.persist_key_ttl(key, cx);
        });
        cx.notify();
    }

    /// Delete the currently selected key with confirmation dialog (or
    /// immediately on non-PROD servers when `skip_confirm` is true).
    fn delete_key(&mut self, skip_confirm: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.server_state.read(cx).is_write_locked() {
            let editor = cx.entity().downgrade();
            confirm_unlock_writes(self.server_state.clone(), None, None, window, cx, move |window, cx| {
                if let Some(editor) = editor.upgrade() {
                    editor.update(cx, |this, cx| this.delete_key(skip_confirm, window, cx));
                }
            });
            return;
        }
        if !self.server_state.read(cx).can(Capability::DeleteKey) {
            return;
        }
        let Some(key) = self.server_state.read(cx).key() else {
            return;
        };

        let server_state = self.server_state.clone();
        let server_id = self.server_state.read(cx).server_id().to_string();
        let high_risk = get_server(&server_id).is_ok_and(|server| server.is_high_risk_tag());
        if skip_confirm && !high_risk {
            server_state.update(cx, move |state, cx| {
                state.delete_select_key(key, cx);
            });
            return;
        }
        let name = key.clone();
        confirm_delete_key(&server_id, &name, window, cx, move |_window, cx| {
            let key = key.clone();
            server_state.update(cx, move |state, cx| {
                state.delete_select_key(key, cx);
            });
        });
    }
    fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.server_state.read(cx).key() else {
            return;
        };
        self.server_state.update(cx, move |state, cx| {
            state.reload_value(key, cx);
        });
    }

    /// Pull entry `idx` out of the current key's history and push its bytes
    /// into the bytes editor. The user then reviews and Saves as usual —
    /// we don't auto-SET so binary or sensitive rollbacks stay deliberate.
    fn load_history_entry(&mut self, idx: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bytes_editor) = self.bytes_editor.clone() else {
            return;
        };
        let bytes = {
            let server_state = self.server_state.read(cx);
            let Some(key) = server_state.key() else { return };
            server_state
                .value_history_for(&key)
                .and_then(|history| history.get(idx as usize))
                .map(|entry| entry.bytes.clone())
        };
        let Some(bytes) = bytes else { return };
        bytes_editor.update(cx, |state, cx| {
            state.load_bytes_into_editor(bytes, window, cx);
        });
    }
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.server_state.read(cx).is_write_locked() {
            let editor = cx.entity().downgrade();
            confirm_unlock_writes(self.server_state.clone(), None, None, window, cx, move |window, cx| {
                if let Some(editor) = editor.upgrade() {
                    editor.update(cx, |this, cx| this.save(window, cx));
                }
            });
            return;
        }
        if let Some(editor) = self.bytes_editor.clone() {
            editor.update(cx, |state, cx| {
                let _ = state.save(true, window, cx);
            });
        } else if self.readonly {
            let reason_key = self.server_state.read(cx).readonly_reason_key();
            self.server_state.update(cx, |state, cx| {
                state.emit_warning_notification(i18n_common(cx, reason_key), cx);
            });
        }
    }
    /// Open the inline TTL editor, which always reads a countdown
    /// (`EXPIRE`). An absolute deadline goes through
    /// [`Self::open_expire_at_dialog`] instead — a date and a time do not
    /// fit in a key-bar field, and a calendar beats typing a timestamp.
    fn enter_ttl_edit_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server_state = self.server_state.read(cx);
        let Some(value) = server_state.value() else {
            return;
        };
        let is_busy = value.is_busy();
        if is_busy {
            return;
        }
        let value = ttl_field_text(value.ttl());
        let placeholder = TTL_DURATION_EXAMPLE;
        self.ttl_edit_mode = true;
        self.ttl_input_state.update(cx, move |state, cx| {
            state.set_placeholder(placeholder, window, cx);
            state.set_value(value, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }
    /// Save the current string value's raw bytes to a user-chosen file.
    /// Binary-safe: writes exactly what `GET` returned, no decoding.
    fn export_value_to_file(&mut self, cx: &mut Context<Self>) {
        let state = self.server_state.read(cx);
        let Some(key) = state.key() else {
            return;
        };
        let Some(bytes_value) = state.value().and_then(|v| v.bytes_value()) else {
            return;
        };
        let bytes = bytes_value.bytes.to_vec();
        let suggested = suggested_value_filename(key.as_ref(), bytes_value.format);
        let server_state = self.server_state.clone();
        let success = i18n_editor(cx, "value_exported");
        let error = i18n_editor(cx, "export_value_failed");
        export_to_file(cx, server_state, bytes, &suggested, success, error);
    }

    /// Pick a file and overwrite the current string value with its bytes.
    /// Reuses the regular save path (`SET … KEEPTTL` + local write history),
    /// so a failed write rolls back and the change is diffable/undoable.
    fn import_value_from_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.server_state.read(cx).is_write_locked() {
            let editor = cx.entity().downgrade();
            confirm_unlock_writes(self.server_state.clone(), None, None, window, cx, move |window, cx| {
                if let Some(editor) = editor.upgrade() {
                    editor.update(cx, |this, cx| this.import_value_from_file(window, cx));
                }
            });
            return;
        }
        if self.readonly {
            return;
        }
        // The key the import was asked for. The picker is not modal on every
        // platform (macOS's panel lets the tree be clicked), and reading the
        // selection when the file came back wrote it to whichever key was
        // open by then — with that key's own value as the CAS baseline, so
        // the write went through.
        let Some(target) = self.server_state.read(cx).key() else {
            return;
        };
        let picked = open_file(cx, "", MAX_IMPORT_VALUE_BYTES);
        cx.spawn(async move |this, cx| {
            let Some(picked) = picked.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| match picked {
                Ok(file) => {
                    if this.server_state.read(cx).key().as_ref() != Some(&target) {
                        this.server_state.update(cx, |state, cx| {
                            state.emit_warning_notification(i18n_editor(cx, "import_value_key_changed"), cx);
                        });
                        return;
                    }
                    // Import-from-file is still a save of this loaded value —
                    // the CAS guard applies the same way as a typed edit.
                    this.server_state
                        .update(cx, |state, cx| state.update_value_bytes(target, file.bytes, false, cx));
                }
                Err(PickFailure::TooLarge { .. }) => {
                    this.server_state.update(cx, |state, cx| {
                        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                        let limit = format_size(MAX_IMPORT_VALUE_BYTES, DECIMAL);
                        let message = t!(IMPORT_VALUE_TOO_LARGE, limit = limit, locale = locale).to_string();
                        state.emit_error_notification(message.into(), cx);
                    });
                }
                Err(PickFailure::Unreadable(e)) => {
                    this.server_state.update(cx, |state, cx| {
                        state.emit_error_notification(
                            format!("{}: {e}", i18n_editor(cx, "import_value_failed")).into(),
                            cx,
                        );
                    });
                }
            });
        })
        .detach();
    }

    /// Probe whether the current sorted set holds GEO data (via `GEOPOS`
    /// on the first members) so the Map toggle only appears for
    /// geospatial sets. No-op unless the loaded value is a ZSET.
    fn probe_zset_geo(&mut self, cx: &mut Context<Self>) {
        let state = self.server_state.read(cx);
        if state.value().map(|v| v.key_type()) != Some(KeyType::Zset) {
            self.geo_probe_task.take();
            return;
        }
        let server_id = state.server_id().to_string();
        let db = state.db();
        let Some(key) = state.key().map(|k| k.to_string()) else {
            return;
        };
        self.geo_probe_task = Some(cx.spawn(async move |this, cx| {
            let is_geo = zset_looks_geo(&ServerDb::new(server_id, db), &key).await;
            let _ = this.update(cx, |this, cx| {
                this.zset_is_geo = Some(is_geo);
                cx.notify();
            });
        }));
    }

    fn collection_editor_table(
        &mut self,
        key_type: KeyType,
        init: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> Entity<ZedisKvTable>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ZedisKvTable> {
        if let Some((active_type, table)) = &self.collection_table
            && *active_type == key_type
        {
            return table.clone();
        }
        let table = init(self, window, cx);
        self.collection_dirty_subscription =
            Some(cx.subscribe(&table, |this, _, event: &KvTableEvent, cx| match event {
                KvTableEvent::FormDirtyChanged => {
                    this.emit_dirty_changed_if_toggled(cx);
                    cx.notify();
                }
            }));
        self.collection_table = Some((key_type, table.clone()));
        table
    }

    /// Clean up unused editors when switching between key types
    fn reset_editors(&mut self, key_type: KeyType, cx: &mut Context<Self>) {
        let mut removed_dirty_source = false;
        if key_type != KeyType::String {
            removed_dirty_source |= self.bytes_editor.take().is_some();
            let _ = self.hll_editor.take();
            let _ = self.bitmap_editor.take();
            self.bitmap_override = None;
        }
        if self
            .collection_table
            .as_ref()
            .is_some_and(|(active, _)| *active != key_type)
        {
            removed_dirty_source |= self.collection_table.take().is_some();
            self.collection_dirty_subscription = None;
        }
        if removed_dirty_source && self.last_dirty_emitted {
            let editor = cx.entity().downgrade();
            cx.defer(move |cx| {
                if let Some(editor) = editor.upgrade() {
                    editor.update(cx, |this, cx| this.emit_dirty_changed_if_toggled(cx));
                }
            });
        }
        if key_type != KeyType::Zset {
            let _ = self.geo_map.take();
            self.zset_map_mode = false;
            self.zset_is_geo = None;
            let _ = self.geo_probe_task.take();
        }
        if key_type != KeyType::Stream {
            let _ = self.stream_editor.take();
        }
        if key_type != KeyType::TimeSeries {
            let _ = self.timeseries_editor.take();
        }
        if !matches!(key_type, KeyType::Probabilistic(_)) {
            let _ = self.probabilistic_editor.take();
        }
        if key_type != KeyType::Vectorset {
            let _ = self.vector_set_editor.take();
        }
        if key_type != KeyType::Array {
            let _ = self.array_editor.take();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ZedisEditor;
    use super::guide::{ACT_HINTS, EMPTY_NEW_KEY_ID, FIND_HINTS, is_single_column};
    use super::{
        bitmap_override_for, format_ttl_string, suggested_value_filename, ttl_field_text, value_export_extension,
    };
    use crate::helpers::{hot_key_table, pacing, unix_ts};
    use crate::states::{DataFormat, ServerEvent, ViewMode, ZedisServerState, i18n_bitmap};
    use crate::test_support::{EventLog, init_ui, record_events, take_events};
    use gpui::{AppContext, TestAppContext, px, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;
    use std::time::Duration;
    use zedis_core::validate::ttl_secs;

    /// How many times the value was read again, by the editor's own auto
    /// refresh, in the events since `log` was last taken.
    fn reloads(log: &EventLog) -> usize {
        take_events(log)
            .iter()
            .filter(|event| event.as_str() == "TaskStarted(ReloadValue)")
            .count()
    }

    /// A value's auto refresh reads it again on its interval while its tab is
    /// in front, and not while nobody is looking — the key tree's refresh,
    /// the heartbeat and the sampling panels already wait then (ADR 5), and a
    /// server billed per command was still sent a read a second.
    #[gpui::test]
    fn a_values_auto_refresh_waits_while_its_tab_is_in_the_background(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| {
            state.select("scratch".into(), 0, cx);
            state.select_key("watched".into(), cx);
        });
        let mut editor = None;
        cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
            editor = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        let editor = editor.expect("the window built the editor");
        let log = record_events(cx, &server_state);
        editor.update(cx, |editor, cx| editor.start_auto_refresh(Some(1), cx));

        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(reloads(&log), 1, "in front, on its interval");

        server_state.update(cx, |state, _| state.set_background(true));
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
        assert_eq!(reloads(&log), 0, "not in a background tab");

        server_state.update(cx, |state, _| state.set_background(false));
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(reloads(&log), 1, "and again once it is in front");
    }

    /// Whether the empty editor offers *New key*, with the connection
    /// read-only or not.
    fn offers_new_key(cx: &mut TestAppContext, read_only: bool) -> bool {
        let server_state = cx.new(|_| ZedisServerState::default());
        if read_only {
            server_state.update(cx, |state, cx| state.toggle_readonly(cx));
        }
        let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
            Root::new(view, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find(EMPTY_NEW_KEY_ID).is_some()
        })
        .expect("the window is open")
    }

    /// The empty editor offers *New key* only where a key can be created.
    /// On a read-only connection — a Redis user that may not write, an entry
    /// set read-only, a read-only bridge account — the press did nothing,
    /// while the tree's own button was grey and said why.
    #[gpui::test]
    fn the_empty_editor_offers_new_key_only_where_one_can_be_created(cx: &mut TestAppContext) {
        init_ui(cx);
        assert!(offers_new_key(cx, false), "a connection that may write is offered it");
        assert!(!offers_new_key(cx, true), "a read-only one is not");
    }

    /// Every shortcut description and tree tip on the no-key screen must
    /// register a distinct `Role::Label` node (duplicate global element IDs
    /// panic GPUI debug builds when OS Accessibility is active and drop the
    /// duplicate labels in release builds), while `Kbd::label` shortcut chips
    /// expose their rendered text through `test_support::texts`.
    #[gpui::test]
    fn the_no_key_screen_exposes_unique_label_nodes_for_all_hints_and_tips(cx: &mut TestAppContext) {
        use crate::helpers::hot_key_label;
        use crate::states::i18n_shortcuts;
        use gpui::Role;
        use gpui_kit::base::test_support::texts;
        use gpui_kit::test::TestQueryExt;

        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let handle = cx.open_window(size(px(900.), px(640.)), |window, cx| {
            let view = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
            Root::new(view, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let labels = window.find_all_by_role(Role::Label);
            let values: Vec<&str> = labels.iter().filter_map(|node| node.value()).collect();
            let observed_texts = texts(window);
            let kbd_values: Vec<&str> = observed_texts.iter().map(|node| node.text()).collect();
            let expected_hints: Vec<String> = FIND_HINTS
                .iter()
                .chain(&ACT_HINTS)
                .filter_map(|id| hot_key_label(id))
                .collect();
            for chord in &expected_hints {
                assert!(
                    kbd_values.contains(&chord.as_str()),
                    "missing shortcut chip {chord:?} in observed text nodes: {kbd_values:?}"
                );
            }
            for id in FIND_HINTS.iter().chain(&ACT_HINTS) {
                if hot_key_label(id).is_some() {
                    let desc = i18n_shortcuts(cx, id);
                    assert!(
                        values.contains(&desc.as_ref()),
                        "missing shortcut description {desc:?} in Role::Label nodes: {values:?}"
                    );
                }
            }
            // Title + hint + Shortcuts heading + expected_hints descriptions + Tips heading + 4 tips
            let min_expected = 4 + expected_hints.len() + 4;
            assert!(
                labels.len() >= min_expected,
                "expected at least {min_expected} distinct Role::Label nodes, got {}: {values:?}",
                labels.len()
            );
            let panels_tip = values
                .iter()
                .find(|v| v.contains("sidebar"))
                .expect("panels tip should be present");
            assert!(
                !panels_tip.contains("⌘ K"),
                "panels tip hotkey must use non-breaking space instead of splitting across lines: {panels_tip:?}"
            );
        })
        .expect("the window is open");
    }

    #[gpui::test]
    fn no_key_screen_wraps_guide_card_inside_scroll_container_at_minimum_size_and_enlarged_font(
        cx: &mut TestAppContext,
    ) {
        use gpui::{ScrollDelta, point};

        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let handle = cx.open_window(size(px(450.), px(525.)), |window, cx| {
            window.set_rem_size(px(18.));
            let view = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
            Root::new(view, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let scroll = window.find("editor-no-key-scroll");
            assert!(
                scroll.bounds().size.height <= px(525.),
                "scroll container must fit inside viewport: {:?}",
                scroll.bounds()
            );
            let before_y = window.find("empty-guide-tip-panels").bounds().origin.y;
            window.scroll(
                "editor-no-key-scroll",
                ScrollDelta::Pixels(point(px(0.), px(-200.))),
                cx,
            );
            window.render_frame(cx);
            let after_y = window.find("empty-guide-tip-panels").bounds().origin.y;
            assert!(
                after_y < before_y,
                "scrolling down should move bottom tip into view: before={before_y:?}, after={after_y:?}"
            );
        })
        .expect("the window is open");
    }

    /// A viewer chosen on the status bar decides between the bitmap grid
    /// and the bytes: Plain and Hex leave the grid, Auto gives the choice
    /// back to the heuristic (#224).
    #[test]
    fn a_viewer_picked_on_the_status_bar_leaves_the_bitmap_grid() {
        assert_eq!(bitmap_override_for(Some(&ViewMode::Hex)), Some(false));
        assert_eq!(bitmap_override_for(Some(&ViewMode::Plain)), Some(false));
        assert_eq!(bitmap_override_for(Some(&ViewMode::Auto)), None);
        assert_eq!(bitmap_override_for(None), None);
    }

    /// The no-key screen draws each id's shortcut and, as its description,
    /// the `shortcuts.` entry of the same name — the one the ⌘/ overlay uses.
    #[test]
    fn the_no_key_screen_lists_hot_keys_under_their_own_descriptions() {
        for id in FIND_HINTS.iter().chain(&ACT_HINTS) {
            let description = hot_key_table()
                .iter()
                .find(|hot_key| hot_key.id == *id)
                .and_then(|hot_key| hot_key.reference)
                .map(|(_, description)| description);
            assert_eq!(description, Some(*id), "`{id}` is not a hot key described as itself");
        }
    }

    #[test]
    fn the_ttl_field_opens_with_the_time_left_in_a_form_it_reads_back() {
        let text = ttl_field_text(Some(jiff::SignedDuration::from_secs(5405)));
        assert_eq!(text.as_ref(), "1h 30m 5s");
        assert_eq!(ttl_secs(&format_ttl_string(&text)), Some(5405));
        // A year-scale TTL stays compact and parseable — humantime would
        // open as `11months 18days…` and the field would clip it.
        let long = 353 * 86_400 + 12 * 3_600;
        let text = ttl_field_text(Some(jiff::SignedDuration::from_secs(long)));
        assert_eq!(text.as_ref(), "353d 12h");
        assert_eq!(ttl_secs(&format_ttl_string(&text)), Some(long as u64));
        // No TTL (-1), a missing key (-2) and none at all open empty.
        assert!(ttl_field_text(Some(jiff::SignedDuration::from_secs(-1))).is_empty());
        assert!(ttl_field_text(Some(jiff::SignedDuration::from_secs(-2))).is_empty());
        assert!(ttl_field_text(None).is_empty());
    }

    #[test]
    fn pending_load_shows_skeleton_after_the_delay() {
        assert!(!super::pending_load_shows_skeleton(true));
        assert!(super::pending_load_shows_skeleton(false));
    }

    #[test]
    fn export_filename_is_sanitized_with_extension() {
        assert_eq!(
            suggested_value_filename("user:1/avatar", DataFormat::Png),
            "user_1_avatar.png"
        );
        assert_eq!(suggested_value_filename("plain", DataFormat::Json), "plain.json");
    }

    #[test]
    fn export_extension_falls_back_to_bin() {
        assert_eq!(value_export_extension(DataFormat::Bytes), "bin");
        assert_eq!(value_export_extension(DataFormat::Gzip), "gz");
    }

    #[test]
    fn guide_breakpoint_stacks_in_narrow_or_enlarged_panes() {
        assert!(is_single_column(px(450.), px(14.)));
        assert!(is_single_column(px(399.), px(18.)));
        assert!(is_single_column(px(450.), px(18.)));
        assert!(!is_single_column(px(690.), px(14.)));
        assert!(!is_single_column(px(639.), px(18.)));
    }

    /// Paired shortcut cells on the same row must share `bounds().origin.y`
    /// even when a localized description (e.g. `de` locale or "Multi-database
    /// search") wraps onto multiple lines, and subsequent rows must advance
    /// below the tallest cell in the row.
    #[gpui::test]
    fn paired_shortcut_rows_stay_aligned_when_labels_wrap(cx: &mut TestAppContext) {
        use crate::helpers::hot_key_label;
        use crate::states::ZedisGlobalStore;

        init_ui(cx);
        for locale in ["en", "de"] {
            cx.update(|cx| {
                let store = cx.global::<ZedisGlobalStore>().clone();
                store.update(cx, |state, _| state.set_locale(locale.to_string()));
            });
            let server_state = cx.new(|_| ZedisServerState::default());
            let handle = cx.open_window(size(px(560.), px(680.)), |window, cx| {
                window.set_rem_size(px(14.));
                let view = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
                Root::new(view, window, cx)
            });
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                let scroll_bounds = window.find("editor-no-key-scroll").bounds();
                let mut prev_row_bottom: Option<gpui::Pixels> = None;
                let mut max_row_height = px(0.);
                let mut min_row_height = px(10_000.);

                for (left_id, right_id) in FIND_HINTS.iter().zip(&ACT_HINTS) {
                    assert!(
                        hot_key_label(left_id).is_some() && hot_key_label(right_id).is_some(),
                        "desktop build should render both hints on row ({left_id}, {right_id})"
                    );
                    let left = window.find(format!("empty-guide-hint-{left_id}")).bounds();
                    let right = window.find(format!("empty-guide-hint-{right_id}")).bounds();
                    assert_eq!(
                        left.origin.y, right.origin.y,
                        "locale `{locale}` row ({left_id}, {right_id}) misaligned: left={left:?}, right={right:?}"
                    );
                    assert!(
                        left.right() < right.left(),
                        "locale `{locale}` cells overlap on ({left_id}, {right_id}): left={left:?}, right={right:?}"
                    );
                    assert!(
                        right.right() <= scroll_bounds.right(),
                        "locale `{locale}` cell clipped outside pane on {right_id}: right={right:?}, scroll={scroll_bounds:?}"
                    );
                    if let Some(prev_bottom) = prev_row_bottom {
                        assert!(
                            left.origin.y > prev_bottom,
                            "locale `{locale}` row ({left_id}, {right_id}) overlapped previous row: prev_bottom={prev_bottom:?}, y={:?}",
                            left.origin.y
                        );
                    }
                    let row_height = left.size.height.max(right.size.height);
                    max_row_height = max_row_height.max(row_height);
                    min_row_height = min_row_height.min(row_height);
                    prev_row_bottom = Some(left.bottom().max(right.bottom()));
                }
                assert!(
                    max_row_height > min_row_height,
                    "locale `{locale}` should wrap at least one hint label to exercise shared row growth"
                );
            })
            .expect("the window is open");
        }
    }

    /// Narrow panes (e.g. `960×600` default split or enlarged `18px` UI font)
    /// stack shortcuts into one column cleanly without horizontal clipping,
    /// including when a wide window is resized below the breakpoint.
    #[gpui::test]
    fn narrow_guide_stacks_to_one_column_and_adapts_on_resize(cx: &mut TestAppContext) {
        use crate::states::ZedisGlobalStore;

        init_ui(cx);
        cx.update(|cx| {
            let store = cx.global::<ZedisGlobalStore>().clone();
            store.update(cx, |state, _| state.set_locale("de".to_string()));
        });
        let server_state = cx.new(|_| ZedisServerState::default());
        let handle = cx.open_window(size(px(560.), px(760.)), |window, cx| {
            window.set_rem_size(px(14.));
            let view = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
            Root::new(view, window, cx)
        });
        let window_handle: gpui::AnyWindowHandle = handle.into();
        cx.update_window(window_handle, |_, window, cx| {
            window.render_frame(cx);
            let search = window.find("empty-guide-hint-search").bounds();
            let new_key = window.find("empty-guide-hint-new_key").bounds();
            assert_eq!(search.origin.y, new_key.origin.y, "wide pane starts in two columns");
        })
        .expect("the window is open");

        cx.simulate_window_resize(window_handle, size(px(399.), px(760.)));
        cx.update_window(window_handle, |_, window, cx| {
            window.set_rem_size(px(18.));
            window.render_frame(cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(window_handle, |_, window, cx| {
            window.render_frame(cx);
            let scroll_bounds = window.find("editor-no-key-scroll").bounds();
            let mut expected_x = None;
            let mut prev_bottom = None;
            for id in FIND_HINTS.iter().chain(&ACT_HINTS) {
                let bounds = window.find(format!("empty-guide-hint-{id}")).bounds();
                match expected_x {
                    None => expected_x = Some(bounds.origin.x),
                    Some(x) => assert_eq!(
                        bounds.origin.x, x,
                        "stacked single column should align {id} to shared x={x:?}: {bounds:?}"
                    ),
                }
                if let Some(bottom) = prev_bottom {
                    assert!(
                        bounds.origin.y > bottom,
                        "stacked hint {id} should sit strictly below previous cell: bottom={bottom:?}, bounds={bounds:?}"
                    );
                }
                assert!(
                    bounds.right() <= scroll_bounds.right(),
                    "stacked hint {id} clipped horizontally: bounds={bounds:?}, scroll={scroll_bounds:?}"
                );
                prev_bottom = Some(bounds.bottom());
            }
        })
        .expect("the window is open");
    }

    #[gpui::test]
    fn geo_zset_view_switch_round_trips_between_table_and_map(cx: &mut TestAppContext) {
        use crate::states::{KeyType, KvElement, RedisValue, RedisValueData, RedisZsetValue, ZedisServerState};
        use crate::test_support::init_ui;
        use gpui::{AppContext, size};
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt;
        use std::sync::Arc;

        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("geo:stores".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, _| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::Zset,
                data: Some(RedisValueData::Zset(Arc::new(RedisZsetValue::from_loaded(
                    vec![(KvElement::from_text("store:1"), 4069885360208904.0)],
                    1,
                    true,
                )))),
                ..Default::default()
            });
        });

        let mut editor = None;
        let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let view = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
            editor = Some(view.clone());
            Root::new(view, window, cx)
        });
        let editor = editor.expect("editor created");
        editor.update(cx, |editor, cx| {
            editor.zset_is_geo = Some(true);
            cx.notify();
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            assert!(window.try_find("zset-view-table").is_some());
            assert!(window.try_find("zset-view-map").is_some());
            assert_eq!(window.find("zset-view-table").checked(), Some(true));
            assert_eq!(window.find("zset-view-map").checked(), Some(false));
            window.click("zset-view-map", cx);
        })
        .expect("window is open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("zset-view-table").is_none());
            assert!(window.try_find("geo-fit").is_some());
            assert_eq!(window.find("geo-view-table").checked(), Some(false));
            assert_eq!(window.find("geo-view-map").checked(), Some(true));
            window.click("geo-view-table", cx);
        })
        .expect("window is open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("geo-view-table").is_none());
            assert_eq!(window.find("zset-view-table").checked(), Some(true));
            assert_eq!(window.find("zset-view-map").checked(), Some(false));
        })
        .expect("window is open");
    }

    #[gpui::test]
    fn binary_string_view_switch_round_trips_between_raw_and_bitmap(cx: &mut TestAppContext) {
        use crate::states::{DataFormat, KeyType, RedisBytesValue, RedisValue, RedisValueData, ZedisServerState};
        use crate::test_support::init_ui;
        use gpui::{AppContext, size};
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt;

        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("bitmap:flags".into(), cx));
        cx.run_until_parked();
        let mut raw = vec![0u8; 32];
        raw[0] = 0x80;
        raw[15] = 0x01;
        server_state.update(cx, |state, _| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::String,
                data: Some(RedisValueData::Bytes(std::sync::Arc::new(RedisBytesValue {
                    format: DataFormat::Bytes,
                    bytes: raw.into(),
                    ..Default::default()
                }))),
                size: 32,
                ..Default::default()
            });
        });

        let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let view = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
            Root::new(view, window, cx)
        });

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            // Opaque binary strings default to the hex viewer so raw blobs stay
            // readable first; the Raw | Bitmap switch enters Bitmap on click.
            assert!(window.try_find("bitmap-view-raw").is_none());
            assert_eq!(window.find("bytes-view-raw").checked(), Some(true));
            assert_eq!(window.find("bytes-view-bitmap").checked(), Some(false));
            window.click("bytes-view-bitmap", cx);
        })
        .expect("window is open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            assert!(window.try_find("bytes-view-raw").is_none());
            assert_eq!(window.find("bitmap-view-raw").checked(), Some(false));
            assert_eq!(window.find("bitmap-view-bitmap").checked(), Some(true));
            assert_eq!(
                window.find("bitmap-edit").label(),
                Some(i18n_bitmap(cx, "edit_bits").as_ref()),
                "Edit bits toggle must carry a readable label"
            );
            assert_eq!(window.find("bitmap-edit").checked(), None);
            window.click("bitmap-view-raw", cx);
        })
        .expect("window is open");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("bitmap-view-raw").is_none());
            assert_eq!(window.find("bytes-view-raw").checked(), Some(true));
            assert_eq!(window.find("bytes-view-bitmap").checked(), Some(false));
        })
        .expect("window is open");
    }

    #[gpui::test]
    fn diff_history_on_wrapped_key_decodes_reference_and_rejects_incompatible(cx: &mut TestAppContext) {
        use crate::connection::{RedisServer, ScriptedRespCarrier, register_test_server};
        use crate::states::{KeyType, RedisBytesValue, RedisValue, RedisValueData, ZedisServerState};
        use crate::test_support::init_ui;
        use bytes::Bytes;
        use gpui::{SharedString, size};
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt;
        use std::net::TcpListener;
        use std::time::{Duration, Instant as WallInstant};
        use zedis_core::codec::{WrapperLayer, encode_layers};

        init_ui(cx);
        cx.executor().allow_parking();
        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .expect("bind port")
            .port();
        let carrier = ScriptedRespCarrier::standalone("7.2.4");
        let _guard = register_test_server(
            RedisServer {
                port,
                ..Default::default()
            },
            carrier.clone(),
        );
        let server_id: SharedString = _guard.server_id().to_string().into();

        let layers = [
            WrapperLayer::Base64 {
                url_safe: false,
                padded: true,
            },
            WrapperLayer::Gzip,
        ];
        let v1_bytes = Bytes::from(encode_layers(&layers, br#"{"step":1}"#).expect("v1"));

        let mut v1_bv = RedisBytesValue {
            bytes: v1_bytes,
            ..Default::default()
        };
        v1_bv.detect_and_update(&server_id, "cfg:diff", 1000);

        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select(server_id, 0, cx));
        let deadline = WallInstant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if server_state.read_with(cx, |s, _| !s.version().is_empty() && !s.is_busy() && !s.scanning())
                || WallInstant::now() >= deadline
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        server_state.update(cx, |state, cx| state.select_key("cfg:diff".into(), cx));
        cx.run_until_parked();
        server_state.update(cx, |state, cx| {
            // Seed history[1] with unwrapped bytes via a real update, then seed
            // history[0] with v1 wrapped bytes by saving v2.
            state.show_value_for_test(RedisValue {
                key_type: KeyType::String,
                data: Some(RedisValueData::Bytes(std::sync::Arc::new(RedisBytesValue {
                    format: DataFormat::Text,
                    bytes: Bytes::from_static(b"unwrapped-raw"),
                    text: Some(SharedString::from("unwrapped-raw")),
                    ..Default::default()
                }))),
                ..Default::default()
            });
            state.update_value("cfg:diff".into(), "temp".into(), cx);
            state.show_value_for_test(RedisValue {
                key_type: KeyType::String,
                data: Some(RedisValueData::Bytes(std::sync::Arc::new(v1_bv))),
                ..Default::default()
            });
            state.update_value("cfg:diff".into(), "{\n  \"step\": 2\n}".into(), cx);
        });
        let set_deadline = WallInstant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            let sets = carrier
                .recorded_commands()
                .iter()
                .filter(|args| args.first().map(String::as_str) == Some("SET"))
                .count();
            if sets >= 2 || WallInstant::now() >= set_deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        let mut view = None;
        let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let editor = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
            view = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let editor = view.expect("open editor");
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .expect("render editor");

        // History index 0 is compatible `base64 -> gzip -> json`: DiffSession gets decoded JSON on both panes.
        editor.update(cx, |editor, cx| editor.open_diff_session(0, cx));
        editor.read_with(cx, |editor, _| {
            let session = editor.diff_session.as_ref().expect("diff session opened");
            assert_eq!(session.reference_bytes.as_ref(), b"{\n  \"step\": 1\n}");
            assert_eq!(session.current_bytes.as_ref(), b"{\n  \"step\": 2\n}");
        });

        editor.update(cx, |editor, cx| editor.close_diff_session(cx));

        // History index 1 is incompatible unwrapped text: diff session must not open with mismatched raw bytes.
        editor.update(cx, |editor, cx| editor.open_diff_session(1, cx));
        editor.read_with(cx, |editor, _| {
            assert!(editor.diff_session.is_none(), "incompatible history must not open diff");
        });
    }

    #[gpui::test]
    fn auto_refresh_pauses_while_dirty_and_resumes_after_revert(cx: &mut TestAppContext) {
        use crate::states::{KeyType, RedisBytesValue, RedisValue, RedisValueData, ServerEvent, i18n_editor};
        use std::sync::Arc;

        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| {
            state.select("scratch".into(), 0, cx);
            state.select_key("watched".into(), cx);
        });
        cx.run_until_parked();
        server_state.update(cx, |state, _| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::String,
                data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                    format: DataFormat::Text,
                    bytes: "initial".into(),
                    text: Some("initial".into()),
                    ..Default::default()
                }))),
                ..Default::default()
            });
        });

        let mut editor = None;
        let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let view = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
            editor = Some(view.clone());
            Root::new(view, window, cx)
        });
        let editor = editor.expect("the window built the editor");
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        })
        .expect("window open");
        cx.run_until_parked();

        let log = record_events(cx, &server_state);
        editor.update(cx, |editor, cx| editor.start_auto_refresh(Some(2), cx));

        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert_eq!(reloads(&log), 1, "clean auto refresh runs on schedule");

        // Re-seed clean bytes value and enter dirty edit state.
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(RedisValue {
                key_type: KeyType::String,
                data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                    format: DataFormat::Text,
                    bytes: "initial".into(),
                    text: Some("initial".into()),
                    ..Default::default()
                }))),
                ..Default::default()
            });
            cx.emit(ServerEvent::ValueLoaded);
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let editor_state = editor
                .read(cx)
                .bytes_editor_for_test()
                .expect("bytes editor")
                .read(cx)
                .editor_state_for_test();
            editor_state.update(cx, |state, cx| state.focus(window, cx));
            window.render_frame(cx);
            window.input("-dirty", cx);
        })
        .expect("edit bytes editor");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let expected_label = format!("2s ({})", i18n_editor(cx, "auto_refresh_paused_short"));
            assert_eq!(
                window.find("zedis-editor-reload-now").label(),
                Some(expected_label.as_str()),
                "reload button must show paused hint while dirty"
            );
        })
        .expect("verify paused label");

        take_events(&log);
        cx.executor().advance_clock(Duration::from_secs(6));
        cx.run_until_parked();
        assert_eq!(
            reloads(&log),
            0,
            "auto refresh must stay paused while edits are unsaved"
        );

        // Revert edits -> paused hint clears and auto refresh resumes.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("zedis-editor-revert-key", cx);
        })
        .expect("click revert");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("zedis-editor-reload-now").label(), Some("2s"));
        })
        .expect("verify unpaused label");

        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert_eq!(reloads(&log), 1, "auto refresh resumes after reverting unsaved edits");
    }

    #[gpui::test]
    fn manual_reload_guards_dirty_edits_and_clean_reload_is_instant(cx: &mut TestAppContext) {
        use crate::helpers::EditorAction;
        use crate::states::{KeyType, RedisBytesValue, RedisValue, RedisValueData};
        use gpui::Entity;
        use gpui_kit::component::WindowExt;
        use std::sync::Arc;

        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| {
            state.select("scratch".into(), 0, cx);
            state.select_key("k:reload".into(), cx);
        });
        cx.run_until_parked();
        let seed_value = |server_state: &Entity<ZedisServerState>, cx: &mut TestAppContext| {
            server_state.update(cx, |state, _| {
                state.show_value_for_test(RedisValue {
                    key_type: KeyType::String,
                    data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                        format: DataFormat::Text,
                        bytes: "origin".into(),
                        text: Some("origin".into()),
                        ..Default::default()
                    }))),
                    ..Default::default()
                });
            });
        };
        seed_value(&server_state, cx);

        let mut editor = None;
        let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let view = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
            editor = Some(view.clone());
            Root::new(view, window, cx)
        });
        let editor = editor.expect("editor initialized");
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        })
        .expect("window open");
        cx.run_until_parked();

        let log = record_events(cx, &server_state);
        // Clean reload is instant with no dialog.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("zedis-editor-reload-now", cx);
            window.render_frame(cx);
            assert!(!window.has_active_dialog(cx));
        })
        .expect("clean reload");
        cx.run_until_parked();
        assert_eq!(reloads(&log), 1);

        // Re-seed clean value and modify bytes editor.
        seed_value(&server_state, cx);
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let editor_state = editor
                .read(cx)
                .bytes_editor_for_test()
                .expect("bytes editor")
                .read(cx)
                .editor_state_for_test();
            editor_state.update(cx, |state, cx| state.focus(window, cx));
            window.render_frame(cx);
            window.input("-dirty", cx);
        })
        .expect("make dirty");
        cx.run_until_parked();
        take_events(&log);

        // Clicking Reload opens discard confirm; Cancel preserves draft.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("zedis-editor-reload-now", cx);
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx));
            window.click("zedis-dialog-cancel", cx);
        })
        .expect("cancel dirty reload");
        cx.run_until_parked();
        assert_eq!(reloads(&log), 0);
        assert!(editor.read_with(cx, |e, cx| e.has_unsaved_edits(cx)));

        // Reload action shortcut opens discard confirm; OK executes reload.
        server_state.update(cx, |state, cx| state.emit_editor_action(EditorAction::Reload, cx));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx));
            window.click("zedis-dialog-ok", cx);
        })
        .expect("confirm dirty reload");
        cx.run_until_parked();
        assert_eq!(reloads(&log), 1);
    }

    #[gpui::test]
    fn short_ttl_countdown_ticks_without_network_and_minus_one_or_persist_removes_expiry(cx: &mut TestAppContext) {
        use crate::connection::{AccessMode, RedisServer, ScriptedRespCarrier, register_test_server};
        use crate::states::{KeyType, RedisBytesValue, RedisValue, RedisValueData, ZedisServerState};
        use gpui::{AppContext, size};
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt;
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::time::{Duration as WallDuration, Instant as WallInstant};

        init_ui(cx);
        cx.executor().allow_parking();
        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .expect("bind ephemeral port")
            .port();
        let carrier = ScriptedRespCarrier::standalone("7.2.4");
        carrier.on_command(&["PERSIST", "ttl:key"], b":1\r\n".to_vec());
        carrier.on_command(&["EXPIRE", "ttl:key", "30"], b":1\r\n".to_vec());
        let guard = register_test_server(
            RedisServer {
                name: "ttl-countdown-srv".into(),
                host: "127.0.0.1".into(),
                port,
                ..Default::default()
            },
            carrier.clone(),
        );
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| {
            state.select(guard.server_id().to_string().into(), 0, cx);
        });
        let wait_for = |cx: &mut TestAppContext, label: &str, cond: &dyn Fn(&TestAppContext) -> bool| {
            let deadline = WallInstant::now() + WallDuration::from_secs(10);
            while !cond(cx) && WallInstant::now() < deadline {
                cx.run_until_parked();
                std::thread::sleep(WallDuration::from_millis(5));
            }
            assert!(cond(cx), "timed out waiting for: {label}");
        };
        wait_for(cx, "server idle", &|cx| {
            server_state.read_with(cx, |s, _| !s.version().is_empty() && !s.is_busy() && !s.scanning())
        });
        server_state.update(cx, |state, cx| {
            state.set_access_mode_for_test(AccessMode::ReadWrite);
            state.select_key("ttl:key".into(), cx);
        });
        cx.run_until_parked();

        let make_val = |expire_at: Option<i64>| RedisValue {
            key_type: KeyType::String,
            expire_at,
            data: Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
                format: DataFormat::Text,
                bytes: "val".into(),
                text: Some("val".into()),
                ..Default::default()
            }))),
            ..Default::default()
        };

        // Long TTL (> 3600s) does not start the 1s countdown timer.
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(make_val(Some(unix_ts() + 7_200)));
            cx.emit(ServerEvent::ValueLoaded);
        });

        let mut editor = None;
        let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
            editor = Some(view.clone());
            Root::new(view, window, cx)
        });
        let editor = editor.expect("editor built");
        cx.run_until_parked();
        assert!(editor.read_with(cx, |e, _| e.ttl_countdown_task.is_none()));

        // Short TTL (<= 3600s) starts the timer and ticks without issuing Redis commands.
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(make_val(Some(unix_ts() + 30)));
            cx.emit(ServerEvent::ValueLoaded);
        });
        cx.run_until_parked();
        assert!(editor.read_with(cx, |e, _| e.ttl_countdown_task.is_some()));

        let commands_before_tick = carrier.recorded_commands().len();
        cx.executor().advance_clock(pacing::SHORT_TTL_COUNTDOWN_INTERVAL);
        cx.run_until_parked();
        assert!(editor.read_with(cx, |e, _| e.ttl_countdown_ticks >= 1));
        assert!(editor.read_with(cx, |e, _| e.ttl_countdown_task.is_some()));
        assert_eq!(
            carrier.recorded_commands().len(),
            commands_before_tick,
            "1s TTL countdown must not send any Redis commands"
        );

        let persist_count = || {
            carrier
                .recorded_commands()
                .into_iter()
                .filter(|cmd| cmd.first().map(String::as_str) == Some("PERSIST"))
                .count()
        };

        // Entering `-1` in the TTL field sends PERSIST, marks permanent, and stops countdown.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            editor.update(cx, |e, cx| e.enter_ttl_edit_mode(window, cx));
        })
        .expect("enter TTL edit");
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.press("secondary-a", cx);
            window.press("backspace", cx);
            window.input("-1", cx);
            window.press("enter", cx);
        })
        .expect("submit -1 TTL");
        wait_for(cx, "PERSIST after -1", &|_cx| persist_count() == 1);
        assert!(editor.read_with(cx, |e, _| e.ttl_countdown_task.is_none()));
        assert_eq!(
            server_state.read_with(cx, |s, _| s.value().and_then(|v| v.expire_at)),
            Some(-1)
        );

        // Re-set short TTL then test `persist` case-insensitively.
        server_state.update(cx, |state, cx| {
            state.show_value_for_test(make_val(Some(unix_ts() + 30)));
            cx.emit(ServerEvent::ValueLoaded);
        });
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            editor.update(cx, |e, cx| e.enter_ttl_edit_mode(window, cx));
        })
        .expect("enter TTL edit again");
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.press("secondary-a", cx);
            window.press("backspace", cx);
            window.input("PERSIST", cx);
            window.press("enter", cx);
        })
        .expect("submit PERSIST TTL");
        wait_for(cx, "PERSIST after keyword", &|_cx| persist_count() == 2);
        assert!(editor.read_with(cx, |e, _| e.ttl_countdown_task.is_none()));
    }
}
