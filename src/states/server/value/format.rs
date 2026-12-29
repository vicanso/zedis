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

//! Format metadata, [`RedisBytesValue`], [`DecodedView`], and session-scoped
//! `"View as"` selection persistence atop `zedis_core::codec`.

use std::collections::HashMap;

use bytes::Bytes;
use gpui::{App, BorrowAppContext, EntityId, Global, SharedString};
use serde_json::Value;
pub use zedis_core::codec::{CoreViewerFailure, DataFormat, ViewerKind, WrapperLayer, detect_format};
use zedis_core::codec::{DecodeFormat, VectorStats};

use super::soft_wrap_fits;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum ViewMode {
    #[default]
    Auto,
    Plain,
    Hex,
}

impl ViewMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ViewMode::Auto => "Auto",
            ViewMode::Plain => "Plain",
            ViewMode::Hex => "Hex",
        }
    }

    /// Named `from_name`, not `from_str`: clippy's `should_implement_trait`
    /// flags the latter in a library crate, and this crate became one.
    pub fn from_name(s: &str) -> Self {
        match s {
            "Plain" => ViewMode::Plain,
            "Hex" => ViewMode::Hex,
            _ => ViewMode::Auto,
        }
    }
}

/// A viewer the user configured for a key that could not show its value:
/// which rule, and what it said. The value is then shown the way it would be
/// with no rule at all, and without this that is all the screen says (#187).
#[derive(Debug, Clone, PartialEq)]
pub struct ViewerFailure {
    pub kind: ViewerKind,
    pub rule: SharedString,
    pub error: SharedString,
}

impl From<CoreViewerFailure> for ViewerFailure {
    fn from(failure: CoreViewerFailure) -> Self {
        Self {
            kind: failure.kind,
            rule: SharedString::from(failure.rule),
            error: SharedString::from(failure.error),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RedisBytesValue {
    pub format: DataFormat,
    pub bytes: Bytes,
    pub mime: Option<SharedString>,
    pub text: Option<SharedString>,
    pub view_mode: ViewMode,
    /// True when `format == DataFormat::Script` and the matched script viewer
    /// defines a non-empty `encode_command` for write-back.
    pub script_editable: bool,
    /// Exact wrapper chain detected around the payload (outermost first).
    pub wrapper_layers: Vec<WrapperLayer>,
    /// Underlying leaf format inside [`Self::wrapper_layers`] (or equal to [`Self::format`]).
    pub inner_format: DataFormat,
    /// True when auto-detected wrappers are all exact-inverse encodable, untruncated,
    /// and wrap UTF-8 text (ADR 8 amendment).
    pub wrapper_editable: bool,
    /// Set by [`Self::detect_and_update`] when a configured viewer matched the
    /// key and failed.
    pub viewer_failure: Option<ViewerFailure>,
    /// Session-scoped manual decoder override (`None` = use persisted rule or auto-detect).
    pub view_as_override: Option<DecodeFormat>,
    /// Format bound by a persisted [`crate::db::ViewAsRule`] for `(server_id, key)`.
    pub view_as_rule: Option<DecodeFormat>,
    /// Effective `"View as"` decoder (`view_as_override.or(view_as_rule).unwrap_or(Auto)`).
    pub view_as: DecodeFormat,
    /// Non-empty failure reason when manual [`Self::view_as`] failed to decode `bytes`.
    pub view_as_error: Option<SharedString>,
    /// Dimension / min / max / L2 summary when decoded as a float vector.
    pub vector_stats: Option<VectorStats>,
    /// Inner decoded raw bytes (e.g. from `Base64` or compression) when rendering
    /// an image or raw decompressed hex preview without modifying `bytes`.
    pub decoded_bytes: Option<Bytes>,
}

/// Shared read-only decoded representation for collection element inspection
/// and bounded value previews.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DecodedView {
    pub format: DataFormat,
    pub mime: Option<SharedString>,
    pub text: Option<SharedString>,
    pub decoded_bytes: Option<Bytes>,
    pub json_doc: Option<Value>,
    pub is_json: bool,
    pub vector_stats: Option<VectorStats>,
    pub view_as_error: Option<SharedString>,
    pub viewer_failure: Option<ViewerFailure>,
    pub viewer_hit: Option<ViewerKind>,
    pub layers: Vec<WrapperLayer>,
    pub inner_format: DataFormat,
    pub truncated: bool,
    pub wrapper_editable: bool,
    pub script_editable: bool,
}

impl DecodedView {
    pub fn is_image(&self) -> bool {
        self.format.is_image()
    }

    pub fn is_custom_viewer(&self) -> bool {
        self.viewer_hit.is_some() || matches!(self.format, DataFormat::Script | DataFormat::Protobuf)
    }

    /// True when the decoded text can be edited and written back cleanly via an
    /// exact-inverse wrapper chain or a configured desktop script encoder.
    pub fn is_decoded_editable(&self) -> bool {
        self.wrapper_editable || self.script_editable
    }

    /// Returns the decoded text used to seed edit fields when [`Self::is_decoded_editable`]
    /// holds.
    pub fn decoded_edit_text(&self) -> Option<&SharedString> {
        self.is_decoded_editable().then_some(self.text.as_ref()).flatten()
    }
}

impl RedisBytesValue {
    /// Whether the value is short enough to soft-wrap: its decoded text
    /// where it has one, else its bytes.
    pub fn soft_wrap_fits(&self) -> bool {
        soft_wrap_fits(self.text.as_ref().map_or(self.bytes.len(), |text| text.len()))
    }

    pub fn is_image(&self) -> bool {
        self.format.is_image()
    }

    /// Raw bytes for rendering decoded images (inner decoded bytes when wrapped
    /// in Base64/compression, otherwise stored Redis bytes).
    pub fn display_bytes(&self) -> &Bytes {
        self.decoded_bytes.as_ref().unwrap_or(&self.bytes)
    }

    pub fn is_utf8_text(&self) -> bool {
        self.format.is_utf8_text()
    }

    /// Whether the text view can be edited and saved back to Redis.
    /// Manual `"View as"` overrides and truncated previews stay strictly read-only (ADR 8).
    pub fn is_text_editable(&self) -> bool {
        if self.view_as != DecodeFormat::Auto || self.view_as_error.is_some() {
            return false;
        }
        self.is_utf8_text()
            || (self.view_mode == ViewMode::Auto
                && (self.wrapper_editable || (self.format == DataFormat::Script && self.script_editable)))
    }
}

/// App-scoped session cache mapping `(server_state_id, server_id, db, key)`
/// and collection subkeys to their selected `"View as"` decoder. Cleared for a
/// tab whenever its active `(server_id, db)` changes.
#[derive(Default)]
pub struct ViewAsSessionCache {
    active_target: HashMap<EntityId, (SharedString, usize)>,
    string_keys: HashMap<(EntityId, SharedString), DecodeFormat>,
    element_keys: HashMap<(EntityId, SharedString, SharedString), DecodeFormat>,
}

impl Global for ViewAsSessionCache {}

impl ViewAsSessionCache {
    fn sync_target(&mut self, state_id: EntityId, server_id: &str, db: usize) {
        let should_clear = match self.active_target.get(&state_id) {
            Some((prev_srv, prev_db)) => prev_srv.as_str() != server_id || *prev_db != db,
            None => false,
        };
        if should_clear {
            self.string_keys.retain(|(eid, _), _| *eid != state_id);
            self.element_keys.retain(|(eid, _, _), _| *eid != state_id);
        }
        self.active_target
            .insert(state_id, (SharedString::from(server_id.to_string()), db));
    }
}

/// Looks up the remembered manual `"View as"` override for a String key in this session.
pub fn session_view_as(
    cx: &mut App,
    state_id: EntityId,
    server_id: &str,
    db: usize,
    key: &str,
) -> Option<DecodeFormat> {
    if cx.try_global::<ViewAsSessionCache>().is_none() {
        cx.set_global(ViewAsSessionCache::default());
    }
    cx.update_global::<ViewAsSessionCache, _>(|cache, _| {
        cache.sync_target(state_id, server_id, db);
        cache
            .string_keys
            .get(&(state_id, SharedString::from(key.to_string())))
            .copied()
    })
}

/// Saves (or clears with `None`) the session-scoped `"View as"` override for a String key.
pub fn set_session_view_as(
    cx: &mut App,
    state_id: EntityId,
    server_id: &str,
    db: usize,
    key: &str,
    format: Option<DecodeFormat>,
) {
    if cx.try_global::<ViewAsSessionCache>().is_none() {
        cx.set_global(ViewAsSessionCache::default());
    }
    cx.update_global::<ViewAsSessionCache, _>(|cache, _| {
        cache.sync_target(state_id, server_id, db);
        let cache_key = (state_id, SharedString::from(key.to_string()));
        match format {
            None => {
                cache.string_keys.remove(&cache_key);
            }
            Some(fmt) => {
                cache.string_keys.insert(cache_key, fmt);
            }
        }
    });
}

/// Looks up the remembered manual `"View as"` override for a collection element in this session.
pub fn session_element_view_as(
    cx: &mut App,
    state_id: EntityId,
    server_id: &str,
    db: usize,
    key: &str,
    element_id: &str,
) -> Option<DecodeFormat> {
    if cx.try_global::<ViewAsSessionCache>().is_none() {
        cx.set_global(ViewAsSessionCache::default());
    }
    cx.update_global::<ViewAsSessionCache, _>(|cache, _| {
        cache.sync_target(state_id, server_id, db);
        cache
            .element_keys
            .get(&(
                state_id,
                SharedString::from(key.to_string()),
                SharedString::from(element_id.to_string()),
            ))
            .copied()
    })
}

/// Saves (or clears with `None`) the session-scoped `"View as"` override for a collection element.
pub fn set_session_element_view_as(
    cx: &mut App,
    state_id: EntityId,
    server_id: &str,
    db: usize,
    key: &str,
    element_id: &str,
    format: Option<DecodeFormat>,
) {
    if cx.try_global::<ViewAsSessionCache>().is_none() {
        cx.set_global(ViewAsSessionCache::default());
    }
    cx.update_global::<ViewAsSessionCache, _>(|cache, _| {
        cache.sync_target(state_id, server_id, db);
        let cache_key = (
            state_id,
            SharedString::from(key.to_string()),
            SharedString::from(element_id.to_string()),
        );
        match format {
            None => {
                cache.element_keys.remove(&cache_key);
            }
            Some(fmt) => {
                cache.element_keys.insert(cache_key, fmt);
            }
        }
    });
}
