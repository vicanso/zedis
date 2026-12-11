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

//! Redis HASH data type operations module.
//!
//! This module provides functionality for managing Redis HASH operations including:
//! - Loading HASH field-value pairs with pagination support via HSCAN
//! - Adding/updating fields in a HASH (HSET)
//! - Removing fields from a HASH (HDEL)
//! - Filtering HASH fields with pattern matching
//! - Efficient incremental loading for large HASHes

use super::{
    KeyType, RedisValueData, ServerTask, ZedisServerState,
    element::KvElement,
    value::{RedisHashValue, RedisValue, RedisValueStatus},
};
use crate::helpers::unix_ts;
use crate::{
    connection::{
        CommandStatus, FieldTtl, ServerCommand, ServerDb, hash_delete_fields, hash_field_ttls, hash_len, hash_scan,
        rename_hash_field, set_hash_field_ttl, write_hash_field, write_hash_fields,
    },
    error::Error,
    states::{SUCCESS_NOTIFY_THRESHOLD, ServerEvent, i18n_hash_editor},
};
use bytes::Bytes;
use gpui::{SharedString, prelude::*};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tracing::debug;
use zedis_core::change_log::ChangeEntry;

type Result<T, E = Error> = std::result::Result<T, E>;

/// Retrieves HASH field-value pairs using Redis HSCAN command for cursor-based pagination.
///
/// # Arguments
/// * `at` - Where the key lives
/// * `key` - The HASH key to scan
/// * `keyword` - Optional filter keyword for field names (will be wrapped with wildcards)
/// * `cursor` - Current cursor position (0 to start, returned cursor to continue)
/// * `count` - Hint for number of field-value pairs to return per iteration
///
/// # Returns
/// A tuple of (next_cursor, field-value pairs) where next_cursor is 0 when scan is complete
async fn get_redis_hash_value(
    at: &ServerDb,
    key: &str,
    keyword: Option<SharedString>,
    cursor: u64,
    count: usize,
) -> Result<(u64, Vec<(KvElement, KvElement)>)> {
    // HSCAN with MATCH `*keyword*` (or everything) and COUNT.
    let (next_cursor, raw_values) = hash_scan(at, key, keyword.as_deref(), cursor, count).await?;

    // The bytes stay as answered; the text each shows is decoded from them.
    let values = raw_values
        .into_iter()
        .map(|(field, value)| (KvElement::from_raw(field), KvElement::from_raw(value)))
        .collect();

    Ok((next_cursor, values))
}

/// Fetches per-field TTLs for the given fields using the Redis HTTL command.
///
/// Only available on Redis 7.4+. Returns a map of field → TTL (seconds).
/// Fields with no expiry (HTTL returns -1) are omitted from the map.
async fn get_hash_field_ttls(at: &ServerDb, key: &str, fields: &[KvElement]) -> Result<HashMap<SharedString, i64>> {
    let names: Vec<&[u8]> = fields.iter().map(|field| field.raw().as_ref()).collect();
    let ttls = hash_field_ttls(at, key, &names).await?;
    let map = fields
        .iter()
        .zip(ttls.iter())
        .filter(|(_, ttl)| **ttl >= 0)
        .map(|(field, ttl)| (field.text().clone(), *ttl))
        .collect();
    Ok(map)
}

/// Performs initial load of a Redis HASH value.
///
/// Fetches the total number of fields (HLEN) and loads the first batch of field-value
/// pairs (up to 100). This is called when a HASH key is first opened in the editor.
///
/// # Arguments
/// * `at` - Where the key lives
/// * `key` - The HASH key to load
/// * `supports_field_ttl` - Whether the server supports per-field TTL (Redis 7.4+)
///
/// # Returns
/// A `RedisValue` containing HASH metadata and initial field-value pairs
pub(crate) async fn first_load_hash_value(at: &ServerDb, key: &str, supports_field_ttl: bool) -> Result<RedisValue> {
    // Get total number of fields in the HASH
    let size = hash_len(at, key).await?;

    // Load first batch of field-value pairs (up to 100)
    let (cursor, values) = get_redis_hash_value(at, key, None, 0, 100).await?;

    // If cursor is 0, all values have been loaded in one iteration
    let done = cursor == 0;

    let field_ttls = if supports_field_ttl {
        let field_names: Vec<KvElement> = values.iter().map(|(f, _)| f.clone()).collect();
        get_hash_field_ttls(at, key, &field_names).await.unwrap_or_else(|e| {
            debug!(error = %e, "hash field TTLs unavailable, showing none");
            HashMap::new()
        })
    } else {
        HashMap::new()
    };

    Ok(RedisValue {
        key_type: KeyType::Hash,
        data: Some(RedisValueData::Hash(Arc::new(RedisHashValue {
            cursor,
            size,
            values,
            done,
            field_ttls,
            ..Default::default()
        }))),
        ..Default::default()
    })
}
/// Apply an optimistic field update or rename locally, deduplicating if `new_field`
/// already exists among the loaded rows and updating/clearing field TTLs cleanly.
fn replace_hash_field(
    hash: &mut RedisHashValue,
    old_field: &KvElement,
    new_field: KvElement,
    new_value: KvElement,
    ttl: Option<i64>,
) {
    let is_rename = old_field.raw() != new_field.raw();
    let old_pos = hash.values.iter().position(|(f, _)| f.raw() == old_field.raw());
    if is_rename {
        hash.field_ttls.remove(old_field.text());
        if let Some(existing_pos) = hash.values.iter().position(|(f, _)| f.raw() == new_field.raw()) {
            hash.values[existing_pos].1 = new_value;
            if let Some(pos) = old_pos {
                hash.values.remove(pos);
                hash.size = hash.size.saturating_sub(1);
            }
        } else if let Some(pos) = old_pos {
            hash.values[pos] = (new_field.clone(), new_value);
        }
    } else if let Some(pos) = old_pos {
        hash.values[pos].1 = new_value;
    }

    if let Some(t) = ttl {
        if t > 0 {
            hash.field_ttls.insert(new_field.text().clone(), t);
        } else {
            hash.field_ttls.remove(new_field.text());
        }
    }
}

impl ZedisServerState {
    /// A generic helper for Redis Hash operations (Add, Remove, Update).
    /// Handles status switching, optimistic UI updates, and background task execution.
    /// Whether field writes may use `HSETEX`: only a probe that positively
    /// found the command counts — an unprobed server gets the `HSET` path,
    /// because a guessed write command fails loudly, unlike a greyed panel.
    fn hsetex_available(&self) -> bool {
        self.features().status(ServerCommand::HSetEx) == CommandStatus::Available
    }

    fn exec_hash_op<F, Fut, R>(
        &mut self,
        task: ServerTask,
        cx: &mut Context<Self>,
        optimistic_update: impl FnOnce(&mut RedisHashValue),
        redis_op: F,
        on_success: impl FnOnce(&mut Self, R, &mut Context<Self>) + Send + 'static,
    ) where
        F: FnOnce(String, ServerDb) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<R>> + Send,
        R: Send + 'static,
    {
        // Offline: no optimistic change a dropped task could not take back.
        if self.refuse_while_offline(cx) {
            return;
        }
        // The value generation this write belongs to — see `value_epoch`.
        let epoch = self.open.value_epoch;
        let Some((key, value)) = self.open.try_get_mut_key_value() else {
            return;
        };
        let key_str = key.to_string();
        value.status = RedisValueStatus::Updating;

        // Step 1: Perform local optimistic update
        if let Some(RedisValueData::Hash(hash_data)) = value.data.as_mut() {
            optimistic_update(Arc::make_mut(hash_data));
            cx.emit(ServerEvent::ValueUpdated);
        }
        cx.notify();

        let at = self.at();

        // Step 2: Spawn background task
        self.spawn(
            task,
            move || async move { redis_op(key_str, at).await },
            move |this, result, cx| {
                // Another value is on screen now (a key switch, a reload):
                // its rows and status are not this write's to touch.
                if this.open.value_epoch != epoch {
                    return;
                }
                if let Some(value) = this.open.value.as_mut() {
                    value.status = RedisValueStatus::Idle;
                }

                match result {
                    Ok(data) => {
                        on_success(this, data, cx);
                        this.refresh_value_header(cx);
                    }
                    Err(e) => {
                        this.emit_error_notification(e.to_string().into(), cx);
                        this.reload_after_failed_write(cx);
                    }
                }
                cx.notify();
            },
            cx,
        );
    }
    /// Adds a field-value pair in the Redis HASH.
    ///
    /// Creates a new field or updates an existing one; with a TTL the write
    /// and its expiry are one atomic `HSETEX` where the probe found the
    /// command (Redis 8.0+), else `HSET` then `HEXPIRE`. Updates the UI state
    /// and shows appropriate notifications based on whether it was a new
    /// field (count=1) or an update (count=0).
    ///
    /// # Arguments
    /// * `field` - The field name to add
    /// * `value` - The value to set for the field
    /// * `cx` - GPUI context for spawning async tasks and UI updates
    pub fn add_hash_value(
        &mut self,
        field: SharedString,
        value: SharedString,
        ttl: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let field_clone = field.clone();
        let value_clone = value.clone();
        let atomic = self.hsetex_available();
        // No TTL asked for means none: an `HSET` overwrite drops a field's
        // TTL anyway (7.4+), so this is the same outcome on every server.
        let field_ttl = match ttl {
            Some(secs) if secs > 0 => FieldTtl::Expire(secs),
            _ => FieldTtl::Persist,
        };
        // The field's value before the write, when it is on a loaded page. An
        // overwrite of an unloaded field is logged as an operation instead:
        // its old value is not known here, and guessing "added" would lie.
        let log_key = self.open.key.clone();
        let loaded_old = self.open.value.as_ref().and_then(|v| v.hash_value()).and_then(|h| {
            h.values
                .iter()
                .find(|(f, _)| f.raw().as_ref() == field.as_bytes())
                .map(|(_, v)| v.text().to_string())
        });
        let log_field = field.to_string();
        let log_value = value.to_string();
        self.exec_hash_op(
            ServerTask::AddHashField,
            cx,
            |_| {}, // Wait for server confirmation to avoid duplicate UI entries during scan
            move |key, at| async move {
                let created =
                    write_hash_field(&at, &key, field.as_bytes(), value.as_bytes(), field_ttl, atomic).await?;
                Ok(usize::from(created))
            },
            move |this, count, cx| {
                if let Some(log_key) = log_key {
                    let at = unix_ts();
                    let entry = if count == 1 {
                        ChangeEntry::element(at, log_field, None, Some(log_value.as_str()))
                    } else if loaded_old.is_some() {
                        ChangeEntry::element(at, log_field, loaded_old.as_deref(), Some(log_value.as_str()))
                    } else {
                        ChangeEntry::operation(at, format!("HSET {log_field}"))
                    };
                    this.record_changes(log_key, vec![entry]);
                }
                if let Some(RedisValueData::Hash(hash_data)) = this.open.value.as_mut().and_then(|v| v.data.as_mut()) {
                    let hash = Arc::make_mut(hash_data);
                    hash.size += count;
                    let loaded = hash
                        .values
                        .iter()
                        .position(|(f, _)| f.raw().as_ref() == field_clone.as_bytes());
                    // The TTL the write left: the one asked for, or none (an
                    // overwrite drops a field's TTL).
                    let set_ttl = |hash: &mut RedisHashValue| match ttl {
                        Some(secs) if secs > 0 => {
                            hash.field_ttls.insert(field_clone.clone(), secs);
                        }
                        _ => {
                            hash.field_ttls.remove(&field_clone);
                        }
                    };
                    match loaded {
                        // An overwrite of a loaded field: its row shows the
                        // new value and TTL, where it kept the old ones.
                        Some(index) => {
                            hash.values[index].1 = KvElement::from_text(&value_clone);
                            set_ttl(hash);
                        }
                        // Optimistically append if we are at the end of the scan
                        None if hash.done => {
                            set_ttl(hash);
                            hash.values
                                .push((KvElement::from_text(&field_clone), KvElement::from_text(&value_clone)));
                        }
                        None => {}
                    }
                    if hash.size > SUCCESS_NOTIFY_THRESHOLD {
                        this.emit_success_notification(
                            i18n_hash_editor(cx, "add_value_success_tips"),
                            i18n_hash_editor(cx, "add_value_success"),
                            cx,
                        );
                    }
                }
                cx.emit(ServerEvent::ValueAdded);
            },
        );
    }

    /// Adds multiple `(field, value)` pairs in the Redis HASH in one batched round-trip.
    pub fn add_hash_values(
        &mut self,
        items: Vec<(SharedString, SharedString)>,
        ttl: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let items: Vec<(SharedString, SharedString)> = items.into_iter().filter(|(f, _)| !f.is_empty()).collect();
        if items.is_empty() {
            return;
        }
        if items.len() == 1 {
            self.add_hash_value(items[0].0.clone(), items[0].1.clone(), ttl, cx);
            return;
        }
        let items_clone = items.clone();
        let atomic = self.hsetex_available();
        let field_ttl = match ttl {
            Some(secs) if secs > 0 => FieldTtl::Expire(secs),
            _ => FieldTtl::Persist,
        };
        let log_key = self.open.key.clone();
        let log_fields: Vec<String> = items.iter().map(|(f, _)| f.to_string()).collect();

        self.exec_hash_op(
            ServerTask::AddHashField,
            cx,
            |_| {},
            move |key, at| async move {
                let pairs: Vec<(&[u8], &[u8])> = items.iter().map(|(f, v)| (f.as_bytes(), v.as_bytes())).collect();
                Ok(write_hash_fields(&at, &key, &pairs, field_ttl, atomic).await?)
            },
            move |this, count, cx| {
                if let Some(log_key) = log_key {
                    let at = unix_ts();
                    let entries = log_fields
                        .into_iter()
                        .map(|f| ChangeEntry::operation(at, format!("HSET {f}")))
                        .collect();
                    this.record_changes(log_key, entries);
                }
                if let Some(RedisValueData::Hash(hash_data)) = this.open.value.as_mut().and_then(|v| v.data.as_mut()) {
                    let hash = Arc::make_mut(hash_data);
                    hash.size += count;
                    for (field_name, field_val) in items_clone {
                        let loaded = hash
                            .values
                            .iter()
                            .position(|(f, _)| f.raw().as_ref() == field_name.as_bytes());
                        let apply_ttl = |hash: &mut RedisHashValue, f: &SharedString| match ttl {
                            Some(secs) if secs > 0 => {
                                hash.field_ttls.insert(f.clone(), secs);
                            }
                            _ => {
                                hash.field_ttls.remove(f);
                            }
                        };
                        match loaded {
                            Some(index) => {
                                hash.values[index].1 = KvElement::from_text(&field_val);
                                apply_ttl(hash, &field_name);
                            }
                            None if hash.done => {
                                apply_ttl(hash, &field_name);
                                hash.values
                                    .push((KvElement::from_text(&field_name), KvElement::from_text(&field_val)));
                            }
                            None => {}
                        }
                    }
                    if hash.size > SUCCESS_NOTIFY_THRESHOLD {
                        this.emit_success_notification(
                            i18n_hash_editor(cx, "add_value_success_tips"),
                            i18n_hash_editor(cx, "add_value_success"),
                            cx,
                        );
                    }
                }
                cx.emit(ServerEvent::ValueAdded);
            },
        );
    }
    /// Updates a field-value pair in the Redis HASH — one `HSETEX` where
    /// the probe found it (Redis 8.0+), so the value and its TTL change
    /// together and an untouched TTL survives the edit (`KEEPTTL`); the
    /// `HSET` fallback cannot keep one, the server drops it with the old
    /// value.
    ///
    /// # Arguments
    /// * `old_field` - The field as loaded (its bytes name it to the server)
    /// * `new_field` - The field's bytes after the edit (the same when not renaming)
    /// * `new_value` - The value's bytes after the edit
    /// * `ttl`       - `Some(secs)` sets a TTL, `Some(-1)` removes it, `None` leaves it unchanged
    /// * `cx`        - GPUI context
    pub fn update_hash_value(
        &mut self,
        old_field: KvElement,
        new_field: Bytes,
        new_value: Bytes,
        ttl: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let new_field = KvElement::from_raw(new_field);
        let new_value = KvElement::from_raw(new_value);
        let old_field_clone = old_field.clone();
        let new_field_clone = new_field.clone();
        let new_value_clone = new_value.clone();
        let is_rename = old_field.raw() != new_field.raw();
        let atomic = self.hsetex_available();
        let field_ttl = FieldTtl::from_editor(ttl);

        let log_key = self.open.key.clone();
        let log_old_value = self.open.value.as_ref().and_then(|v| v.hash_value()).and_then(|h| {
            h.values
                .iter()
                .find(|(f, _)| f.raw() == old_field.raw())
                .map(|(_, v)| v.text().to_string())
        });
        let log_old_field = old_field.text().to_string();
        let log_new_field = new_field.text().to_string();
        let log_new_value = new_value.text().to_string();
        self.exec_hash_op(
            ServerTask::UpdateHashField,
            cx,
            move |hash| replace_hash_field(hash, &old_field_clone, new_field_clone, new_value_clone, ttl),
            move |key, at| async move {
                if is_rename {
                    rename_hash_field(
                        &at,
                        &key,
                        old_field.raw(),
                        new_field.raw(),
                        new_value.raw(),
                        field_ttl,
                        atomic,
                    )
                    .await?;
                } else {
                    write_hash_field(&at, &key, new_field.raw(), new_value.raw(), field_ttl, atomic).await?;
                }
                Ok(())
            },
            move |this, _, cx| {
                if let Some(log_key) = log_key {
                    let at = unix_ts();
                    let entries = if !is_rename {
                        vec![ChangeEntry::element(
                            at,
                            log_new_field,
                            log_old_value.as_deref(),
                            Some(log_new_value.as_str()),
                        )]
                    } else {
                        // A rename is the old field leaving and the new one arriving.
                        vec![
                            ChangeEntry::element(at, log_old_field, log_old_value.as_deref(), None),
                            ChangeEntry::element(at, log_new_field, None, Some(log_new_value.as_str())),
                        ]
                    };
                    this.record_changes(log_key, entries);
                }
                this.emit_info_notification(i18n_hash_editor(cx, "update_exist_field_value_success_tips"), cx);
                cx.emit(ServerEvent::ValueUpdated);
            },
        );
    }
    /// Sets one field's TTL, or takes it away (`None`), its value left
    /// alone — the hash row menu's Set field TTL… / Remove field TTL
    /// (#225). A field deleted since it was listed is said so, and the
    /// value read again.
    pub fn set_hash_field_ttl(&mut self, field: KvElement, ttl: Option<u64>, cx: &mut Context<Self>) {
        let name = field.text().clone();
        self.exec_hash_op(
            ServerTask::UpdateHashField,
            cx,
            move |hash| match ttl {
                Some(secs) => {
                    hash.field_ttls.insert(name, i64::try_from(secs).unwrap_or(i64::MAX));
                }
                None => {
                    hash.field_ttls.remove(&name);
                }
            },
            move |key, at| async move { Ok(set_hash_field_ttl(&at, &key, field.raw(), ttl).await?) },
            move |this, present, cx| {
                if !present {
                    this.emit_error_notification(i18n_hash_editor(cx, "field_ttl_gone"), cx);
                    this.reload_after_failed_write(cx);
                }
            },
        );
    }

    /// Applies a filter to HASH fields by resetting the scan state with a keyword.
    ///
    /// Creates a new HASH value state with the filter keyword and triggers a load.
    /// This allows users to search for specific fields matching a pattern.
    ///
    /// # Arguments
    /// * `keyword` - The search keyword to filter field names (will be wrapped with wildcards)
    /// * `cx` - GPUI context for UI updates
    pub fn filter_hash_value(&mut self, keyword: SharedString, cx: &mut Context<Self>) {
        let Some(value) = self.open.value.as_mut() else {
            return;
        };
        let Some(hash) = value.hash_value() else {
            return;
        };

        // Create new HASH state with filter keyword, reset cursor to start fresh scan
        let new_hash = RedisHashValue {
            keyword: Some(keyword),
            size: hash.size,
            expiring_only: hash.expiring_only,
            ..Default::default()
        };
        value.data = Some(RedisValueData::Hash(Arc::new(new_hash)));
        // A new scan: a page of the previous keyword still in flight is
        // dropped by the generation, so it cannot hold this one back either.
        value.status = RedisValueStatus::Idle;
        self.open.next_epoch();

        // Trigger load with the new filter
        self.load_more_hash_value(cx);
    }

    /// Whether the open Hash key currently filters to expiring fields only.
    pub fn hash_expiring_only(&self) -> bool {
        self.open
            .value
            .as_ref()
            .and_then(|v| v.hash_value())
            .is_some_and(|h| h.expiring_only)
    }

    /// Toggle filtering the open Hash key to only fields with an active TTL.
    pub fn toggle_hash_expiring_only(&mut self, cx: &mut Context<Self>) {
        let Some(value) = self.open.value.as_mut() else {
            return;
        };
        let Some(RedisValueData::Hash(hash_data)) = value.data.as_mut() else {
            return;
        };
        let hash = Arc::make_mut(hash_data);
        hash.expiring_only = !hash.expiring_only;
        let should_scan_more = hash.expiring_only && !hash.done && hash.field_ttls.len() < 50;
        cx.emit(ServerEvent::ValueUpdated);
        cx.notify();
        if should_scan_more {
            self.load_more_hash_value(cx);
        }
    }
    /// Removes a field from the Redis HASH.
    ///
    /// Uses HDEL command to delete the specified field and updates both the
    /// Redis field count and the local UI state.
    ///
    /// # Arguments
    /// * `remove_field` - The field to remove, as loaded
    /// * `cx` - GPUI context for spawning async tasks and UI updates
    pub fn remove_hash_value(&mut self, remove_field: KvElement, cx: &mut Context<Self>) {
        let remove_field_clone = remove_field.clone();
        let log_key = self.open.key.clone();
        let log_old = self.open.value.as_ref().and_then(|v| v.hash_value()).and_then(|h| {
            h.values
                .iter()
                .find(|(f, _)| f.raw() == remove_field.raw())
                .map(|(_, v)| v.text().to_string())
        });
        let log_field = remove_field.text().to_string();
        self.exec_hash_op(
            ServerTask::RemoveHashField,
            cx,
            move |hash| {
                hash.size = hash.size.saturating_sub(1);
                hash.values.retain(|(f, _)| f.raw() != remove_field_clone.raw());
            },
            move |key, at| async move { Ok(hash_delete_fields(&at, &key, &[remove_field.raw().as_ref()]).await?) },
            move |this, removed, cx| {
                if removed > 0
                    && let Some(log_key) = log_key
                {
                    this.record_changes(
                        log_key,
                        vec![ChangeEntry::element(unix_ts(), log_field, log_old.as_deref(), None)],
                    );
                }
                cx.emit(ServerEvent::ValueUpdated);
            },
        );
    }

    /// Removes several fields in one `HDEL` — the table's multi-select
    /// delete. One round trip and one optimistic update rather than N of
    /// each.
    pub fn remove_hash_values(&mut self, remove_fields: Vec<KvElement>, cx: &mut Context<Self>) {
        if remove_fields.is_empty() {
            return;
        }
        let log_key = self.open.key.clone();
        let log_removed: Vec<(String, Option<String>)> = {
            let loaded = self.open.value.as_ref().and_then(|v| v.hash_value());
            remove_fields
                .iter()
                .map(|field| {
                    let old = loaded.as_ref().and_then(|h| {
                        h.values
                            .iter()
                            .find(|(f, _)| f.raw() == field.raw())
                            .map(|(_, v)| v.text().to_string())
                    });
                    (field.text().to_string(), old)
                })
                .collect()
        };
        let gone: HashSet<Bytes> = remove_fields.iter().map(|field| field.raw().clone()).collect();
        self.exec_hash_op(
            ServerTask::RemoveHashField,
            cx,
            move |hash| {
                let before = hash.values.len();
                hash.values.retain(|(field, _)| !gone.contains(field.raw()));
                hash.size = hash.size.saturating_sub(before - hash.values.len());
            },
            move |key, at| async move {
                let fields: Vec<&[u8]> = remove_fields.iter().map(|field| field.raw().as_ref()).collect();
                Ok(hash_delete_fields(&at, &key, &fields).await?)
            },
            move |this, _, cx| {
                if let Some(log_key) = log_key {
                    let at = unix_ts();
                    let entries = log_removed
                        .into_iter()
                        .map(|(field, old)| ChangeEntry::element(at, field, old.as_deref(), None))
                        .collect();
                    this.record_changes(log_key, entries);
                }
                cx.emit(ServerEvent::ValueUpdated);
            },
        );
    }
    /// Loads the next batch of HASH field-value pairs using cursor-based pagination.
    ///
    /// Uses HSCAN to incrementally load field-value pairs without blocking on large HASHes.
    /// When filtering is active, uses larger batch sizes (1000) for better performance.
    ///
    /// # Arguments
    /// * `cx` - GPUI context for spawning async tasks and UI updates
    pub fn load_more_hash_value(&mut self, cx: &mut Context<Self>) {
        let Some((key, value)) = self.open.try_get_mut_key_value() else {
            return;
        };

        // Extract current cursor and filter keyword from HASH state
        let (cursor, keyword, expiring_only) = match value.hash_value() {
            Some(hash) => (hash.cursor, hash.keyword.clone(), hash.expiring_only),
            None => return,
        };

        // Update UI to show loading state
        value.status = RedisValueStatus::Loading;
        cx.notify();

        let at = self.at();
        let supports_field_ttl = self.supports_hash_field_ttl();
        let epoch = self.open.value_epoch;
        cx.emit(ServerEvent::ValuePaginationStarted);

        self.spawn_with_arg(
            ServerTask::LoadMoreValue,
            key.clone(),
            // Async operation: fetch next batch using HSCAN (+ optional HTTL)
            move || async move {
                // Use larger batch size when filtering to reduce round trips
                let count = if keyword.is_some() || expiring_only { 1000 } else { 100 };

                let (new_cursor, new_values) = get_redis_hash_value(&at, &key, keyword, cursor, count).await?;

                let ttls = if supports_field_ttl && !new_values.is_empty() {
                    let fields: Vec<KvElement> = new_values.iter().map(|(f, _)| f.clone()).collect();
                    get_hash_field_ttls(&at, &key, &fields).await.unwrap_or_else(|e| {
                        debug!(error = %e, "hash field TTLs unavailable, showing none");
                        HashMap::new()
                    })
                } else {
                    HashMap::new()
                };

                Ok((new_cursor, new_values, ttls))
            },
            // UI callback: merge results into local state
            move |this, result, cx| {
                // A page of another value — another key, a reload, an older
                // filter — would append its fields and carry its cursor on
                // over this one.
                if this.open.value_epoch != epoch {
                    return;
                }
                let mut should_load_more = false;
                if let Ok((new_cursor, new_values, new_ttls)) = result
                    && let Some(RedisValueData::Hash(hash_data)) =
                        this.open.value.as_mut().and_then(|v| v.data.as_mut())
                {
                    let hash = Arc::make_mut(hash_data);
                    hash.cursor = new_cursor;

                    // Mark as done when cursor returns to 0 (scan complete)
                    if new_cursor == 0 {
                        hash.done = true;
                    }

                    // Append new field-value pairs to existing list
                    if !new_values.is_empty() {
                        hash.values.extend(new_values);
                    }
                    hash.field_ttls.extend(new_ttls);

                    let visible_len = if hash.expiring_only {
                        hash.field_ttls.len()
                    } else {
                        hash.values.len()
                    };
                    if !hash.done && visible_len < 50 {
                        should_load_more = true;
                    }
                }

                cx.emit(ServerEvent::ValuePaginationFinished);

                // Reset status to idle
                if let Some(value) = this.open.value.as_mut() {
                    value.status = RedisValueStatus::Idle;
                }
                cx.notify();
                if should_load_more {
                    this.load_more_hash_value(cx);
                }
            },
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash_with(entries: &[(&str, &str)], ttls: &[(&str, i64)], size: usize) -> RedisHashValue {
        RedisHashValue {
            size,
            values: entries
                .iter()
                .map(|(f, v)| (KvElement::from_text(f), KvElement::from_text(v)))
                .collect(),
            done: true,
            field_ttls: ttls.iter().map(|(f, ttl)| (SharedString::from(*f), *ttl)).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn rename_hash_field_deduplicates_and_updates_ttls() {
        let mut hash = hash_with(&[("a", "1"), ("b", "2")], &[("a", 60), ("b", 120)], 2);

        // Value-only edit preserves existing TTL when ttl is None.
        replace_hash_field(
            &mut hash,
            &KvElement::from_text("a"),
            KvElement::from_text("a"),
            KvElement::from_text("10"),
            None,
        );
        assert_eq!(hash.values[0].1.text().as_ref(), "10");
        assert_eq!(hash.field_ttls.get("a"), Some(&60));
        assert_eq!(hash.size, 2);

        // Renaming to a brand new field drops old field's TTL and applies the new one.
        replace_hash_field(
            &mut hash,
            &KvElement::from_text("a"),
            KvElement::from_text("c"),
            KvElement::from_text("30"),
            Some(90),
        );
        assert_eq!(hash.values.len(), 2);
        assert_eq!(hash.values[0].0.text().as_ref(), "c");
        assert_eq!(hash.values[0].1.text().as_ref(), "30");
        assert!(!hash.field_ttls.contains_key("a"));
        assert_eq!(hash.field_ttls.get("c"), Some(&90));
        assert_eq!(hash.size, 2);

        // Renaming into an already-loaded field merges into that row and decrements size.
        replace_hash_field(
            &mut hash,
            &KvElement::from_text("c"),
            KvElement::from_text("b"),
            KvElement::from_text("99"),
            Some(300),
        );
        assert_eq!(hash.values.len(), 1);
        assert_eq!(hash.values[0].0.text().as_ref(), "b");
        assert_eq!(hash.values[0].1.text().as_ref(), "99");
        assert!(!hash.field_ttls.contains_key("c"));
        assert_eq!(hash.field_ttls.get("b"), Some(&300));
        assert_eq!(hash.size, 1);
    }
}
