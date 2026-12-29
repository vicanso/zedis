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

//! Dispatches pagination, filtering, row CRUD, field TTL, and reverse-order
//! actions from [`ZedisKvTable`] onto [`ZedisServerState`], plus pure input
//! parsers (`field_ttl_input`, `parse_score`, `parse_stream_add_submission`).

use super::*;
use crate::connection::StreamIdmpOption;
use crate::helpers::ttl_secs;
use crate::states::{KvElement, StreamRefPolicy, i18n_stream_editor};

/// Internal form field names injected into the Stream Add Entry panel on Redis 8.6+.
pub(in crate::views) const STREAM_IDMP_MODE_FIELD: &str = "__zedis_idmp_mode";
pub(in crate::views) const STREAM_IDMP_PRODUCER_FIELD: &str = "__zedis_idmp_producer_id";
pub(in crate::views) const STREAM_IDMP_IID_FIELD: &str = "__zedis_idmp_iid";

/// Validates a per-field TTL cell input (`90`, `1h30m`, or empty for no TTL).
pub(super) fn field_ttl_input(text: &str) -> Result<Option<i64>, ()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    ttl_secs(text)
        .and_then(|secs| i64::try_from(secs).ok())
        .map(Some)
        .ok_or(())
}

/// Validates a ZSET score string (finite or +/-inf, never NaN or malformed).
pub(super) fn parse_score(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|score| !score.is_nan())
}

/// Parses submitted Stream Add Entry pairs into `(entry_id, idmp_option, field_values)`.
pub(in crate::views) fn parse_stream_add_submission(
    values: &[SharedString],
) -> (
    Option<SharedString>,
    StreamIdmpOption,
    Vec<(SharedString, SharedString)>,
) {
    let mut iter = values.as_chunks::<2>().0.iter();
    let entry_id = iter
        .next()
        .map(|[_, value]| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(SharedString::from);

    let mut idmp_mode = String::new();
    let mut producer_id = String::new();
    let mut idempotent_id = String::new();
    let mut field_values = Vec::new();

    for [key, value] in iter {
        match key.as_ref() {
            STREAM_IDMP_MODE_FIELD => idmp_mode = value.to_string(),
            STREAM_IDMP_PRODUCER_FIELD => producer_id = value.trim().to_string(),
            STREAM_IDMP_IID_FIELD => idempotent_id = value.trim().to_string(),
            _ if !key.is_empty() && !value.is_empty() => {
                field_values.push((key.clone(), value.clone()));
            }
            _ => {}
        }
    }

    let idmp = match idmp_mode.as_str() {
        "1" => StreamIdmpOption::Auto { producer_id },
        "2" => StreamIdmpOption::Explicit {
            producer_id,
            idempotent_id,
        },
        _ => StreamIdmpOption::None,
    };

    (entry_id, idmp, field_values)
}

impl ZedisKvTable {
    pub(super) fn dispatch_load_more(&self, cx: &mut App) -> bool {
        let key_type = self.projection.key_type();
        self.server_state.update(cx, |state, cx| match key_type {
            KeyType::Hash => state.load_more_hash_value(cx),
            KeyType::List => state.load_more_list_value(cx),
            KeyType::Set => state.load_more_set_value(cx),
            KeyType::Zset => state.load_more_zset_value(cx),
            KeyType::Stream => state.load_more_stream_value(cx),
            _ => false,
        })
    }

    pub(super) fn dispatch_filter(&self, keyword: SharedString, cx: &mut App) -> bool {
        let key_type = self.projection.key_type();
        self.server_state.update(cx, |state, cx| match key_type {
            KeyType::Hash => state.filter_hash_value(keyword, cx),
            KeyType::List => state.filter_list_value(keyword, cx),
            KeyType::Set => state.filter_set_value(keyword, cx),
            KeyType::Zset => state.filter_zset_value(keyword, cx),
            KeyType::Stream => state.filter_stream_value(keyword, cx),
            _ => false,
        })
    }

    pub(super) fn dispatch_toggle_reverse(&self, reverse: bool, cx: &mut App) {
        if self.projection.key_type() != KeyType::Stream {
            return;
        }
        self.server_state.update(cx, |state, cx| {
            state.reload_stream_value(reverse, cx);
        });
    }

    pub(super) fn dispatch_set_row_ttl(&self, row_ix: usize, ttl: Option<u64>, cx: &mut App) {
        if self.projection.key_type() != KeyType::Hash {
            return;
        }
        let Some(real_ix) = self.projection.real_index(row_ix) else {
            return;
        };
        let Some((field, _)) = self
            .projection
            .value()
            .hash_value()
            .and_then(|hash| hash.values().get(real_ix).cloned())
        else {
            return;
        };
        self.server_state
            .update(cx, |state, cx| state.set_hash_field_ttl(field, ttl, cx));
    }

    pub(super) fn dispatch_remove_with_policy(
        &self,
        row_ix: usize,
        stream_policy: Option<StreamRefPolicy>,
        cx: &mut App,
    ) {
        let Some(real_ix) = self.projection.real_index(row_ix) else {
            return;
        };
        let value = self.projection.value();
        match self.projection.key_type() {
            KeyType::Hash => {
                let Some((field, _)) = value.hash_value().and_then(|h| h.values().get(real_ix)).cloned() else {
                    return;
                };
                self.server_state
                    .update(cx, |state, cx| state.remove_hash_value(field, cx));
            }
            KeyType::List => {
                self.server_state
                    .update(cx, |state, cx| state.remove_list_value(real_ix, cx));
            }
            KeyType::Set => {
                let Some(member) = value.set_value().and_then(|s| s.values().get(real_ix)).cloned() else {
                    return;
                };
                self.server_state
                    .update(cx, |state, cx| state.remove_set_value(member, cx));
            }
            KeyType::Zset => {
                let Some((member, _)) = value.zset_value().and_then(|z| z.values().get(real_ix)).cloned() else {
                    return;
                };
                self.server_state
                    .update(cx, |state, cx| state.remove_zset_value(member, cx));
            }
            KeyType::Stream => {
                let Some(entry_id) = value.stream_value().and_then(|s| s.get_entry_id(real_ix)) else {
                    return;
                };
                self.server_state.update(cx, |state, cx| {
                    state.remove_stream_value_with_policy(entry_id, stream_policy, cx)
                });
            }
            _ => {}
        }
    }

    pub(super) fn dispatch_remove_many_with_policy(
        &self,
        rows: &[usize],
        stream_policy: Option<StreamRefPolicy>,
        cx: &mut App,
    ) {
        let value = self.projection.value();
        match self.projection.key_type() {
            KeyType::Hash => {
                let Some(hash) = value.hash_value() else { return };
                let fields: Vec<KvElement> = rows
                    .iter()
                    .filter_map(|row| {
                        let real = self.projection.real_index(*row)?;
                        hash.values().get(real).map(|(f, _)| f.clone())
                    })
                    .collect();
                self.server_state
                    .update(cx, |state, cx| state.remove_hash_values(fields, cx));
            }
            KeyType::List => {
                let indexes: Vec<usize> = rows.iter().filter_map(|row| self.projection.real_index(*row)).collect();
                self.server_state
                    .update(cx, |state, cx| state.remove_list_values(indexes, cx));
            }
            KeyType::Set => {
                let Some(set) = value.set_value() else { return };
                let members: Vec<KvElement> = rows
                    .iter()
                    .filter_map(|row| {
                        let real = self.projection.real_index(*row)?;
                        set.values().get(real).cloned()
                    })
                    .collect();
                self.server_state
                    .update(cx, |state, cx| state.remove_set_values(members, cx));
            }
            KeyType::Zset => {
                let Some(zset) = value.zset_value() else { return };
                let members: Vec<KvElement> = rows
                    .iter()
                    .filter_map(|row| {
                        let real = self.projection.real_index(*row)?;
                        zset.values().get(real).map(|(m, _)| m.clone())
                    })
                    .collect();
                self.server_state
                    .update(cx, |state, cx| state.remove_zset_values(members, cx));
            }
            KeyType::Stream => {
                let Some(stream) = value.stream_value() else { return };
                let ids: Vec<SharedString> = rows
                    .iter()
                    .filter_map(|row| {
                        let real = self.projection.real_index(*row)?;
                        stream.get_entry_id(real)
                    })
                    .collect();
                self.server_state.update(cx, |state, cx| {
                    state.remove_stream_values_with_policy(ids, stream_policy, cx)
                });
            }
            _ => {}
        }
    }

    pub(super) fn dispatch_add_values(&self, batches: Vec<Vec<SharedString>>, cx: &mut App) -> bool {
        match self.projection.key_type() {
            KeyType::Hash => self.add_hash_batches(batches, cx),
            KeyType::List => {
                if let Some(values) = batches.into_iter().next()
                    && values.len() >= 2
                {
                    let mode = values[0].clone();
                    let items: Vec<SharedString> = values.into_iter().skip(1).filter(|v| !v.is_empty()).collect();
                    if !items.is_empty() {
                        self.server_state
                            .update(cx, |state, cx| state.push_list_values(items, mode, cx));
                    }
                }
                true
            }
            KeyType::Set => {
                let members: Vec<SharedString> = batches
                    .into_iter()
                    .filter_map(|mut b| (!b.is_empty()).then(|| b.swap_remove(0)))
                    .filter(|m| !m.is_empty())
                    .collect();
                if !members.is_empty() {
                    self.server_state
                        .update(cx, |state, cx| state.add_set_values(members, cx));
                }
                true
            }
            KeyType::Zset => self.add_zset_batches(batches, cx),
            KeyType::Stream => self.add_stream_batches(batches, cx),
            _ => true,
        }
    }

    fn add_hash_batches(&self, batches: Vec<Vec<SharedString>>, cx: &mut App) -> bool {
        let mut ttl: Option<i64> = None;
        let mut items = Vec::with_capacity(batches.len());
        for batch in batches {
            let (Some(field), Some(value)) = (batch.first().cloned(), batch.get(1).cloned()) else {
                continue;
            };
            if field.is_empty() {
                continue;
            }
            match batch.get(2).map(|text| field_ttl_input(text)) {
                None | Some(Ok(None)) => {}
                Some(Ok(Some(secs))) => ttl = Some(secs),
                Some(Err(())) => {
                    self.emit_input_error(i18n_kv_table(cx, "field_ttl_invalid"), cx);
                    return false;
                }
            }
            items.push((field, value));
        }
        if !items.is_empty() {
            self.server_state
                .update(cx, |state, cx| state.add_hash_values(items, ttl, cx));
        }
        true
    }

    fn add_zset_batches(&self, batches: Vec<Vec<SharedString>>, cx: &mut App) -> bool {
        let mut parsed = Vec::with_capacity(batches.len());
        for batch in batches {
            if batch.len() != 2 || batch[0].is_empty() {
                continue;
            }
            let Some(score) = parse_score(&batch[1]) else {
                self.emit_input_error(i18n_kv_table(cx, "score_invalid"), cx);
                return false;
            };
            parsed.push((batch[0].clone(), score));
        }
        if !parsed.is_empty() {
            self.server_state
                .update(cx, |state, cx| state.add_zset_values(parsed, cx));
        }
        true
    }

    fn add_stream_batches(&self, batches: Vec<Vec<SharedString>>, cx: &mut App) -> bool {
        let Some(values) = batches.into_iter().next() else {
            return true;
        };
        let (entry_id, idmp, field_values) = parse_stream_add_submission(&values);
        if !matches!(idmp, StreamIdmpOption::None) && entry_id.as_ref().is_some_and(|id| id.trim() != "*") {
            self.emit_input_error(i18n_stream_editor(cx, "idmp_requires_auto_id"), cx);
            return false;
        }
        if field_values.is_empty() {
            self.emit_input_error(i18n_stream_editor(cx, "entry_fields_required"), cx);
            return false;
        }
        self.server_state.update(cx, |state, cx| {
            state.add_stream_value_with_idmp(entry_id, field_values, idmp, cx);
        });
        true
    }

    pub(super) fn element_value_from_submitted<'a>(&self, values: &'a [SharedString]) -> Option<&'a SharedString> {
        match self.projection.key_type() {
            KeyType::Hash => values.get(1),
            KeyType::List | KeyType::Set | KeyType::Zset => values.first(),
            _ => None,
        }
    }

    pub(super) fn validate_update_companions(&self, row_ix: usize, values: &[SharedString], cx: &mut App) -> bool {
        let Some(real_ix) = self.projection.real_index(row_ix) else {
            return true;
        };
        match self.projection.key_type() {
            KeyType::Hash => self.parse_hash_row_companions(real_ix, values, cx).is_some(),
            KeyType::Zset => values
                .get(1)
                .is_none_or(|score| self.parse_zset_update_parts(real_ix, score, None, cx).is_some()),
            _ => true,
        }
    }

    pub(super) fn dispatch_update_encoded_value(
        &self,
        row_ix: usize,
        values: &[SharedString],
        wire_bytes: Bytes,
        cx: &mut App,
    ) -> bool {
        self.dispatch_update_row_with_bytes(row_ix, values, Some(wire_bytes), cx)
    }

    pub(super) fn dispatch_update_value(&self, row_ix: usize, values: Vec<SharedString>, cx: &mut App) -> bool {
        self.dispatch_update_row_with_bytes(row_ix, &values, None, cx)
    }

    fn dispatch_update_row_with_bytes(
        &self,
        row_ix: usize,
        values: &[SharedString],
        encoded_bytes: Option<Bytes>,
        cx: &mut App,
    ) -> bool {
        let Some(real_ix) = self.projection.real_index(row_ix) else {
            return true;
        };
        match self.projection.key_type() {
            KeyType::Hash => self.update_hash_row(real_ix, values, encoded_bytes, cx),
            KeyType::List => {
                let Some(original) = self
                    .projection
                    .value()
                    .list_value()
                    .and_then(|l| l.values().get(real_ix).cloned())
                else {
                    return true;
                };
                let Some(new_bytes) = self.resolve_element_bytes(&original, values.first(), encoded_bytes, cx) else {
                    return false;
                };
                self.server_state.update(cx, |state, cx| {
                    state.update_list_value(real_ix, original, new_bytes, cx)
                });
                true
            }
            KeyType::Set => {
                let Some(old_value) = self
                    .projection
                    .value()
                    .set_value()
                    .and_then(|s| s.values().get(real_ix).cloned())
                else {
                    return true;
                };
                let Some(new_bytes) = self.resolve_element_bytes(&old_value, values.first(), encoded_bytes, cx) else {
                    return false;
                };
                self.server_state
                    .update(cx, |state, cx| state.update_set_value(old_value, new_bytes, cx));
                true
            }
            KeyType::Zset => self.update_zset_row(real_ix, values, encoded_bytes, cx),
            _ => true,
        }
    }

    fn resolve_element_bytes(
        &self,
        original: &KvElement,
        edited: Option<&SharedString>,
        encoded_bytes: Option<Bytes>,
        cx: &mut App,
    ) -> Option<Bytes> {
        if let Some(bytes) = encoded_bytes {
            return Some(bytes);
        }
        let edited = edited?;
        let Ok(bytes) = original.bytes_from_edit(edited) else {
            self.emit_input_error(i18n_kv_table(cx, "hex_invalid"), cx);
            return None;
        };
        Some(bytes)
    }

    fn parse_hash_row_companions(
        &self,
        real_ix: usize,
        values: &[SharedString],
        cx: &mut App,
    ) -> Option<(KvElement, KvElement, Bytes, Option<i64>)> {
        let field = values.first()?;
        let hash = self.projection.value().hash_value()?;
        let (old_field, old_value) = hash.values().get(real_ix).cloned()?;
        let old_secs = hash.field_ttls.get(old_field.text()).copied();
        let ttl = match values.get(2).map(|text| field_ttl_input(text)) {
            None => None,
            Some(Err(())) => {
                self.emit_input_error(i18n_kv_table(cx, "field_ttl_invalid"), cx);
                return None;
            }
            Some(Ok(None)) => old_secs.map(|_| -1),
            Some(Ok(Some(secs))) => (Some(secs) != old_secs).then_some(secs),
        };
        let Ok(field_bytes) = old_field.bytes_from_edit(field) else {
            self.emit_input_error(i18n_kv_table(cx, "hex_invalid"), cx);
            return None;
        };
        Some((old_field, old_value, field_bytes, ttl))
    }

    fn update_hash_row(
        &self,
        real_ix: usize,
        values: &[SharedString],
        encoded_bytes: Option<Bytes>,
        cx: &mut App,
    ) -> bool {
        let Some((old_field, old_value, field_bytes, ttl)) = self.parse_hash_row_companions(real_ix, values, cx) else {
            return values.is_empty()
                || self
                    .projection
                    .value()
                    .hash_value()
                    .and_then(|h| h.values().get(real_ix))
                    .is_none();
        };
        let has_encoded = encoded_bytes.is_some();
        let Some(value_bytes) = self.resolve_element_bytes(&old_value, values.get(1), encoded_bytes, cx) else {
            return values.get(1).is_none() && !has_encoded;
        };
        self.server_state.update(cx, |state, cx| {
            state.update_hash_value(old_field, field_bytes, value_bytes, ttl, cx);
        });
        true
    }

    fn parse_zset_update_parts(
        &self,
        real_ix: usize,
        score_str: &SharedString,
        member_input: Option<(&SharedString, Option<Bytes>)>,
        cx: &mut App,
    ) -> Option<(KvElement, Bytes, f64)> {
        let original_member = self
            .projection
            .value()
            .zset_value()
            .and_then(|z| z.values().get(real_ix).map(|(m, _)| m.clone()))?;
        let Some(score) = parse_score(score_str) else {
            self.emit_input_error(i18n_kv_table(cx, "score_invalid"), cx);
            return None;
        };
        let member_bytes = match member_input {
            Some((edited, encoded_bytes)) => {
                self.resolve_element_bytes(&original_member, Some(edited), encoded_bytes, cx)?
            }
            None => original_member.raw().clone(),
        };
        Some((original_member, member_bytes, score))
    }

    fn update_zset_row(
        &self,
        real_ix: usize,
        values: &[SharedString],
        encoded_bytes: Option<Bytes>,
        cx: &mut App,
    ) -> bool {
        let (Some(member), Some(score_str)) = (values.first(), values.get(1)) else {
            return true;
        };
        let Some((original_member, member_bytes, score)) =
            self.parse_zset_update_parts(real_ix, score_str, Some((member, encoded_bytes)), cx)
        else {
            return self
                .projection
                .value()
                .zset_value()
                .and_then(|z| z.values().get(real_ix))
                .is_none();
        };
        self.server_state.update(cx, |state, cx| {
            state.update_zset_value(original_member, member_bytes, score, cx);
        });
        true
    }

    fn emit_input_error(&self, message: SharedString, cx: &mut App) {
        self.server_state.update(cx, |state, cx| {
            state.emit_error_notification(message, cx);
        });
    }
}
