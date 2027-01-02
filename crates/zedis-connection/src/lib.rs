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

//! Redis connection layer for Zedis: pooled clients, server config,
//! SSH tunnels, and command helpers. GUI-free — the app re-exports this
//! crate through `crate::connection` / `crate::helpers` / `crate::error`.

use tracing::info;

pub mod clients;
pub mod error;
pub mod floors;
pub mod reply;
pub mod reply_format;
pub mod script_kill;
#[cfg(not(target_family = "wasm"))]
pub mod sentinel;
#[cfg(target_family = "wasm")]
#[path = "sentinel_web.rs"]
pub mod sentinel;
mod sentinel_types;
pub mod sentinel_watch;
pub mod string;
pub mod time;

mod acl;
mod audit;
/// Native-only: dialing, the local key store and the local files.
///
/// Excluded from the browser build, where Redis is reached through the HTTP
/// bridge and there is no socket, keychain or filesystem to use (ADR 9).
macro_rules! native_only {
    ($($m:ident),* $(,)?) => { $( #[cfg(not(target_family = "wasm"))] mod $m; )* };
}
native_only!(
    async_connection,
    diagnostics,
    master_key,
    oidc_sig,
    ssh_cluster_connection,
    ssh_stream,
    ssh_tunnel,
    tls_connection,
);
pub mod array_ops;
mod bitmap;
mod bridge;
mod cluster_ops;
mod command;
mod compare;
mod config;
mod conn;
mod danger;
mod diagnosis;
mod dump_restore;
mod entry_check;
mod functions;
mod geo;
mod hash_fields;
mod hotkeys;
mod hyperloglog;
mod import_clients;
mod key_ops;
mod key_sample;
mod keyspace;
mod latency;
mod list_ops;
mod logical_copy;
mod lua_script;
mod manager;
mod module_ops;
mod monitor_replay;
mod multi_search;
mod panel_ops;
mod probabilistic;
mod probe;
mod read_only;
mod readable_export;
mod readable_import;
mod search;
mod server_config;
mod server_db;
mod server_ops;
mod server_report;
mod set_ops;
mod slot_stats;
mod stream_ops;
mod stream_tail;
mod string_ops;
#[cfg(not(target_family = "wasm"))]
mod subscription;
/// The same types in the browser, held by the bridge and polled for.
#[cfg(target_family = "wasm")]
mod subscription_web;
mod terminal;
mod troubleshoot;
mod vector_set;
mod zset_ops;

pub use acl::{
    AclDryRun, AclLogEntry, AclSelector, AclUser, acl_del_user, acl_dryrun, acl_file, acl_genpass, acl_get_user,
    acl_list, acl_load, acl_log, acl_log_reset, acl_save, acl_set_user, acl_whoami, split_acl_rules,
};
pub use array_ops::*;
#[cfg(not(target_family = "wasm"))]
pub use async_connection::{
    DEFAULT_CONNECTION_TIMEOUT, DEFAULT_RESPONSE_TIMEOUT, client_name, open_monitor_connection, open_node_connection,
    open_node_connection_cached, open_seed_connection, open_single_connection, set_redis_connection_timeout,
    set_redis_response_timeout,
};
pub use audit::{is_administration_command, redact_command_line, redact_secrets};
pub use bitmap::{BitOpKind, BitmapInfo, bit_field, bit_op, bitmap_info, set_bit};
#[cfg(not(target_family = "wasm"))]
pub use bridge::test_carrier::{ScriptedRespCarrier, TestServerGuard, register_test_server, resp_array, resp_bulk};
pub use bridge::wire as bridge_wire;
pub use bridge::{
    BRIDGE_MAX_REQUEST_BYTES, BRIDGE_MAX_VALUE_BYTES, BridgeAccount, BridgeAccountChange, BridgeAccountError,
    BridgeAccountErrorKind, BridgeAccountResult, BridgeAccounts, BridgeAuditPage, BridgeAuditQuery, BridgeClient,
    BridgeClients, BridgeConn, BridgeControl, BridgeDisposition, BridgeError, BridgeErrorKind, BridgeInvite,
    BridgeInviteKind, BridgeKeyNote, BridgeMfaSetup, BridgeNewInvite, BridgeOrphans, BridgeOwnAccount, BridgeOwned,
    BridgeOwnedItem, BridgePageData, BridgePageRow, BridgePageSeed, BridgeReply, BridgeRequest, BridgeRole,
    BridgeScript, BridgeSentinel, BridgeServerStore, BridgeSignup, BridgeStorage, BridgeToken, BridgeTrashEntry,
    BridgeWatch, DESCRIBED_COMMANDS, PipelineSpec, RespCarrier, WatchBatch, WatchItem, WatchKind, WatchOpened,
    bridge_accounts, bridge_control, bridge_page_data, bridge_sentinel, bridge_server_store, bridge_storage,
    bridge_watch, describe_commands, describe_packed_command, diagnose_on_bridge, kill_on_bridge, resp_carrier,
    set_bridge_accounts, set_bridge_control, set_bridge_page_data, set_bridge_sentinel, set_bridge_server_store,
    set_bridge_storage, set_bridge_transport, set_bridge_watch, set_resp_carrier, sign_out_of_bridge,
    signed_in_to_bridge,
};
/// What stands in for redis-rs's `Cmd::query_async` / `Pipeline::query_async`
/// in the browser, where the `aio` feature that provides them cannot be built.
/// A file that sends commands imports these and changes nothing else — inherent
/// methods win over trait methods, so on the desktop they are never in scope
/// and never consulted (ADR 9).
#[cfg(target_family = "wasm")]
pub use bridge::{BridgePipeline, BridgeQuery};
pub use clients::{
    KillFilter, PauseMode, client_kill_by, client_kill_id, client_list, client_pause, client_unpause,
    is_zedis_client_name, kill_filter_commands, kill_filter_summary, pause_args, zedis_client_addrs,
};
pub use cluster_ops::{
    ClusterNode, NodeLoad, SlotMove, cluster_forget, cluster_meet, master_addrs, migrate_slot, node_add_slots,
    node_cancel_slot_migrations, node_failover, node_load, node_migrate_slots, node_replicate, node_slot_migrations,
    node_stabilize_slot,
};
pub use compare::{
    CompareOptions, CompareProgress, CompareReport, CompareSide, CompareStage, CopyVerificationReport, DifferingKey,
    KeyDifference, VERIFY_SAMPLE_CAP, compare_prefix, prefix_pattern, values_equal, verify_copied_keys,
};
pub use config::set_servers_cache;
pub use config::{
    DEFAULT_KEY_SCAN_COUNT, ImportError, MAX_KEY_SCAN_COUNT, MAX_SSH_HOPS, MIN_KEY_SCAN_COUNT,
    PRODUCTION_KEY_SCAN_COUNT, RedisServer, SERVER_TYPE_AUTO, SERVER_TYPE_CLUSTER, SERVER_TYPE_SENTINEL,
    SERVER_TYPE_STANDALONE, SshJumpValidationError, TAG_ENV_LABELS, form_fields_from_pasted_host, get_server_groups,
    is_connection_uri, tag_color_index, validate_ssh_jump, writes_index,
};
pub use config::{get_server, get_servers, save_servers};
#[cfg(not(target_family = "wasm"))]
pub use config::{
    open_server_secrets, read_servers_file, reencrypt_server_secrets, seal_server_secrets,
    seal_server_secrets_with_key, servers_toml_redacted,
};
pub use conn::RedisAsyncConn;
pub use danger::{
    ConfirmStrictness, DangerKind, WRITE_UNLOCK_SECS, classify_dangerous, classify_dangerous_line,
    classify_guarded_script, confirm_strictness, is_write_command, requires_write_confirm,
};
pub use diagnosis::{DiagHint, DiagOutcome, DiagReportRow, DiagStage, DiagStatus, diag_stages};
#[cfg(not(target_family = "wasm"))]
pub use diagnostics::run_diagnostics;
/// Path-based `.zedis-dump` conflict scan for desktop files.
#[cfg(not(target_family = "wasm"))]
pub use dump_restore::preview_dump_conflicts;
pub use dump_restore::{
    ConflictMode, ConflictPreview, DUMP_FOOTER_LEN, DumpEntry, DumpHeader, DumpReader, DumpWriter, RestoreStatus,
    TypeHint, copy_key, copy_keys_batch, dump_keys_chunk, get_keyspace_events_config, preview_dump_bytes_conflicts,
    preview_key_conflicts, preview_pattern_conflicts, restore_key, restore_keys_chunk, scan_pattern_batch, ttl_left,
};
pub use entry_check::sentinel_master_names;
#[cfg(not(target_family = "wasm"))]
pub use entry_check::test_connection;
pub use functions::{
    FunctionLibrary, FunctionMeta, FunctionRestorePolicy, FunctionStats, LibraryValidateError, LibraryValidation,
    function_delete, function_dump, function_fcall, function_flush, function_list, function_load, function_restore,
    function_stats, validate_library_source,
};
pub use geo::{GeoMember, GeoSample, GeoShape, geo_add, geo_dist, geo_sample, geo_search, zset_looks_geo};
pub use hash_fields::{
    FieldTtl, hash_delete_fields, hash_field_expire_times_ms, hash_field_pexpire_at, hash_field_ttls, hash_len,
    hash_rand_field, hash_scan, rename_hash_field, set_hash_field_ttl, set_hash_fields_ttl, write_hash_field,
    write_hash_fields,
};
pub use hotkeys::{HotkeyEntry, HotkeysReport};
pub use hyperloglog::{HllEncoding, HllInfo, hll_info, pf_add, pf_merge};
pub use import_clients::{MAX_ZIP_EXTRACT_BYTES, decode_import_bytes, extract_import_text_from_zip};
pub use key_ops::{FromEnd, KeyOp, KeyOpOutcome, run_key_op};
pub use key_sample::{KeySample, KeySampleLimits, SampledPayload, format_key_sample_text, sample_key_value};
pub use keyspace::{
    KeySnapshot, KeyTimelineProbe, PrefixImpact, ScanPage, TtlTarget, capture_key_timeline_snapshot,
    count_keys_matching, create_key, delete_key, delete_key_if_digest_eq, delete_keys, delete_keys_matching, dump_key,
    expire_key, expire_key_at, key_memory_usage, key_object_meta, key_type_and_ttl, key_types, persist_key,
    probe_pattern_fields, publish, rename_key, scan_page, set_keys_ttl, set_keys_ttl_target, set_ttl_matching,
    set_ttl_matching_target, snapshot_key,
};
pub use latency::{
    LatencyEvent, LatencySample, latency_history, latency_latest, latency_monitor_threshold, latency_reset,
};
pub use list_ops::{
    list_len, list_move, list_mpop, list_push, list_push_many, list_range, list_set_if_unchanged, remove_list_indexes,
};
pub use logical_copy::{
    CopyLoss, CopyPreflight, copy_key_logically, copy_preflight, is_foreign_payload, restore_or_recreate_chunk,
};
pub use lua_script::{
    ScriptRunOutcome, max_keys_index, run_script, script_exists, script_flush, script_load, script_sha1, script_show,
};
/// Only the browser has an account in front of the Redis user — see
/// `manager::pool::set_account_read_only_on`.
pub use manager::{account_is_read_only_on, set_account_read_only_on};
#[cfg(not(target_family = "wasm"))]
pub use master_key::{
    disable_keychain, encode_master_key, generate_master_key, has_explicit_master_key, parse_master_key, set_master_key,
};
pub use module_ops::{
    TS_AGGREGATORS, TS_DUPLICATE_POLICIES, TsAlter, TsCreate, TsInfo, TsMRange, TsRule, TsSeries, TsWindow,
    has_positive_matcher, ts_add, ts_aggregators, ts_alter, ts_create, ts_create_rule, ts_delete_rule, ts_mrange,
    ts_window,
};
pub use monitor_replay::{
    MAX_REPLAY_IDLE_GAP_MS, MonitorReplayEntry, MonitorReplayReport, MonitorReplaySpeed, parse_monitor_replay_entry,
    partition_replay_commands, partition_replay_entries, replay_step_delay, run_monitor_replay,
    run_monitor_replay_paced,
};
pub use multi_search::{MultiSearchHit, MultiSearchServerResult, multi_search_exact, multi_search_scan};
#[cfg(not(target_family = "wasm"))]
pub use oidc_sig::{sign_pkcs8_jws, verify_jwk_signature};
pub use panel_ops::{
    cluster_slot_stats, command_stats, hotkeys_report, hotkeys_reset, hotkeys_start, hotkeys_stop, key_bytes,
    key_size_distributions, maxmemory_policy, pubsub_channels, sample_memory_usage, scan_values_round, value_preview,
};
pub use probabilistic::{
    BfReserve, CfReserve, ProbInfo, ProbKind, ProbeOutcome, bf_reserve, cf_reserve, prob_info, prob_probe,
};
pub use probe::{
    CommandErrorVerdict, classify_server_command_error, get_server_features, get_server_heat_probe,
    invalidate_server_features, note_server_command_error, probe_server_features,
};
pub use read_only::{is_read_only_command, reveals_secrets};
pub use readable_export::{
    ReadLimits, ReadableDocument, ReadableEntry, ReadableValue, csv_header, entry_to_csv, entry_to_json,
    entry_to_redis_commands, next_stream_id, read_readable_chunk,
};
pub use readable_import::{
    ImportFormat, ReadableWriteStatus, parse_readable_entries, sniff_import_format, write_readable_chunk,
};
#[cfg(not(target_family = "wasm"))]
pub use readable_import::{detect_import_format, preview_import_conflicts};
pub use reply_format::{ReplyFormat, format_exec, format_reply, redis_value_to_json};
pub use script_kill::{KillOutcome, KillReply, KillTarget, kill_running};
pub use sentinel::{
    SENTINEL_SET_OPTIONS, SentinelMaster, SentinelPeer, SentinelReplica, SentinelReply, sentinel_ckquorum,
    sentinel_failover, sentinel_flushconfig, sentinel_masters, sentinel_monitor, sentinel_remove, sentinel_replicas,
    sentinel_reset, sentinel_sentinels, sentinel_set, summarize_replies,
};
#[cfg(not(target_family = "wasm"))]
pub use sentinel_watch::SentinelEventSubscription;
pub use sentinel_watch::{SENTINEL_EVENT_CHANNELS, SentinelEvent, parse_sentinel_event};
pub use server_config::{
    ServerConfig, SlowLogSettings, config_get_all, config_get_named, config_get_one, config_load, config_resetstat,
    config_rewrite, config_set, info_everything, slowlog_settings,
};
pub use server_db::ServerDb;
pub use server_ops::{
    ServerSummary, bgrewriteaof, bgsave, bgsave_cancel, dbsize, failover, failover_abort, flush_all, flush_db,
    forget_client, forget_server, heartbeat_probe, lock_writes, master_infos, memory_purge, replicaof,
    replicaof_no_one, server_summary, server_supports, slow_logs, unlock_writes,
};
pub use server_report::{NodeReply, latency_doctor, memory_doctor, memory_stats};
pub use set_ops::{set_add, set_add_many, set_card, set_ismember, set_remove, set_replace_member, set_scan};
pub use slot_stats::{SlotStatMetric, SlotStatRow};
#[cfg(not(target_family = "wasm"))]
pub use ssh_tunnel::{HostKeyApprover, HostKeyDecision, HostKeyPrompt, set_host_key_approver};
pub use stream_ops::{
    IDMP_MAX_DURATION_SEC, IDMP_MAX_SIZE, PENDING_PAGE, StreamConsumer, StreamDeleteOutcome, StreamEntry, StreamGroup,
    StreamIdmp, StreamIdmpOption, StreamInfo, StreamPending, StreamRefPolicy, StreamSummary, StreamTrim,
    consumer_create, consumer_delete, group_create, group_destroy, group_set_id, pending_page, stream_ack,
    stream_ack_delete, stream_ack_many, stream_add, stream_add_with_options, stream_autoclaim, stream_cfgset,
    stream_claim, stream_delete, stream_delete_with_policy, stream_entry, stream_idmp_config, stream_info, stream_len,
    stream_nack, stream_page, stream_set_id, stream_trim,
};
pub use stream_tail::{StreamGroupTailSpec, StreamTail, StreamTailEntry};
pub use string_ops::{
    CasBaseline, LARGE_CAS_DIGEST_THRESHOLD, StringWrite, json_get, json_merge, json_set, string_digests, string_get,
    string_lcs, string_prefix, string_range, string_set,
};
/// A held socket the server pushes on — Pub/Sub, `MONITOR`. The page cannot
/// hold one: there the bridge does, and the same types poll it (ADR 9,
/// amended 2026-10-17).
#[cfg(not(target_family = "wasm"))]
pub use subscription::{
    ChannelMessage, ChannelSubscription, MonitorFeed, MonitorFeeds, SubscribeKind, open_monitor_feeds,
};
#[cfg(target_family = "wasm")]
pub use subscription_web::{
    ChannelMessage, ChannelSubscription, MonitorFeed, MonitorFeeds, SubscribeKind, open_monitor_feeds,
};
pub use terminal::{ExecReplies, TerminalReply, TerminalSession};
#[cfg(not(target_family = "wasm"))]
pub use tls_connection::install_crypto_provider;
pub use troubleshoot::{Part, REPORT_CONFIG, TroubleshootingSnapshot, troubleshooting_snapshot};
pub use vector_set::{
    VectorNeighbour, VectorSetInfo, VectorSim, VectorSimOptions, vset_info, vset_remove, vset_set_attr, vset_sim,
};

/// A connection of the caller's own, through the bridge.
///
/// The desktop dials a second socket; the browser asks for a bridge session,
/// which is the same promise — one backend connection, this caller's alone —
/// so `SELECT`, `MULTI` and `CLIENT SETNAME` stay where they were typed
/// (ADR 4). Same signature as the native dialer, so the terminal, the live
/// tail and the client list keep their call sites.
#[cfg(target_family = "wasm")]
pub async fn open_single_connection(
    config: &config::RedisServer,
    db: usize,
    _use_cache: bool,
) -> Result<conn::RedisAsyncConn, error::Error> {
    manager::get_connection_manager()
        .open_dedicated_connection(&config.id, db)
        .await
}

/// Nothing to install: the browser build links no rustls, because every TLS
/// handshake Zedis makes on the web is made by the bridge (ADR 9). Kept as a
/// no-op so `run()` reads the same on both targets — the call is a promise
/// that no connection happens before a provider is chosen, and that promise
/// is trivially true here.
#[cfg(target_family = "wasm")]
pub fn install_crypto_provider() {}

#[cfg(not(target_family = "wasm"))]
pub use manager::ShardedPubSub;
pub use manager::get_connection_manager;
pub use manager::{
    AccessMode, AtomicSlotMigration, CLUSTER_HASH_SLOTS, ClusterMasterSlotSummary, ClusterSlotMap, ClusterSlotRange,
    CommandLogKind, CommandStat, ExpireCondition, FAILOVER_TIMEOUT_MS, HeatMetric, HeatProbe, KeyMemoryUsage,
    MAX_PUBSUB_CHANNELS, MatchLocation, NodeHealth, PubsubChannel, PubsubChannelsSnapshot, REBALANCE_THRESHOLD_PCT,
    RebalanceMove, RedisClientDescription, SearchableType, SlotMigrationDialect, SlowLogEntry, TopologyEntry,
    TopologyMaster, ValueMatch, ValueSearchRound, ValueSearchSpec, cluster_cancel_slot_migrations,
    cluster_get_slot_migrations, cluster_migrate_slots, command_log_reset, command_logs, group_slot_ranges,
    plan_cluster_rebalance, plan_reshard_slots, slots_in_ranges, unassigned_slot_ranges,
};
pub use search::{
    AggregateCursorResult, AggregateOptions, AggregateResult, CreateFieldSpec, CreateIndexOptions, FieldKind,
    FieldSchema, IndexInfo, ReducerFn, ReducerSpec, SearchOptions, SearchResult, SpellingSuggestion, escape_tag_value,
    ft_aggregate, ft_aggregate_cursor, ft_alter_add, ft_create, ft_cursor_del, ft_cursor_read, ft_dropindex,
    ft_explain, ft_hybrid, ft_hybrid_with_params, ft_info, ft_list, ft_profile, ft_profile_hybrid, ft_search,
    ft_spellcheck, ft_tagvals,
};
// The capability matrix is pure logic and lives in `zedis-core`; re-exported
// here so call sites keep using `crate::connection::Capability` unchanged.
pub use zedis_core::capability::Capability;
pub use zedis_core::features::{CommandStatus, ServerCommand, ServerFeatures, ServerFlavor};
pub use zedis_core::replication::{ReplicationInfo, ReplicationReplica, ReplicationRole};
pub use zset_ops::{
    ScoredMember, zset_add_many, zset_card, zset_count_by_score, zset_mpop, zset_put, zset_range, zset_range_by_score,
    zset_remove, zset_scan,
};
/// Sweep what has gone stale. The client cache is swept on both targets; the
/// socket pool and the SSH session store exist only where there are sockets.
pub fn clear_expired_cache() {
    #[cfg(not(target_family = "wasm"))]
    {
        let (removed_count, total_count) = async_connection::clear_expired_connection_pool();
        if removed_count > 0 {
            info!(removed_count, total_count, "clear expired redis connection")
        }
    }

    let (removed_count, total_count) = manager::clear_expired_clients();
    if removed_count > 0 {
        info!(removed_count, total_count, "clear expired redis client")
    }

    #[cfg(not(target_family = "wasm"))]
    {
        let (removed_count, total_count) = ssh_tunnel::clear_expired_ssh_sessions();
        if removed_count > 0 {
            info!(removed_count, total_count, "clear expired ssh session")
        }
    }
}
pub use command::*;
