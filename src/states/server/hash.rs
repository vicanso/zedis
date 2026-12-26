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
//! Manages Redis HASH loading, pagination (`HSCAN` + optional `HTTL`),
//! optimistic field mutations (`HSET`/`HSETEX`/`HDEL`/rename), and
//! server/expiring-only filtering atop [`PagedCollection`].

use super::{
    KeyType, RedisValueData, ServerTask, ZedisServerState,
    collection::{COLLECTION_FILTER_SCAN_COUNT, COLLECTION_PAGE_SIZE, PagedCollection},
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
use std::future::Future;
use std::sync::Arc;
use tracing::debug;
use zedis_core::change_log::ChangeEntry;

type Result<T, E = Error> = std::result::Result<T, E>;

struct HashPage {
    cursor: u64,
    values: Vec<(KvElement, KvElement)>,
    field_ttls: HashMap<SharedString, i64>,
}

fn hash_field_key(row: &(KvElement, KvElement)) -> Bytes {
    row.0.raw().clone()
}

/// Retrieves HASH field-value pairs using Redis HSCAN command for cursor-based pagination.
async fn get_redis_hash_value(
    at: &ServerDb,
    key: &str,
    keyword: Option<SharedString>,
    cursor: u64,
    count: usize,
) -> Result<(u64, Vec<(KvElement, KvElement)>)> {
    let (next_cursor, raw_values) = hash_scan(at, key, keyword.as_deref(), cursor, count).await?;
    let values = raw_values
        .into_iter()
        .map(|(field, value)| (KvElement::from_raw(field), KvElement::from_raw(value)))
        .collect();
    Ok((next_cursor, values))
}

/// Fetches per-field TTLs for the given fields using the Redis HTTL command (7.4+).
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

/// Performs initial load of a Redis HASH value (`HLEN`, first `HSCAN` page, optional `HTTL`).
pub(crate) async fn first_load_hash_value(at: &ServerDb, key: &str, supports_field_ttl: bool) -> Result<RedisValue> {
    let size = hash_len(at, key).await?;
    let (cursor, raw_values) = get_redis_hash_value(at, key, None, 0, COLLECTION_PAGE_SIZE).await?;
    let page = PagedCollection::from_scan_page(raw_values, size, cursor, None, hash_field_key);

    let field_ttls = if supports_field_ttl {
        let field_names: Vec<KvElement> = page.rows().iter().map(|(f, _)| f.clone()).collect();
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
            page,
            field_ttls,
            expiring_only: false,
        }))),
        ..Default::default()
    })
}

/// Applies an optimistic field update or rename locally, deduplicating if `new_field`
/// already exists among the loaded rows and updating/clearing field TTLs cleanly.
fn replace_hash_field(
    hash: &mut RedisHashValue,
    old_field: &KvElement,
    new_field: KvElement,
    new_value: KvElement,
    ttl: Option<i64>,
) {
    let is_rename = old_field.raw() != new_field.raw();
    if is_rename {
        hash.field_ttls.remove(old_field.text());
    }
    let merged = hash.page.mutate_rows(Some(&hash_field_key), None, |rows| {
        let old_pos = rows.iter().position(|(f, _)| f.raw() == old_field.raw());
        if is_rename {
            if let Some(existing_pos) = rows.iter().position(|(f, _)| f.raw() == new_field.raw()) {
                rows[existing_pos].1 = new_value;
                if let Some(pos) = old_pos {
                    rows.remove(pos);
                    return true;
                }
            } else if let Some(pos) = old_pos {
                rows[pos] = (new_field.clone(), new_value);
            }
        } else if let Some(pos) = old_pos {
            rows[pos].1 = new_value;
        }
        false
    });
    if merged {
        hash.page.sub_size(1);
    }

    if let Some(t) = ttl {
        if t > 0 {
            hash.field_ttls.insert(new_field.text().clone(), t);
        } else {
            hash.field_ttls.remove(new_field.text());
        }
    }
    hash.refresh_expiring_filter();
}

fn apply_field_ttl(ttls: &mut HashMap<SharedString, i64>, field: &SharedString, ttl: Option<i64>) {
    match ttl {
        Some(secs) if secs > 0 => {
            ttls.insert(field.clone(), secs);
        }
        _ => {
            ttls.remove(field);
        }
    }
}

fn apply_hash_added_items(
    hash: &mut RedisHashValue,
    items: Vec<(SharedString, SharedString)>,
    ttl: Option<i64>,
    count: usize,
) {
    hash.page.add_size(count);
    let done = hash.page.is_done();
    hash.page.mutate_rows(Some(&hash_field_key), None, |rows| {
        for (field_name, field_val) in items {
            let loaded = rows.iter().position(|(f, _)| f.raw().as_ref() == field_name.as_bytes());
            match loaded {
                Some(index) => {
                    rows[index].1 = KvElement::from_text(&field_val);
                    apply_field_ttl(&mut hash.field_ttls, &field_name, ttl);
                }
                None if done => {
                    apply_field_ttl(&mut hash.field_ttls, &field_name, ttl);
                    rows.push((KvElement::from_text(&field_name), KvElement::from_text(&field_val)));
                }
                None => {}
            }
        }
    });
    hash.refresh_expiring_filter();
}

fn continue_load_more_hash(state: &mut ZedisServerState, cx: &mut Context<ZedisServerState>) {
    let _ = state.load_more_hash_value(cx);
}

impl ZedisServerState {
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
        Fut: Future<Output = Result<R>> + Send + 'static,
        R: Send + 'static,
    {
        self.exec_collection_write(
            task,
            cx,
            |data| {
                if let RedisValueData::Hash(hash_data) = data {
                    optimistic_update(Arc::make_mut(hash_data));
                }
            },
            redis_op,
            on_success,
        );
    }

    /// Adds or overwrites a field-value pair in the Redis HASH.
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
        let field_ttl = match ttl {
            Some(secs) if secs > 0 => FieldTtl::Expire(secs),
            _ => FieldTtl::Persist,
        };
        let log_key = self.open.key.clone();
        let loaded_old = self.open.value.as_ref().and_then(|v| v.hash_value()).and_then(|h| {
            h.values()
                .iter()
                .find(|(f, _)| f.raw().as_ref() == field.as_bytes())
                .map(|(_, v)| v.text().to_string())
        });
        let log_field = field.to_string();
        let log_value = value.to_string();
        self.exec_hash_op(
            ServerTask::AddHashField,
            cx,
            |_| {},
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
                    apply_hash_added_items(hash, vec![(field_clone, value_clone)], ttl, count);
                    if hash.size() > SUCCESS_NOTIFY_THRESHOLD {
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
                    apply_hash_added_items(hash, items_clone, ttl, count);
                    if hash.size() > SUCCESS_NOTIFY_THRESHOLD {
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

    /// Updates a field-value pair (and optionally its field name / TTL).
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
            h.values()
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

    /// Sets one field's TTL, or removes it (`None`), leaving the field's value unchanged.
    pub fn set_hash_field_ttl(&mut self, field: KvElement, ttl: Option<u64>, cx: &mut Context<Self>) {
        let name = field.text().clone();
        self.exec_hash_op(
            ServerTask::UpdateHashField,
            cx,
            move |hash| {
                match ttl {
                    Some(secs) => {
                        hash.field_ttls.insert(name, i64::try_from(secs).unwrap_or(i64::MAX));
                    }
                    None => {
                        hash.field_ttls.remove(&name);
                    }
                }
                hash.refresh_expiring_filter();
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
    pub fn filter_hash_value(&mut self, keyword: SharedString, cx: &mut Context<Self>) -> bool {
        if self.refuse_while_offline(cx) {
            return false;
        }
        let Some(value) = self.open.value.as_mut() else {
            return false;
        };
        let Some(hash) = value.hash_value() else {
            return false;
        };

        let mut new_hash = RedisHashValue {
            page: PagedCollection::reset_for_scan(hash.size(), Some(keyword)),
            field_ttls: HashMap::new(),
            expiring_only: hash.expiring_only,
        };
        if new_hash.expiring_only {
            new_hash.refresh_expiring_filter();
        }
        value.data = Some(RedisValueData::Hash(Arc::new(new_hash)));
        value.status = RedisValueStatus::Idle;
        self.open.next_epoch();
        self.load_more_hash_value(cx)
    }

    /// Whether the open Hash key currently filters to expiring fields only.
    pub fn hash_expiring_only(&self) -> bool {
        self.open
            .value
            .as_ref()
            .and_then(|v| v.hash_value())
            .is_some_and(|h| h.expiring_only)
    }

    /// Toggles filtering the open Hash key to only fields with an active TTL.
    pub fn toggle_hash_expiring_only(&mut self, cx: &mut Context<Self>) {
        let Some(value) = self.open.value.as_mut() else {
            return;
        };
        let Some(RedisValueData::Hash(hash_data)) = value.data.as_mut() else {
            return;
        };
        let hash = Arc::make_mut(hash_data);
        hash.expiring_only = !hash.expiring_only;
        hash.refresh_expiring_filter();
        let should_scan_more = hash.page.needs_auto_continue(hash.expiring_only);
        cx.emit(ServerEvent::ValueUpdated);
        cx.notify();
        if should_scan_more {
            let _ = self.load_more_hash_value(cx);
        }
    }

    /// Removes a single field from the Redis HASH.
    pub fn remove_hash_value(&mut self, remove_field: KvElement, cx: &mut Context<Self>) {
        let remove_field_clone = remove_field.clone();
        let log_key = self.open.key.clone();
        let log_old = self.open.value.as_ref().and_then(|v| v.hash_value()).and_then(|h| {
            h.values()
                .iter()
                .find(|(f, _)| f.raw() == remove_field.raw())
                .map(|(_, v)| v.text().to_string())
        });
        let log_field = remove_field.text().to_string();
        self.exec_hash_op(
            ServerTask::RemoveHashField,
            cx,
            move |hash| {
                hash.field_ttls.remove(remove_field_clone.text());
                hash.page.sub_size(1);
                hash.page.mutate_rows(Some(&hash_field_key), None, |rows| {
                    rows.retain(|(f, _)| f.raw() != remove_field_clone.raw());
                });
                hash.refresh_expiring_filter();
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

    /// Removes several fields in one `HDEL` — the table's multi-select delete.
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
                        h.values()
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
                let ttls = &mut hash.field_ttls;
                let removed = hash.page.mutate_rows(Some(&hash_field_key), None, |rows| {
                    let before = rows.len();
                    rows.retain(|(field, _)| {
                        let remove = gone.contains(field.raw());
                        if remove {
                            ttls.remove(field.text());
                        }
                        !remove
                    });
                    before - rows.len()
                });
                hash.page.sub_size(removed);
                hash.refresh_expiring_filter();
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

    /// Loads the next batch of HASH field-value pairs via `HSCAN` (+ optional `HTTL`).
    pub fn load_more_hash_value(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(hash) = self.open.value.as_ref().and_then(|v| v.hash_value()) else {
            return false;
        };
        let cursor = hash.page.scan_cursor();
        let keyword = hash.keyword().cloned();
        let expiring_only = hash.expiring_only;
        let supports_field_ttl = self.supports_hash_field_ttl();

        self.spawn_collection_page(
            cx,
            move |key, at| async move {
                let count = if keyword.is_some() || expiring_only {
                    COLLECTION_FILTER_SCAN_COUNT
                } else {
                    COLLECTION_PAGE_SIZE
                };
                let (new_cursor, new_values) = get_redis_hash_value(&at, &key, keyword, cursor, count).await?;
                let field_ttls = if supports_field_ttl && !new_values.is_empty() {
                    let fields: Vec<KvElement> = new_values.iter().map(|(f, _)| f.clone()).collect();
                    get_hash_field_ttls(&at, &key, &fields).await.unwrap_or_else(|e| {
                        debug!(error = %e, "hash field TTLs unavailable, showing none");
                        HashMap::new()
                    })
                } else {
                    HashMap::new()
                };
                Ok(HashPage {
                    cursor: new_cursor,
                    values: new_values,
                    field_ttls,
                })
            },
            |this, page, _| {
                let Some(RedisValueData::Hash(hash_data)) = this.open.value.as_mut().and_then(|v| v.data.as_mut())
                else {
                    return false;
                };
                let hash = Arc::make_mut(hash_data);
                hash.field_ttls.extend(page.field_ttls);
                let expiring_only = hash.expiring_only;
                let auto_fill = expiring_only || hash.page.keyword().is_some();
                let ttls = &hash.field_ttls;
                let pred = |(field, _): &(KvElement, KvElement)| ttls.contains_key(field.text());
                hash.page.append_scan_page(
                    page.values,
                    page.cursor,
                    hash_field_key,
                    expiring_only.then_some(&pred as &dyn Fn(&(KvElement, KvElement)) -> bool),
                );
                hash.page.needs_auto_continue(auto_fill)
            },
            continue_load_more_hash,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash_with(entries: &[(&str, &str)], ttls: &[(&str, i64)], size: usize) -> RedisHashValue {
        let rows = entries
            .iter()
            .map(|(f, v)| (KvElement::from_text(f), KvElement::from_text(v)))
            .collect();
        let field_ttls = ttls.iter().map(|(f, ttl)| (SharedString::from(*f), *ttl)).collect();
        RedisHashValue::from_loaded(rows, size, true).with_field_ttls(field_ttls)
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
        assert_eq!(hash.values()[0].1.text().as_ref(), "10");
        assert_eq!(hash.field_ttls.get("a"), Some(&60));
        assert_eq!(hash.size(), 2);

        // Renaming to a brand new field drops old field's TTL and applies the new one.
        replace_hash_field(
            &mut hash,
            &KvElement::from_text("a"),
            KvElement::from_text("c"),
            KvElement::from_text("30"),
            Some(90),
        );
        assert_eq!(hash.values().len(), 2);
        assert_eq!(hash.values()[0].0.text().as_ref(), "c");
        assert_eq!(hash.values()[0].1.text().as_ref(), "30");
        assert!(!hash.field_ttls.contains_key("a"));
        assert_eq!(hash.field_ttls.get("c"), Some(&90));
        assert_eq!(hash.size(), 2);

        // Renaming into an already-loaded field merges into that row and decrements size.
        replace_hash_field(
            &mut hash,
            &KvElement::from_text("c"),
            KvElement::from_text("b"),
            KvElement::from_text("99"),
            Some(300),
        );
        assert_eq!(hash.values().len(), 1);
        assert_eq!(hash.values()[0].0.text().as_ref(), "b");
        assert_eq!(hash.values()[0].1.text().as_ref(), "99");
        assert!(!hash.field_ttls.contains_key("c"));
        assert_eq!(hash.field_ttls.get("b"), Some(&300));
        assert_eq!(hash.size(), 1);
    }

    #[test]
    fn expiring_only_hash_filter_cleans_field_ttls_and_auto_continues_by_visible_rows() {
        let mut hash = hash_with(
            &[("f1", "v1"), ("f2", "v2"), ("f3", "v3")],
            &[("f1", 60), ("f2", 120)],
            100,
        )
        .with_expiring_only(true);
        hash.page = PagedCollection::from_scan_page(hash.values().to_vec(), 100, 7, None, hash_field_key);
        hash.refresh_expiring_filter();

        assert_eq!(hash.page.visible_len(), 2);
        assert!(hash.page.needs_auto_continue(hash.expiring_only));

        // Simulate deleting f1 and f2 (like remove_hash_values) -> field_ttls must not retain stale keys.
        for f in ["f1", "f2"] {
            hash.field_ttls.remove(f);
        }
        hash.page.mutate_rows(Some(&hash_field_key), None, |rows| {
            rows.retain(|(field, _)| field.text().as_ref() != "f1" && field.text().as_ref() != "f2");
        });
        hash.refresh_expiring_filter();

        assert!(hash.field_ttls.is_empty());
        assert_eq!(hash.page.visible_len(), 0);
    }
}
