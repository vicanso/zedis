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

use crate::helpers::EditorAction;
use crate::states::{ErrorMessage, GlobalEvent, NotificationAction, ZedisGlobalStore, ZedisServerState};
use bytes::Bytes;
use gpui::prelude::*;
use gpui::{EventEmitter, SharedString};

/// Background task types for Redis operations
///
/// Each variant represents a specific async operation that runs in the background
#[derive(Clone, PartialEq, Debug)]
pub enum ServerTask {
    /// Refresh the Redis server info
    RefreshRedisInfo,

    /// User-driven `DBSIZE` after an add/delete, so the status-bar total
    /// does not wait out the heartbeat's minute.
    RefreshDbsize,

    /// The size, encoding and heat after a write to the selected key, so the
    /// key bar describes the value as it now is without reloading it.
    RefreshValueHeader,

    /// Auto refresh keys
    AutoRefresh,

    /// Connect to and load metadata from a server
    SelectServer,

    /// Discover a cluster's nodes and slots again after an operation that
    /// changed them
    ReloadTopology,

    /// Background probe of which commands the server offers this user
    /// (`ServerFeatures`); runs once per server after connect.
    ProbeFeatures,

    /// Fill in key types for unknown keys
    FillKeyTypes,

    /// Load value data for a selected key
    Selectkey,

    /// Delete a key from Redis
    DeleteKey,

    /// Reload value data for a selected key
    ReloadValue,

    /// One type-native operation (LTRIM / ZINCRBY / INCRBY / …) on the
    /// selected key
    RunKeyOperation,

    /// Delete a stream consumer (XGROUP DELCONSUMER)
    DeleteStreamConsumer,

    /// Set a stream's last-generated id (XSETID)
    SetStreamId,

    /// Delete multiple keys from Redis
    DeleteKeys,

    /// Scan for keys matching pattern
    ScanKeys,

    /// Scan keys with a specific prefix (for lazy folder loading)
    ScanPrefix,

    /// Open / close the entry's write window (ADR 14); a no-op on the
    /// desktop, a bridge call in the browser.
    UnlockWrites,
    LockWrites,

    /// Add a new key
    AddKey,
    /// Update TTL (time-to-live) for a key
    UpdateKeyTtl,
    /// Rename a key (RENAME / RENAMENX)
    RenameKey,

    /// Delete an item from a list
    RemoveListValue,

    /// Update a value in a list
    UpdateListValue,

    /// Push a value to a list
    PushListValue,

    /// Load more items
    LoadMoreValue,

    /// Add a value to a set
    AddSetValue,
    /// Update a value in a set
    UpdateSetValue,
    /// Remove a value from a set
    RemoveSetValue,

    /// Add a value to a zset
    AddZsetValue,
    /// Remove a value from a zset
    RemoveZsetValue,

    /// Add a field-value pair to a hash
    AddHashField,
    /// Update a field-value pair in a hash
    UpdateHashField,
    /// Remove a value from a hash
    RemoveHashField,

    /// Add a stream entry
    AddStreamEntry,
    /// Remove a stream entry
    RemoveStreamEntry,
    /// Fetch XINFO / XPENDING stats for a stream
    FetchStreamInfo,
    /// XGROUP CREATE — create a consumer group
    CreateStreamGroup,
    /// XGROUP CREATECONSUMER — add an empty consumer to a group
    CreateStreamConsumer,
    /// XGROUP SETID — reposition a group's last-delivered-id
    SetStreamGroupId,
    /// XGROUP DESTROY — drop a consumer group (and its PEL)
    DestroyStreamGroup,
    /// XACK — acknowledge one pending entry
    AckStreamEntry,
    /// XACKDEL — acknowledge one pending entry and delete it (Redis 8.2+)
    AckDelStreamEntry,
    /// XNACK — release one pending entry back to the group PEL (Redis 8.8+)
    NackStreamEntry,
    /// XCLAIM — reassign one pending entry to a consumer
    ClaimStreamEntry,
    /// XAUTOCLAIM — batch-claim idle pending entries to a consumer
    AutoclaimStreamEntries,
    /// XTRIM — cut the stream by MAXLEN or MINID
    TrimStream,
    /// Next XPENDING page for one group
    LoadStreamPending,

    /// `FLUSHDB` — wipe the current database (fanned out across masters).
    FlushDb,
    /// `FLUSHALL` — wipe every database on the instance.
    FlushAll,

    /// Save edited value back to Redis
    SaveValue,

    /// Publish a message to a channel
    PublishMessage,

    /// `BGSAVE` — trigger an asynchronous RDB snapshot fork on all masters.
    Bgsave,
    /// `BGSAVE CANCEL` — stop the snapshot in progress (Valkey 8.1+).
    BgsaveCancel,
    /// `CLIENT UNPAUSE` from the status bar's pause chip.
    ClientUnpause,
    /// `BGREWRITEAOF` — trigger an asynchronous AOF rewrite on all masters.
    Bgrewriteaof,
    /// `MEMORY PURGE` — ask jemalloc to release dirty pages back to the OS.
    MemoryPurge,

    /// `CLUSTER FAILOVER [FORCE]` — promote a specific replica to master.
    /// Targeted at one replica's `host:port`, not fanned out.
    ClusterFailover,
    /// `CLUSTER MEET host port` — introduce a new node to the cluster.
    /// Sent once to any reachable master; gossip distributes membership.
    ClusterMeet,
    /// `CLUSTER FORGET node_id` — drop a node from the cluster view.
    /// Fanned out to every master; Redis re-adds via gossip if any master
    /// is missed within 60s, so fan-out is the safe shape.
    ClusterForget,
    /// `CLUSTER REPLICATE node_id` — make a specific node become a
    /// replica of the given master. Targeted at one node's `host:port`.
    ClusterReplicate,
    /// `CLUSTER SETSLOT` + `MIGRATE` reshard batch — moves one or more
    /// hash slots from their current owner to a target master.
    ClusterReshard,
    /// `CLUSTER SETSLOT <slot> STABLE` on both ends of an interrupted
    /// migration — clears the MIGRATING / IMPORTING markers it left.
    ClusterStabilizeSlot,
    /// `CLUSTER ADDSLOTS` — give unowned slots back to a master, the
    /// repair for a cluster that lost slot coverage.
    ClusterAddSlots,
    /// `CLUSTER MIGRATESLOTS` — hand whole slot ranges to another master
    /// and let the server move them (Valkey 9 atomic slot migration).
    ClusterMigrateSlots,
    /// `CLUSTER CANCELSLOTMIGRATIONS` — abort the atomic migrations a
    /// source node started.
    ClusterCancelSlotMigrations,

    /// `REPLICAOF host port` / `REPLICAOF NO ONE` — the standalone
    /// replication link, sent to the pooled client's node.
    Replicaof,
    /// `FAILOVER TO host port [FORCE] TIMEOUT ms` / `FAILOVER ABORT` — the
    /// standalone primary switch, sent to the pooled client's node.
    Failover,

    /// `SENTINEL FAILOVER master_name` — force a manual failover on
    /// the named master. Fanned out to all sentinel instances via
    /// the pooled client.
    SentinelFailover,
    /// `SENTINEL RESET pattern` — reset master state matching the
    /// given glob pattern.
    SentinelReset,
    /// `SENTINEL REMOVE master_name` — stop monitoring the named
    /// master across all sentinel instances.
    SentinelRemove,
    /// `SENTINEL MASTERS` — the monitored masters with their quorum and
    /// timing, for the Topology panel.
    SentinelInfo,
    /// `SENTINEL MONITOR name ip port quorum` on every sentinel.
    SentinelMonitor,
    /// `SENTINEL SET name option value` on every sentinel.
    SentinelSet,
    /// `SENTINEL CKQUORUM name` on every sentinel.
    SentinelCkquorum,
    /// `SENTINEL FLUSHCONFIG` on every sentinel.
    SentinelFlushConfig,
    /// `SCRIPT KILL` / `FUNCTION KILL` on every data node, over fresh
    /// connections a BUSY server still answers.
    KillScript,
}

impl ServerTask {
    /// The refreshes the app runs by itself, on a timer or behind a view:
    /// starting one changes nothing anybody sees, and a failure of one is
    /// not the user's to be told about.
    pub fn is_background_refresh(&self) -> bool {
        matches!(
            self,
            ServerTask::RefreshRedisInfo | ServerTask::RefreshDbsize | ServerTask::RefreshValueHeader
        )
    }

    /// Get string representation of task (for logging and error messages)
    pub fn as_str(&self) -> &'static str {
        match self {
            ServerTask::RefreshRedisInfo => "refresh_redis_info",
            ServerTask::RefreshDbsize => "refresh_dbsize",
            ServerTask::RefreshValueHeader => "refresh_value_header",
            ServerTask::AutoRefresh => "auto_refresh",
            ServerTask::SelectServer => "select_server",
            ServerTask::ReloadTopology => "reload_topology",
            ServerTask::ProbeFeatures => "probe_features",
            ServerTask::FillKeyTypes => "fill_key_types",
            ServerTask::Selectkey => "select_key",
            ServerTask::DeleteKey => "delete_key",
            ServerTask::ReloadValue => "reload_value",
            ServerTask::RunKeyOperation => "run_key_operation",
            ServerTask::DeleteStreamConsumer => "delete_stream_consumer",
            ServerTask::SetStreamId => "set_stream_id",
            ServerTask::DeleteKeys => "delete_keys",
            ServerTask::ScanKeys => "scan_keys",
            ServerTask::ScanPrefix => "scan_prefix",
            ServerTask::UnlockWrites => "unlock_writes",
            ServerTask::LockWrites => "lock_writes",
            ServerTask::AddKey => "add_key",
            ServerTask::UpdateKeyTtl => "update_key_ttl",
            ServerTask::RenameKey => "rename_key",
            ServerTask::RemoveListValue => "remove_list_value",
            ServerTask::UpdateListValue => "update_list_value",
            ServerTask::LoadMoreValue => "load_more_value",
            ServerTask::FlushDb => "flush_db",
            ServerTask::FlushAll => "flush_all",
            ServerTask::SaveValue => "save_value",
            ServerTask::PushListValue => "push_list_value",
            ServerTask::AddSetValue => "add_set_value",
            ServerTask::UpdateSetValue => "update_set_value",
            ServerTask::RemoveSetValue => "remove_set_value",
            ServerTask::AddZsetValue => "add_zset_value",
            ServerTask::RemoveZsetValue => "remove_zset_value",
            ServerTask::AddHashField => "add_hash_field",
            ServerTask::UpdateHashField => "update_hash_field",
            ServerTask::RemoveHashField => "remove_hash_field",
            ServerTask::AddStreamEntry => "add_stream_entry",
            ServerTask::RemoveStreamEntry => "remove_stream_entry",
            ServerTask::FetchStreamInfo => "fetch_stream_info",
            ServerTask::CreateStreamGroup => "create_stream_group",
            ServerTask::CreateStreamConsumer => "create_stream_consumer",
            ServerTask::SetStreamGroupId => "set_stream_group_id",
            ServerTask::DestroyStreamGroup => "destroy_stream_group",
            ServerTask::AckStreamEntry => "ack_stream_entry",
            ServerTask::AckDelStreamEntry => "ackdel_stream_entry",
            ServerTask::NackStreamEntry => "nack_stream_entry",
            ServerTask::ClaimStreamEntry => "claim_stream_entry",
            ServerTask::AutoclaimStreamEntries => "autoclaim_stream_entries",
            ServerTask::TrimStream => "trim_stream",
            ServerTask::LoadStreamPending => "load_stream_pending",
            ServerTask::PublishMessage => "publish_message",
            ServerTask::Bgsave => "bgsave",
            ServerTask::BgsaveCancel => "bgsave_cancel",
            ServerTask::ClientUnpause => "client_unpause",
            ServerTask::Bgrewriteaof => "bgrewriteaof",
            ServerTask::MemoryPurge => "memory_purge",
            ServerTask::ClusterFailover => "cluster_failover",
            ServerTask::ClusterMeet => "cluster_meet",
            ServerTask::ClusterForget => "cluster_forget",
            ServerTask::ClusterReplicate => "cluster_replicate",
            ServerTask::ClusterReshard => "cluster_reshard",
            ServerTask::ClusterStabilizeSlot => "cluster_stabilize_slot",
            ServerTask::ClusterAddSlots => "cluster_add_slots",
            ServerTask::ClusterMigrateSlots => "cluster_migrate_slots",
            ServerTask::ClusterCancelSlotMigrations => "cluster_cancel_slot_migrations",
            ServerTask::Replicaof => "replicaof",
            ServerTask::Failover => "failover",
            ServerTask::SentinelFailover => "sentinel_failover",
            ServerTask::SentinelReset => "sentinel_reset",
            ServerTask::SentinelRemove => "sentinel_remove",
            ServerTask::SentinelInfo => "sentinel_info",
            ServerTask::SentinelMonitor => "sentinel_monitor",
            ServerTask::SentinelSet => "sentinel_set",
            ServerTask::SentinelCkquorum => "sentinel_ckquorum",
            ServerTask::SentinelFlushConfig => "sentinel_flushconfig",
            ServerTask::KillScript => "kill_script",
        }
    }
}

/// Events emitted by server state for reactive UI updates
#[derive(Debug)]
pub enum ServerEvent {
    /// A new background task has started.
    TaskStarted(ServerTask),

    /// `ZedisServerState::sentinel_masters` was refreshed.
    SentinelInfoUpdated,

    /// Terminal toggled
    TerminalToggled(bool),

    /// A key has been selected for viewing/editing
    KeySelected(SharedString),
    /// Key scan reset
    KeyScanReset,
    /// Key scan operation has started
    KeyScanStarted,
    /// Key scan found a new batch of keys.
    KeyScanPaged,
    /// Key scan operation has fully completed.
    KeyScanFinished,
    /// Key collapse all
    KeyCollapseAll,

    /// Key tree has been updated
    KeyTreeUpdated,
    /// The tree lists a different number of the loaded keys than it did
    /// (`ZedisServerState::listed_count`).
    KeysListed,
    /// A rename's destination key already exists; the editor confirms an
    /// overwrite before issuing a clobbering RENAME. Carries (old, new).
    RenameTargetExists(SharedString, SharedString),

    /// A key's value has been fetched (initial load).
    ValueLoaded,
    /// A key's value has been updated
    ValueUpdated,
    /// A string save was refused by the `SET … IFEQ` guard: the value on
    /// the server no longer matches what this client loaded (another
    /// writer got there first). The latest value is being reloaded; the
    /// editor offers an explicit overwrite with the carried draft — the
    /// exact bytes the refused save tried to write, so the retry doesn't
    /// depend on an input field that the reload may have re-synced.
    ValueSaveConflict { key: SharedString, draft: Bytes },
    /// An open string key delete was refused by `DELEX … IFDEQ`: the value on
    /// the server changed after it was loaded (and the key still exists). The
    /// latest value is being reloaded; the editor shows a notification with an
    /// explicit "Delete anyway" action triggering a plain `DEL` confirmation.
    ValueDeleteConflict { key: SharedString },
    /// A key's value view mode has been updated
    ValueModeViewUpdated,
    /// Load more value
    ValuePaginationStarted,
    /// Load more value
    ValuePaginationFinished,
    /// Add a value to a set、list、hash、zset
    ValueAdded,

    /// User selected a different server
    ServerSelected(SharedString),
    /// Server metadata (info/dbsize) has been refreshed.
    ServerInfoUpdated,
    /// The per-command feature matrix changed — the background probe
    /// finished, or a runtime `NOPERM` / `unknown command` reply taught us
    /// something. Panels re-evaluate what they can offer.
    FeaturesProbed,
    /// Periodic redis info updated.
    ServerRedisInfoUpdated,
    /// Live-connection health (online / reconnecting / offline) changed,
    /// driven by the heartbeat PING outcome. Emitted only on a transition.
    ConnectionHealthChanged,
    /// An in-flight cluster reshard advanced (or finished — read
    /// `reshard_progress()` for the current state).
    ClusterReshardProgress,

    /// Soft wrap changed
    SoftWrapToggled(bool),
    /// An error occurred.
    ErrorOccurred(ErrorMessage),

    /// A pubsub message was published
    PubsubMessagePublished,

    /// Trigger Action
    EditionActionTriggered(EditorAction),
}

impl EventEmitter<ServerEvent> for ZedisServerState {}

impl ZedisServerState {
    pub fn emit_editor_action(&self, event: EditorAction, cx: &mut Context<Self>) {
        // Gate mutators via the capability matrix so read-only stays usable
        // for reload / export / history / diff while Create/Save/TTL/… stay
        // blocked. See `connection::Capability`.
        use crate::connection::Capability;
        let cap = match event {
            EditorAction::Create => Capability::CreateKey,
            // Replace and the JSON re-renderings edit the draft the Save
            // button then writes.
            EditorAction::Save | EditorAction::FindReplace | EditorAction::FormatJson | EditorAction::MinifyJson => {
                Capability::SaveValue
            }
            EditorAction::UpdateTtl | EditorAction::EditTtlDuration | EditorAction::EditTtlAbsolute => {
                Capability::SetTtl
            }
            EditorAction::PersistTtl => Capability::PersistTtl,
            EditorAction::ImportValue => Capability::ImportValue,
            EditorAction::Delete | EditorAction::DeleteWithoutConfirm => Capability::DeleteKey,
            EditorAction::Rename => Capability::RenameKey,
            EditorAction::CopyTo => Capability::CopyKeyToServer,
            EditorAction::CopyKeyLink => Capability::CopyToClipboard,
            EditorAction::ExportValue => Capability::ExportValue,
            // Reading what was changed is a read, like any other diff.
            EditorAction::DiffHistory(_)
            | EditorAction::DiffWithServer
            | EditorAction::StringLcs
            | EditorAction::ChangeLog
            | EditorAction::WatchTimeline => Capability::DiffValues,
            EditorAction::LoadHistory(_) => Capability::LoadHistory,
            EditorAction::Reload | EditorAction::ViewBitmap => Capability::ReloadValue,
            EditorAction::ReloadKeyTree => Capability::RefreshKeys,
            EditorAction::AutoRefresh(_) => Capability::AutoRefresh,
            EditorAction::Search | EditorAction::Cmd => Capability::SearchFilter,
        };
        if !self.can(cap) {
            return;
        }
        cx.emit(ServerEvent::EditionActionTriggered(event));
    }
    pub fn emit_info_notification(&self, message: SharedString, cx: &mut Context<Self>) {
        cx.global::<ZedisGlobalStore>().clone().update(cx, |_state, cx| {
            cx.emit(GlobalEvent::Notification(NotificationAction::new_info(message)));
        });
    }
    pub fn emit_success_notification(&self, message: SharedString, title: SharedString, cx: &mut Context<Self>) {
        cx.global::<ZedisGlobalStore>().clone().update(cx, |_state, cx| {
            cx.emit(GlobalEvent::Notification(
                NotificationAction::new_success(message).with_title(title),
            ));
        });
    }
    pub fn emit_warning_notification(&self, message: SharedString, cx: &mut Context<Self>) {
        cx.global::<ZedisGlobalStore>().clone().update(cx, |_state, cx| {
            cx.emit(GlobalEvent::Notification(NotificationAction::new_warning(message)));
        });
    }
    pub fn emit_warning_notification_with_title(
        &self,
        message: SharedString,
        title: SharedString,
        cx: &mut Context<Self>,
    ) {
        cx.global::<ZedisGlobalStore>().clone().update(cx, |_state, cx| {
            cx.emit(GlobalEvent::Notification(
                NotificationAction::new_warning(message).with_title(title),
            ));
        });
    }
    pub fn emit_error_notification(&self, message: SharedString, cx: &mut Context<Self>) {
        cx.global::<ZedisGlobalStore>().clone().update(cx, |_state, cx| {
            cx.emit(GlobalEvent::Notification(NotificationAction::new_error(message)));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The heartbeat, the key total and the open key's header refresh by
    /// themselves; nothing the user asked for does.
    #[test]
    fn only_what_refreshes_by_itself_is_a_background_refresh() {
        for task in [
            ServerTask::RefreshRedisInfo,
            ServerTask::RefreshDbsize,
            ServerTask::RefreshValueHeader,
        ] {
            assert!(task.is_background_refresh(), "{task:?}");
        }
        for task in [
            ServerTask::ProbeFeatures,
            ServerTask::SelectServer,
            ServerTask::DeleteKey,
            ServerTask::AutoRefresh,
        ] {
            assert!(!task.is_background_refresh(), "{task:?}");
        }
    }
}
