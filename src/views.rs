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

mod about;
mod account;
mod acl_manager;
mod array_editor;
mod bitmap_editor;
mod bytes_editor;
mod change_log_dialog;
mod charts;
mod client_dialogs;
mod clients_manager;
mod command_palette;
mod compare_window;
mod config_doc;
mod config_editor;
mod connection_diagnostics;
mod content;
mod copy_key_dialog;
mod danger_confirm;
mod editor;
mod expire_at_dialog;
mod export;
mod export_servers_dialog;
mod features_dialog;
mod function_editor;
mod geo_map;
mod hash_editor;
mod hash_sample_dialog;
mod hll_editor;
mod hotkeys;
mod json_tree;
mod jsonpath_completion;
/// The page's key export and import dialogs: `.zedis-dump`, JSON, CSV, or
/// `.redis` built in memory and downloaded or picked (`open_key_export` /
/// `open_key_import`'s browser arm — the desktop has the migration window).
#[cfg(any(test, target_family = "wasm"))]
mod key_export;
mod key_op_dialog;
mod key_tag_dialog;
mod key_timeline_dialog;
mod key_tree;
mod keyspace_notifications;
mod kv_table;
mod lcs_dialog;
mod list_editor;
mod lua_script_library;
mod memory_analysis;
mod metrics;
#[cfg(not(target_family = "wasm"))]
mod migration_window;
mod monitor;
mod multi_search;
mod overlay_handoff;
mod panel_poll;
mod persistence;
mod placeholders;
mod probabilistic_editor;
mod proto_editor;
mod pubsub_channels_dialog;
mod pubsub_editor;
mod recent_keys_palette;
mod score_filter_dialog;
#[cfg(not(target_family = "wasm"))]
mod script_editor;
mod search_manager;
mod secondary_window;
mod sentinel_dialogs;
mod server_report_dialog;
mod servers;
mod set_editor;
mod set_ismember_dialog;
mod setting_editor;
mod shortcuts_overlay;
mod sidebar;
mod slowlog_editor;
mod status_bar;
mod stream_editor;
mod terminal;
mod timeseries_editor;
mod timeseries_explorer;
mod title_bar;
mod topology;
mod trash_dialog;
mod troubleshoot_report;
mod ttl_dialog;
mod unsupported_panel;
mod update_prompt;
mod value_diff;
mod value_preview;
mod value_search;
mod vector_set_editor;
mod zset_editor;

pub use about::open_about_window;
pub use account::open_account;
pub use acl_manager::ZedisAclManager;
pub use array_editor::ZedisArrayEditor;
pub(in crate::views) use bitmap_editor::is_bitmap_candidate;
pub use bitmap_editor::{BitmapEvent, ZedisBitmapEditor};
pub(crate) use bytes_editor::past_write_limit;
pub use bytes_editor::{BytesEditorEvent, ZedisBytesEditor, json_invalid_message};
pub use change_log_dialog::open_change_log_dialog;
pub use client_dialogs::{KillFilterSupport, ZedisClientKillFilterDialog, ZedisClientPauseDialog};
pub use clients_manager::ZedisClientsManager;
pub use command_palette::ZedisCommandPalette;
pub use config_editor::ZedisConfigEditor;
pub use connection_diagnostics::open_connection_diagnostics;
pub use content::{ContentEvent, ZedisContent};
pub use copy_key_dialog::{CopyDialogPurpose, ZedisCopyKeyDialog};
pub use danger_confirm::{
    BridgeMonitor, bridge_asks_first, bridge_danger, bridge_monitor, confirm_dangerous_command, confirm_delete_key,
    confirm_unlock_writes,
};
pub use editor::{EditorEvent, ZedisEditor};
pub(crate) use editor::{
    UnsavedChecker, confirm_discard_unsaved_edits, confirm_discard_unsaved_edits_with_cancel, guard_unsaved_edits,
};
pub use expire_at_dialog::ZedisExpireAtDialog;
pub use export::{CopyPreset, ExportSource, open_key_copy, open_key_export, open_key_import};
pub(crate) use export::{export_filename, export_filename_with, export_to_file, export_to_file_global, open_file};
pub use export_servers_dialog::ZedisExportServersDialog;
pub use function_editor::ZedisFunctionEditor;
pub(in crate::views) use geo_map::geo_view_switch;
pub use geo_map::{GeoMapEvent, ZedisGeoMap};
pub use hash_editor::new_hash_kv_table;
pub(crate) use hash_sample_dialog::open_hash_sample_dialog;
pub use hll_editor::ZedisHllEditor;
pub(crate) use hll_editor::looks_like_hll;
pub use hotkeys::ZedisHotkeys;
pub use json_tree::{JsonTreeEvent, JsonTreeTarget, ZedisJsonTree};
pub use key_op_dialog::{
    KeyOpPrefill, open_key_op_dialog, open_key_op_dialog_prefilled, open_key_op_form, run_key_op_confirmed,
    title_key as key_op_title_key,
};
pub use key_tag_dialog::{OnTagDialogDone, open_batch_key_tag_dialog, open_key_tag_dialog};
pub use key_timeline_dialog::{open_key_timeline_dialog, open_key_timeline_dialog_for_key};
pub use key_tree::ZedisKeyTree;
#[cfg(test)]
pub(crate) use key_tree::{KEY_TREE_DB_MENU_ID, STATUS_BAR_DB_SELECT_ID, TestDbOverride};
pub(crate) use key_tree::{open_pattern_ops_dialog_for_ttl, open_pattern_ops_dialog_with_pattern};
pub use keyspace_notifications::ZedisKeyspaceNotifications;
pub use kv_table::{KvTableEvent, ZedisKvTable};
pub(crate) use lcs_dialog::open_lcs_dialog;
pub use list_editor::new_list_kv_table;
pub use lua_script_library::ZedisLuaScriptLibrary;
pub use memory_analysis::ZedisMemoryAnalysis;
pub use score_filter_dialog::open_score_filter_dialog;
pub use sentinel_dialogs::{ZedisSentinelMonitorDialog, ZedisSentinelSetDialog};
pub use server_report_dialog::{ServerReport, open_server_report_dialog};
pub use timeseries_explorer::ZedisTimeSeriesExplorer;
pub use troubleshoot_report::open_troubleshoot_report;
// The charts every diagnostic panel draws, one module so the axes and the
// tooltip read the same in all of them.
pub(crate) use charts::{
    ChartParams, ChartSeries, ValueLabel, make_bar_chart, make_line_chart, make_series_chart, make_sparkline,
    value_range,
};
pub use compare_window::open_compare;
#[cfg(not(target_family = "wasm"))]
pub use compare_window::open_compare_for_key;
pub use features_dialog::open_features_dialog;
pub use metrics::ZedisMetrics;
pub(crate) use metrics::format_timestamp_ms;
#[cfg(not(target_family = "wasm"))]
pub use migration_window::{open_migration_copy_window, open_migration_export_window, open_migration_import_window};
pub use monitor::ZedisMonitor;
pub use multi_search::ZedisMultiSearch;
pub(crate) use overlay_handoff::{HeldFocus, OverlayLayout};
pub use persistence::ZedisPersistence;
pub use probabilistic_editor::ZedisProbabilisticEditor;
pub use proto_editor::{ZedisProtoEditor, open_protos};
pub use pubsub_channels_dialog::{ChannelPick, open_pubsub_channels_dialog};
pub use pubsub_editor::ZedisPubsubEditor;
pub use recent_keys_palette::ZedisRecentKeysPalette;
#[cfg(not(target_family = "wasm"))]
pub use script_editor::{ZedisScriptEditor, open_scripts};
pub use search_manager::ZedisSearchManager;
pub use servers::ZedisServers;
pub(crate) use servers::{confirm_remove_server, open_server_export_dialog, open_server_form_for_request};
pub use set_editor::new_set_kv_table;
pub(crate) use set_ismember_dialog::open_set_ismember_dialog;
pub use setting_editor::open_settings;
#[cfg(not(target_family = "wasm"))]
pub use setting_editor::open_settings_window;
pub use shortcuts_overlay::ZedisShortcutsOverlay;
#[cfg(test)]
pub(crate) use sidebar::SIDEBAR_ADD_SERVER_ID;
pub use sidebar::ZedisSidebar;
pub(crate) use sidebar::{
    ServerMenuActionBuilders, ServerMenuOptions, open_new_group_dialog, populate_server_context_menu,
};
pub use slowlog_editor::ZedisSlowlogEditor;
pub use status_bar::ZedisStatusBar;
pub use stream_editor::ZedisStreamEditor;
pub(in crate::views) use terminal::activate_or_toggle_terminal;
#[cfg(test)]
pub(crate) use terminal::{TERM_CLOSE_BTN_ID, TERM_MAXIMIZE_BTN_ID};
pub use terminal::{TerminalViewEvent, ZedisTerminal};
pub use timeseries_editor::ZedisTimeSeriesEditor;
pub use title_bar::ZedisTitleBar;
pub use topology::ZedisTopology;
pub use trash_dialog::open_trash_dialog;
pub(crate) use ttl_dialog::{open_batch_ttl_dialog, open_ttl_dialog, render_ttl_jitter_section};
pub use unsupported_panel::ZedisUnsupportedPanel;
pub use update_prompt::update_prompt;
pub use value_diff::{DiffCloseCallback, ZedisValueDiff};
pub use value_search::ZedisValueSearch;
pub use vector_set_editor::ZedisVectorSetEditor;
pub use zset_editor::new_zset_kv_table;
pub(crate) use zset_editor::open_zmpop_dialog;

use crate::connection::{CommandStatus, ServerCommand};
use crate::states::{ServerView, ZedisGlobalStore, ZedisServerState, i18n_features};
use gpui::{
    App, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::*,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, ThemeStyled, label::Label, tag::Tag};
use rust_i18n::t;

/// The per-section "CONFIG SET unavailable — denied for this user (NOPERM)"
/// chip panels show in place of a button or sub-view the server can't back,
/// so a reduced panel explains itself instead of toasting.
pub fn unavailable_chip(cx: &App, command: ServerCommand, status: CommandStatus) -> impl IntoElement {
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
    let reason = i18n_features(cx, status.i18n_key());
    let text: SharedString = t!(
        "features.section_unavailable",
        command = command.label(),
        reason = reason,
        locale = &locale
    )
    .to_string()
    .into();
    let warning = cx.theme().warning;
    div()
        .id(SharedString::from(format!("unavailable-chip-{}", command.label())))
        .child(
            Tag::warning()
                .outline()
                .small()
                .gap_1()
                .px_2()
                .py_0p5()
                .rounded(cx.theme().radius)
                .child(Icon::new(IconName::TriangleAlert).text_xs().text_color(warning))
                .child(Label::new(text).text_xs().text_color(warning)),
        )
}

/// Shared "jump to key" with an explicit target Redis database, used by
/// observability views (`Monitor`, `KeyspaceNotifications`) whose rows carry
/// a database index. When `db` differs from the active connection's DB,
/// switches DB on the active connection and selects `key` in the editor once loaded.
pub fn open_key_in_editor_on_db(
    server_state: &Entity<ZedisServerState>,
    db: Option<usize>,
    key: SharedString,
    cx: &mut App,
) {
    let (server_id, current_db) = {
        let state = server_state.read(cx);
        (state.server_id().to_string(), state.db())
    };
    let target_db = db.filter(|&target| !server_id.is_empty() && target != current_db);
    let store = cx.global::<ZedisGlobalStore>().clone();
    if let Some(target_db) = target_db {
        store.update(cx, |state, cx| {
            state.set_multi_search_pending_key(server_id.clone(), target_db, key.to_string());
            state.connect_server(server_id, target_db, cx);
        });
    } else {
        server_state.update(cx, |state, cx| state.select_key(key, cx));
        store.update(cx, |state, cx| state.go_to_view(ServerView::Editor, cx));
    }
}

/// Shared "jump to key" used by observability views (Monitor, Keyspace
/// notifications, Memory Analyzer, Value Search): select the key on the
/// active connection and switch to the editor view.
pub fn open_key_in_editor(server_state: &Entity<ZedisServerState>, key: SharedString, cx: &mut App) {
    open_key_in_editor_on_db(server_state, None, key, cx);
}

/// Keyboard-focusable unstyled button with a visible focus ring, shared by
/// clickable cards, table headers, and row triggers across views.
pub(crate) fn focus_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> BaseButton {
    let id = id.into();
    let focus_key: SharedString = format!("{id}-focus").into();
    let focus_handle = window
        .use_keyed_state(focus_key, cx, |_, cx| cx.focus_handle())
        .read(cx)
        .clone();
    let is_focused = focus_handle.is_focused(window);
    BaseButton::new(id)
        .accessibility_label(label)
        .track_focus(&focus_handle)
        .when(is_focused, |this| this.focus_ring_style(window, cx))
}

/// Shared "search in key tree": start a keyword scan (contains-match) on the
/// active connection and switch to the editor view. The key tree mirrors the
/// keyword into its search box via the `KeyScanStarted` event.
pub fn search_keys_in_tree(server_state: &Entity<ZedisServerState>, keyword: SharedString, cx: &mut App) {
    server_state.update(cx, |state, cx| state.scan(keyword, cx));
    cx.global::<ZedisGlobalStore>()
        .clone()
        .update(cx, |state, cx| state.go_to_view(ServerView::Editor, cx));
}
