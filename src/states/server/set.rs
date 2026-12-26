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

use super::{
    KeyType, RedisValueData, ServerTask, ZedisServerState,
    collection::{COLLECTION_FILTER_SCAN_COUNT, COLLECTION_PAGE_SIZE, PagedCollection},
    element::KvElement,
    value::{RedisSetValue, RedisValue, RedisValueStatus},
};
use crate::helpers::unix_ts;
use crate::{
    connection::{ServerDb, set_add, set_add_many, set_card, set_remove, set_replace_member, set_scan},
    error::Error,
    states::{SUCCESS_NOTIFY_THRESHOLD, ServerEvent, i18n_set_editor},
};
use bytes::Bytes;
use gpui::{SharedString, prelude::*};
use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use zedis_core::change_log::ChangeEntry;

type Result<T, E = Error> = std::result::Result<T, E>;

fn set_member_key(member: &KvElement) -> Bytes {
    member.raw().clone()
}

/// Retrieves SET members using Redis SSCAN command for cursor-based pagination.
async fn get_redis_set_value(
    at: &ServerDb,
    key: &str,
    keyword: Option<SharedString>,
    cursor: u64,
    count: usize,
) -> Result<(u64, Vec<KvElement>)> {
    let (next_cursor, raw_values) = set_scan(at, key, keyword.as_deref(), cursor, count).await?;
    let values = raw_values.into_iter().map(KvElement::from_raw).collect();
    Ok((next_cursor, values))
}

/// Performs initial load of a Redis SET value (`SCARD` + first `SSCAN` page).
pub(crate) async fn first_load_set_value(at: &ServerDb, key: &str) -> Result<RedisValue> {
    let size = set_card(at, key).await?;
    let (cursor, values) = get_redis_set_value(at, key, None, 0, COLLECTION_PAGE_SIZE).await?;

    Ok(RedisValue {
        key_type: KeyType::Set,
        data: Some(RedisValueData::Set(Arc::new(RedisSetValue {
            page: PagedCollection::from_scan_page(values, size, cursor, None, set_member_key),
        }))),
        ..Default::default()
    })
}

/// Applies an optimistic member edit/rename locally, deduplicating if `new_value`
/// is already present among the loaded rows. Returns `true` when the rename
/// collapsed into an existing loaded member and decremented `set.size()`.
fn replace_set_member(set: &mut RedisSetValue, old_value: &KvElement, new_value: KvElement) -> bool {
    if old_value.raw() == new_value.raw() {
        return false;
    }
    let merged = set.page.mutate_rows(Some(&set_member_key), None, |rows| {
        let already_present = rows.iter().any(|v| v.raw() == new_value.raw());
        if let Some(pos) = rows.iter().position(|v| v.raw() == old_value.raw()) {
            if already_present {
                rows.remove(pos);
                return true;
            }
            rows[pos] = new_value;
        }
        false
    });
    if merged {
        set.page.sub_size(1);
    }
    merged
}

fn apply_set_added(
    state: &mut ZedisServerState,
    elements: Vec<KvElement>,
    added: usize,
    cx: &mut Context<ZedisServerState>,
) {
    if added == 0 {
        state.emit_warning_notification(i18n_set_editor(cx, "add_value_exists_tips"), cx);
        return;
    }
    if let Some(RedisValueData::Set(set_data)) = state.open.value.as_mut().and_then(|v| v.data.as_mut()) {
        let set = Arc::make_mut(set_data);
        set.page.add_size(added);
        if set.is_done() {
            set.page.mutate_rows(Some(&set_member_key), None, |rows| {
                for elem in elements {
                    if !rows.iter().any(|v| v.raw() == elem.raw()) {
                        rows.push(elem);
                    }
                }
            });
        }
        if set.size() > SUCCESS_NOTIFY_THRESHOLD {
            state.emit_success_notification(
                i18n_set_editor(cx, "add_value_success_tips"),
                i18n_set_editor(cx, "add_value_success"),
                cx,
            );
        }
    }
}

fn continue_load_more_set(state: &mut ZedisServerState, cx: &mut Context<ZedisServerState>) {
    let _ = state.load_more_set_value(cx);
}

impl ZedisServerState {
    fn exec_set_op<F, Fut, R>(
        &mut self,
        task: ServerTask,
        cx: &mut Context<Self>,
        optimistic_update: impl FnOnce(&mut RedisSetValue),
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
                if let RedisValueData::Set(set_data) = data {
                    optimistic_update(Arc::make_mut(set_data));
                }
            },
            redis_op,
            on_success,
        );
    }

    /// Replaces a member: `SREM` of the member as loaded, `SADD` of its edited bytes.
    pub fn update_set_value(&mut self, old_value: KvElement, new_value: Bytes, cx: &mut Context<Self>) {
        let new_value = KvElement::from_raw(new_value);
        let old_value_clone = old_value.clone();
        let new_value_clone = new_value.clone();
        let is_rename = old_value.raw() != new_value.raw();
        let already_loaded = is_rename
            && self
                .open
                .value
                .as_ref()
                .and_then(|v| v.set_value())
                .is_some_and(|s| s.values().iter().any(|v| v.raw() == new_value.raw()));
        let log_key = self.open.key.clone();
        let log_old = old_value.text().to_string();
        let log_new = new_value.text().to_string();

        self.exec_set_op(
            ServerTask::UpdateSetValue,
            cx,
            move |set| {
                let _ = replace_set_member(set, &old_value_clone, new_value_clone);
            },
            move |key, at| async move { Ok(set_replace_member(&at, &key, old_value.raw(), new_value.raw()).await?) },
            move |this, added, cx| {
                if is_rename
                    && !added
                    && !already_loaded
                    && let Some(RedisValueData::Set(set_data)) = this.open.value.as_mut().and_then(|v| v.data.as_mut())
                {
                    Arc::make_mut(set_data).page.sub_size(1);
                }
                if let Some(log_key) = log_key {
                    let at = unix_ts();
                    this.record_changes(
                        log_key,
                        vec![
                            ChangeEntry::element(at, log_old, Some(""), None),
                            ChangeEntry::element(at, log_new, None, Some("")),
                        ],
                    );
                }
                cx.emit(ServerEvent::ValueUpdated);
            },
        );
    }

    /// Adds a new member to the Redis SET.
    pub fn add_set_value(&mut self, new_value: SharedString, cx: &mut Context<Self>) {
        let val_clone = KvElement::from_text(&new_value);
        let log_key = self.open.key.clone();
        let log_member = new_value.to_string();

        self.exec_set_op(
            ServerTask::AddSetValue,
            cx,
            |_| {},
            move |key, at| async move { Ok(set_add(&at, &key, new_value.as_bytes()).await?) },
            move |this, added, cx| {
                if added && let Some(log_key) = log_key {
                    this.record_changes(
                        log_key,
                        vec![ChangeEntry::element(unix_ts(), log_member, None, Some(""))],
                    );
                }
                apply_set_added(this, vec![val_clone], usize::from(added), cx);
                cx.emit(ServerEvent::ValueAdded);
            },
        );
    }

    /// Adds multiple members to the Redis SET in a single `SADD` command.
    pub fn add_set_values(&mut self, new_values: Vec<SharedString>, cx: &mut Context<Self>) {
        let items: Vec<SharedString> = new_values.into_iter().filter(|v| !v.is_empty()).collect();
        if items.is_empty() {
            return;
        }
        if items.len() == 1 {
            self.add_set_value(items[0].clone(), cx);
            return;
        }
        let elements: Vec<KvElement> = items.iter().map(|v| KvElement::from_text(v)).collect();
        let log_key = self.open.key.clone();
        let log_members: Vec<String> = items.iter().map(ToString::to_string).collect();

        self.exec_set_op(
            ServerTask::AddSetValue,
            cx,
            |_| {},
            move |key, at| async move {
                let slices: Vec<&[u8]> = items.iter().map(|v| v.as_bytes()).collect();
                Ok(set_add_many(&at, &key, &slices).await?)
            },
            move |this, added, cx| {
                if added > 0
                    && let Some(log_key) = log_key
                {
                    let at = unix_ts();
                    let entries = log_members
                        .into_iter()
                        .map(|m| ChangeEntry::element(at, m, None, Some("")))
                        .collect();
                    this.record_changes(log_key, entries);
                }
                apply_set_added(this, elements, added, cx);
                cx.emit(ServerEvent::ValueAdded);
            },
        );
    }

    /// Applies a filter to SET members by resetting the scan state with a keyword.
    pub fn filter_set_value(&mut self, keyword: SharedString, cx: &mut Context<Self>) -> bool {
        if self.refuse_while_offline(cx) {
            return false;
        }
        let Some(value) = self.open.value.as_mut() else {
            return false;
        };
        let Some(set) = value.set_value() else {
            return false;
        };

        let new_set = RedisSetValue {
            page: PagedCollection::reset_for_scan(set.size(), Some(keyword)),
        };
        value.data = Some(RedisValueData::Set(Arc::new(new_set)));
        value.status = RedisValueStatus::Idle;
        self.open.next_epoch();
        self.load_more_set_value(cx)
    }

    /// Loads the next batch of SET members via `SSCAN`, deduplicating across pages.
    pub fn load_more_set_value(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(set) = self.open.value.as_ref().and_then(|v| v.set_value()) else {
            return false;
        };
        let cursor = set.page.scan_cursor();
        let keyword = set.keyword().cloned();

        self.spawn_collection_page(
            cx,
            move |key, at| async move {
                let count = if keyword.is_some() {
                    COLLECTION_FILTER_SCAN_COUNT
                } else {
                    COLLECTION_PAGE_SIZE
                };
                get_redis_set_value(&at, &key, keyword, cursor, count).await
            },
            |this, (new_cursor, new_values), _| {
                let Some(RedisValueData::Set(set_data)) = this.open.value.as_mut().and_then(|v| v.data.as_mut()) else {
                    return false;
                };
                let set = Arc::make_mut(set_data);
                set.page.append_scan_page(new_values, new_cursor, set_member_key, None);
                let has_keyword = set.page.keyword().is_some();
                set.page.needs_auto_continue(has_keyword)
            },
            continue_load_more_set,
        )
    }

    /// Removes a single member from the Redis SET.
    pub fn remove_set_value(&mut self, remove_value: KvElement, cx: &mut Context<Self>) {
        let val_clone = remove_value.clone();
        let log_key = self.open.key.clone();
        let log_member = remove_value.text().to_string();

        self.exec_set_op(
            ServerTask::RemoveSetValue,
            cx,
            move |set| {
                set.page.sub_size(1);
                set.page.mutate_rows(Some(&set_member_key), None, |rows| {
                    rows.retain(|v| v.raw() != val_clone.raw());
                });
            },
            move |key, at| async move { Ok(set_remove(&at, &key, &[remove_value.raw().as_ref()]).await?) },
            move |this, removed, cx| {
                if removed > 0
                    && let Some(log_key) = log_key
                {
                    this.record_changes(
                        log_key,
                        vec![ChangeEntry::element(unix_ts(), log_member, Some(""), None)],
                    );
                }
                cx.emit(ServerEvent::ValueUpdated);
            },
        );
    }

    /// Removes several members in one `SREM` — the table's multi-select delete.
    pub fn remove_set_values(&mut self, remove_values: Vec<KvElement>, cx: &mut Context<Self>) {
        if remove_values.is_empty() {
            return;
        }
        let log_key = self.open.key.clone();
        let log_members: Vec<String> = remove_values.iter().map(|m| m.text().to_string()).collect();
        let gone: HashSet<Bytes> = remove_values.iter().map(|v| v.raw().clone()).collect();
        self.exec_set_op(
            ServerTask::RemoveSetValue,
            cx,
            move |set| {
                let removed = set.page.mutate_rows(Some(&set_member_key), None, |rows| {
                    let before = rows.len();
                    rows.retain(|v| !gone.contains(v.raw()));
                    before - rows.len()
                });
                set.page.sub_size(removed);
            },
            move |key, at| async move {
                let members: Vec<&[u8]> = remove_values.iter().map(|value| value.raw().as_ref()).collect();
                Ok(set_remove(&at, &key, &members).await?)
            },
            move |this, _, cx| {
                if let Some(log_key) = log_key {
                    let at = unix_ts();
                    let entries = log_members
                        .into_iter()
                        .map(|member| ChangeEntry::element(at, member, Some(""), None))
                        .collect();
                    this.record_changes(log_key, entries);
                }
                cx.emit(ServerEvent::ValueUpdated);
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_with(members: &[&str], size: usize) -> RedisSetValue {
        RedisSetValue::from_loaded(members.iter().map(|m| KvElement::from_text(m)).collect(), size, true)
    }

    fn names(set: &RedisSetValue) -> Vec<String> {
        set.values().iter().map(|m| m.text().to_string()).collect()
    }

    #[test]
    fn rename_set_member_deduplicates_when_colliding_with_existing() {
        let mut set = set_with(&["alpha", "beta"], 2);

        assert!(!replace_set_member(
            &mut set,
            &KvElement::from_text("alpha"),
            KvElement::from_text("alpha")
        ));
        assert_eq!(names(&set), ["alpha", "beta"]);
        assert_eq!(set.size(), 2);

        assert!(!replace_set_member(
            &mut set,
            &KvElement::from_text("alpha"),
            KvElement::from_text("gamma")
        ));
        assert_eq!(names(&set), ["gamma", "beta"]);
        assert_eq!(set.size(), 2);

        assert!(replace_set_member(
            &mut set,
            &KvElement::from_text("gamma"),
            KvElement::from_text("beta")
        ));
        assert_eq!(names(&set), ["beta"]);
        assert_eq!(set.size(), 1);
    }
}
