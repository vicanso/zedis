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

mod action;
#[cfg(not(target_family = "wasm"))]
mod ai;
#[cfg(not(target_family = "wasm"))]
mod alert_webhook;
#[cfg(target_family = "wasm")]
#[path = "helpers/alert_webhook_web.rs"]
mod alert_webhook;
mod app_identity;
mod build_variant;
/// `async-channel`, the background loops' batch pipe (see the module doc
/// for why it is not `smol::channel`).
pub mod channel;
mod color;
mod common;
mod crash;
mod datetime;
#[cfg(not(target_family = "wasm"))]
mod diagnostics;
mod font;
mod keybindings;
#[cfg(not(target_family = "wasm"))]
mod local_data;
#[cfg(not(target_family = "wasm"))]
mod logger;
mod motion;
pub mod pacing;
mod platform;
#[cfg(not(target_family = "wasm"))]
mod proxy;
#[cfg(not(target_family = "wasm"))]
mod single_instance;
#[cfg(not(target_family = "wasm"))]
mod syntax;
mod tag;
mod this_build;
mod update_info;
#[cfg(not(target_family = "wasm"))]
mod updater;
mod web_files;
#[cfg(not(target_family = "wasm"))]
mod zip;

pub use action::*;
#[cfg(not(target_family = "wasm"))]
pub use ai::{AiEndpoint, analyze_report, suggest_command};
pub use alert_webhook::dispatch_alert_webhooks;
pub use app_identity::with_app_identity;
pub use build_variant::BuildVariant;
pub use color::contrast_ratio;
pub use color::{
    canvas_surface_background, card_background, geo_node_colors, healthy_color, hex_address_color,
    overlay_backdrop_color, overlay_backdrop_color_for_mode, prod_banner_colors, qr_code_colors, sidebar_accent_color,
    sidebar_active_group_surface, topology_heat_color, topology_master_color, ttl_warning_color,
    workspace_tab_bar_background,
};
pub use common::*;
pub use crash::{CrashContext, CrashReport, install_panic_hook, take_pending_crash};
pub use datetime::*;
#[cfg(not(target_family = "wasm"))]
pub use diagnostics::{DiagnosticsInput, export_diagnostics};
pub use font::*;
pub use keybindings::{ensure_keybindings_file, keybinding_overrides, load_keybinding_overrides};
#[cfg(not(target_family = "wasm"))]
pub use local_data::{export_local_data_json, import_local_data_file, write_local_data_file};
#[cfg(not(target_family = "wasm"))]
pub use logger::{init_logger, logs_dir};
pub use motion::*;
pub use platform::{PlatformInfo, platform_info};
#[cfg(not(target_family = "wasm"))]
pub use proxy::{is_valid_proxy_setting, set_configured_proxy};
#[cfg(not(target_family = "wasm"))]
pub use single_instance::{
    InstanceMessage, InstanceRole, claim_instance, instance_messages, post_instance_message, release_instance,
    take_instance_server,
};
#[cfg(not(target_family = "wasm"))]
pub use syntax::{register_editing_rules, register_extra_languages};
pub use tag::{is_quiet_tag, resolve_tag_chip, resolve_tag_color, theme_color_for_tag};
pub use this_build::{
    has_ai_assistant, has_alert_webhooks, has_file_dialogs, has_script_decoders, kills_runaway_scripts, opens_files,
    reads_clipboard_on_demand, saves_files, value_write_limit,
};
pub use update_info::{Delivery, UpdateAsset, UpdateInfo};
#[cfg(all(not(target_family = "wasm"), target_os = "macos"))]
pub use updater::relaunch;
#[cfg(not(target_family = "wasm"))]
pub use updater::{
    download_and_verify, fetch_latest_release, focus_installer_ui, install_update, installer_requires_quit,
};
pub use web_files::{
    PickDone, PickFailure, PickedFile, WebDownload, WebUpload, media_type_for, set_web_download, set_web_upload,
    web_download, web_upload,
};
// Pure logic lives in `zedis-core`, fs/crypto/time in `zedis-connection`;
// re-exported here so call sites keep using `crate::helpers::*` unchanged.
pub use zedis_connection::string::*;
pub use zedis_connection::time::{parse_duration, unix_ts, unix_ts_millis};
pub use zedis_core::csv::build_csv;
pub use zedis_core::deep_link::{DeepLink, DeepLinkError, is_zedis_deep_link};
pub use zedis_core::diff::*;
pub use zedis_core::env::is_development;
pub use zedis_core::fs::*;
pub use zedis_core::fuzzy::{fuzzy_score, fuzzy_score_prepared, prepare_fuzzy_query};
pub use zedis_core::hex::{
    bytes_to_hex_dump, bytes_to_hex_text, bytes_to_readable_preview, bytes_to_readable_text, has_readable_text,
    parse_hex_text,
};
pub use zedis_core::jsonpath::{
    JsonPathOutcome, is_json_container, jsonpath_completion_prefix, jsonpath_key_suggestions, run_jsonpath,
    run_jsonpath_value,
};
pub use zedis_core::key_segments::{
    dedup_expanded_prefixes, folder_prefixes, single_child_expanded_set, split_key_segments,
};
pub use zedis_core::monogram::unique_monograms;
pub use zedis_core::string::{char_display_width, display_width, escape_glob};
pub use zedis_core::ttl::{TtlChipKind, TtlFilter, TtlJitter, format_ttl_chip, ttl_chip_kind};
pub use zedis_core::validate::*;
pub use zedis_core::{format_human_duration, parse_human_duration};
