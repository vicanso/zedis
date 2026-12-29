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

mod app;
mod command_history;
mod i18n;
#[cfg(not(target_family = "wasm"))]
mod migration;
mod page_data;
mod server;
mod session;
pub mod transfer;
mod transfer_gpui;
pub mod trash_store;

pub use crate::error::ConnectionErrorKind;
pub use app::*;
pub use command_history::{command_history, record_command};
pub use i18n::i18n_account;
pub use i18n::i18n_acl;
pub use i18n::i18n_array_editor;
pub use i18n::i18n_bitmap;
pub use i18n::i18n_clients_manager;
pub use i18n::i18n_command_palette;
pub use i18n::i18n_common;
pub use i18n::i18n_compare;
pub use i18n::i18n_config_editor;
pub use i18n::i18n_copy;
pub use i18n::i18n_crash;
pub use i18n::i18n_editor;
pub use i18n::i18n_expire_at;
pub use i18n::i18n_features;
pub use i18n::i18n_functions;
pub use i18n::i18n_geo_map;
pub use i18n::i18n_hash_editor;
pub use i18n::i18n_hints;
pub use i18n::i18n_hll;
pub use i18n::i18n_hotkeys;
pub use i18n::i18n_key_ops;
pub use i18n::i18n_key_tag;
pub use i18n::i18n_key_tree;
pub use i18n::i18n_keyspace_notifications;
pub use i18n::i18n_kv_table;
pub use i18n::i18n_list_editor;
pub use i18n::i18n_lua_scripts;
pub use i18n::i18n_memory_analysis;
pub use i18n::i18n_metrics;
pub use i18n::i18n_migration;
pub use i18n::i18n_monitor;
pub use i18n::i18n_multi_search;
pub use i18n::i18n_persistence;
pub use i18n::i18n_probabilistic;
pub use i18n::i18n_proto_editor;
pub use i18n::i18n_pubsub_editor;
pub use i18n::i18n_recent_keys_palette;
pub use i18n::i18n_script_editor;
pub use i18n::i18n_search;
pub use i18n::i18n_server_info;
pub use i18n::i18n_server_load;
pub use i18n::i18n_servers;
pub use i18n::i18n_set_editor;
pub use i18n::i18n_settings;
pub use i18n::i18n_shortcuts;
pub use i18n::i18n_sidebar;
pub use i18n::i18n_slowlog_editor;
pub use i18n::i18n_status_bar;
pub use i18n::i18n_stream_editor;
pub use i18n::i18n_terminal;
pub use i18n::i18n_timeseries;
pub use i18n::i18n_topology;
pub use i18n::i18n_trash;
#[cfg(not(target_os = "linux"))]
pub use i18n::i18n_tray;
pub use i18n::i18n_troubleshoot;
pub use i18n::i18n_update;
pub use i18n::i18n_value_search;
pub use i18n::i18n_vector_set;
pub use i18n::i18n_zset_editor;
pub use i18n::key_tree_no_scan_body;
pub use i18n::save_ui_locale;
pub use i18n::{command_status_label, command_unavailable_message, server_view_title};
#[cfg(not(target_family = "wasm"))]
pub use migration::{
    MigrationCheckpoint, MigrationCheckpointJob, MigrationEvent, MigrationJob, MigrationPhase, MigrationState,
    delete_migration_checkpoint, load_migration_checkpoints, save_migration_checkpoint,
};
#[cfg(test)]
pub(crate) use page_data::pretend_account_read_only;
pub use page_data::{account_is_read_only, ask_for_fresh_page_data};
/// The browser entry point loads the page data from the bridge here, before
/// `init_caches`, and refreshes it while the page is open (ADR 17).
#[cfg(target_family = "wasm")]
pub use page_data::{page_account, page_data_generation, refresh_page_data, save_preferences, seed_page_data};
pub use server::ConnectionHealth;
pub use server::ErrorMessage;
pub use server::InfoSnapshot;
pub use server::LinkProblem;
pub use server::LoadedKeyTtls;
pub use server::LoadedKeys;
pub use server::WriteGate;
pub use server::ZedisServerState;
pub use server::alerts::{ActiveAlertsSnapshot, get_active_alerts_snapshot, pick_primary_alerting_server};
pub use server::cluster::{
    ClusterMasterRanges, ClusterNodeLoad, RebalanceLeg, fetch_cluster_node_loads, fetch_slot_migrations,
    plan_cluster_rebalance_moves, plan_cluster_reshard, source_owners_for_slots,
};
pub use server::element::KvElement;
pub use server::event::ServerEvent;
pub use server::event::ServerTask;
pub use server::key::{RestoredKey, recycles_deleted_keys};
pub use server::module_create::ModuleKeyCreateSpec;
pub use server::report::ReportFinding;
pub use server::stream::project_stream_entries;
pub use server::{FolderScanSnapshot, KeyQuerySpec, KeywordMatch, LoadMoreTarget};
pub use transfer::{
    ExportFormat, KeySource, LogLine, LogStatus, MigrationProgress, MigrationResumeCursor, MigrationThrottle,
    ReadableExportFormat,
};
pub(crate) use transfer_gpui::{ExecutorTimer, PaceDecision, PacedNotifier};
// Used by the value-diff view to render the same RFC 7396 merge patch
// document the Save path sends as JSON.MERGE — single source of truth.
pub use server::stat::{
    PersistenceNodeSnapshot, RedisKeySpaceStats, RedisMetrics, ReplicaInfo, alert_metric_label, get_metrics_cache,
    load_persisted_metrics,
};
pub use server::string::detect_and_decode;
pub(crate) use server::string::{ConfiguredViewer, has_script_viewer, into_decoded_view};
pub use server::value::*;
pub(crate) use server::value::{WrapperEncodeContext, encode_and_verify_wrapper, json_merge_diff};
pub use session::*;
