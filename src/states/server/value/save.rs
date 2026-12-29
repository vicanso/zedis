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

//! String / JSON value write paths (`update_value`, `update_value_bytes`,
//! `finish_string_save`), RFC 7396 merge-patch diffing, and `"View as"` /
//! view-mode state transitions on [`ZedisServerState`].

use super::super::string::encode_with_script_viewer;
use super::super::{Result, ServerEvent, ServerTask, ZedisServerState};
use super::{DataFormat, RedisBytesValue, RedisValueData, RedisValueStatus, ViewMode, set_session_view_as};
use crate::connection::{StringWrite, json_merge, json_set, string_set};
use crate::db::ViewAsRuleManager;
use crate::states::ZedisGlobalStore;
use bytes::Bytes;
use gpui::{Context, SharedString};
use serde_json::Value as JsonValue;
use std::sync::Arc;
use zedis_core::codec::DecodeFormat;
use zedis_core::json::keep_stored_layout;

/// Compute a RFC 7396 JSON Merge Patch from `old` to `new`.
///
/// - Changed/added fields appear with their new value.
/// - Deleted fields appear as `null`.
/// - Returns `None` when both values are identical (no patch needed).
///
/// Crate-visible so the value-diff view can render the same patch
/// document the Save path sends to Redis as `JSON.MERGE`, giving users
/// a one-to-one preview of what their change will do server-side.
pub(crate) fn json_merge_diff(old: &JsonValue, new: &JsonValue) -> Option<JsonValue> {
    if old == new {
        return None;
    }
    match (old, new) {
        (JsonValue::Object(old_map), JsonValue::Object(new_map)) => {
            let mut patch = serde_json::Map::new();
            // Detect changed and added keys
            for (k, new_v) in new_map {
                if let Some(old_v) = old_map.get(k) {
                    if let Some(sub_patch) = json_merge_diff(old_v, new_v) {
                        patch.insert(k.clone(), sub_patch);
                    }
                } else {
                    // New key
                    patch.insert(k.clone(), new_v.clone());
                }
            }
            // Detect deleted keys
            for k in old_map.keys() {
                if !new_map.contains_key(k) {
                    patch.insert(k.clone(), JsonValue::Null);
                }
            }
            if patch.is_empty() {
                None
            } else {
                Some(JsonValue::Object(patch))
            }
        }
        // For non-object types (arrays, primitives), return the new value directly
        _ => Some(new.clone()),
    }
}

/// What a string save needs back when its write returns — see
/// `finish_string_save`.
struct StringSave {
    /// The value generation the save started on (`value_epoch`).
    epoch: u64,
    key: SharedString,
    /// The bytes the user saved, for the conflict dialog's overwrite.
    draft: Bytes,
    /// What was loaded, restored if the write is refused or fails.
    original_size: u64,
    original_bytes_value: Arc<RedisBytesValue>,
}

impl ZedisServerState {
    /// Updates a new value for a Redis string key
    ///
    /// This method updates the UI immediately with the new value and then
    /// asynchronously persists it to Redis. If the save fails, the original
    /// value is restored.
    ///
    /// On servers with `SET … IFEQ` (Redis 8.4+ / Valkey 8.1+) the write is
    /// a compare-and-set against the bytes that were loaded: a concurrent
    /// writer's change is never silently clobbered. A refused save reloads
    /// the winner's value and emits [`ServerEvent::ValueSaveConflict`] so
    /// the editor can offer an explicit overwrite.
    pub fn update_value(&mut self, key: SharedString, new_value: SharedString, cx: &mut Context<Self>) {
        let at = self.at();
        let epoch = self.open.value_epoch;

        // Inspection phase: pull everything we need out of `self.value`
        // before mutating any state, so we can also call
        // `push_value_history` (which needs &mut self) without
        // overlapping borrows.
        let (format, original_size, original_bytes_value, is_redis_json, ttl) = {
            let Some(value) = self.open.value.as_ref() else { return };
            let Some(bv) = value.bytes_value() else { return };
            let ttl = value.ttl().map(|t| t.as_millis() as i64).unwrap_or_default();
            (bv.format, value.size, bv, value.is_redis_json(), ttl)
        };

        // Snapshot the pre-overwrite bytes for the rollback history.
        // Captured optimistically — if the SET later fails we leave the
        // entry in place (it still reflects what the user saw on
        // screen), and `push_history` collapses identical retries.
        self.push_value_history(key.clone(), original_bytes_value.bytes.clone());

        // For JSON type, compute a merge patch (RFC 7396) between old and new values.
        // Three possible outcomes:
        // - Some(Some(patch)): fields changed, use JSON.MERGE with the diff
        // - Some(None): no changes, skip the write entirely
        // - None: parse failed or non-JSON, fall back to JSON.SET
        let json_merge_patch: Option<Option<String>> = if is_redis_json {
            original_bytes_value.text.as_deref().and_then(|old_text| {
                let old_json = serde_json::from_str::<JsonValue>(old_text).ok()?;
                let new_json = serde_json::from_str::<JsonValue>(new_value.as_ref()).ok()?;
                let patch = json_merge_diff(&old_json, &new_json);
                // A null the user wrote reads as "delete this member" to
                // JSON.MERGE, so a document that keeps one is written whole.
                if patch.as_ref().is_some_and(|p| !merge_patch_is_faithful(p, &new_json)) {
                    return None;
                }
                Some(patch.and_then(|p| serde_json::to_string(&p).ok()))
            })
        } else {
            None
        };

        // A plain string holding JSON is shown indented but keeps the layout
        // it was stored with: one that was on a single line goes back on a
        // single line, so editing one field does not multiply its size.
        // The editor keeps showing the indented text; only the bytes — the
        // next save's compare-and-set baseline — are what the server holds.
        // For bidirectional script viewers (`DataFormat::Script`), run the
        // configured `encode_command` first: if it fails, surface an error
        // notification and abort the save without writing to Redis.
        let (wire_bytes, display_text): (Bytes, SharedString) = if format == DataFormat::Script {
            match encode_with_script_viewer(&self.server_id, key.as_str(), new_value.as_ref()) {
                Ok((encoded, redecoded)) => (Bytes::from(encoded), redecoded.unwrap_or_else(|| new_value.clone())),
                Err(e) => {
                    self.emit_error_notification(e.to_string().into(), cx);
                    return;
                }
            }
        } else if !is_redis_json && format == DataFormat::Json {
            let wire_text: SharedString = match std::str::from_utf8(&original_bytes_value.bytes) {
                Ok(stored) => keep_stored_layout(stored, &new_value).into_owned().into(),
                Err(_) => new_value.clone(),
            };
            (Bytes::from(wire_text.to_string().into_bytes()), new_value.clone())
        } else {
            (Bytes::from(new_value.to_string().into_bytes()), new_value.clone())
        };
        let redecoded_changed = display_text != new_value;

        let Some(value) = self.open.value.as_mut() else { return };
        value.status = RedisValueStatus::Updating;
        value.data = Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
            bytes: wire_bytes.clone(),
            text: Some(display_text),
            format,
            script_editable: original_bytes_value.script_editable,
            ..Default::default()
        })));
        if redecoded_changed {
            cx.emit(ServerEvent::ValueModeViewUpdated);
        }

        cx.notify();
        let cas_baseline = original_bytes_value.bytes.clone();
        let draft = wire_bytes.clone();
        let save = StringSave {
            epoch,
            key: key.clone(),
            draft,
            original_size,
            original_bytes_value: original_bytes_value.clone(),
        };
        self.spawn_with_arg(
            ServerTask::SaveValue,
            key.clone(),
            move || async move {
                if is_redis_json {
                    match json_merge_patch {
                        // Partial update: only send the changed fields.
                        Some(Some(patch)) => json_merge(&at, key.as_str(), patch.as_str()).await?,
                        // No changes, skip the write.
                        Some(None) => {}
                        // Parse failed or the root type changed: full replace.
                        None => json_set(&at, key.as_str(), new_value.as_str()).await?,
                    }
                    return Ok(StringWrite::Saved(None));
                }
                Ok(string_set(&at, key.as_str(), wire_bytes.as_ref(), ttl, Some(cas_baseline.as_ref())).await?)
            },
            move |this, result, cx| {
                this.finish_string_save(result, save, cx);
            },
            cx,
        );
    }

    /// Shared save epilogue for [`Self::update_value`] /
    /// [`Self::update_value_bytes`]: apply the fresh size, roll the display
    /// back on failure, and turn a CAS refusal into a reload plus
    /// [`ServerEvent::ValueSaveConflict`].
    fn finish_string_save(&mut self, result: Result<StringWrite>, save: StringSave, cx: &mut Context<Self>) {
        let StringSave {
            epoch,
            key,
            draft,
            original_size,
            original_bytes_value,
        } = save;
        // Another value is on screen now — the key switched, or this one
        // was reloaded. Restoring "what was loaded" over it would put the
        // old key's bytes into the other key's editor, and make them its
        // compare-and-set baseline. The failure itself was already reported
        // by the task.
        if self.open.value_epoch != epoch {
            return;
        }
        let conflict = matches!(result, Ok(StringWrite::Conflict));
        let mut saved = false;
        if let Some(value) = self.open.value.as_mut() {
            value.status = RedisValueStatus::Idle;
            match result {
                Ok(StringWrite::Saved(result_size)) => {
                    if let Some(size) = result_size {
                        value.size = size;
                    }
                    saved = true;
                }
                // Refused or failed: the optimistic display is wrong either
                // way — recover what was loaded.
                Ok(StringWrite::Conflict) | Err(_) => {
                    value.size = original_size;
                    value.data = Some(RedisValueData::Bytes(original_bytes_value));
                }
            }
            cx.emit(ServerEvent::ValueUpdated);
        }
        // The encoding and heat in the key bar are the old value's until
        // asked again: `12` saved as `ABC` still said `int`.
        if saved {
            self.refresh_value_header(cx);
        }
        if conflict {
            // Truth first: pull the winner's value onto the screen, then
            // let the editor offer an explicit overwrite with the draft.
            self.reload_value(key.clone(), cx);
            cx.emit(ServerEvent::ValueSaveConflict { key, draft });
        }
        cx.notify();
    }

    /// Save arbitrary bytes back to a string key. Unlike `update_value`, this
    /// path doesn't try the JSON merge-patch optimization — it always
    /// performs a full `SET` with the raw byte payload. Used by the bytes
    /// editor's hex write mode where the value isn't guaranteed UTF-8.
    ///
    /// `force` skips the `SET … IFEQ` compare-and-set guard — the
    /// save-conflict dialog's explicit "overwrite anyway" re-dispatch.
    pub fn update_value_bytes(&mut self, key: SharedString, new_bytes: Vec<u8>, force: bool, cx: &mut Context<Self>) {
        let at = self.at();
        let epoch = self.open.value_epoch;

        // See update_value for the borrow-split rationale.
        let (format, original_size, original_bytes_value, ttl) = {
            let Some(value) = self.open.value.as_ref() else { return };
            let Some(bv) = value.bytes_value() else { return };
            let ttl = value.ttl().map(|t| t.as_millis() as i64).unwrap_or_default();
            (bv.format, value.size, bv, ttl)
        };

        self.push_value_history(key.clone(), original_bytes_value.bytes.clone());

        let new_bytes_arc = Bytes::from(new_bytes.clone());

        let Some(value) = self.open.value.as_mut() else { return };
        value.status = RedisValueStatus::Updating;
        value.data = Some(RedisValueData::Bytes(Arc::new(RedisBytesValue {
            bytes: new_bytes_arc.clone(),
            // Best-effort UTF-8 decode for in-app preview; non-utf8 bytes
            // fall through and the renderer treats it as binary.
            text: std::str::from_utf8(&new_bytes_arc)
                .ok()
                .map(|s| SharedString::from(s.to_string())),
            format,
            // Saved, the value stays in the viewer it was edited in: a Hex
            // value went back to Auto, and its text, on every save (#215).
            view_mode: original_bytes_value.view_mode.clone(),
            script_editable: original_bytes_value.script_editable,
            ..Default::default()
        })));

        cx.notify();
        let cas_baseline = original_bytes_value.bytes.clone();
        let save = StringSave {
            epoch,
            key: key.clone(),
            draft: new_bytes_arc.clone(),
            original_size,
            original_bytes_value: original_bytes_value.clone(),
        };
        self.spawn_with_arg(
            ServerTask::SaveValue,
            key.clone(),
            move || async move {
                // `force` is the user saving again over a refused CAS: the
                // guard is then deliberately not sent.
                let cas_baseline = (!force).then_some(cas_baseline);
                Ok(string_set(&at, key.as_str(), &new_bytes, ttl, cas_baseline.as_deref()).await?)
            },
            move |this, result, cx| {
                this.finish_string_save(result, save, cx);
            },
            cx,
        );
    }

    pub fn update_bytes_value_view_mode(&mut self, view_mode: SharedString, cx: &mut Context<Self>) {
        let Some(value) = self.open.value.as_mut() else {
            return;
        };
        let view_mode = ViewMode::from_name(view_mode.as_str());
        // Directly modify the data in place
        if let Some(RedisValueData::Bytes(bytes_value)) = &mut value.data {
            let bytes_value = Arc::make_mut(bytes_value);
            bytes_value.view_mode = view_mode;
            cx.emit(ServerEvent::ValueModeViewUpdated);
            cx.notify();
        }
    }

    /// Updates the manual `"View as"` decoder for the active string key and
    /// persists it in the session cache for this tab/server.
    pub fn update_bytes_value_view_as(&mut self, format: DecodeFormat, cx: &mut Context<Self>) {
        if self.value().is_none_or(|v| !v.supports_view_as_rules()) {
            return;
        }
        let server_id = self.server_id().to_string();
        let db = self.db();
        let Some(key) = self.key() else {
            return;
        };
        let state_id = cx.entity_id();
        let rule_format = ViewAsRuleManager::match_format(&server_id, key.as_str());
        let override_opt = if rule_format == Some(format) || (rule_format.is_none() && format == DecodeFormat::Auto) {
            None
        } else {
            Some(format)
        };
        set_session_view_as(cx, state_id, &server_id, db, key.as_str(), override_opt);
        if self.apply_view_as_in_place(&server_id, key.as_str(), override_opt, cx) {
            cx.emit(ServerEvent::ValueModeViewUpdated);
            cx.notify();
        }
    }

    /// Reapplies a session-remembered `"View as"` override (and any persisted rule)
    /// onto a freshly loaded or rule-changed value.
    pub(crate) fn restore_bytes_value_view_as(&mut self, override_opt: Option<DecodeFormat>, cx: &mut Context<Self>) {
        if self.value().is_none_or(|v| !v.supports_view_as_rules()) {
            return;
        }
        let server_id = self.server_id().to_string();
        let Some(key) = self.key() else {
            return;
        };
        if self.apply_view_as_in_place(&server_id, key.as_str(), override_opt, cx) {
            cx.notify();
        }
    }

    fn apply_view_as_in_place(
        &mut self,
        server_id: &str,
        key: &str,
        override_opt: Option<DecodeFormat>,
        cx: &mut Context<Self>,
    ) -> bool {
        let max_truncate_length = cx
            .try_global::<ZedisGlobalStore>()
            .map_or(1000, |store| store.read(cx).max_truncate_length());
        let Some(value) = self.open.value.as_mut() else {
            return false;
        };
        if !value.supports_view_as_rules() {
            return false;
        }
        let Some(RedisValueData::Bytes(bytes_value)) = &mut value.data else {
            return false;
        };
        let bytes_value = Arc::make_mut(bytes_value);
        bytes_value.apply_view_as_override(server_id, key, override_opt, max_truncate_length);
        true
    }
}

/// Whether applying `patch` as an RFC 7396 merge patch produces `new`.
///
/// A merge patch has no way to *write* a null: `null` in it means "remove
/// this member", and a member whose object is created or replaced by the
/// patch loses its null-valued members the same way. So `{"a":1}` edited to
/// `{"a":null}` diffs to `{"a":null}`, which JSON.MERGE turns into `{}`.
/// Every null in the patch's objects must therefore be a member `new` no
/// longer has; arrays are replaced whole and keep their nulls.
pub(super) fn merge_patch_is_faithful(patch: &JsonValue, new: &JsonValue) -> bool {
    let JsonValue::Object(patch_map) = patch else {
        return true;
    };
    let new_map = new.as_object();
    patch_map.iter().all(
        |(key, patch_value)| match (patch_value, new_map.and_then(|map| map.get(key))) {
            (JsonValue::Null, kept) => kept.is_none(),
            (JsonValue::Object(_), Some(new_value)) => merge_patch_is_faithful(patch_value, new_value),
            (JsonValue::Object(_), None) => false,
            _ => true,
        },
    )
}
