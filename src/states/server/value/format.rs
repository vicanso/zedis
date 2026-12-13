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

use std::collections::HashMap;

use bytes::Bytes;
use gpui::{App, BorrowAppContext, EntityId, Global, SharedString};
use zedis_core::codec::compression::{self, CompressionKind, MAX_DECOMPRESSED_BYTES};
use zedis_core::codec::{DecodeFormat, DetectedImage, VectorStats, bson, cbor, detect_image, java, msgpack, pickle};

use super::soft_wrap_fits;

/// Recognised storage or decoded presentation format for a value or element.
#[derive(Debug, PartialEq, Clone, Copy, Default)]
pub enum DataFormat {
    #[default]
    Bytes,
    Json,
    Preview,
    Text,
    Svg,
    Jpeg,
    Png,
    Webp,
    Gif,
    Gzip,
    Zlib,
    Deflate,
    Brotli,
    Zstd,
    Snappy,
    Lz4,
    Protobuf,
    ProtobufRaw,
    MessagePack,
    Script,
    Timestamp,
    /// Base64 text whose decoded bytes are readable (text, JSON, or a
    /// format the pipeline knows).
    Base64,
    /// Percent-encoded text: a URL, or form pairs shown as an object.
    UrlEncoded,
    /// A JSON Web Token: header and payload shown, signature unverified.
    Jwt,
    /// PHP `serialize()` output.
    PhpSerialized,
    /// A Python pickle, protocol 0–5.
    Pickle,
    /// A BSON document.
    Bson,
    /// A CBOR document.
    Cbor,
    /// A Java Object Serialization stream.
    JavaSerialized,
    /// An XML document or fragment.
    Xml,
    /// A YAML document.
    Yaml,
    VectorF32,
    VectorF64,
    VectorF16,
    VectorBf16,
}

impl DataFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            DataFormat::Bytes => "bytes",
            DataFormat::Json => "json",
            DataFormat::Preview => "preview",
            DataFormat::Text => "text",
            DataFormat::Svg => "svg",
            DataFormat::Jpeg => "jpeg",
            DataFormat::Png => "png",
            DataFormat::Webp => "webp",
            DataFormat::Gif => "gif",
            DataFormat::Gzip => "gzip",
            DataFormat::Zlib => "zlib",
            DataFormat::Deflate => "deflate",
            DataFormat::Brotli => "brotli",
            DataFormat::Zstd => "zstd",
            DataFormat::Snappy => "snappy",
            DataFormat::Lz4 => "lz4",
            DataFormat::Protobuf => "protobuf",
            DataFormat::ProtobufRaw => "protobuf (raw)",
            DataFormat::MessagePack => "messagepack",
            DataFormat::Script => "script",
            DataFormat::Timestamp => "timestamp",
            DataFormat::Base64 => "base64",
            DataFormat::UrlEncoded => "url",
            DataFormat::Jwt => "jwt",
            DataFormat::PhpSerialized => "php",
            DataFormat::Pickle => "pickle",
            DataFormat::Bson => "bson",
            DataFormat::Cbor => "cbor",
            DataFormat::JavaSerialized => "java",
            DataFormat::Xml => "xml",
            DataFormat::Yaml => "yaml",
            DataFormat::VectorF32 => "float32-le",
            DataFormat::VectorF64 => "float64-le",
            DataFormat::VectorF16 => "float16-le",
            DataFormat::VectorBf16 => "bfloat16-le",
        }
    }
}

/// Heuristic: a bare ASCII-digit string of exactly 10 (seconds) or 13
/// (milliseconds) digits — the two common Unix-timestamp shapes. Kept
/// deliberately strict (fixed lengths, all digits, no leading zero) to
/// limit false positives against plain numeric IDs/counters; the raw
/// value is preserved and the parsed date is only shown as a read-only
/// preview.
pub(crate) fn is_unix_timestamp(bytes: &[u8]) -> bool {
    if bytes.len() != 10 && bytes.len() != 13 {
        return false;
    }
    if bytes[0] == b'0' {
        return false;
    }
    bytes.iter().all(u8::is_ascii_digit)
}

/// Sniffs binary / header-bearing / strict-timestamp formats without failing
/// silently when a candidate wrapper like zlib turns out not to inflate.
pub fn detect_format(bytes: &[u8]) -> (DataFormat, Option<SharedString>) {
    if bytes.is_empty() {
        return (DataFormat::Bytes, None);
    }
    if let Some((img, mime)) = detect_image(bytes) {
        let format = match img {
            DetectedImage::Svg => DataFormat::Svg,
            DetectedImage::Jpeg => DataFormat::Jpeg,
            DetectedImage::Png => DataFormat::Png,
            DetectedImage::Webp => DataFormat::Webp,
            DetectedImage::Gif => DataFormat::Gif,
        };
        return (format, Some(mime.to_string().into()));
    }
    if compression::looks_like_gzip(bytes) {
        return (DataFormat::Gzip, Some("application/gzip".to_string().into()));
    }
    if compression::looks_like_zstd(bytes) {
        return (DataFormat::Zstd, Some("application/zstd".to_string().into()));
    }
    if compression::looks_like_snappy_framed(bytes) {
        return (DataFormat::Snappy, Some("application/snappy".to_string().into()));
    }
    if compression::looks_like_xerial_snappy(bytes)
        && compression::decompress(CompressionKind::SnappyXerial, bytes, MAX_DECOMPRESSED_BYTES).is_ok()
    {
        return (
            DataFormat::Snappy,
            Some("application/x-snappy-xerial".to_string().into()),
        );
    }
    if compression::looks_like_lz4_frame(bytes) {
        return (DataFormat::Lz4, Some("application/x-lz4".to_string().into()));
    }
    // Check signed binary serializations before zlib (`CMF & 0x0f == 8` could
    // collide with small header integers), and only classify as zlib when inflate
    // actually succeeds so non-zlib streams fall through silently.
    if java::looks_like(bytes) {
        return (
            DataFormat::JavaSerialized,
            Some("application/x-java-serialized-object".to_string().into()),
        );
    }
    if pickle::looks_like(bytes) {
        return (
            DataFormat::Pickle,
            Some("application/x-python-pickle".to_string().into()),
        );
    }
    if bson::looks_like(bytes) {
        return (DataFormat::Bson, Some("application/bson".to_string().into()));
    }
    if msgpack::looks_like_container(bytes) {
        return (DataFormat::MessagePack, None);
    }
    if cbor::looks_like(bytes) && cbor::decode(bytes).is_some() {
        return (DataFormat::Cbor, Some("application/cbor".to_string().into()));
    }
    if compression::looks_like_zlib(bytes)
        && compression::decompress(CompressionKind::Zlib, bytes, MAX_DECOMPRESSED_BYTES).is_ok()
    {
        return (DataFormat::Zlib, Some("application/zlib".to_string().into()));
    }
    if is_unix_timestamp(bytes) {
        return (DataFormat::Timestamp, None);
    }
    (DataFormat::Bytes, None)
}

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
/// with no rule at all, and without this that is all the screen says — the
/// rule looks ignored, and the reason is a line in the log (#187).
#[derive(Debug, Clone, PartialEq)]
pub struct ViewerFailure {
    pub kind: ViewerKind,
    pub rule: SharedString,
    pub error: SharedString,
}

/// Which of the two configured viewers a [`ViewerFailure`] is about: the
/// notice names a proto binding and a script differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerKind {
    Proto,
    Script,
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
    /// Set by [`Self::detect_and_update`] when a script viewer matched the
    /// key and failed.
    pub viewer_failure: Option<ViewerFailure>,
    /// Session-scoped manual decoder override (`Auto` by default).
    pub view_as: DecodeFormat,
    /// Non-empty failure reason when manual [`Self::view_as`] failed to decode `bytes`.
    pub view_as_error: Option<SharedString>,
    /// Dimension / min / max / L2 summary when decoded as a float vector.
    pub vector_stats: Option<VectorStats>,
    /// Inner decoded raw bytes (e.g. from `Base64` or compression) when rendering
    /// an image or raw decompressed hex preview without modifying `bytes`.
    pub decoded_bytes: Option<Bytes>,
}

/// Decoded presentation of one collection element inside the detail panel,
/// including optional desktop custom script viewer output or `"View as"` override.
#[derive(Debug, Clone, PartialEq)]
pub struct ElementDetail {
    pub format: DataFormat,
    pub mime: Option<SharedString>,
    pub text: Option<SharedString>,
    pub decoded_bytes: Option<Bytes>,
    pub vector_stats: Option<VectorStats>,
    pub view_as_error: Option<SharedString>,
    pub viewer_failure: Option<ViewerFailure>,
    pub is_image: bool,
    pub is_json: bool,
}

impl RedisBytesValue {
    /// Whether the value is short enough to soft-wrap: its decoded text
    /// where it has one, else its bytes.
    pub fn soft_wrap_fits(&self) -> bool {
        soft_wrap_fits(self.text.as_ref().map_or(self.bytes.len(), |text| text.len()))
    }
    pub fn is_image(&self) -> bool {
        matches!(
            self.format,
            DataFormat::Jpeg | DataFormat::Png | DataFormat::Webp | DataFormat::Gif | DataFormat::Svg
        )
    }
    /// Raw bytes for rendering decoded images (inner decoded bytes when wrapped
    /// in Base64/compression, otherwise stored Redis bytes).
    pub fn display_bytes(&self) -> &Bytes {
        self.decoded_bytes.as_ref().unwrap_or(&self.bytes)
    }
    pub fn is_utf8_text(&self) -> bool {
        matches!(
            self.format,
            DataFormat::Text | DataFormat::Json | DataFormat::Xml | DataFormat::Yaml
        )
    }
    /// Whether the text view can be edited and saved back to Redis.
    /// Manual `"View as"` overrides stay strictly read-only (ADR 8).
    pub fn is_text_editable(&self) -> bool {
        if self.view_as != DecodeFormat::Auto || self.view_as_error.is_some() {
            return false;
        }
        self.is_utf8_text() || (self.format == DataFormat::Script && self.script_editable)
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

/// Looks up the remembered `"View as"` format for a String key in this session.
pub fn session_view_as(cx: &mut App, state_id: EntityId, server_id: &str, db: usize, key: &str) -> DecodeFormat {
    if cx.try_global::<ViewAsSessionCache>().is_none() {
        cx.set_global(ViewAsSessionCache::default());
    }
    cx.update_global::<ViewAsSessionCache, _>(|cache, _| {
        cache.sync_target(state_id, server_id, db);
        cache
            .string_keys
            .get(&(state_id, SharedString::from(key.to_string())))
            .copied()
            .unwrap_or_default()
    })
}

/// Saves (or resets to `Auto`) the session-scoped `"View as"` format for a String key.
pub fn set_session_view_as(
    cx: &mut App,
    state_id: EntityId,
    server_id: &str,
    db: usize,
    key: &str,
    format: DecodeFormat,
) {
    if cx.try_global::<ViewAsSessionCache>().is_none() {
        cx.set_global(ViewAsSessionCache::default());
    }
    cx.update_global::<ViewAsSessionCache, _>(|cache, _| {
        cache.sync_target(state_id, server_id, db);
        let cache_key = (state_id, SharedString::from(key.to_string()));
        if format == DecodeFormat::Auto {
            cache.string_keys.remove(&cache_key);
        } else {
            cache.string_keys.insert(cache_key, format);
        }
    });
}

/// Looks up the remembered `"View as"` format for a collection element in this session.
pub fn session_element_view_as(
    cx: &mut App,
    state_id: EntityId,
    server_id: &str,
    db: usize,
    key: &str,
    element_id: &str,
) -> DecodeFormat {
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
            .unwrap_or_default()
    })
}

/// Saves (or resets to `Auto`) the session-scoped `"View as"` format for a collection element.
pub fn set_session_element_view_as(
    cx: &mut App,
    state_id: EntityId,
    server_id: &str,
    db: usize,
    key: &str,
    element_id: &str,
    format: DecodeFormat,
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
        if format == DecodeFormat::Auto {
            cache.element_keys.remove(&cache_key);
        } else {
            cache.element_keys.insert(cache_key, format);
        }
    });
}
