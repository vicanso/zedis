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

//! Format classification, header sniffing, custom-viewer seam, and unified
//! [`DecodedValue`] result produced by [`crate::codec::decode_value`].

use serde_json::Value;

use super::compression::{self, CompressionKind, MAX_DECOMPRESSED_BYTES};
use super::dispatch::{DetectedImage, TimestampInfo, detect_image};
use super::vector::VectorStats;
use super::{bson, cbor, hessian2, java, msgpack, pickle};

/// Recognised storage or decoded presentation format for a value or element.
#[derive(Debug, PartialEq, Eq, Hash, Clone, Copy, Default)]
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
    /// An Apache Dubbo / Hessian 2.0 binary payload.
    Hessian2,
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
            Self::Bytes => "bytes",
            Self::Json => "json",
            Self::Preview => "preview",
            Self::Text => "text",
            Self::Svg => "svg",
            Self::Jpeg => "jpeg",
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Gif => "gif",
            Self::Gzip => "gzip",
            Self::Zlib => "zlib",
            Self::Deflate => "deflate",
            Self::Brotli => "brotli",
            Self::Zstd => "zstd",
            Self::Snappy => "snappy",
            Self::Lz4 => "lz4",
            Self::Protobuf => "protobuf",
            Self::ProtobufRaw => "protobuf (raw)",
            Self::MessagePack => "messagepack",
            Self::Script => "script",
            Self::Timestamp => "timestamp",
            Self::Base64 => "base64",
            Self::UrlEncoded => "url",
            Self::Jwt => "jwt",
            Self::PhpSerialized => "php",
            Self::Pickle => "pickle",
            Self::Bson => "bson",
            Self::Cbor => "cbor",
            Self::JavaSerialized => "java",
            Self::Hessian2 => "hessian2",
            Self::Xml => "xml",
            Self::Yaml => "yaml",
            Self::VectorF32 => "float32-le",
            Self::VectorF64 => "float64-le",
            Self::VectorF16 => "float16-le",
            Self::VectorBf16 => "bfloat16-le",
        }
    }

    pub fn is_image(self) -> bool {
        matches!(self, Self::Svg | Self::Jpeg | Self::Png | Self::Webp | Self::Gif)
    }

    pub fn is_utf8_text(self) -> bool {
        matches!(self, Self::Text | Self::Json | Self::Xml | Self::Yaml)
    }

    pub fn is_compression(self) -> bool {
        matches!(
            self,
            Self::Gzip | Self::Zlib | Self::Deflate | Self::Brotli | Self::Zstd | Self::Snappy | Self::Lz4
        )
    }

    pub fn from_detected_image(img: DetectedImage) -> Self {
        match img {
            DetectedImage::Svg => Self::Svg,
            DetectedImage::Png => Self::Png,
            DetectedImage::Jpeg => Self::Jpeg,
            DetectedImage::Webp => Self::Webp,
            DetectedImage::Gif => Self::Gif,
        }
    }
}

/// Which of the two configured custom viewers a [`CoreViewerFailure`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerKind {
    Proto,
    Script,
}

/// Failure details reported when an explicit Protobuf or script viewer rule
/// matches a key/value and cannot decode it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreViewerFailure {
    pub kind: ViewerKind,
    pub rule: String,
    pub error: String,
}

impl CoreViewerFailure {
    pub fn new(kind: ViewerKind, rule: impl Into<String>, error: &str) -> Self {
        Self {
            kind,
            rule: rule.into(),
            error: error.strip_prefix("Invalid: ").unwrap_or(error).to_string(),
        }
    }
}

/// Seam injecting app-level schema/script viewers (Protobuf descriptors and
/// desktop custom decoders) into the pure [`crate::codec`] decode pipeline.
pub trait CustomViewer {
    fn has_proto_binding(&self) -> bool {
        false
    }

    fn decode_proto(&self, _bytes: &[u8]) -> Result<Option<String>, CoreViewerFailure> {
        Ok(None)
    }

    fn decode_script(&self, _bytes: &[u8]) -> Result<Option<String>, CoreViewerFailure> {
        Ok(None)
    }
}

/// Default no-op viewer used by core summaries, headless callers, and bridge MCP.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopViewer;

impl CustomViewer for NoopViewer {}

/// Exact outer wrapper layer peeled around a value's payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrapperLayer {
    Gzip,
    Zlib,
    Zstd,
    SnappyFramed,
    SnappyXerial,
    Lz4Frame,
    Lz4Block,
    Base64 { url_safe: bool, padded: bool },
}

impl WrapperLayer {
    /// Short human-readable name used in wrapper chain breadcrumbs (e.g. `"gzip → json"`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Gzip => "gzip",
            Self::Zlib => "zlib",
            Self::Zstd => "zstd",
            Self::SnappyFramed | Self::SnappyXerial => "snappy",
            Self::Lz4Frame | Self::Lz4Block => "lz4",
            Self::Base64 { .. } => "base64",
        }
    }

    pub fn is_compression(self) -> bool {
        !matches!(self, Self::Base64 { .. })
    }
}

/// Unified output produced by [`crate::codec::decode_value`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DecodedValue {
    pub format: DataFormat,
    pub mime: Option<String>,
    pub text: Option<String>,
    pub decoded_bytes: Option<Vec<u8>>,
    pub json_doc: Option<Value>,
    pub is_json: bool,
    pub timestamp: Option<TimestampInfo>,
    pub vector_stats: Option<VectorStats>,
    pub view_as_error: Option<String>,
    pub viewer_failure: Option<CoreViewerFailure>,
    pub viewer_hit: Option<ViewerKind>,
    /// Wrapper layers peeled around the inner payload, outermost first.
    pub layers: Vec<WrapperLayer>,
    /// Underlying leaf format inside [`Self::layers`], or equal to [`Self::format`] when unwrapped.
    pub inner_format: DataFormat,
    /// True when decompression capped at [`MAX_DECOMPRESSED_BYTES`] or JSON string clipping occurred.
    pub truncated: bool,
}

/// Heuristic: a bare ASCII-digit string of exactly 10 (seconds) or 13
/// (milliseconds) digits — the two common Unix-timestamp shapes. Kept
/// deliberately strict (fixed lengths, all digits, no leading zero) to
/// limit false positives against plain numeric IDs/counters.
pub fn is_unix_timestamp(bytes: &[u8]) -> bool {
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
pub fn detect_format(bytes: &[u8]) -> (DataFormat, Option<&'static str>) {
    if bytes.is_empty() {
        return (DataFormat::Bytes, None);
    }
    if let Some((img, mime)) = detect_image(bytes) {
        return (DataFormat::from_detected_image(img), Some(mime));
    }
    if compression::looks_like_gzip(bytes) {
        return (DataFormat::Gzip, Some("application/gzip"));
    }
    if compression::looks_like_zstd(bytes) {
        return (DataFormat::Zstd, Some("application/zstd"));
    }
    if compression::looks_like_snappy_framed(bytes) {
        return (DataFormat::Snappy, Some("application/snappy"));
    }
    if compression::looks_like_xerial_snappy(bytes)
        && compression::decompress(CompressionKind::SnappyXerial, bytes, MAX_DECOMPRESSED_BYTES).is_ok()
    {
        return (DataFormat::Snappy, Some("application/x-snappy-xerial"));
    }
    if compression::looks_like_lz4_frame(bytes) {
        return (DataFormat::Lz4, Some("application/x-lz4"));
    }
    // Check signed binary serializations before zlib (`CMF & 0x0f == 8` could
    // collide with small header integers), and only classify as zlib when inflate
    // actually succeeds so non-zlib streams fall through silently.
    if java::looks_like(bytes) {
        return (DataFormat::JavaSerialized, Some("application/x-java-serialized-object"));
    }
    if pickle::looks_like(bytes) {
        return (DataFormat::Pickle, Some("application/x-python-pickle"));
    }
    if bson::looks_like(bytes) {
        return (DataFormat::Bson, Some("application/bson"));
    }
    if msgpack::looks_like_container(bytes) {
        return (DataFormat::MessagePack, None);
    }
    if cbor::looks_like(bytes) && cbor::decode(bytes).is_some() {
        return (DataFormat::Cbor, Some("application/cbor"));
    }
    if hessian2::try_auto_decode_hessian2(bytes).is_some() {
        return (DataFormat::Hessian2, None);
    }
    if compression::looks_like_zlib(bytes)
        && compression::decompress(CompressionKind::Zlib, bytes, MAX_DECOMPRESSED_BYTES).is_ok()
    {
        return (DataFormat::Zlib, Some("application/zlib"));
    }
    if is_unix_timestamp(bytes) {
        return (DataFormat::Timestamp, None);
    }
    (DataFormat::Bytes, None)
}
