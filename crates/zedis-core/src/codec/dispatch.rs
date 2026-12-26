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

//! Format registry, `decode_as` dispatcher, and auto-detection pipeline.

use std::fmt;

use serde_json::Value;

use super::compression::{self, CompressionKind, MAX_DECOMPRESSED_BYTES};
use super::format::DataFormat;
use super::vector::{DecodedVector, VectorElementKind};
use super::{
    base64_text, bson, cbor, hessian2, java, jwt, msgpack, php, pickle, protobuf_raw, rfc3339_millis, url, vector, xml,
    yaml,
};

/// Selectable decoder formats for the `"View as"` selector and `decode_as`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DecodeFormat {
    #[default]
    Auto,
    Json,
    Xml,
    Yaml,
    MessagePack,
    Cbor,
    Bson,
    JavaSerialized,
    Hessian2,
    Pickle,
    PhpSerialized,
    ProtobufRaw,
    Jwt,
    UrlEncoded,
    Base64,
    Gzip,
    Zlib,
    Deflate,
    Brotli,
    Zstd,
    SnappyFramed,
    SnappyRaw,
    SnappyXerial,
    Lz4Block,
    Lz4Frame,
    Float32Le,
    Float64Le,
    Float16Le,
    BFloat16Le,
    UnixTimestamp,
}

impl DecodeFormat {
    /// Ordered list of every selectable format for UI menus.
    pub const ALL: [Self; 30] = [
        Self::Auto,
        Self::Json,
        Self::Xml,
        Self::Yaml,
        Self::MessagePack,
        Self::Cbor,
        Self::Bson,
        Self::JavaSerialized,
        Self::Hessian2,
        Self::Pickle,
        Self::PhpSerialized,
        Self::ProtobufRaw,
        Self::Jwt,
        Self::UrlEncoded,
        Self::Base64,
        Self::Gzip,
        Self::Zlib,
        Self::Deflate,
        Self::Brotli,
        Self::Zstd,
        Self::SnappyFramed,
        Self::SnappyRaw,
        Self::SnappyXerial,
        Self::Lz4Block,
        Self::Lz4Frame,
        Self::Float32Le,
        Self::Float64Le,
        Self::Float16Le,
        Self::BFloat16Le,
        Self::UnixTimestamp,
    ];

    /// Stable slug identifier for element/control IDs and state serialization.
    pub fn id(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Json => "json",
            Self::Xml => "xml",
            Self::Yaml => "yaml",
            Self::MessagePack => "messagepack",
            Self::Cbor => "cbor",
            Self::Bson => "bson",
            Self::JavaSerialized => "java",
            Self::Hessian2 => "hessian2",
            Self::Pickle => "pickle",
            Self::PhpSerialized => "php",
            Self::ProtobufRaw => "protobuf-raw",
            Self::Jwt => "jwt",
            Self::UrlEncoded => "url",
            Self::Base64 => "base64",
            Self::Gzip => "gzip",
            Self::Zlib => "zlib",
            Self::Deflate => "deflate",
            Self::Brotli => "brotli",
            Self::Zstd => "zstd",
            Self::SnappyFramed => "snappy-framed",
            Self::SnappyRaw => "snappy-raw",
            Self::SnappyXerial => "snappy-xerial",
            Self::Lz4Block => "lz4-block",
            Self::Lz4Frame => "lz4-frame",
            Self::Float32Le => "float32-le",
            Self::Float64Le => "float64-le",
            Self::Float16Le => "float16-le",
            Self::BFloat16Le => "bfloat16-le",
            Self::UnixTimestamp => "unix-timestamp",
        }
    }

    /// Parses a slug returned by [`DecodeFormat::id`].
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|fmt| fmt.id() == id)
    }

    /// Short human-readable label for menus and error banners.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Json => "JSON",
            Self::Xml => "XML",
            Self::Yaml => "YAML",
            Self::MessagePack => "MessagePack",
            Self::Cbor => "CBOR",
            Self::Bson => "BSON",
            Self::JavaSerialized => "Java serialized",
            Self::Hessian2 => "Hessian2",
            Self::Pickle => "Pickle",
            Self::PhpSerialized => "PHP serialize",
            Self::ProtobufRaw => "Protobuf (raw)",
            Self::Jwt => "JWT",
            Self::UrlEncoded => "URL-encoded",
            Self::Base64 => "Base64",
            Self::Gzip => "gzip",
            Self::Zlib => "zlib",
            Self::Deflate => "raw deflate",
            Self::Brotli => "Brotli",
            Self::Zstd => "zstd",
            Self::SnappyFramed => "Snappy framed",
            Self::SnappyRaw => "Snappy raw",
            Self::SnappyXerial => "xerial Snappy",
            Self::Lz4Block => "LZ4 block",
            Self::Lz4Frame => "LZ4 frame",
            Self::Float32Le => "float32 LE vector",
            Self::Float64Le => "float64 LE vector",
            Self::Float16Le => "float16 LE vector",
            Self::BFloat16Le => "bfloat16 LE vector",
            Self::UnixTimestamp => "Unix timestamp",
        }
    }

    /// Compression variant when `self` represents a compression stream/block.
    pub fn compression_kind(self) -> Option<CompressionKind> {
        match self {
            Self::Gzip => Some(CompressionKind::Gzip),
            Self::Zlib => Some(CompressionKind::Zlib),
            Self::Deflate => Some(CompressionKind::Deflate),
            Self::Brotli => Some(CompressionKind::Brotli),
            Self::Zstd => Some(CompressionKind::Zstd),
            Self::SnappyFramed => Some(CompressionKind::SnappyFramed),
            Self::SnappyRaw => Some(CompressionKind::SnappyRaw),
            Self::SnappyXerial => Some(CompressionKind::SnappyXerial),
            Self::Lz4Block => Some(CompressionKind::Lz4Block),
            Self::Lz4Frame => Some(CompressionKind::Lz4Frame),
            _ => None,
        }
    }
}

/// Detected image flavor for raw or unwrapped payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedImage {
    Svg,
    Png,
    Jpeg,
    Webp,
    Gif,
}

impl DetectedImage {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Webp => "webp",
            Self::Gif => "gif",
        }
    }
}

/// Detected precision of an ASCII Unix timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimestampUnit {
    Seconds,
    Milliseconds,
    Microseconds,
    Nanoseconds,
}

impl TimestampUnit {
    pub fn label(self) -> &'static str {
        match self {
            Self::Seconds => "seconds",
            Self::Milliseconds => "milliseconds",
            Self::Microseconds => "microseconds",
            Self::Nanoseconds => "nanoseconds",
        }
    }
}

/// Parsed ASCII Unix timestamp metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimestampInfo {
    pub raw: String,
    pub raw_value: i64,
    pub unit: TimestampUnit,
    pub seconds: i64,
    pub subsec_nanos: u32,
    pub utc_iso: String,
}

/// Typed outcome returned by [`decode_as`].
#[derive(Debug, Clone, PartialEq)]
pub enum DecodedKind {
    Json(Value),
    Xml(String),
    Yaml(String),
    Text(String),
    Image { format: DetectedImage, bytes: Vec<u8> },
    Binary { bytes: Vec<u8> },
    Vector(DecodedVector),
    Timestamp(TimestampInfo),
}

/// Complete decoded payload with format chain metadata and pretty text.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedPayload {
    pub format_label: String,
    pub leaf_format: DataFormat,
    pub wrapper_chain: Vec<&'static str>,
    pub text: Option<String>,
    pub kind: DecodedKind,
}

/// Structured failure returned when a manual `"View as"` format rejects the bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeError {
    pub format: DecodeFormat,
    pub reason: String,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Not valid {}: {}", self.format.label(), self.reason)
    }
}

/// Decodes `bytes` under `format` with the default 32 MiB decompression cap.
pub fn decode_as(format: DecodeFormat, bytes: &[u8]) -> Result<DecodedPayload, DecodeError> {
    decode_as_capped(format, bytes, MAX_DECOMPRESSED_BYTES)
}

/// Decodes `bytes` under `format`, bounding decompressed output at `max_decompressed`.
pub fn decode_as_capped(
    format: DecodeFormat,
    bytes: &[u8],
    max_decompressed: usize,
) -> Result<DecodedPayload, DecodeError> {
    let err = |reason: String| DecodeError { format, reason };
    if format == DecodeFormat::Auto {
        return Ok(auto_decode_capped(bytes, max_decompressed, true));
    }
    if bytes.is_empty() {
        return Err(err("empty input".to_string()));
    }
    if let Some(kind) = format.compression_kind() {
        let decompressed = compression::decompress(kind, bytes, max_decompressed).map_err(&err)?;
        return Ok(wrap_peeled(
            kind.chain_label(),
            kind.data_format(),
            auto_decode_capped(&decompressed, max_decompressed, false),
        ));
    }

    match format {
        DecodeFormat::Json => {
            let value: Value = serde_json::from_slice(bytes).map_err(|e| err(e.to_string()))?;
            json_payload("json", DataFormat::Json, value).map_err(&err)
        }
        DecodeFormat::Xml => {
            let text = utf8_text(bytes).map_err(&err)?;
            let pretty = xml::decode_result(text).map_err(&err)?;
            Ok(text_payload(
                "xml",
                DataFormat::Xml,
                DecodedKind::Xml(pretty.clone()),
                pretty,
            ))
        }
        DecodeFormat::Yaml => {
            let text = utf8_text_no_nul(bytes).map_err(&err)?;
            let yaml_text = yaml::decode_manual(text).map_err(&err)?;
            Ok(text_payload(
                "yaml",
                DataFormat::Yaml,
                DecodedKind::Yaml(yaml_text.to_string()),
                yaml_text.to_string(),
            ))
        }
        DecodeFormat::MessagePack => {
            let value = msgpack::decode_result(bytes).map_err(&err)?;
            json_payload("messagepack", DataFormat::MessagePack, value).map_err(&err)
        }
        DecodeFormat::Cbor => {
            let value = cbor::decode_result(bytes).map_err(&err)?;
            json_payload("cbor", DataFormat::Cbor, value).map_err(&err)
        }
        DecodeFormat::Bson => {
            let value = bson::decode_result(bytes).map_err(&err)?;
            json_payload("bson", DataFormat::Bson, value).map_err(&err)
        }
        DecodeFormat::JavaSerialized => {
            let value = java::decode_result(bytes).map_err(&err)?;
            json_payload("java", DataFormat::JavaSerialized, value).map_err(&err)
        }
        DecodeFormat::Hessian2 => {
            let value = hessian2::decode_result(bytes).map_err(&err)?;
            json_payload("hessian2", DataFormat::Hessian2, value).map_err(&err)
        }
        DecodeFormat::Pickle => {
            let value = pickle::decode_result(bytes).map_err(&err)?;
            json_payload("pickle", DataFormat::Pickle, value).map_err(&err)
        }
        DecodeFormat::PhpSerialized => {
            let value = php::decode_result(bytes).map_err(&err)?;
            json_payload("php", DataFormat::PhpSerialized, value).map_err(&err)
        }
        DecodeFormat::ProtobufRaw => {
            let value = protobuf_raw::decode_result(bytes).map_err(&err)?;
            json_payload("protobuf (raw)", DataFormat::ProtobufRaw, value).map_err(&err)
        }
        DecodeFormat::Jwt => {
            let text = utf8_text(bytes).map_err(&err)?;
            let value = jwt::decode_result(text).map_err(&err)?;
            json_payload("jwt", DataFormat::Jwt, value).map_err(&err)
        }
        DecodeFormat::UrlEncoded => {
            let text = utf8_text(bytes).map_err(&err)?;
            let value = url::decode_manual(text).map_err(&err)?;
            url_payload(value).map_err(&err)
        }
        DecodeFormat::Base64 => {
            let text = utf8_text(bytes).map_err(&err)?;
            let decoded = base64_text::decode_manual(text).map_err(&err)?;
            Ok(wrap_peeled(
                "base64",
                DataFormat::Base64,
                auto_decode_capped(&decoded, max_decompressed, false),
            ))
        }
        DecodeFormat::Float32Le => vector_payload(VectorElementKind::Float32, bytes).map_err(&err),
        DecodeFormat::Float64Le => vector_payload(VectorElementKind::Float64, bytes).map_err(&err),
        DecodeFormat::Float16Le => vector_payload(VectorElementKind::Float16, bytes).map_err(&err),
        DecodeFormat::BFloat16Le => vector_payload(VectorElementKind::BFloat16, bytes).map_err(&err),
        DecodeFormat::UnixTimestamp => {
            let info = parse_unix_timestamp(bytes, false).map_err(&err)?;
            let text = format!("{} ({})\nUTC: {}", info.raw, info.unit.label(), info.utc_iso);
            Ok(DecodedPayload {
                format_label: "timestamp".to_string(),
                leaf_format: DataFormat::Timestamp,
                wrapper_chain: Vec::new(),
                text: Some(text),
                kind: DecodedKind::Timestamp(info),
            })
        }
        DecodeFormat::Auto
        | DecodeFormat::Gzip
        | DecodeFormat::Zlib
        | DecodeFormat::Deflate
        | DecodeFormat::Brotli
        | DecodeFormat::Zstd
        | DecodeFormat::SnappyFramed
        | DecodeFormat::SnappyRaw
        | DecodeFormat::SnappyXerial
        | DecodeFormat::Lz4Block
        | DecodeFormat::Lz4Frame => unreachable!("handled before match"),
    }
}

/// Auto-detects the format of `bytes`, peeling up to two compression / Base64
/// wrapper layers when the peeled content reveals a recognizable payload.
pub fn auto_decode_capped(bytes: &[u8], max_decompressed: usize, allow_timestamp: bool) -> DecodedPayload {
    auto_decode_inner(bytes, max_decompressed, allow_timestamp, 0)
}

fn auto_decode_inner(bytes: &[u8], max_decompressed: usize, allow_timestamp: bool, depth: usize) -> DecodedPayload {
    if bytes.is_empty() {
        return text_payload(
            "text",
            DataFormat::Text,
            DecodedKind::Text(String::new()),
            String::new(),
        );
    }
    if let Some((img, _)) = detect_image(bytes) {
        return DecodedPayload {
            format_label: img.tag().to_string(),
            leaf_format: DataFormat::from_detected_image(img),
            wrapper_chain: Vec::new(),
            text: None,
            kind: DecodedKind::Image {
                format: img,
                bytes: bytes.to_vec(),
            },
        };
    }

    if let Some(binary) = try_auto_binary(bytes) {
        return binary;
    }

    if depth < 2
        && let Some((kind, inner)) = compression::try_peel_wrapper(bytes, max_decompressed)
    {
        return wrap_peeled(
            kind.chain_label(),
            kind.data_format(),
            auto_decode_inner(&inner, max_decompressed, false, depth + 1),
        );
    }

    let is_utf8 = !bytes.contains(&0) && simdutf8::basic::from_utf8(bytes).is_ok();
    if !is_utf8 {
        if depth < 2
            && let Some(inner) = compression::try_peel_lz4_block_auto(bytes, max_decompressed)
        {
            return wrap_peeled(
                "lz4",
                DataFormat::Lz4,
                auto_decode_inner(&inner, max_decompressed, false, depth + 1),
            );
        }
        if protobuf_raw::looks_like_auto(bytes)
            && let Ok(value) = protobuf_raw::decode_result(bytes)
            && let Ok(payload) = json_payload("protobuf (raw)", DataFormat::ProtobufRaw, value)
        {
            return payload;
        }
        return DecodedPayload {
            format_label: "bytes".to_string(),
            leaf_format: DataFormat::Bytes,
            wrapper_chain: Vec::new(),
            text: None,
            kind: DecodedKind::Binary { bytes: bytes.to_vec() },
        };
    }

    if let Ok(text) = std::str::from_utf8(bytes) {
        if let Some(payload) = try_auto_text(bytes, text, max_decompressed, allow_timestamp, depth) {
            return payload;
        }
        return text_payload(
            "text",
            DataFormat::Text,
            DecodedKind::Text(text.to_string()),
            text.to_string(),
        );
    }

    DecodedPayload {
        format_label: "bytes".to_string(),
        leaf_format: DataFormat::Bytes,
        wrapper_chain: Vec::new(),
        text: None,
        kind: DecodedKind::Binary { bytes: bytes.to_vec() },
    }
}

fn try_auto_binary(bytes: &[u8]) -> Option<DecodedPayload> {
    if let Some(value) = java::decode(bytes) {
        return json_payload("java", DataFormat::JavaSerialized, value).ok();
    }
    if let Some(value) = pickle::decode(bytes) {
        return json_payload("pickle", DataFormat::Pickle, value).ok();
    }
    if let Some(value) = bson::decode(bytes) {
        return json_payload("bson", DataFormat::Bson, value).ok();
    }
    if msgpack::looks_like_container(bytes)
        && let Ok(value) = msgpack::decode_result(bytes)
    {
        return json_payload("messagepack", DataFormat::MessagePack, value).ok();
    }
    if let Some(value) = cbor::decode(bytes) {
        return json_payload("cbor", DataFormat::Cbor, value).ok();
    }
    if let Some(value) = hessian2::try_auto_decode_hessian2(bytes) {
        return json_payload("hessian2", DataFormat::Hessian2, value).ok();
    }
    None
}

fn try_auto_text(
    bytes: &[u8],
    text: &str,
    max_decompressed: usize,
    allow_timestamp: bool,
    depth: usize,
) -> Option<DecodedPayload> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
            return json_payload("json", DataFormat::Json, value).ok();
        }
        return None;
    }
    if let Some(value) = jwt::decode(trimmed) {
        return json_payload("jwt", DataFormat::Jwt, value).ok();
    }
    if let Some(value) = php::decode(trimmed.as_bytes()) {
        return json_payload("php", DataFormat::PhpSerialized, value).ok();
    }
    if let Some(value) = url::decode(trimmed) {
        return url_payload(value).ok();
    }
    if depth < 2
        && let Some(decoded) = base64_text::decode(trimmed)
    {
        let inner = auto_decode_inner(&decoded, max_decompressed, false, depth + 1);
        if inner.leaf_format != DataFormat::Bytes || !inner.wrapper_chain.is_empty() {
            return Some(wrap_peeled("base64", DataFormat::Base64, inner));
        }
        return None;
    }
    if let Some(pretty) = xml::decode(trimmed) {
        return Some(text_payload(
            "xml",
            DataFormat::Xml,
            DecodedKind::Xml(pretty.clone()),
            pretty,
        ));
    }
    if yaml::decode(trimmed).is_some() {
        return Some(text_payload(
            "yaml",
            DataFormat::Yaml,
            DecodedKind::Yaml(text.to_string()),
            text.to_string(),
        ));
    }
    if allow_timestamp && let Ok(info) = parse_unix_timestamp(bytes, true) {
        let ts_text = format!("{} ({})\nUTC: {}", info.raw, info.unit.label(), info.utc_iso);
        return Some(DecodedPayload {
            format_label: "timestamp".to_string(),
            leaf_format: DataFormat::Timestamp,
            wrapper_chain: Vec::new(),
            text: Some(ts_text),
            kind: DecodedKind::Timestamp(info),
        });
    }
    None
}

/// Detects raster images (`infer`) and XML/inline `<svg>` payloads.
pub fn detect_image(bytes: &[u8]) -> Option<(DetectedImage, &'static str)> {
    if let Some(kind) = infer::get(bytes) {
        let img = match kind.mime_type() {
            "image/jpeg" => Some(DetectedImage::Jpeg),
            "image/png" => Some(DetectedImage::Png),
            "image/webp" => Some(DetectedImage::Webp),
            "image/gif" => Some(DetectedImage::Gif),
            _ => None,
        };
        if let Some(img) = img {
            return Some((img, kind.mime_type()));
        }
    }
    if is_svg(bytes) {
        return Some((DetectedImage::Svg, "image/svg+xml"));
    }
    None
}

/// Heuristic SVG header sniff matching `<svg>`, `<?xml ... <svg`, or `<!DOCTYPE ... <svg`.
pub fn is_svg(bytes: &[u8]) -> bool {
    let check_len = bytes.len().min(4096);
    let Ok(header_str) = std::str::from_utf8(&bytes[..check_len]) else {
        return false;
    };
    let trimmed = header_str.trim();
    trimmed.starts_with("<svg")
        || ((trimmed.starts_with("<?xml") || trimmed.starts_with("<!DOCTYPE")) && trimmed.contains("<svg"))
}

/// Parses an ASCII Unix timestamp in seconds, milliseconds, microseconds, or nanoseconds.
pub fn parse_unix_timestamp(bytes: &[u8], strict_auto: bool) -> Result<TimestampInfo, String> {
    let raw_str = std::str::from_utf8(bytes).map_err(|_| "not valid UTF-8".to_string())?;
    let trimmed = raw_str.trim();
    if trimmed.is_empty() {
        return Err("empty input".to_string());
    }
    if strict_auto {
        if (bytes.len() != 10 && bytes.len() != 13) || bytes[0] == b'0' || !bytes.iter().all(u8::is_ascii_digit) {
            return Err("not a 10 or 13 digit Unix timestamp".to_string());
        }
        let value: i64 = trimmed.parse().map_err(|_| "integer out of range".to_string())?;
        let (unit, seconds, subsec_nanos) = if bytes.len() == 13 {
            (
                TimestampUnit::Milliseconds,
                value.div_euclid(1000),
                (value.rem_euclid(1000) * 1_000_000) as u32,
            )
        } else {
            (TimestampUnit::Seconds, value, 0)
        };
        let millis = seconds
            .checked_mul(1000)
            .and_then(|ms| ms.checked_add(i64::from(subsec_nanos / 1_000_000)))
            .ok_or_else(|| "timestamp out of range".to_string())?;
        let utc_iso = rfc3339_millis(millis).ok_or_else(|| "timestamp outside years 0000..=9999".to_string())?;
        return Ok(TimestampInfo {
            raw: trimmed.to_string(),
            raw_value: value,
            unit,
            seconds,
            subsec_nanos,
            utc_iso,
        });
    }

    let raw_value: i64 = trimmed
        .parse()
        .map_err(|_| "expected ASCII integer timestamp".to_string())?;
    let abs = raw_value.unsigned_abs();
    let (unit, divisor): (TimestampUnit, i64) = if abs >= 100_000_000_000_000_000 {
        (TimestampUnit::Nanoseconds, 1_000_000_000)
    } else if abs >= 100_000_000_000_000 {
        (TimestampUnit::Microseconds, 1_000_000)
    } else if abs >= 100_000_000_000 {
        (TimestampUnit::Milliseconds, 1_000)
    } else {
        (TimestampUnit::Seconds, 1)
    };
    let seconds = raw_value.div_euclid(divisor);
    let rem = raw_value.rem_euclid(divisor);
    let subsec_nanos = match unit {
        TimestampUnit::Seconds => 0,
        TimestampUnit::Milliseconds => (rem * 1_000_000) as u32,
        TimestampUnit::Microseconds => (rem * 1_000) as u32,
        TimestampUnit::Nanoseconds => rem as u32,
    };
    let millis = seconds
        .checked_mul(1000)
        .and_then(|ms| ms.checked_add(i64::from(subsec_nanos / 1_000_000)))
        .ok_or_else(|| "timestamp out of range".to_string())?;
    let utc_iso = rfc3339_millis(millis).ok_or_else(|| "timestamp outside years 0000..=9999".to_string())?;
    Ok(TimestampInfo {
        raw: trimmed.to_string(),
        raw_value,
        unit,
        seconds,
        subsec_nanos,
        utc_iso,
    })
}

fn wrap_peeled(outer: &'static str, outer_format: DataFormat, mut inner: DecodedPayload) -> DecodedPayload {
    inner.wrapper_chain.insert(0, outer);
    let is_empty_or_raw_binary = match &inner.kind {
        DecodedKind::Binary { .. } => inner.wrapper_chain.len() == 1,
        DecodedKind::Text(text) => text.is_empty() && inner.wrapper_chain.len() == 1,
        _ => false,
    };
    if is_empty_or_raw_binary {
        inner.format_label = outer.to_string();
        inner.leaf_format = outer_format;
    } else {
        inner.format_label = format!("{outer} → {}", inner.format_label);
    }
    inner
}

fn utf8_text(bytes: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(bytes).map_err(|_| "not valid UTF-8".to_string())
}

fn utf8_text_no_nul(bytes: &[u8]) -> Result<&str, String> {
    if bytes.contains(&0) {
        return Err("contains NUL byte".to_string());
    }
    utf8_text(bytes)
}

fn json_payload(format_label: &str, leaf_format: DataFormat, value: Value) -> Result<DecodedPayload, String> {
    let text = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
    Ok(DecodedPayload {
        format_label: format_label.to_string(),
        leaf_format,
        wrapper_chain: Vec::new(),
        text: Some(text),
        kind: DecodedKind::Json(value),
    })
}

fn url_payload(value: Value) -> Result<DecodedPayload, String> {
    match value {
        Value::String(s) => Ok(text_payload(
            "url",
            DataFormat::UrlEncoded,
            DecodedKind::Text(s.clone()),
            s,
        )),
        other => json_payload("url", DataFormat::UrlEncoded, other),
    }
}

fn text_payload(format_label: &str, leaf_format: DataFormat, kind: DecodedKind, text: String) -> DecodedPayload {
    DecodedPayload {
        format_label: format_label.to_string(),
        leaf_format,
        wrapper_chain: Vec::new(),
        text: Some(text),
        kind,
    }
}

fn vector_payload(kind: VectorElementKind, bytes: &[u8]) -> Result<DecodedPayload, String> {
    let decoded = vector::decode(kind, bytes)?;
    let leaf_format = match kind {
        VectorElementKind::Float32 => DataFormat::VectorF32,
        VectorElementKind::Float64 => DataFormat::VectorF64,
        VectorElementKind::Float16 => DataFormat::VectorF16,
        VectorElementKind::BFloat16 => DataFormat::VectorBf16,
    };
    Ok(DecodedPayload {
        format_label: kind.label().to_string(),
        leaf_format,
        wrapper_chain: Vec::new(),
        text: Some(decoded.text.clone()),
        kind: DecodedKind::Vector(decoded),
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
    use lz4_flex::block::compress_prepend_size;
    use lz4_flex::frame::FrameEncoder as Lz4FrameEncoder;
    use prost::Message;
    use serde_json::json;
    use snap::raw::Encoder as SnapRawEncoder;
    use snap::write::FrameEncoder as SnapFrameEncoder;

    use super::*;

    #[derive(Clone, PartialEq, Message)]
    struct SampleProto {
        #[prost(int32, tag = "1")]
        id: i32,
        #[prost(string, tag = "2")]
        name: String,
    }

    #[test]
    fn decode_as_handles_every_format_and_surfaces_errors() {
        // JSON / XML / YAML / Text encodings
        assert!(decode_as(DecodeFormat::Json, br#"{"a":1}"#).is_ok());
        assert!(decode_as(DecodeFormat::Json, b"{bad").is_err());

        let xml_ok = decode_as(DecodeFormat::Xml, b"<a><b>1</b></a>").expect("xml");
        assert!(xml_ok.text.expect("xml text").contains("  <b>1</b>"));
        assert!(decode_as(DecodeFormat::Xml, b"plain").is_err());

        assert!(decode_as(DecodeFormat::Yaml, b"key: value").is_ok());
        assert!(decode_as(DecodeFormat::Yaml, b"a: [unclosed").is_err());

        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.sig";
        assert!(decode_as(DecodeFormat::Jwt, jwt.as_bytes()).is_ok());
        assert!(decode_as(DecodeFormat::Jwt, b"only.two").is_err());

        let url = decode_as(DecodeFormat::UrlEncoded, b"a=hello%20world&b=2").expect("url");
        assert!(url.text.expect("url text").contains("\"hello world\""));
        assert!(decode_as(DecodeFormat::UrlEncoded, b"plain").is_err());

        let b64 = decode_as(DecodeFormat::Base64, b"eyJhIjoxfQ==").expect("short base64 json");
        assert_eq!(b64.format_label, "base64 → json");
        assert!(decode_as(DecodeFormat::Base64, b"!!!").is_err());

        // Binary structured formats
        assert!(decode_as(DecodeFormat::MessagePack, &[42]).is_ok());
        assert!(decode_as(DecodeFormat::MessagePack, &[0xc1]).is_err());

        assert!(decode_as(DecodeFormat::Cbor, &[0x18, 0x2a]).is_ok());
        assert!(decode_as(DecodeFormat::Cbor, &[0xff]).is_err());

        // BSON: {"a": 1}
        let bson_bytes = [0x0c, 0x00, 0x00, 0x00, 0x10, b'a', 0x00, 0x01, 0x00, 0x00, 0x00, 0x00];
        assert!(decode_as(DecodeFormat::Bson, &bson_bytes).is_ok());
        assert!(decode_as(DecodeFormat::Bson, &[1, 2, 3]).is_err());

        // Java serialized null handle
        assert!(decode_as(DecodeFormat::JavaSerialized, &[0xAC, 0xED, 0x00, 0x05, 0x70]).is_ok());
        assert!(decode_as(DecodeFormat::JavaSerialized, b"not java").is_err());

        // Hessian2 scalar (manual works; invalid byte fails)
        assert_eq!(
            decode_as(DecodeFormat::Hessian2, b"\x05hello")
                .expect("hessian2 manual")
                .kind,
            DecodedKind::Json(json!("hello"))
        );
        assert!(decode_as(DecodeFormat::Hessian2, &[0x40]).is_err());

        // Pickle protocol 0 & 1
        assert_eq!(
            decode_as(DecodeFormat::Pickle, b"(dp0\nS'k'\np1\nI42\ns.")
                .expect("pickle p0")
                .kind,
            DecodedKind::Json(json!({"k": 42}))
        );
        assert_eq!(
            decode_as(DecodeFormat::Pickle, b"}q\x00U\x01kK\x2as.")
                .expect("pickle p1")
                .kind,
            DecodedKind::Json(json!({"k": 42}))
        );
        assert!(decode_as(DecodeFormat::Pickle, b"bad.pickle").is_err());

        // PHP serialize scalar & array
        assert_eq!(
            decode_as(DecodeFormat::PhpSerialized, b"i:42;")
                .expect("php scalar")
                .kind,
            DecodedKind::Json(json!(42))
        );
        assert!(decode_as(DecodeFormat::PhpSerialized, b"i:42").is_err());

        // URL-encoded scalar string vs structured query
        let url_scalar = decode_as(DecodeFormat::UrlEncoded, b"hello%20world").expect("url scalar");
        assert_eq!(url_scalar.leaf_format, DataFormat::UrlEncoded);
        assert_eq!(url_scalar.kind, DecodedKind::Text("hello world".to_string()));
        assert_eq!(
            decode_as(DecodeFormat::UrlEncoded, b"a=1&b=2").expect("url map").kind,
            DecodedKind::Json(json!({"a": "1", "b": "2"}))
        );

        // Protobuf raw
        let proto_bytes = SampleProto {
            id: 7,
            name: "zedis".to_string(),
        }
        .encode_to_vec();
        let pb = decode_as(DecodeFormat::ProtobufRaw, &proto_bytes).expect("protobuf raw");
        assert_eq!(pb.format_label, "protobuf (raw)");
        assert_eq!(pb.kind, DecodedKind::Json(json!({"1": 7, "2": "zedis"})));
        assert!(decode_as(DecodeFormat::ProtobufRaw, &[0x00, 0x01]).is_err());

        // Vectors + timestamp
        let mut f32_vec = Vec::new();
        f32_vec.extend_from_slice(&3.0_f32.to_le_bytes());
        f32_vec.extend_from_slice(&4.0_f32.to_le_bytes());
        assert!(decode_as(DecodeFormat::Float32Le, &f32_vec).is_ok());
        assert!(decode_as(DecodeFormat::Float32Le, &[1, 2, 3]).is_err());

        let mut f64_vec = Vec::new();
        f64_vec.extend_from_slice(&1.5_f64.to_le_bytes());
        assert!(decode_as(DecodeFormat::Float64Le, &f64_vec).is_ok());

        let ts = decode_as(DecodeFormat::UnixTimestamp, b"1700000000").expect("timestamp");
        assert!(ts.text.expect("ts text").contains("2023-11-14T22:13:20Z"));
        assert!(decode_as(DecodeFormat::UnixTimestamp, b"abc").is_err());
    }

    #[test]
    fn compression_manual_runs_inner_auto_decode() {
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(br#"{"g":1}"#).expect("gz");
        let gz = gz.finish().expect("finish gz");
        assert_eq!(
            decode_as(DecodeFormat::Gzip, &gz).expect("gz").format_label,
            "gzip → json"
        );

        let mut zl = ZlibEncoder::new(Vec::new(), Compression::fast());
        zl.write_all(br#"{"z":2}"#).expect("zl");
        let zl = zl.finish().expect("finish zl");
        assert_eq!(
            decode_as(DecodeFormat::Zlib, &zl).expect("zl").format_label,
            "zlib → json"
        );

        let mut df = DeflateEncoder::new(Vec::new(), Compression::fast());
        df.write_all(br#"{"d":3}"#).expect("df");
        let df = df.finish().expect("finish df");
        assert_eq!(
            decode_as(DecodeFormat::Deflate, &df).expect("df").format_label,
            "deflate → json"
        );

        let br_hello: &[u8] = &[
            0xD0, 0x00, 0x10, b'h', b'e', b'l', b'l', b'o', b' ', b'b', b'r', b'o', b't', b'l', b'i', b'!', b'\n', 0x03,
        ];
        assert_eq!(
            decode_as(DecodeFormat::Brotli, br_hello).expect("br").format_label,
            "brotli → text"
        );

        let mut sn_f = Vec::new();
        {
            let mut enc = SnapFrameEncoder::new(&mut sn_f);
            enc.write_all(br#"{"sf":1}"#).expect("sf");
            enc.flush().expect("flush sf");
        }
        assert_eq!(
            decode_as(DecodeFormat::SnappyFramed, &sn_f).expect("sf").format_label,
            "snappy → json"
        );

        let sn_r = SnapRawEncoder::new().compress_vec(br#"{"sr":1}"#).expect("sr");
        assert_eq!(
            decode_as(DecodeFormat::SnappyRaw, &sn_r).expect("sr").format_label,
            "snappy → json"
        );

        let lz_b = compress_prepend_size(br#"{"lb":1}"#);
        assert_eq!(
            decode_as(DecodeFormat::Lz4Block, &lz_b).expect("lb").format_label,
            "lz4 → json"
        );

        let mut lz_f = Vec::new();
        {
            let mut enc = Lz4FrameEncoder::new(&mut lz_f);
            enc.write_all(br#"{"lf":1}"#).expect("lf");
            enc.finish().expect("finish lf");
        }
        assert_eq!(
            decode_as(DecodeFormat::Lz4Frame, &lz_f).expect("lf").format_label,
            "lz4 → json"
        );
    }

    #[test]
    fn format_slugs_roundtrip() {
        for fmt in DecodeFormat::ALL {
            assert_eq!(DecodeFormat::from_id(fmt.id()), Some(fmt));
        }
    }
}
