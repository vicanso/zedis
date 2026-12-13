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

use super::value::{DataFormat, RedisBytesValue, ViewMode, ViewerFailure, ViewerKind, detect_format};
use crate::db::ProtoManager;
#[cfg(not(target_family = "wasm"))]
use crate::db::ScriptManager;
use crate::helpers::{configured_time_zone, format_datetime_in, format_datetime_other_zone};
use crate::{
    connection::{ServerDb, string_get, string_range},
    error::Error,
};
use bytes::Bytes;
use flate2::read::GzDecoder;
use gpui::SharedString;
use jiff::Timestamp;
use lz4_flex::block::decompress_size_prepended;
use ruzstd::decoding::StreamingDecoder;
use serde::de::IgnoredAny;
use serde_json::Value;
use snap::read::FrameDecoder;
use std::io::Read;
use tracing::warn;
use zedis_core::codec::{
    DecodeFormat, DecodedKind, DecodedPayload, TimestampInfo, base64_text, bson, cbor, compression,
    compression::CompressionKind, decode_as_capped, java, jwt, msgpack, php, pickle, protobuf_raw, url, xml, yaml,
};

type Result<T, E = Error> = std::result::Result<T, E>;

/// The most a compressed value is inflated to for its preview. Past it the
/// preview is the head of the value: a few megabytes of gzip or zstd can
/// inflate to gigabytes, and inflating whole was one allocation that size.
const MAX_INFLATED_PREVIEW: usize = 32 * 1024 * 1024;

/// Read `reader` to its end or to [`MAX_INFLATED_PREVIEW`] bytes, whichever
/// comes first — and a cut head ends on a whole character, so it still
/// reads as text.
fn inflate_capped(reader: impl Read) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    reader
        .take(MAX_INFLATED_PREVIEW as u64 + 1)
        .read_to_end(&mut out)
        .ok()?;
    if out.len() > MAX_INFLATED_PREVIEW {
        out.truncate(MAX_INFLATED_PREVIEW);
        if let Err(e) = std::str::from_utf8(&out)
            && e.error_len().is_none()
        {
            out.truncate(e.valid_up_to());
        }
    }
    Some(out)
}

/// LZ4 with its size prepended — sniffed on any value that is not text, so
/// the four bytes it reads as the inflated size are often not one, and the
/// decoder allocates that size before decoding a byte: up to 4 GiB for an
/// arbitrary binary value. A block inflates at most about 255:1, so a size
/// beyond that, or beyond the preview cap, is not this format.
fn inflate_lz4_prepended(data: &[u8]) -> Option<Vec<u8>> {
    let size_bytes: [u8; 4] = data.get(..4)?.try_into().ok()?;
    let size = usize::try_from(u32::from_le_bytes(size_bytes)).ok()?;
    let limit = MAX_INFLATED_PREVIEW.min((data.len() - 4).saturating_mul(255));
    if size == 0 || size > limit {
        return None;
    }
    decompress_size_prepended(data).ok()
}

fn truncate_long_strings(max_truncate_length: usize, v: &mut Value, truncated: &mut bool) {
    match v {
        Value::String(s) if s.len() > max_truncate_length => {
            let char_count = s.chars().count();
            if char_count > max_truncate_length {
                let mut new_s: String = s.chars().take(max_truncate_length).collect();
                new_s.push_str(&format!("...(Total {} chars, content hidden)", char_count));
                *s = new_s;
                *truncated = true;
            }
        }
        Value::Array(arr) => {
            for item in arr {
                truncate_long_strings(max_truncate_length, item, truncated);
            }
        }
        Value::Object(map) => {
            for val in map.values_mut() {
                truncate_long_strings(max_truncate_length, val, truncated);
            }
        }
        _ => {}
    }
}

/// Attempts to format a string as pretty-printed JSON.
/// Returns None if the string is not valid JSON or doesn't look like JSON.
fn pretty_json(value: &str, max_truncate_length: usize) -> Option<(SharedString, bool)> {
    let trimmed = value.trim();
    if !((trimmed.starts_with('{') && trimmed.ends_with('}')) || (trimmed.starts_with('[') && trimmed.ends_with(']'))) {
        return None;
    }
    let mut json_value = serde_json::from_str::<Value>(value).ok()?;
    let mut truncated = false;
    truncate_long_strings(max_truncate_length, &mut json_value, &mut truncated);
    let pretty_str = serde_json::to_string_pretty(&json_value).ok()?;

    Some((pretty_str.into(), truncated))
}

fn format_text(data: &[u8], max_truncate_length: usize) -> Option<(DataFormat, SharedString)> {
    match std::str::from_utf8(data) {
        Ok(s) => {
            if let Some((pretty, truncated)) = pretty_json(s, max_truncate_length) {
                let format = if truncated {
                    DataFormat::Preview
                } else {
                    DataFormat::Json
                };
                Some((format, pretty))
            } else {
                Some((DataFormat::Text, s.to_string().into()))
            }
        }
        Err(_) => None,
    }
}

/// A decoded document as the pretty JSON the editor shows, its long
/// strings clipped like any other JSON preview.
pub(super) fn pretty_value(mut value: Value, max_truncate_length: usize) -> Option<SharedString> {
    let mut truncated = false;
    truncate_long_strings(max_truncate_length, &mut value, &mut truncated);
    serde_json::to_string_pretty(&value).ok().map(SharedString::from)
}

/// The signed binary serializations: each decoder is its own detector, so
/// a sniff that lied (a MessagePack-looking pickle) falls through to bytes.
fn decode_binary(format: DataFormat, data: &[u8], max_truncate_length: usize) -> Option<(DataFormat, SharedString)> {
    let value = match format {
        DataFormat::JavaSerialized => java::decode(data)?,
        DataFormat::Pickle => pickle::decode(data)?,
        DataFormat::Bson => bson::decode(data)?,
        DataFormat::Cbor => cbor::decode(data)?,
        _ => return None,
    };
    pretty_value(value, max_truncate_length).map(|text| (format, text))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WrapperKind {
    Gzip,
    Zlib,
    Zstd,
    Snappy,
    Lz4,
    Base64,
}

impl WrapperKind {
    fn label(self) -> &'static str {
        match self {
            Self::Gzip => "gzip",
            Self::Zlib => "zlib",
            Self::Zstd => "zstd",
            Self::Snappy => "snappy",
            Self::Lz4 => "lz4",
            Self::Base64 => "base64",
        }
    }

    fn is_compression(self) -> bool {
        !matches!(self, Self::Base64)
    }
}

struct PeeledLayer {
    wrappers: Vec<WrapperKind>,
    bytes: Vec<u8>,
}

struct DecodedOutcome {
    format: DataFormat,
    text: SharedString,
    chain_mime: Option<SharedString>,
}

fn format_wrapper_chain(wrappers: &[WrapperKind], inner: &str) -> SharedString {
    let mut parts: Vec<&str> = wrappers.iter().map(|w| w.label()).collect();
    parts.push(inner);
    parts.join(" → ").into()
}

/// A UTF-8 value: JSON and the text encodings before plain text. The
/// encodings are tried from the most to the least self-evident — a JWT's
/// three JSON-bearing segments, PHP's fully-consumed grammar, and a percent
/// escape (Base64 is peeled by [`peel_wrappers`] before this runs).
fn decode_text(data: &[u8], max_truncate_length: usize) -> Option<(DataFormat, SharedString)> {
    let text = std::str::from_utf8(data).ok()?;
    let trimmed = text.trim();
    let starts_json = trimmed.starts_with('{') || trimmed.starts_with('[');
    if !starts_json && !trimmed.is_empty() {
        if let Some(value) = jwt::decode(trimmed) {
            return pretty_value(value, max_truncate_length).map(|t| (DataFormat::Jwt, t));
        }
        if let Some(value) = php::decode(trimmed.as_bytes()) {
            return pretty_value(value, max_truncate_length).map(|t| (DataFormat::PhpSerialized, t));
        }
        if let Some(value) = url::decode(trimmed) {
            let text = match value {
                Value::String(decoded) => Some(SharedString::from(decoded)),
                other => pretty_value(other, max_truncate_length),
            };
            return text.map(|t| (DataFormat::UrlEncoded, t));
        }
        if let Some(pretty) = xml::decode(trimmed) {
            return Some((DataFormat::Xml, SharedString::from(pretty)));
        }
        if yaml::decode(trimmed).is_some() {
            return Some((DataFormat::Yaml, SharedString::from(text.to_string())));
        }
    }
    format_text(data, max_truncate_length)
}

/// Peels one outer compression or Base64 wrapper when `data` is not already a
/// recognized binary serialization or explicit text encoding.
fn peel_one_wrapper(data: &[u8]) -> Option<(WrapperKind, Vec<u8>)> {
    if data.is_empty() {
        return None;
    }
    let (fmt, _) = detect_format(data);
    match fmt {
        DataFormat::Gzip => inflate_capped(GzDecoder::new(data)).map(|b| (WrapperKind::Gzip, b)),
        DataFormat::Zlib => compression::decompress(CompressionKind::Zlib, data, MAX_INFLATED_PREVIEW)
            .ok()
            .map(|b| (WrapperKind::Zlib, b)),
        DataFormat::Zstd => StreamingDecoder::new(data)
            .ok()
            .and_then(inflate_capped)
            .map(|b| (WrapperKind::Zstd, b)),
        DataFormat::Snappy => {
            if compression::looks_like_xerial_snappy(data) {
                compression::decompress(CompressionKind::SnappyXerial, data, MAX_INFLATED_PREVIEW)
                    .ok()
                    .map(|b| (WrapperKind::Snappy, b))
            } else {
                inflate_capped(FrameDecoder::new(data)).map(|b| (WrapperKind::Snappy, b))
            }
        }
        DataFormat::Lz4 => compression::decompress(CompressionKind::Lz4Frame, data, MAX_INFLATED_PREVIEW)
            .ok()
            .map(|b| (WrapperKind::Lz4, b)),
        DataFormat::JavaSerialized
        | DataFormat::Pickle
        | DataFormat::Bson
        | DataFormat::MessagePack
        | DataFormat::Cbor
        | DataFormat::ProtobufRaw
        | DataFormat::Timestamp
        | DataFormat::Svg
        | DataFormat::Jpeg
        | DataFormat::Png
        | DataFormat::Webp
        | DataFormat::Gif => None,
        _ => {
            // NUL bytes mean binary even when every byte is valid
            // UTF-8 — a sparse SETBIT bitmap is mostly 0x00 and must
            // stay `Bytes` so the editor's bitmap heuristics get a
            // chance (mirrors `is_probably_text` in bitmap_editor.rs).
            let has_nul = data.contains(&0);
            let is_utf8 = !has_nul && simdutf8::basic::from_utf8(data).is_ok();
            if !is_utf8 {
                return inflate_lz4_prepended(data).map(|b| (WrapperKind::Lz4, b));
            }
            let text = std::str::from_utf8(data).ok()?;
            let trimmed = text.trim();
            let starts_json = trimmed.starts_with('{') || trimmed.starts_with('[');
            if starts_json
                || trimmed.is_empty()
                || jwt::decode(trimmed).is_some()
                || php::decode(trimmed.as_bytes()).is_some()
                || url::decode(trimmed).is_some()
            {
                return None;
            }
            base64_text::decode(trimmed).map(|b| (WrapperKind::Base64, b))
        }
    }
}

/// Peels up to two nested wrappers (`Base64` / `Gzip` / `Zstd` / `Snappy` / `Lz4`),
/// returning candidates ordered deepest-first so callers try the innermost
/// payload first and fall back if a coincidental outer Base64 peeled to noise.
fn peel_wrappers(data: &[u8]) -> Vec<PeeledLayer> {
    let Some((w1, b1)) = peel_one_wrapper(data) else {
        return Vec::new();
    };
    if !b1.is_empty()
        && let Some((w2, b2)) = peel_one_wrapper(&b1)
        && (!b2.is_empty() || w2.is_compression())
    {
        return vec![
            PeeledLayer {
                wrappers: vec![w1, w2],
                bytes: b2,
            },
            PeeledLayer {
                wrappers: vec![w1],
                bytes: b1,
            },
        ];
    }
    vec![PeeledLayer {
        wrappers: vec![w1],
        bytes: b1,
    }]
}

/// Decodes raw/unwrapped bytes against structured binary and text codecs.
fn decode_unwrapped_payload(
    data: &[u8],
    max_truncate_length: usize,
    allow_timestamp: bool,
    require_printable_utf8: bool,
    allow_raw_proto: bool,
) -> Option<(DataFormat, &'static str, SharedString)> {
    let (fmt, _) = detect_format(data);
    match fmt {
        DataFormat::MessagePack => msgpack::decode_result(data)
            .ok()
            .and_then(|v| pretty_value(v, max_truncate_length))
            .map(|text| (DataFormat::MessagePack, "messagepack", text)),
        DataFormat::JavaSerialized | DataFormat::Pickle | DataFormat::Bson | DataFormat::Cbor => {
            decode_binary(fmt, data, max_truncate_length).map(|(_, text)| (fmt, fmt.as_str(), text))
        }
        DataFormat::Timestamp if allow_timestamp => {
            format_unix_timestamp(data).map(|text| (DataFormat::Timestamp, "timestamp", text))
        }
        DataFormat::Svg | DataFormat::Jpeg | DataFormat::Png | DataFormat::Webp | DataFormat::Gif => None,
        _ => {
            let is_utf8 = !data.contains(&0) && simdutf8::basic::from_utf8(data).is_ok();
            if !is_utf8 {
                if allow_raw_proto
                    && protobuf_raw::looks_like_auto(data)
                    && let Ok(val) = protobuf_raw::decode_result(data)
                    && let Some(text) = pretty_value(val, max_truncate_length)
                {
                    return Some((DataFormat::ProtobufRaw, "protobuf (raw)", text));
                }
                return None;
            }
            if require_printable_utf8 {
                let text = std::str::from_utf8(data).ok()?;
                if text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
                    return None;
                }
            }
            decode_text(data, max_truncate_length).map(|(text_fmt, text)| (text_fmt, text_fmt.as_str(), text))
        }
    }
}

fn decode_native_with_peeling(
    data: &[u8],
    layers: &[PeeledLayer],
    initial_format: DataFormat,
    max_truncate_length: usize,
    allow_timestamp: bool,
    allow_raw_proto: bool,
) -> Option<DecodedOutcome> {
    for layer in layers {
        let require_printable_utf8 = layer.wrappers.contains(&WrapperKind::Base64);
        let allow_ts = allow_timestamp && layer.wrappers.iter().all(|w| w.is_compression());
        if let Some((inner_fmt, inner_label, text)) = decode_unwrapped_payload(
            &layer.bytes,
            max_truncate_length,
            allow_ts,
            require_printable_utf8,
            allow_raw_proto,
        ) {
            let format = if layer.wrappers[0] == WrapperKind::Base64 {
                DataFormat::Base64
            } else {
                DataFormat::Preview
            };
            let chain_mime =
                if layer.wrappers.len() > 1 || (layer.wrappers[0].is_compression() && inner_fmt != DataFormat::Text) {
                    Some(format_wrapper_chain(&layer.wrappers, inner_label))
                } else {
                    None
                };
            return Some(DecodedOutcome {
                format,
                text,
                chain_mime,
            });
        }
    }

    match initial_format {
        DataFormat::MessagePack => msgpack::decode_result(data)
            .ok()
            .and_then(|v| pretty_value(v, max_truncate_length))
            .map(|text| DecodedOutcome {
                format: DataFormat::Preview,
                text,
                chain_mime: None,
            }),
        DataFormat::JavaSerialized | DataFormat::Pickle | DataFormat::Bson | DataFormat::Cbor => {
            decode_binary(initial_format, data, max_truncate_length).map(|(format, text)| DecodedOutcome {
                format,
                text,
                chain_mime: None,
            })
        }
        DataFormat::Timestamp if allow_timestamp => format_unix_timestamp(data).map(|text| DecodedOutcome {
            format: DataFormat::Preview,
            text,
            chain_mime: None,
        }),
        DataFormat::Svg | DataFormat::Jpeg | DataFormat::Png | DataFormat::Webp | DataFormat::Gif => None,
        _ => {
            let is_utf8 = !data.contains(&0) && simdutf8::basic::from_utf8(data).is_ok();
            if !is_utf8 {
                if allow_raw_proto
                    && protobuf_raw::looks_like_auto(data)
                    && let Ok(val) = protobuf_raw::decode_result(data)
                    && let Some(text) = pretty_value(val, max_truncate_length)
                {
                    return Some(DecodedOutcome {
                        format: DataFormat::ProtobufRaw,
                        text,
                        chain_mime: None,
                    });
                }
                None
            } else {
                decode_text(data, max_truncate_length).map(|(format, text)| DecodedOutcome {
                    format,
                    text,
                    chain_mime: None,
                })
            }
        }
    }
}

/// Classifies valid UTF-8 collection elements without pretty-printing JSON or
/// re-sniffing binary formats. Returns `Some((format, None))` when the raw
/// text itself should be shown, `Some((format, Some(decoded)))` when an explicit
/// text encoding produced a decoded preview, or `None` to fall back to the full
/// wrapper/truncation pipeline.
pub(super) fn classify_utf8_element(
    text: &str,
    sniffed: DataFormat,
    max_truncate_length: usize,
) -> Option<(DataFormat, Option<SharedString>)> {
    if sniffed == DataFormat::Timestamp {
        return Some((DataFormat::Text, None));
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some((DataFormat::Text, None));
    }
    let starts_json = trimmed.starts_with('{') || trimmed.starts_with('[');
    if starts_json {
        let wrapped_json = (trimmed.starts_with('{') && trimmed.ends_with('}'))
            || (trimmed.starts_with('[') && trimmed.ends_with(']'));
        if !wrapped_json {
            return Some((DataFormat::Text, None));
        }
        if text.len() <= max_truncate_length {
            let fmt = if serde_json::from_str::<IgnoredAny>(text).is_ok() {
                DataFormat::Json
            } else {
                DataFormat::Text
            };
            return Some((fmt, None));
        }
        return None;
    }
    if let Some(value) = jwt::decode(trimmed) {
        return pretty_value(value, max_truncate_length).map(|t| (DataFormat::Jwt, Some(t)));
    }
    if let Some(value) = php::decode(trimmed.as_bytes()) {
        return pretty_value(value, max_truncate_length).map(|t| (DataFormat::PhpSerialized, Some(t)));
    }
    if let Some(value) = url::decode(trimmed) {
        let decoded = match value {
            Value::String(s) => Some(SharedString::from(s)),
            other => pretty_value(other, max_truncate_length),
        };
        return decoded.map(|t| (DataFormat::UrlEncoded, Some(t)));
    }
    if base64_text::decode(trimmed).is_some() {
        return None;
    }
    if xml::decode(trimmed).is_some() {
        return Some((DataFormat::Xml, None));
    }
    if yaml::decode(trimmed).is_some() {
        return Some((DataFormat::Yaml, None));
    }
    Some((DataFormat::Text, None))
}

pub fn detect_and_decode(data: &[u8], max_truncate_length: usize) -> (DataFormat, SharedString) {
    let (initial_format, _) = detect_format(data);
    let layers = peel_wrappers(data);
    if let Some(outcome) = decode_native_with_peeling(data, &layers, initial_format, max_truncate_length, false, true) {
        (outcome.format, outcome.text)
    } else {
        (initial_format, SharedString::new(String::from_utf8_lossy(data)))
    }
}

/// Full auto-decoding for inspecting a single collection element in the detail
/// panel, preserving wrapper chains, images, timestamps, and full JSON without
/// the 4 KB cell cap.
pub(super) fn detect_and_decode_detail(data: &[u8], max_truncate_length: usize) -> MappedPayload {
    let (initial_format, mime) = detect_format(data);
    let layers = peel_wrappers(data);
    if let Some(outcome) = decode_native_with_peeling(data, &layers, initial_format, max_truncate_length, true, true) {
        return MappedPayload {
            format: outcome.format,
            mime: outcome.chain_mime.or(mime),
            text: Some(outcome.text),
            vector_stats: None,
            decoded_bytes: None,
        };
    }
    MappedPayload {
        format: initial_format,
        mime,
        text: None,
        vector_stats: None,
        decoded_bytes: None,
    }
}

impl RedisBytesValue {
    pub fn detect_and_update(&mut self, server_id: &str, key: &str, max_truncate_length: usize) {
        self.view_as = DecodeFormat::Auto;
        self.view_as_error = None;
        self.vector_stats = None;
        self.decoded_bytes = None;

        let data = self.bytes.as_ref();
        if data.is_empty() {
            return;
        }

        let (initial_format, mime) = detect_format(data);
        self.mime = mime;

        let layers = peel_wrappers(data);
        // A proto / script viewer explicitly configured for this key wins over
        // native format handling. Protobuf rules run first on raw bytes (or on
        // peeled inner bytes when wrapped in compression/Base64), then script
        // viewers on raw bytes, then native decoding.
        let has_proto_binding = ProtoManager::match_key_to_name(server_id, key).is_some();
        let (viewer, viewer_failure) = configured_viewer(server_id, key, data, initial_format, &layers);
        self.viewer_failure = viewer_failure;
        let result = if let Some(outcome) = viewer {
            if let Some(chain_mime) = outcome.chain_mime {
                self.mime = Some(chain_mime);
            }
            Some((outcome.format, outcome.text))
        } else {
            decode_native_with_peeling(
                data,
                &layers,
                initial_format,
                max_truncate_length,
                true,
                !has_proto_binding,
            )
            .map(|outcome| {
                if let Some(chain_mime) = outcome.chain_mime {
                    self.mime = Some(chain_mime);
                }
                (outcome.format, outcome.text)
            })
        };

        if let Some((new_format, text)) = result {
            self.format = new_format;
            self.text = Some(text);
            self.script_editable = new_format == DataFormat::Script && script_viewer_has_encoder(server_id, key);
        } else {
            self.format = initial_format;
            self.script_editable = false;
        }
    }

    /// Re-decodes [`Self::bytes`] using an explicit `"View as"` format (`Auto`
    /// runs the full auto-detection pipeline; any other format forces a strict
    /// read-only decode and records `view_as_error` on failure).
    pub fn apply_view_as(&mut self, server_id: &str, key: &str, format: DecodeFormat, max_truncate_length: usize) {
        self.view_as = format;
        if format == DecodeFormat::Auto {
            self.text = None;
            self.detect_and_update(server_id, key, max_truncate_length);
            return;
        }
        if self.view_mode == ViewMode::Hex {
            self.view_mode = ViewMode::Auto;
        }
        self.viewer_failure = None;
        self.script_editable = false;
        self.vector_stats = None;
        self.decoded_bytes = None;
        self.view_as_error = None;

        if self.bytes.is_empty() {
            self.format = DataFormat::Bytes;
            self.mime = None;
            self.text = None;
            self.view_as_error = Some("empty input".into());
            return;
        }

        match decode_as_capped(format, self.bytes.as_ref(), MAX_INFLATED_PREVIEW) {
            Ok(payload) => self.apply_manual_payload(payload, max_truncate_length),
            Err(err) => {
                self.format = DataFormat::Bytes;
                self.mime = None;
                self.text = None;
                self.view_as_error = Some(err.reason.into());
            }
        }
    }

    fn apply_manual_payload(&mut self, payload: DecodedPayload, max_truncate_length: usize) {
        let mapped = map_decoded_payload(payload, max_truncate_length);
        self.format = mapped.format;
        self.mime = mapped.mime;
        self.text = mapped.text;
        self.vector_stats = mapped.vector_stats;
        self.decoded_bytes = mapped.decoded_bytes;
    }
}

pub(super) struct MappedPayload {
    pub(super) format: DataFormat,
    pub(super) mime: Option<SharedString>,
    pub(super) text: Option<SharedString>,
    pub(super) vector_stats: Option<zedis_core::codec::VectorStats>,
    pub(super) decoded_bytes: Option<Bytes>,
}

pub(super) fn map_decoded_payload(payload: DecodedPayload, max_truncate_length: usize) -> MappedPayload {
    let wrapped = !payload.wrapper_chain.is_empty();
    let is_base64_wrapped = payload.wrapper_chain.first().is_some_and(|w| *w == "base64");
    let leaf_format = data_format_from_tag(payload.leaf_tag);

    let (text, decoded_bytes, format) = match payload.kind {
        DecodedKind::Json(val) => {
            let text = pretty_value(val, max_truncate_length);
            let fmt = if is_base64_wrapped {
                DataFormat::Base64
            } else if wrapped {
                DataFormat::Preview
            } else {
                leaf_format
            };
            (text, None, fmt)
        }
        DecodedKind::Xml(s) => (
            Some(SharedString::from(s)),
            None,
            if is_base64_wrapped {
                DataFormat::Base64
            } else if wrapped {
                DataFormat::Preview
            } else {
                DataFormat::Xml
            },
        ),
        DecodedKind::Yaml(s) => (
            Some(SharedString::from(s)),
            None,
            if is_base64_wrapped {
                DataFormat::Base64
            } else if wrapped {
                DataFormat::Preview
            } else {
                DataFormat::Yaml
            },
        ),
        DecodedKind::Text(s) => (
            Some(SharedString::from(s)),
            None,
            if is_base64_wrapped {
                DataFormat::Base64
            } else if wrapped {
                DataFormat::Preview
            } else {
                DataFormat::Text
            },
        ),
        DecodedKind::Image { bytes, .. } => (None, wrapped.then(|| Bytes::from(bytes)), leaf_format),
        DecodedKind::Binary { bytes } => (None, Some(Bytes::from(bytes)), leaf_format),
        DecodedKind::Vector(vec) => {
            return MappedPayload {
                format: leaf_format,
                mime: None,
                text: Some(SharedString::from(vec.text)),
                vector_stats: Some(vec.stats),
                decoded_bytes: None,
            };
        }
        DecodedKind::Timestamp(info) => {
            let text = format_timestamp_info(&info).unwrap_or_else(|| SharedString::from(info.utc_iso));
            let fmt = if is_base64_wrapped {
                DataFormat::Base64
            } else if wrapped {
                DataFormat::Preview
            } else {
                DataFormat::Timestamp
            };
            (Some(text), None, fmt)
        }
    };

    let mime = if wrapped || payload.format_label != format.as_str() {
        Some(SharedString::from(payload.format_label))
    } else {
        None
    };

    MappedPayload {
        format,
        mime,
        text,
        vector_stats: None,
        decoded_bytes,
    }
}

pub(super) fn data_format_from_tag(tag: &str) -> DataFormat {
    match tag {
        "json" => DataFormat::Json,
        "xml" => DataFormat::Xml,
        "yaml" => DataFormat::Yaml,
        "messagepack" => DataFormat::MessagePack,
        "cbor" => DataFormat::Cbor,
        "bson" => DataFormat::Bson,
        "java" => DataFormat::JavaSerialized,
        "pickle" => DataFormat::Pickle,
        "php" => DataFormat::PhpSerialized,
        "protobuf-raw" => DataFormat::ProtobufRaw,
        "jwt" => DataFormat::Jwt,
        "url" => DataFormat::UrlEncoded,
        "base64" => DataFormat::Base64,
        "gzip" => DataFormat::Gzip,
        "zlib" => DataFormat::Zlib,
        "deflate" => DataFormat::Deflate,
        "brotli" => DataFormat::Brotli,
        "zstd" => DataFormat::Zstd,
        "snappy" => DataFormat::Snappy,
        "lz4" => DataFormat::Lz4,
        "svg" => DataFormat::Svg,
        "png" => DataFormat::Png,
        "jpeg" => DataFormat::Jpeg,
        "webp" => DataFormat::Webp,
        "gif" => DataFormat::Gif,
        "float32-le" => DataFormat::VectorF32,
        "float64-le" => DataFormat::VectorF64,
        "float16-le" => DataFormat::VectorF16,
        "bfloat16-le" => DataFormat::VectorBf16,
        "timestamp" => DataFormat::Timestamp,
        "text" => DataFormat::Text,
        _ => DataFormat::Bytes,
    }
}

/// Formats a parsed Unix timestamp using the configured local/UTC display zone.
pub(super) fn format_timestamp_info(info: &TimestampInfo) -> Option<SharedString> {
    let ts = Timestamp::new(info.seconds, info.subsec_nanos as i32).ok()?;
    let primary = configured_time_zone();
    let (other_label, other) = format_datetime_other_zone(ts);
    Some(SharedString::from(format!(
        "{} ({})\n{}: {}\n{other_label}: {other}",
        info.raw,
        info.unit.label(),
        primary.label(),
        format_datetime_in(ts, primary),
    )))
}

/// Render a Unix-timestamp digit string (10 = seconds, 13 = milliseconds,
/// matching [`is_unix_timestamp`]'s detection) as a read-only preview
/// echoing the raw value plus the local and UTC dates.
fn format_unix_timestamp(bytes: &[u8]) -> Option<SharedString> {
    let raw = std::str::from_utf8(bytes).ok()?;
    let value: i64 = raw.parse().ok()?;
    let (ts, unit) = if bytes.len() == 13 {
        (Timestamp::from_millisecond(value).ok()?, "milliseconds")
    } else {
        (Timestamp::from_second(value).ok()?, "seconds")
    };
    // The configured zone + layout first, the other zone under it, so a
    // UTC-minded user and a local-minded one both get their answer on the
    // first line.
    let primary = configured_time_zone();
    let (other_label, other) = format_datetime_other_zone(ts);
    let text = format!(
        "{raw} ({unit})\n{}: {}\n{other_label}: {other}",
        primary.label(),
        format_datetime_in(ts, primary),
    );
    Some(SharedString::from(text))
}

/// Up to `len` bytes of a string starting at `offset`, as its preview shows
/// them, plus `(total_len, actual_offset)`. Text when the bytes are text —
/// trimmed past any leading UTF-8 continuation bytes (when `offset > 0` landed
/// inside a multi-byte character) and cut back from any trailing partial
/// character — and hex otherwise.
pub(crate) async fn get_redis_bytes_range(
    at: &ServerDb,
    key: &str,
    offset: u64,
    len: usize,
) -> Result<(RedisBytesValue, u64, u64)> {
    let (chunk, total) = string_range(at, key, offset, len).await?;
    let (val, actual_offset) = preview_bytes_value_at(chunk, offset);
    Ok((val, total, actual_offset))
}

fn preview_bytes_value_at(chunk: Vec<u8>, offset: u64) -> (RedisBytesValue, u64) {
    // When `offset > 0` splits a multi-byte UTF-8 scalar, up to 3 leading
    // continuation bytes (`10xxxxxx`) appear at the head. Only skip them if
    // what remains is valid UTF-8 (apart from a split trailing scalar), so a
    // genuinely binary payload keeps its exact starting byte and hex address.
    let lead_trim = if offset > 0 {
        chunk
            .iter()
            .take(3)
            .take_while(|&&b| (b & 0b1100_0000) == 0b1000_0000)
            .count()
    } else {
        0
    };
    let candidate = &chunk[lead_trim..];
    match std::str::from_utf8(candidate) {
        Ok(_) => (
            RedisBytesValue {
                format: DataFormat::Text,
                bytes: Bytes::copy_from_slice(candidate),
                view_mode: ViewMode::Plain,
                ..Default::default()
            },
            offset + lead_trim as u64,
        ),
        Err(error) if error.error_len().is_none() => (
            RedisBytesValue {
                format: DataFormat::Text,
                bytes: Bytes::copy_from_slice(&candidate[..error.valid_up_to()]),
                view_mode: ViewMode::Plain,
                ..Default::default()
            },
            offset + lead_trim as u64,
        ),
        Err(_) => (
            RedisBytesValue {
                format: DataFormat::Bytes,
                bytes: Bytes::from(chunk),
                view_mode: ViewMode::Hex,
                ..Default::default()
            },
            offset,
        ),
    }
}

pub(crate) async fn get_redis_bytes_value(at: &ServerDb, key: &str) -> Result<RedisBytesValue> {
    let value_bytes = string_get(at, key).await?;
    Ok(RedisBytesValue {
        format: DataFormat::Text,
        bytes: Bytes::from(value_bytes),
        ..Default::default()
    })
}

/// What a configured viewer made of a value: its output, or why there is
/// none.
type ViewerOutcome = (Option<DecodedOutcome>, Option<ViewerFailure>);

fn run_proto_viewer(
    server_id: &str,
    key: &str,
    data: &[u8],
    initial_format: DataFormat,
    layers: &[PeeledLayer],
) -> ViewerOutcome {
    let Some(id) = ProtoManager::match_key_to_name(server_id, key) else {
        return (None, None);
    };
    let raw_is_compression = matches!(
        initial_format,
        DataFormat::Gzip | DataFormat::Zlib | DataFormat::Zstd | DataFormat::Snappy | DataFormat::Lz4
    );
    let mut first_error = None;
    if !raw_is_compression {
        match ProtoManager::decode_data(&id, data) {
            Ok(decoded) => {
                return (
                    Some(DecodedOutcome {
                        format: DataFormat::Protobuf,
                        text: SharedString::from(decoded),
                        chain_mime: None,
                    }),
                    None,
                );
            }
            Err(e) => {
                first_error = Some(e);
            }
        }
    }
    for layer in layers {
        match ProtoManager::decode_data(&id, &layer.bytes) {
            Ok(decoded) => {
                let format = if layer.wrappers[0] == WrapperKind::Base64 {
                    DataFormat::Base64
                } else {
                    DataFormat::Preview
                };
                return (
                    Some(DecodedOutcome {
                        format,
                        text: SharedString::from(decoded),
                        chain_mime: Some(format_wrapper_chain(&layer.wrappers, "protobuf")),
                    }),
                    None,
                );
            }
            Err(e) => {
                if first_error.is_none() {
                    first_error = Some(e);
                }
            }
        }
    }
    if let Some(e) = first_error {
        warn!(id, key, error = %e, "proto binding could not decode the value, falling back");
        let rule = ProtoManager::get_proto(&id).map_or(id, |config| config.name);
        return (None, Some(viewer_failure(ViewerKind::Proto, rule, &e.to_string())));
    }
    (None, None)
}

#[cfg(not(target_family = "wasm"))]
pub(super) fn run_script_viewer_for_element(
    server_id: &str,
    key: &str,
    data: &[u8],
) -> (Option<SharedString>, Option<ViewerFailure>) {
    let (outcome, failure) = run_script_viewer(server_id, key, data);
    (outcome.map(|item| item.text), failure)
}

#[cfg(target_family = "wasm")]
pub(super) fn run_script_viewer_for_element(
    _server_id: &str,
    _key: &str,
    _data: &[u8],
) -> (Option<SharedString>, Option<ViewerFailure>) {
    (None, None)
}

#[cfg(not(target_family = "wasm"))]
fn run_script_viewer(server_id: &str, key: &str, data: &[u8]) -> ViewerOutcome {
    let Some(id) = ScriptManager::match_key_to_id(server_id, key) else {
        return (None, None);
    };
    match ScriptManager::execute(&id, key, data) {
        Ok(output) => (
            Some(DecodedOutcome {
                format: DataFormat::Script,
                text: SharedString::from(output),
                chain_mime: None,
            }),
            None,
        ),
        Err(e) => {
            warn!(id, key, error = %e, "script viewer failed, falling back to native formatting");
            let rule = ScriptManager::get(&id).map_or(id, |config| config.name);
            (None, Some(viewer_failure(ViewerKind::Script, rule, &e.to_string())))
        }
    }
}

#[cfg(target_family = "wasm")]
fn run_script_viewer(_server_id: &str, _key: &str, _data: &[u8]) -> ViewerOutcome {
    (None, None)
}

/// The proto / script viewer the user configured for this key, if any: a
/// protobuf descriptor decodes raw bytes (or peeled inner bytes when wrapped in
/// compression/Base64), or a desktop script viewer runs over raw bytes.
fn configured_viewer(
    server_id: &str,
    key: &str,
    data: &[u8],
    initial_format: DataFormat,
    layers: &[PeeledLayer],
) -> ViewerOutcome {
    let (proto_outcome, proto_failure) = run_proto_viewer(server_id, key, data, initial_format, layers);
    if proto_outcome.is_some() {
        return (proto_outcome, None);
    }
    let (script_outcome, script_failure) = run_script_viewer(server_id, key, data);
    (script_outcome, proto_failure.or(script_failure))
}

/// Returns `true` when the script viewer matching `(server_id, key)` has a
/// non-empty `encode_command` configured.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn script_viewer_has_encoder(server_id: &str, key: &str) -> bool {
    ScriptManager::has_encoder_for_key(server_id, key)
}

#[cfg(target_family = "wasm")]
pub(crate) fn script_viewer_has_encoder(_server_id: &str, _key: &str) -> bool {
    false
}

/// Runs the `encode_command` of the script viewer matching `(server_id, key)`
/// against `edited_text`, returning the encoded raw bytes plus the freshly
/// decoded display text (if re-decoding succeeds).
#[cfg(not(target_family = "wasm"))]
pub(crate) fn encode_with_script_viewer(
    server_id: &str,
    key: &str,
    edited_text: &str,
) -> Result<(Vec<u8>, Option<SharedString>)> {
    let encoded = ScriptManager::encode_for_key(server_id, key, edited_text)?;
    let redecoded = run_script_viewer(server_id, key, &encoded)
        .0
        .and_then(|outcome| (outcome.format == DataFormat::Script).then_some(outcome.text));
    Ok((encoded, redecoded))
}

#[cfg(target_family = "wasm")]
pub(crate) fn encode_with_script_viewer(
    _server_id: &str,
    _key: &str,
    _edited_text: &str,
) -> Result<(Vec<u8>, Option<SharedString>)> {
    Err(Error::Invalid {
        message: "script viewers are not supported in the browser".to_string(),
    })
}

/// A viewer's failure as the notice words it: the storage layer's
/// "Invalid: " is its own classification, not something the viewer said.
fn viewer_failure(kind: ViewerKind, rule: String, error: &str) -> ViewerFailure {
    ViewerFailure {
        kind,
        rule: rule.into(),
        error: error.strip_prefix("Invalid: ").unwrap_or(error).to_string().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The notice names the rule and repeats what the script said, without
    /// the storage layer's own "Invalid: " in front of it.
    #[test]
    fn a_failed_viewer_is_reported_in_the_scripts_own_words() {
        let failure = viewer_failure(
            ViewerKind::Script,
            "fn-hexdump".to_string(),
            "Invalid: script exited with error: sh: xxd: command not found",
        );
        assert_eq!(failure.kind, ViewerKind::Script);
        assert_eq!(failure.rule.as_ref(), "fn-hexdump");
        assert_eq!(
            failure.error.as_ref(),
            "script exited with error: sh: xxd: command not found"
        );
        // Anything else is passed on as it came.
        assert_eq!(
            viewer_failure(ViewerKind::Proto, "r".to_string(), "IO error: denied")
                .error
                .as_ref(),
            "IO error: denied"
        );
    }
    use flate2::{Compression, write::GzEncoder};
    use lz4_flex::block::compress_prepend_size;
    use std::io::Write;

    /// A value that inflates past the cap previews its head instead of
    /// inflating whole.
    #[test]
    fn an_inflated_preview_stops_at_the_cap() {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder
            .write_all(&vec![b'a'; MAX_INFLATED_PREVIEW + 1024])
            .expect("compress");
        let gzip = encoder.finish().expect("finish");
        let inflated = inflate_capped(GzDecoder::new(gzip.as_slice())).expect("inflate");
        assert_eq!(inflated.len(), MAX_INFLATED_PREVIEW);
        // And a cut through a character ends before it.
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        let mut text = vec![b'a'; MAX_INFLATED_PREVIEW - 1];
        text.extend_from_slice("é".repeat(8).as_bytes());
        encoder.write_all(&text).expect("compress");
        let gzip = encoder.finish().expect("finish");
        let inflated = inflate_capped(GzDecoder::new(gzip.as_slice())).expect("inflate");
        assert_eq!(inflated.len(), MAX_INFLATED_PREVIEW - 1);
    }

    /// A preview of text stays text, cut back to its last whole character; a
    /// preview of anything else is hex, whole.
    #[test]
    fn a_preview_is_text_up_to_the_split_character_else_hex() {
        let mut head = b"abc".to_vec();
        head.extend_from_slice(&"é".as_bytes()[..1]);
        let (value, offset) = preview_bytes_value_at(head, 0);
        assert_eq!(offset, 0);
        assert!(matches!(value.format, DataFormat::Text));
        assert!(matches!(value.view_mode, ViewMode::Plain));
        assert_eq!(value.bytes.as_ref(), b"abc");

        // Mid-scalar start at non-zero offset skips leading continuation bytes.
        let mut mid = Vec::new();
        mid.extend_from_slice(&"é".as_bytes()[1..]);
        mid.extend_from_slice(b"hello");
        let (mid_val, actual_offset) = preview_bytes_value_at(mid, 256_000);
        assert_eq!(actual_offset, 256_001);
        assert_eq!(mid_val.bytes.as_ref(), b"hello");

        let binary = vec![0xff, 0x00, b'a', 0xfe];
        let (value, bin_offset) = preview_bytes_value_at(binary.clone(), 0);
        assert_eq!(bin_offset, 0);
        assert!(matches!(value.format, DataFormat::Bytes));
        assert!(matches!(value.view_mode, ViewMode::Hex));
        assert_eq!(value.bytes.as_ref(), binary.as_slice());
    }

    /// Four bytes that only look like an LZ4 size prefix are not taken at
    /// their word: the decoder would allocate what they say first.
    #[test]
    fn an_lz4_size_beyond_what_the_block_could_hold_is_not_lz4() {
        assert!(inflate_lz4_prepended(&[0xff, 0xff, 0xff, 0x7f, 1, 2, 3]).is_none());
        assert!(inflate_lz4_prepended(&[0, 0, 0, 0, 1]).is_none());
        assert!(inflate_lz4_prepended(&[1, 2]).is_none());
        let block = compress_prepend_size(b"hello hello hello hello");
        assert_eq!(
            inflate_lz4_prepended(&block).as_deref(),
            Some(&b"hello hello hello hello"[..])
        );
    }

    /// The LZ4 sniff in `detect_and_decode`'s fallback arm: a value that does
    /// not read as text but decompresses into some is shown as a decoded
    /// preview. The four-byte size prefix carries NUL bytes for a payload this
    /// size, which is what keeps the block off the plain-text path.
    ///
    /// This is the only coverage the LZ4 branch has, and the decoder behind it
    /// is chosen by a feature flag (`safe-decode`), so the round trip is worth
    /// pinning.
    #[test]
    fn lz4_block_decodes_into_a_preview() {
        let plain = "zedis ".repeat(64);
        let compressed = compress_prepend_size(plain.as_bytes());

        let (format, text) = detect_and_decode(&compressed, 4096);

        assert_eq!(format, DataFormat::Preview);
        assert_eq!(text.as_ref(), plain);
    }

    /// The text encodings sit between JSON and plain text, and only fire
    /// on a value that really is one: a Base64 token that hides noise, a
    /// digest, a sentence all stay text.
    #[test]
    fn text_encodings_are_decoded_only_when_they_hold_something_readable() {
        let (format, text) = detect_and_decode(b"eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MiJ9.c2ln", 1000);
        assert_eq!(format, DataFormat::Jwt);
        assert!(text.contains("\"sub\": \"42\""), "{text}");

        let (format, text) = detect_and_decode(br#"a:1:{s:4:"name";s:5:"zedis";}"#, 1000);
        assert_eq!(format, DataFormat::PhpSerialized);
        assert!(text.contains("\"name\": \"zedis\""), "{text}");

        let (format, text) = detect_and_decode(b"name=Zh%C3%A9+Li&page=2", 1000);
        assert_eq!(format, DataFormat::UrlEncoded);
        assert!(text.contains("\"name\": \"Zhé Li\""), "{text}");

        // Base64 of JSON: decoded and pretty-printed.
        let (format, text) = detect_and_decode(b"eyJpZCI6IDcsICJvayI6IHRydWV9", 1000);
        assert_eq!(format, DataFormat::Base64);
        assert!(text.contains("\"id\": 7"), "{text}");

        // Base64-shaped, but a hex digest / a session token: left as text.
        for token in [
            &b"5d41402abc4b2a76b9719d911017c592"[..],
            b"kQ2hvbmcgc2VjcmV0IGtleQ3fa8m1",
            b"just a sentence with spaces",
        ] {
            let (format, text) = detect_and_decode(token, 1000);
            assert_eq!(format, DataFormat::Text, "{}", String::from_utf8_lossy(token));
            assert_eq!(text.as_bytes(), token);
        }

        // JSON keeps winning over anything that starts like it.
        let (format, _) = detect_and_decode(br#"{"a":1}"#, 1000);
        assert_eq!(format, DataFormat::Json);
    }

    #[test]
    fn signed_binary_serializations_are_detected_and_rendered() {
        // A pickle: {"n": 1}
        let pickle: &[u8] = &[0x80, 0x04, b'}', 0x8c, 0x01, b'n', b'K', 0x01, b's', b'.'];
        let (format, text) = detect_and_decode(pickle, 1000);
        assert_eq!(format, DataFormat::Pickle);
        assert!(text.contains("\"n\": 1"), "{text}");

        // A BSON document: {"n": 1}
        let bson: &[u8] = &[0x0c, 0, 0, 0, 0x10, b'n', 0, 1, 0, 0, 0, 0];
        let (format, text) = detect_and_decode(bson, 1000);
        assert_eq!(format, DataFormat::Bson);
        assert!(text.contains("\"n\": 1"), "{text}");

        // A Java stream holding one string.
        let java: &[u8] = &[0xac, 0xed, 0x00, 0x05, 0x74, 0x00, 0x02, b'o', b'k'];
        let (format, text) = detect_and_decode(java, 1000);
        assert_eq!(format, DataFormat::JavaSerialized);
        assert_eq!(text.as_ref(), "\"ok\"");

        // Base64 wrapping a pickle: decoded through the inner format.
        let wrapped = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, pickle);
        let (format, text) = detect_and_decode(wrapped.as_bytes(), 1000);
        assert_eq!(format, DataFormat::Base64);
        assert!(text.contains("\"n\": 1"), "{text}");

        // XML: pretty-printed and kept editable.
        let (format, text) = detect_and_decode(br#"<user id="1"><name>Alice</name></user>"#, 1000);
        assert_eq!(format, DataFormat::Xml);
        assert!(
            text.contains("<user id=\"1\">\n  <name>Alice</name>\n</user>"),
            "{text}"
        );

        // YAML: multi-line mapping detected as YAML.
        let (format, text) = detect_and_decode(b"server:\n  host: 127.0.0.1\n  port: 6379\n", 1000);
        assert_eq!(format, DataFormat::Yaml);
        assert!(text.contains("host: 127.0.0.1"), "{text}");
    }

    #[test]
    fn script_value_is_editable_only_when_viewer_has_encoder() {
        let decode_only = RedisBytesValue {
            format: DataFormat::Script,
            script_editable: false,
            ..Default::default()
        };
        assert!(!decode_only.is_text_editable());

        let bidirectional = RedisBytesValue {
            format: DataFormat::Script,
            script_editable: true,
            ..Default::default()
        };
        assert!(bidirectional.is_text_editable());
    }

    #[test]
    fn preview_chunk_trims_split_utf8_at_both_boundaries_and_keeps_binary_intact() {
        let full = "你好世界hello".as_bytes(); // each CJK char is 3 bytes
        // Slice starting 1 byte into '你' and ending 2 bytes into '界' (bytes 1..11).
        let (text_chunk, actual_offset) = super::preview_bytes_value_at(full[1..11].to_vec(), 1);
        assert_eq!(text_chunk.format, DataFormat::Text);
        assert_eq!(actual_offset, 3);
        assert_eq!(text_chunk.bytes.as_ref(), "好世".as_bytes());

        // Arbitrary binary bytes starting with 0x80 keep exact offset and Hex mode.
        let (bin_chunk, bin_offset) = super::preview_bytes_value_at(vec![0x80, 0xff, 0x00, 0xfe], 256);
        assert_eq!(bin_chunk.format, DataFormat::Bytes);
        assert_eq!(bin_offset, 256);
        assert_eq!(bin_chunk.bytes.as_ref(), &[0x80, 0xff, 0x00, 0xfe]);
    }

    #[test]
    fn nested_compressed_and_cbor_payloads_decode_readonly() {
        let cbor_map: &[u8] = &[0xa2, 0x62, b'i', b'd', 0x07, 0x62, b'o', b'k', 0xf5];
        let mut val = RedisBytesValue {
            bytes: Bytes::copy_from_slice(cbor_map),
            ..Default::default()
        };
        val.detect_and_update("srv", "item:1", 1000);
        assert_eq!(val.format, DataFormat::Cbor);
        assert!(!val.is_text_editable());
        assert!(val.text.as_deref().unwrap_or("").contains("\"id\": 7"));
        assert_eq!(val.mime.as_deref(), Some("application/cbor"));

        // GZIP wrapping MessagePack
        let packed = rmp_serde::to_vec(&serde_json::json!({"user": "alice", "n": 42})).expect("msgpack");
        let mut gz_mp = GzEncoder::new(Vec::new(), Compression::fast());
        gz_mp.write_all(&packed).expect("gzip msgpack");
        let gz_mp = gz_mp.finish().expect("finish gzip msgpack");
        let mut val = RedisBytesValue {
            bytes: Bytes::from(gz_mp),
            ..Default::default()
        };
        val.detect_and_update("srv", "item:2", 1000);
        assert_eq!(val.format, DataFormat::Preview);
        assert!(!val.is_text_editable());
        assert_eq!(val.mime.as_deref(), Some("gzip → messagepack"));
        assert!(val.text.as_deref().unwrap_or("").contains("\"user\": \"alice\""));

        // ZSTD (RFC 8878 raw block frame) wrapping CBOR
        let mut zstd_frame = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x00];
        let hdr = 1_u32 | ((cbor_map.len() as u32) << 3);
        zstd_frame.extend_from_slice(&[
            (hdr & 0xff) as u8,
            ((hdr >> 8) & 0xff) as u8,
            ((hdr >> 16) & 0xff) as u8,
        ]);
        zstd_frame.extend_from_slice(cbor_map);
        let mut val = RedisBytesValue {
            bytes: Bytes::from(zstd_frame),
            ..Default::default()
        };
        val.detect_and_update("srv", "item:3", 1000);
        assert_eq!(val.format, DataFormat::Preview);
        assert!(!val.is_text_editable());
        assert_eq!(val.mime.as_deref(), Some("zstd → cbor"));
        assert!(val.text.as_deref().unwrap_or("").contains("\"ok\": true"));

        // Snappy framed wrapping BSON
        let bson_doc: &[u8] = &[0x0c, 0, 0, 0, 0x10, b'n', 0, 1, 0, 0, 0, 0];
        let mut snappy_buf = Vec::new();
        {
            let mut enc = snap::write::FrameEncoder::new(&mut snappy_buf);
            enc.write_all(bson_doc).expect("snappy bson");
        }
        let mut val = RedisBytesValue {
            bytes: Bytes::from(snappy_buf),
            ..Default::default()
        };
        val.detect_and_update("srv", "item:4", 1000);
        assert_eq!(val.format, DataFormat::Preview);
        assert!(!val.is_text_editable());
        assert_eq!(val.mime.as_deref(), Some("snappy → bson"));
        assert!(val.text.as_deref().unwrap_or("").contains("\"n\": 1"));

        // Base64 wrapping GZIP wrapping JSON (2-layer peel)
        let mut gz_json = GzEncoder::new(Vec::new(), Compression::fast());
        gz_json.write_all(br#"{"nested":true}"#).expect("gzip json");
        let gz_json = gz_json.finish().expect("finish gzip json");
        let b64_gz_json = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &gz_json);
        let mut val = RedisBytesValue {
            bytes: Bytes::from(b64_gz_json),
            ..Default::default()
        };
        val.detect_and_update("srv", "item:5", 1000);
        assert_eq!(val.format, DataFormat::Base64);
        assert!(!val.is_text_editable());
        assert_eq!(val.mime.as_deref(), Some("base64 → gzip → json"));
        assert!(val.text.as_deref().unwrap_or("").contains("\"nested\": true"));

        // LZ4 wrapping JSON
        let lz4_json = compress_prepend_size(br#"{"lz4":123}"#);
        let mut val = RedisBytesValue {
            bytes: Bytes::from(lz4_json),
            ..Default::default()
        };
        val.detect_and_update("srv", "item:6", 1000);
        assert_eq!(val.format, DataFormat::Preview);
        assert!(!val.is_text_editable());
        assert_eq!(val.mime.as_deref(), Some("lz4 → json"));
        assert!(val.text.as_deref().unwrap_or("").contains("\"lz4\": 123"));
    }

    #[test]
    fn gzip_wrapped_protobuf_decodes_cleanly() {
        use super::super::value::init_test_db;
        use crate::db::{MatchMode, ProtoConfig};

        init_test_db();
        let config = ProtoConfig {
            server_id: "srv-gz-pb".to_string(),
            name: "ping-proto".to_string(),
            match_pattern: "pb:gz:".to_string(),
            mode: MatchMode::Prefix,
            includes: None,
            content: Some("syntax = \"proto3\"; message Ping { string msg = 1; }".to_string()),
            target_message: Some("Ping".to_string()),
        };
        ProtoManager::upsert_proto("test-gz-pb", config).expect("upsert proto");

        // Proto3 wire bytes for Ping { msg: "ok" } wrapped in gzip.
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(&[0x0a, 0x02, b'o', b'k']).expect("gzip proto");
        let gz = gz.finish().expect("finish gzip proto");

        let mut val = RedisBytesValue {
            bytes: Bytes::from(gz),
            ..Default::default()
        };
        val.detect_and_update("srv-gz-pb", "pb:gz:1", 1000);
        assert_eq!(val.format, DataFormat::Preview);
        assert!(!val.is_text_editable());
        assert!(val.viewer_failure.is_none());
        assert_eq!(val.mime.as_deref(), Some("gzip → protobuf"));
        assert!(val.text.as_deref().unwrap_or("").contains("\"msg\": \"ok\""));
    }

    #[test]
    fn zlib_lz4_frame_xerial_snappy_and_raw_protobuf_auto_decode() {
        use flate2::write::ZlibEncoder;
        use lz4_flex::frame::FrameEncoder as Lz4FrameEncoder;
        use snap::raw::Encoder as SnapRawEncoder;
        use zedis_core::codec::compression::XERIAL_SNAPPY_MAGIC;

        // 1) zlib -> JSON
        let mut zl = ZlibEncoder::new(Vec::new(), Compression::fast());
        zl.write_all(br#"{"zlib":1}"#).expect("write zlib");
        let mut val = RedisBytesValue {
            bytes: Bytes::from(zl.finish().expect("finish zlib")),
            ..Default::default()
        };
        val.detect_and_update("srv", "item:zl", 1000);
        assert_eq!(val.format, DataFormat::Preview);
        assert_eq!(val.mime.as_deref(), Some("zlib → json"));

        // Invalid inflate after matching CMF/FLG checksum (`0x78 0x9C`) falls through silently.
        let mut fake_zl = RedisBytesValue {
            bytes: Bytes::from_static(b"\x78\x9cnot really zlib stream"),
            ..Default::default()
        };
        fake_zl.detect_and_update("srv", "item:fakezl", 1000);
        assert_eq!(fake_zl.format, DataFormat::Bytes);
        assert!(fake_zl.viewer_failure.is_none());

        // 2) LZ4 frame -> JSON
        let mut lz4_f = Vec::new();
        {
            let mut enc = Lz4FrameEncoder::new(&mut lz4_f);
            enc.write_all(br#"{"lz4f":2}"#).expect("write lz4 frame");
            enc.finish().expect("finish lz4 frame");
        }
        let mut val = RedisBytesValue {
            bytes: Bytes::from(lz4_f),
            ..Default::default()
        };
        val.detect_and_update("srv", "item:lz4f", 1000);
        assert_eq!(val.format, DataFormat::Preview);
        assert_eq!(val.mime.as_deref(), Some("lz4 → json"));

        // 3) xerial snappy-java -> JSON
        let chunk = SnapRawEncoder::new()
            .compress_vec(br#"{"xerial":3}"#)
            .expect("xerial chunk");
        let mut xerial = Vec::new();
        xerial.extend_from_slice(&XERIAL_SNAPPY_MAGIC);
        xerial.extend_from_slice(&1u32.to_be_bytes());
        xerial.extend_from_slice(&1u32.to_be_bytes());
        xerial.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
        xerial.extend_from_slice(&chunk);
        let mut val = RedisBytesValue {
            bytes: Bytes::from(xerial),
            ..Default::default()
        };
        val.detect_and_update("srv", "item:xerial", 1000);
        assert_eq!(val.format, DataFormat::Preview);
        assert_eq!(val.mime.as_deref(), Some("snappy → json"));

        // 4) Protobuf (raw) auto-detect on non-UTF-8 wire bytes > 10 without .proto binding
        let mut non_utf8_pb = vec![0x08, 0x96, 0x01, 0x12, 0x07, 0x0a, 0x03, b'a', b'b', b'c', 0x10, 0x05];
        assert!(non_utf8_pb.len() > 10);
        assert!(std::str::from_utf8(&non_utf8_pb).is_err());
        let mut val = RedisBytesValue {
            bytes: Bytes::from(std::mem::take(&mut non_utf8_pb)),
            ..Default::default()
        };
        val.detect_and_update("srv-no-proto", "item:rawpb", 1000);
        assert_eq!(val.format, DataFormat::ProtobufRaw);
        assert!(!val.is_text_editable());
        assert!(val.text.as_deref().unwrap_or("").contains("\"1\": 150"));

        // 5) Manual View as read-only & decode error
        val.apply_view_as("srv-no-proto", "item:rawpb", DecodeFormat::Json, 1000);
        assert!(val.view_as_error.is_some());
        assert!(!val.is_text_editable());
        val.apply_view_as("srv-no-proto", "item:rawpb", DecodeFormat::Auto, 1000);
        assert!(val.view_as_error.is_none());
        assert_eq!(val.format, DataFormat::ProtobufRaw);
    }
}
