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

//! Single unified decode pipeline for string values, collection element
//! details, and bounded key previews: supports explicit `"View as"`, two-layer
//! compression/Base64 wrapper peeling (deepest-first), wrapped image
//! detection, custom-viewer seam injection, and JSON string-length clipping.

use serde_json::Value;

use super::compression::{MAX_DECOMPRESSED_BYTES, peel_auto_compression, try_peel_lz4_block_auto};
use super::dispatch::{
    DecodeFormat, DecodedKind, DecodedPayload, decode_as_capped, detect_image, parse_unix_timestamp,
};
use super::format::{
    CoreViewerFailure, CustomViewer, DataFormat, DecodedValue, ViewerKind, WrapperLayer, detect_format,
};
use super::{base64_text, bson, cbor, hessian2, java, jwt, msgpack, php, pickle, protobuf_raw, url, xml, yaml};

struct PeeledLayer {
    wrappers: Vec<WrapperLayer>,
    bytes: Vec<u8>,
    truncated: bool,
}

/// Returns `true` when `text` looks like a JSON object or array after trimming.
pub fn is_json_shaped(text: &str) -> bool {
    let trimmed = text.trim();
    (trimmed.starts_with('{') && trimmed.ends_with('}')) || (trimmed.starts_with('[') && trimmed.ends_with(']'))
}

/// Truncates JSON string leaf values longer than `max_truncate_length` chars.
/// Returns `true` if any string was clipped.
pub fn truncate_long_json_strings(max_truncate_length: usize, v: &mut Value) -> bool {
    let mut truncated = false;
    truncate_recursive(max_truncate_length, v, &mut truncated);
    truncated
}

fn truncate_recursive(max_truncate_length: usize, v: &mut Value, truncated: &mut bool) {
    match v {
        Value::String(s) if s.len() > max_truncate_length => {
            let char_count = s.chars().count();
            if char_count > max_truncate_length {
                let mut new_s: String = s.chars().take(max_truncate_length).collect();
                new_s.push_str(&format!("...(Total {char_count} chars, content hidden)"));
                *s = new_s;
                *truncated = true;
            }
        }
        Value::Array(arr) => {
            for item in arr {
                truncate_recursive(max_truncate_length, item, truncated);
            }
        }
        Value::Object(map) => {
            for val in map.values_mut() {
                truncate_recursive(max_truncate_length, val, truncated);
            }
        }
        _ => {}
    }
}

/// Formats `value` as pretty JSON, clipping leaf strings past
/// `max_truncate_length` and preserving `Some(doc)` only when unclipped.
pub fn pretty_json_value(mut value: Value, max_truncate_length: usize) -> Option<(String, Option<Value>, bool)> {
    let truncated = truncate_long_json_strings(max_truncate_length, &mut value);
    let text = serde_json::to_string_pretty(&value).ok()?;
    let json_doc = (!truncated).then_some(value);
    Some((text, json_doc, truncated))
}

/// Decodes `bytes` through either manual `view_as` or full auto-detection
/// with custom viewer seam, wrapper peeling, wrapped-image resolution, and JSON
/// string clipping.
pub fn decode_value(
    bytes: &[u8],
    view_as: DecodeFormat,
    max_truncate_length: usize,
    allow_timestamp: bool,
    viewer: &dyn CustomViewer,
) -> DecodedValue {
    if view_as != DecodeFormat::Auto {
        return decode_manual_value(bytes, view_as, max_truncate_length);
    }
    if bytes.is_empty() {
        return DecodedValue::default();
    }

    let (initial_format, initial_mime) = detect_format(bytes);
    let layers = peel_wrappers(bytes, MAX_DECOMPRESSED_BYTES);

    let (viewer_hit, viewer_failure) = try_custom_viewer(viewer, bytes, initial_format, &layers);
    if let Some(mut decoded) = viewer_hit {
        decoded.viewer_failure = viewer_failure;
        if decoded.mime.is_none() {
            decoded.mime = initial_mime.map(str::to_string);
        }
        return decoded;
    }

    if let Some(mut decoded) = decode_peeled_layers(
        &layers,
        initial_mime,
        max_truncate_length,
        allow_timestamp,
        !viewer.has_proto_binding(),
    ) {
        decoded.viewer_failure = viewer_failure;
        return decoded;
    }

    let mut raw_decoded = decode_unwrapped_raw(
        bytes,
        initial_format,
        initial_mime,
        max_truncate_length,
        allow_timestamp,
        !viewer.has_proto_binding(),
    );
    raw_decoded.viewer_failure = viewer_failure;
    raw_decoded
}

fn decode_manual_value(bytes: &[u8], view_as: DecodeFormat, max_truncate_length: usize) -> DecodedValue {
    if bytes.is_empty() {
        return DecodedValue {
            format: DataFormat::Bytes,
            view_as_error: Some("empty input".to_string()),
            ..Default::default()
        };
    }
    match decode_as_capped(view_as, bytes, MAX_DECOMPRESSED_BYTES) {
        Ok(payload) => map_decoded_payload(payload, max_truncate_length),
        Err(err) => DecodedValue {
            format: DataFormat::Bytes,
            view_as_error: Some(err.reason),
            ..Default::default()
        },
    }
}

fn map_decoded_payload(payload: DecodedPayload, max_truncate_length: usize) -> DecodedValue {
    let wrapped = !payload.wrapper_chain.is_empty();
    let is_base64_wrapped = payload.wrapper_chain.first().is_some_and(|w| *w == "base64");
    let leaf_format = payload.leaf_format;

    let wrap_fmt = |plain: DataFormat| {
        if is_base64_wrapped {
            DataFormat::Base64
        } else if wrapped {
            DataFormat::Preview
        } else {
            plain
        }
    };

    let mut out = DecodedValue {
        inner_format: leaf_format,
        ..Default::default()
    };
    match payload.kind {
        DecodedKind::Json(val) => {
            let is_structured = is_structured_json(&val);
            if let Some((pretty, doc, truncated)) = pretty_json_value(val, max_truncate_length) {
                out.text = Some(pretty);
                out.truncated = truncated;
                if is_structured {
                    out.json_doc = doc;
                    out.is_json = true;
                }
            }
            out.format = wrap_fmt(leaf_format);
        }
        DecodedKind::Xml(s) => {
            out.text = Some(s);
            out.format = wrap_fmt(DataFormat::Xml);
        }
        DecodedKind::Yaml(s) => {
            out.text = Some(s);
            out.format = wrap_fmt(DataFormat::Yaml);
        }
        DecodedKind::Text(s) => {
            out.text = Some(s);
            out.format = wrap_fmt(leaf_format);
        }
        DecodedKind::Image { bytes, .. } => {
            out.format = leaf_format;
            out.decoded_bytes = wrapped.then_some(bytes);
        }
        DecodedKind::Binary { bytes } => {
            out.format = leaf_format;
            out.decoded_bytes = Some(bytes);
        }
        DecodedKind::Vector(vec) => {
            out.format = leaf_format;
            out.text = Some(vec.text);
            out.vector_stats = Some(vec.stats);
            return out;
        }
        DecodedKind::Timestamp(info) => {
            out.text = Some(format!("{} ({})\nUTC: {}", info.raw, info.unit.label(), info.utc_iso));
            out.timestamp = Some(info);
            out.format = wrap_fmt(DataFormat::Timestamp);
        }
    }

    if wrapped || payload.format_label != out.format.as_str() {
        out.mime = Some(payload.format_label);
    }
    out
}

fn try_custom_viewer(
    viewer: &dyn CustomViewer,
    raw: &[u8],
    initial_format: DataFormat,
    layers: &[PeeledLayer],
) -> (Option<DecodedValue>, Option<CoreViewerFailure>) {
    let (proto_hit, proto_failure) = run_proto_viewer(viewer, raw, initial_format, layers);
    if proto_hit.is_some() {
        return (proto_hit, None);
    }
    match viewer.decode_script(raw) {
        Ok(Some(text)) => {
            let (is_json, json_doc) = parse_text_json(&text);
            (
                Some(DecodedValue {
                    format: DataFormat::Script,
                    inner_format: DataFormat::Script,
                    text: Some(text),
                    json_doc,
                    is_json,
                    viewer_hit: Some(ViewerKind::Script),
                    ..Default::default()
                }),
                None,
            )
        }
        Ok(None) => (None, proto_failure),
        Err(script_failure) => (None, proto_failure.or(Some(script_failure))),
    }
}

fn run_proto_viewer(
    viewer: &dyn CustomViewer,
    raw: &[u8],
    initial_format: DataFormat,
    layers: &[PeeledLayer],
) -> (Option<DecodedValue>, Option<CoreViewerFailure>) {
    let mut first_failure = None;
    if !initial_format.is_compression() {
        match viewer.decode_proto(raw) {
            Ok(Some(text)) => {
                let (is_json, json_doc) = parse_text_json(&text);
                return (
                    Some(DecodedValue {
                        format: DataFormat::Protobuf,
                        inner_format: DataFormat::Protobuf,
                        text: Some(text),
                        json_doc,
                        is_json,
                        viewer_hit: Some(ViewerKind::Proto),
                        ..Default::default()
                    }),
                    None,
                );
            }
            Ok(None) => {}
            Err(err) => first_failure = Some(err),
        }
    }
    for layer in layers {
        match viewer.decode_proto(&layer.bytes) {
            Ok(Some(text)) => {
                let (is_json, json_doc) = parse_text_json(&text);
                let format = if matches!(layer.wrappers[0], WrapperLayer::Base64 { .. }) {
                    DataFormat::Base64
                } else {
                    DataFormat::Preview
                };
                return (
                    Some(DecodedValue {
                        format,
                        inner_format: DataFormat::Protobuf,
                        layers: layer.wrappers.clone(),
                        truncated: layer.truncated,
                        mime: Some(format_wrapper_chain(&layer.wrappers, "protobuf")),
                        text: Some(text),
                        json_doc,
                        is_json,
                        viewer_hit: Some(ViewerKind::Proto),
                        ..Default::default()
                    }),
                    None,
                );
            }
            Ok(None) => {}
            Err(err) => {
                if first_failure.is_none() {
                    first_failure = Some(err);
                }
            }
        }
    }
    (None, first_failure)
}

fn parse_text_json(text: &str) -> (bool, Option<Value>) {
    if !is_json_shaped(text) {
        return (false, None);
    }
    let doc = serde_json::from_str::<Value>(text).ok();
    (true, doc)
}

fn format_wrapper_chain(wrappers: &[WrapperLayer], inner: &str) -> String {
    let mut parts: Vec<&str> = wrappers.iter().map(|w| w.label()).collect();
    parts.push(inner);
    parts.join(" → ")
}

/// Formats a display chain for editable wrapper notices (e.g. `"gzip → JSON"`).
pub fn format_wrapper_save_chain(layers: &[WrapperLayer], inner: DataFormat) -> String {
    let inner_label = match inner {
        DataFormat::Json => "JSON",
        DataFormat::Xml => "XML",
        DataFormat::Yaml => "YAML",
        other => other.as_str(),
    };
    format_wrapper_chain(layers, inner_label)
}

/// Peels `expected_layers` from `data`, returning the exact stored inner payload
/// bytes when all layers decode without truncation.
pub fn peel_inner_bytes(data: &[u8], expected_layers: &[WrapperLayer]) -> Option<Vec<u8>> {
    peel_wrappers(data, MAX_DECOMPRESSED_BYTES)
        .into_iter()
        .find(|layer| !layer.truncated && layers_compatible(expected_layers, &layer.wrappers))
        .map(|layer| layer.bytes)
}

/// Returns `true` when `actual` matches `expected` layer-for-layer (treating
/// any two `Base64` alphabet/padding variants as compatible because their ASCII
/// representation coincides on alphanumeric or 3-byte-aligned payloads).
pub fn layers_compatible(expected: &[WrapperLayer], actual: &[WrapperLayer]) -> bool {
    expected.len() == actual.len()
        && expected.iter().zip(actual.iter()).all(|(a, b)| match (a, b) {
            (WrapperLayer::Base64 { .. }, WrapperLayer::Base64 { .. }) => true,
            _ => a == b,
        })
}

fn peel_one_wrapper(data: &[u8], max_decompressed: usize) -> Option<(WrapperLayer, Vec<u8>, bool)> {
    if data.is_empty() {
        return None;
    }
    let (fmt, _) = detect_format(data);
    if fmt.is_compression() {
        return peel_auto_compression(fmt, data, max_decompressed);
    }
    if matches!(
        fmt,
        DataFormat::JavaSerialized
            | DataFormat::Pickle
            | DataFormat::Bson
            | DataFormat::MessagePack
            | DataFormat::Cbor
            | DataFormat::Hessian2
            | DataFormat::ProtobufRaw
            | DataFormat::Timestamp
            | DataFormat::Svg
            | DataFormat::Jpeg
            | DataFormat::Png
            | DataFormat::Webp
            | DataFormat::Gif
    ) {
        return None;
    }
    // NUL bytes indicate binary even when valid UTF-8 (e.g. sparse bitmaps).
    let has_nul = data.contains(&0);
    let is_utf8 = !has_nul && simdutf8::basic::from_utf8(data).is_ok();
    if !is_utf8 {
        return try_peel_lz4_block_auto(data, max_decompressed).map(|out| (WrapperLayer::Lz4Block, out, false));
    }
    let text = std::str::from_utf8(data).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('{')
        || trimmed.starts_with('[')
        || jwt::decode(trimmed).is_some()
        || php::decode(trimmed.as_bytes()).is_some()
        || url::decode(trimmed).is_some()
    {
        return None;
    }
    base64_text::decode_with_variant(trimmed)
        .map(|(bytes, url_safe, padded)| (WrapperLayer::Base64 { url_safe, padded }, bytes, false))
}

fn peel_wrappers(data: &[u8], max_decompressed: usize) -> Vec<PeeledLayer> {
    let Some((w1, b1, t1)) = peel_one_wrapper(data, max_decompressed) else {
        return Vec::new();
    };
    if !t1
        && !b1.is_empty()
        && let Some((w2, b2, t2)) = peel_one_wrapper(&b1, max_decompressed)
        && (!b2.is_empty() || w2.is_compression())
    {
        return vec![
            PeeledLayer {
                wrappers: vec![w1, w2],
                bytes: b2,
                truncated: t1 || t2,
            },
            PeeledLayer {
                wrappers: vec![w1],
                bytes: b1,
                truncated: t1,
            },
        ];
    }
    vec![PeeledLayer {
        wrappers: vec![w1],
        bytes: b1,
        truncated: t1,
    }]
}

fn decode_peeled_layers(
    layers: &[PeeledLayer],
    initial_mime: Option<&'static str>,
    max_truncate_length: usize,
    allow_timestamp: bool,
    allow_raw_proto: bool,
) -> Option<DecodedValue> {
    for layer in layers {
        if let Some((img, _)) = detect_image(&layer.bytes) {
            let img_format = DataFormat::from_detected_image(img);
            return Some(DecodedValue {
                format: img_format,
                inner_format: img_format,
                layers: layer.wrappers.clone(),
                truncated: layer.truncated,
                mime: Some(format_wrapper_chain(&layer.wrappers, img_format.as_str())),
                decoded_bytes: Some(layer.bytes.clone()),
                ..Default::default()
            });
        }

        let require_printable_utf8 = layer.wrappers.iter().any(|w| matches!(w, WrapperLayer::Base64 { .. }));
        let allow_ts = allow_timestamp && layer.wrappers.iter().all(|w| w.is_compression());
        if let Some(mut inner) = decode_inner_payload(
            &layer.bytes,
            max_truncate_length,
            allow_ts,
            require_printable_utf8,
            allow_raw_proto,
        ) {
            let inner_format = inner.inner_format;
            let inner_label = inner_format.as_str();
            let outer = layer.wrappers[0];
            inner.mime = if layer.wrappers.len() > 1 || (outer.is_compression() && inner_format != DataFormat::Text) {
                Some(format_wrapper_chain(&layer.wrappers, inner_label))
            } else {
                initial_mime.map(str::to_string)
            };
            inner.format = if matches!(outer, WrapperLayer::Base64 { .. }) {
                DataFormat::Base64
            } else {
                DataFormat::Preview
            };
            inner.layers = layer.wrappers.clone();
            inner.inner_format = inner_format;
            inner.truncated |= layer.truncated;
            return Some(inner);
        }
    }
    None
}

fn decode_inner_payload(
    data: &[u8],
    max_truncate_length: usize,
    allow_timestamp: bool,
    require_printable_utf8: bool,
    allow_raw_proto: bool,
) -> Option<DecodedValue> {
    let (fmt, _) = detect_format(data);
    match fmt {
        DataFormat::MessagePack => {
            let val = msgpack::decode_result(data).ok()?;
            json_decoded(DataFormat::MessagePack, None, val, max_truncate_length)
        }
        DataFormat::JavaSerialized
        | DataFormat::Pickle
        | DataFormat::Bson
        | DataFormat::Cbor
        | DataFormat::Hessian2 => decode_signed_binary(fmt, data, None, max_truncate_length),
        DataFormat::Timestamp if allow_timestamp => timestamp_decoded(data, None),
        fmt if fmt.is_image() => None,
        _ => {
            let is_utf8 = !data.contains(&0) && simdutf8::basic::from_utf8(data).is_ok();
            if !is_utf8 {
                if allow_raw_proto
                    && protobuf_raw::looks_like_auto(data)
                    && let Ok(val) = protobuf_raw::decode_result(data)
                {
                    return json_decoded(DataFormat::ProtobufRaw, None, val, max_truncate_length);
                }
                return None;
            }
            if require_printable_utf8 {
                let text = std::str::from_utf8(data).ok()?;
                if text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
                    return None;
                }
            }
            decode_auto_text(data, max_truncate_length)
        }
    }
}

fn decode_unwrapped_raw(
    data: &[u8],
    initial_format: DataFormat,
    initial_mime: Option<&'static str>,
    max_truncate_length: usize,
    allow_timestamp: bool,
    allow_raw_proto: bool,
) -> DecodedValue {
    let fallback = || DecodedValue {
        format: initial_format,
        inner_format: initial_format,
        mime: initial_mime.map(str::to_string),
        ..Default::default()
    };

    match initial_format {
        DataFormat::MessagePack => {
            let Some(val) = msgpack::decode_result(data).ok() else {
                return fallback();
            };
            json_decoded(DataFormat::MessagePack, initial_mime, val, max_truncate_length).unwrap_or_else(fallback)
        }
        DataFormat::JavaSerialized
        | DataFormat::Pickle
        | DataFormat::Bson
        | DataFormat::Cbor
        | DataFormat::Hessian2 => {
            decode_signed_binary(initial_format, data, initial_mime, max_truncate_length).unwrap_or_else(fallback)
        }
        DataFormat::Timestamp if allow_timestamp => timestamp_decoded(data, initial_mime)
            .map(|mut d| {
                d.format = DataFormat::Preview;
                d
            })
            .unwrap_or_else(fallback),
        fmt if fmt.is_image() => fallback(),
        _ => {
            let is_utf8 = !data.contains(&0) && simdutf8::basic::from_utf8(data).is_ok();
            if !is_utf8 {
                if allow_raw_proto
                    && protobuf_raw::looks_like_auto(data)
                    && let Ok(val) = protobuf_raw::decode_result(data)
                    && let Some(decoded) = json_decoded(DataFormat::ProtobufRaw, initial_mime, val, max_truncate_length)
                {
                    return decoded;
                }
                return fallback();
            }
            decode_auto_text(data, max_truncate_length)
                .map(|mut d| {
                    if d.mime.is_none() {
                        d.mime = initial_mime.map(str::to_string);
                    }
                    d
                })
                .unwrap_or_else(fallback)
        }
    }
}

fn decode_auto_text(data: &[u8], max_truncate_length: usize) -> Option<DecodedValue> {
    let text = std::str::from_utf8(data).ok()?;
    let trimmed = text.trim();
    if !trimmed.is_empty() && !trimmed.starts_with('{') && !trimmed.starts_with('[') {
        if let Some(value) = jwt::decode(trimmed) {
            return json_decoded(DataFormat::Jwt, None, value, max_truncate_length);
        }
        if let Some(value) = php::decode(trimmed.as_bytes()) {
            return json_decoded(DataFormat::PhpSerialized, None, value, max_truncate_length);
        }
        if let Some(value) = url::decode(trimmed) {
            return match value {
                Value::String(decoded) => Some(DecodedValue {
                    format: DataFormat::UrlEncoded,
                    inner_format: DataFormat::UrlEncoded,
                    text: Some(decoded),
                    ..Default::default()
                }),
                other => json_decoded(DataFormat::UrlEncoded, None, other, max_truncate_length),
            };
        }
        if let Some(pretty) = xml::decode(trimmed) {
            return Some(DecodedValue {
                format: DataFormat::Xml,
                inner_format: DataFormat::Xml,
                text: Some(pretty),
                ..Default::default()
            });
        }
        if yaml::decode(trimmed).is_some() {
            return Some(DecodedValue {
                format: DataFormat::Yaml,
                inner_format: DataFormat::Yaml,
                text: Some(text.to_string()),
                ..Default::default()
            });
        }
    }
    format_utf8_json_or_text(text, max_truncate_length)
}

fn format_utf8_json_or_text(text: &str, max_truncate_length: usize) -> Option<DecodedValue> {
    if is_json_shaped(text)
        && let Ok(val) = serde_json::from_str::<Value>(text.trim())
        && let Some((pretty, doc, truncated)) = pretty_json_value(val, max_truncate_length)
    {
        return Some(DecodedValue {
            format: if truncated {
                DataFormat::Preview
            } else {
                DataFormat::Json
            },
            inner_format: DataFormat::Json,
            truncated,
            text: Some(pretty),
            json_doc: doc,
            is_json: true,
            ..Default::default()
        });
    }
    Some(DecodedValue {
        format: DataFormat::Text,
        inner_format: DataFormat::Text,
        text: Some(text.to_string()),
        ..Default::default()
    })
}

fn decode_signed_binary(
    format: DataFormat,
    data: &[u8],
    mime: Option<&'static str>,
    max_truncate_length: usize,
) -> Option<DecodedValue> {
    let value = match format {
        DataFormat::JavaSerialized => java::decode(data)?,
        DataFormat::Pickle => pickle::decode(data)?,
        DataFormat::Bson => bson::decode(data)?,
        DataFormat::Cbor => cbor::decode(data)?,
        DataFormat::Hessian2 => hessian2::try_auto_decode_hessian2(data)?,
        _ => return None,
    };
    json_decoded(format, mime, value, max_truncate_length)
}

fn is_structured_json(value: &Value) -> bool {
    matches!(value, Value::Object(_) | Value::Array(_))
}

fn json_decoded(
    format: DataFormat,
    mime: Option<&'static str>,
    value: Value,
    max_truncate_length: usize,
) -> Option<DecodedValue> {
    let is_json = is_structured_json(&value);
    let (pretty, doc, truncated) = pretty_json_value(value, max_truncate_length)?;
    Some(DecodedValue {
        format,
        inner_format: format,
        truncated,
        mime: mime.map(str::to_string),
        text: Some(pretty),
        json_doc: doc.filter(|_| is_json),
        is_json,
        ..Default::default()
    })
}

fn timestamp_decoded(data: &[u8], mime: Option<&'static str>) -> Option<DecodedValue> {
    let info = parse_unix_timestamp(data, true).ok()?;
    let text = format!("{} ({})\nUTC: {}", info.raw, info.unit.label(), info.utc_iso);
    Some(DecodedValue {
        format: DataFormat::Timestamp,
        inner_format: DataFormat::Timestamp,
        mime: mime.map(str::to_string),
        text: Some(text),
        timestamp: Some(info),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use flate2::Compression;
    use flate2::write::{GzEncoder, ZlibEncoder};
    use lz4_flex::block::compress_prepend_size;
    use lz4_flex::frame::FrameEncoder as Lz4FrameEncoder;
    use prost::Message;
    use serde_json::json;
    use snap::raw::Encoder as SnapRawEncoder;
    use snap::write::FrameEncoder as SnapFrameEncoder;

    use super::*;
    use crate::codec::compression::XERIAL_SNAPPY_MAGIC;
    use crate::codec::format::{NoopViewer, ViewerKind};

    #[derive(Clone, PartialEq, Message)]
    struct TestProto {
        #[prost(int32, tag = "1")]
        id: i32,
        #[prost(string, tag = "2")]
        name: String,
    }

    struct StubCustomViewer {
        has_proto: bool,
        expected_proto_bytes: Option<Vec<u8>>,
        proto_reply: Option<Result<Option<String>, CoreViewerFailure>>,
        script_reply: Option<Result<Option<String>, CoreViewerFailure>>,
    }

    impl CustomViewer for StubCustomViewer {
        fn has_proto_binding(&self) -> bool {
            self.has_proto
        }

        fn decode_proto(&self, bytes: &[u8]) -> Result<Option<String>, CoreViewerFailure> {
            if let Some(expected) = &self.expected_proto_bytes
                && bytes != expected.as_slice()
            {
                return Ok(None);
            }
            match &self.proto_reply {
                Some(Ok(val)) => Ok(val.clone()),
                Some(Err(err)) => Err(err.clone()),
                None => Ok(None),
            }
        }

        fn decode_script(&self, _bytes: &[u8]) -> Result<Option<String>, CoreViewerFailure> {
            match &self.script_reply {
                Some(Ok(val)) => Ok(val.clone()),
                Some(Err(err)) => Err(err.clone()),
                None => Ok(None),
            }
        }
    }

    #[test]
    fn text_encodings_and_noise_rejection_work_uniformly() {
        let jwt_raw = b"eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MiJ9.c2ln";
        let res = decode_value(jwt_raw, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.format, DataFormat::Jwt);
        assert!(res.is_json);
        assert!(res.text.as_deref().unwrap_or("").contains("\"sub\": \"42\""));

        let php_raw = br#"a:1:{s:4:"name";s:5:"zedis";}"#;
        let res = decode_value(php_raw, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.format, DataFormat::PhpSerialized);
        assert!(res.text.as_deref().unwrap_or("").contains("\"name\": \"zedis\""));

        let url_raw = b"name=Zh%C3%A9+Li&page=2";
        let res = decode_value(url_raw, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.format, DataFormat::UrlEncoded);
        assert!(res.text.as_deref().unwrap_or("").contains("\"name\": \"Zhé Li\""));

        let b64_json = decode_value(
            b"eyJpZCI6IDcsICJvayI6IHRydWV9",
            DecodeFormat::Auto,
            1000,
            true,
            &NoopViewer,
        );
        assert_eq!(b64_json.format, DataFormat::Base64);
        assert!(b64_json.text.as_deref().unwrap_or("").contains("\"id\": 7"));

        for token in [
            &b"5d41402abc4b2a76b9719d911017c592"[..],
            b"kQ2hvbmcgc2VjcmV0IGtleQ3fa8m1",
            b"just a sentence with spaces",
        ] {
            let res = decode_value(token, DecodeFormat::Auto, 1000, true, &NoopViewer);
            assert_eq!(res.format, DataFormat::Text, "{}", String::from_utf8_lossy(token));
            assert_eq!(res.text.as_deref(), std::str::from_utf8(token).ok());
        }
    }

    #[test]
    fn binary_serializations_two_layer_peeling_and_raw_proto_work() {
        let cbor_map: &[u8] = &[0xa2, 0x62, b'i', b'd', 0x07, 0x62, b'o', b'k', 0xf5];
        let res = decode_value(cbor_map, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.format, DataFormat::Cbor);
        assert_eq!(res.mime.as_deref(), Some("application/cbor"));
        assert!(res.text.as_deref().unwrap_or("").contains("\"id\": 7"));

        // GZIP wrapping MessagePack
        let packed = rmp_serde::to_vec(&json!({"user": "alice", "n": 42})).expect("msgpack");
        let mut gz_mp = GzEncoder::new(Vec::new(), Compression::fast());
        gz_mp.write_all(&packed).expect("gz mp");
        let gz_mp = gz_mp.finish().expect("finish gz mp");
        let res = decode_value(&gz_mp, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.format, DataFormat::Preview);
        assert_eq!(res.mime.as_deref(), Some("gzip → messagepack"));
        assert!(res.text.as_deref().unwrap_or("").contains("\"user\": \"alice\""));

        // ZSTD raw block wrapping CBOR
        let mut zstd_frame = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x00];
        let hdr = 1_u32 | ((cbor_map.len() as u32) << 3);
        zstd_frame.extend_from_slice(&[
            (hdr & 0xff) as u8,
            ((hdr >> 8) & 0xff) as u8,
            ((hdr >> 16) & 0xff) as u8,
        ]);
        zstd_frame.extend_from_slice(cbor_map);
        let res = decode_value(&zstd_frame, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.format, DataFormat::Preview);
        assert_eq!(res.mime.as_deref(), Some("zstd → cbor"));

        // Snappy framed wrapping BSON
        let bson_doc: &[u8] = &[0x0c, 0, 0, 0, 0x10, b'n', 0, 1, 0, 0, 0, 0];
        let mut sn_f = Vec::new();
        {
            let mut enc = SnapFrameEncoder::new(&mut sn_f);
            enc.write_all(bson_doc).expect("snappy bson");
        }
        let res = decode_value(&sn_f, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.format, DataFormat::Preview);
        assert_eq!(res.mime.as_deref(), Some("snappy → bson"));

        // Base64 wrapping GZIP wrapping JSON (2 layers)
        let mut gz_json = GzEncoder::new(Vec::new(), Compression::fast());
        gz_json.write_all(br#"{"nested":true}"#).expect("gz json");
        let gz_json = gz_json.finish().expect("finish gz json");
        let b64_gz_json = BASE64.encode(&gz_json);
        let res = decode_value(b64_gz_json.as_bytes(), DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.format, DataFormat::Base64);
        assert_eq!(res.mime.as_deref(), Some("base64 → gzip → json"));
        assert_eq!(res.json_doc, Some(json!({"nested": true})));

        // Zlib + false-positive zlib
        let mut zl = ZlibEncoder::new(Vec::new(), Compression::fast());
        zl.write_all(br#"{"zlib":1}"#).expect("zl");
        let res = decode_value(
            &zl.finish().expect("finish zl"),
            DecodeFormat::Auto,
            1000,
            true,
            &NoopViewer,
        );
        assert_eq!(res.mime.as_deref(), Some("zlib → json"));

        let fake_zl = decode_value(
            b"\x78\x9cnot really zlib stream",
            DecodeFormat::Auto,
            1000,
            true,
            &NoopViewer,
        );
        assert_eq!(fake_zl.format, DataFormat::Bytes);

        // Xerial Snappy + LZ4 frame + LZ4 block + raw protobuf
        let chunk = SnapRawEncoder::new().compress_vec(br#"{"x":3}"#).expect("chunk");
        let mut xerial = Vec::new();
        xerial.extend_from_slice(&XERIAL_SNAPPY_MAGIC);
        xerial.extend_from_slice(&1u32.to_be_bytes());
        xerial.extend_from_slice(&1u32.to_be_bytes());
        xerial.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
        xerial.extend_from_slice(&chunk);
        let res = decode_value(&xerial, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.mime.as_deref(), Some("snappy → json"));

        let mut lz4_f = Vec::new();
        {
            let mut enc = Lz4FrameEncoder::new(&mut lz4_f);
            enc.write_all(br#"{"lz4f":2}"#).expect("lz4f");
            enc.finish().expect("finish lz4f");
        }
        assert_eq!(
            decode_value(&lz4_f, DecodeFormat::Auto, 1000, true, &NoopViewer)
                .mime
                .as_deref(),
            Some("lz4 → json")
        );

        let lz4_b = compress_prepend_size(&"zedis ".repeat(64).into_bytes());
        let res = decode_value(&lz4_b, DecodeFormat::Auto, 4096, true, &NoopViewer);
        assert_eq!(res.format, DataFormat::Preview);
        assert!(res.text.as_deref().unwrap_or("").starts_with("zedis "));

        let pb_bytes = TestProto {
            id: 150,
            name: "abctestdata".to_string(),
        }
        .encode_to_vec();
        let res = decode_value(&pb_bytes, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.format, DataFormat::ProtobufRaw);
        assert!(res.text.as_deref().unwrap_or("").contains("\"1\": 150"));

        // GZIP wrapping Hessian2 Dubbo POJO (C + 0x60)
        let mut h2 = vec![b'C', 0x0e];
        h2.extend_from_slice(b"com.acme.Order");
        h2.extend_from_slice(&[0x91, 0x02, b'i', b'd', 0x60, 0x97]);
        let mut gz_h2 = GzEncoder::new(Vec::new(), Compression::fast());
        gz_h2.write_all(&h2).expect("gz h2");
        let res = decode_value(
            &gz_h2.finish().expect("finish gz h2"),
            DecodeFormat::Auto,
            1000,
            true,
            &NoopViewer,
        );
        assert_eq!(res.format, DataFormat::Preview);
        assert_eq!(res.mime.as_deref(), Some("gzip → hessian2"));
        assert!(res.text.as_deref().unwrap_or("").contains("\"id\": 7"));
    }

    #[test]
    fn wrapped_images_are_decoded_under_auto_with_inner_bytes() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&[0u8; 16]);
        let b64_png = BASE64.encode(&png);
        let res = decode_value(b64_png.as_bytes(), DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.format, DataFormat::Png);
        assert_eq!(res.mime.as_deref(), Some("base64 → png"));
        assert_eq!(res.decoded_bytes.as_deref(), Some(png.as_slice()));

        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><circle r="5"/></svg>"#;
        let mut gz_svg = GzEncoder::new(Vec::new(), Compression::fast());
        gz_svg.write_all(svg).expect("gz svg");
        let res = decode_value(
            &gz_svg.finish().expect("finish gz svg"),
            DecodeFormat::Auto,
            1000,
            true,
            &NoopViewer,
        );
        assert_eq!(res.format, DataFormat::Svg);
        assert_eq!(res.mime.as_deref(), Some("gzip → svg"));
        assert_eq!(res.decoded_bytes.as_deref(), Some(&svg[..]));
    }

    #[test]
    fn custom_viewer_seam_handles_wrapped_proto_and_failure_suppression() {
        let pb_bytes = TestProto {
            id: 150,
            name: "abctestdata".to_string(),
        }
        .encode_to_vec();
        let mut gz_pb = GzEncoder::new(Vec::new(), Compression::fast());
        gz_pb.write_all(&pb_bytes).expect("gz pb");
        let gz_pb = gz_pb.finish().expect("finish gz pb");

        let ok_viewer = StubCustomViewer {
            has_proto: true,
            expected_proto_bytes: Some(pb_bytes.clone()),
            proto_reply: Some(Ok(Some(r#"{"id":7}"#.to_string()))),
            script_reply: None,
        };
        let res = decode_value(&gz_pb, DecodeFormat::Auto, 1000, true, &ok_viewer);
        assert_eq!(res.format, DataFormat::Preview);
        assert_eq!(res.mime.as_deref(), Some("gzip → protobuf"));
        assert_eq!(res.viewer_hit, Some(ViewerKind::Proto));
        assert!(res.is_json);
        assert_eq!(res.json_doc, Some(json!({"id": 7})));

        let b64_pb = BASE64.encode(&pb_bytes);
        let res = decode_value(b64_pb.as_bytes(), DecodeFormat::Auto, 1000, true, &ok_viewer);
        assert_eq!(res.format, DataFormat::Base64);
        assert_eq!(res.mime.as_deref(), Some("base64 → protobuf"));
        assert_eq!(res.viewer_hit, Some(ViewerKind::Proto));
        assert!(res.is_json);
        assert_eq!(res.json_doc, Some(json!({"id": 7})));

        let script_viewer = StubCustomViewer {
            has_proto: false,
            expected_proto_bytes: None,
            proto_reply: None,
            script_reply: Some(Ok(Some(r#"{"script":true}"#.to_string()))),
        };
        let res = decode_value(b"abc", DecodeFormat::Auto, 1000, true, &script_viewer);
        assert_eq!(res.format, DataFormat::Script);
        assert_eq!(res.viewer_hit, Some(ViewerKind::Script));
        assert!(res.is_json);

        // When a bound proto rule fails, raw-protobuf fallback is suppressed and viewer_failure surfaces.
        let fail_viewer = StubCustomViewer {
            has_proto: true,
            expected_proto_bytes: None,
            proto_reply: Some(Err(CoreViewerFailure::new(
                ViewerKind::Proto,
                "user-proto",
                "Invalid: bad wire",
            ))),
            script_reply: None,
        };
        let res = decode_value(&pb_bytes, DecodeFormat::Auto, 1000, true, &fail_viewer);
        assert_eq!(res.format, DataFormat::Bytes);
        assert_eq!(res.viewer_hit, None);
        let failure = res.viewer_failure.expect("failure preserved");
        assert_eq!(failure.kind, ViewerKind::Proto);
        assert_eq!(failure.error, "bad wire");
    }

    #[test]
    fn scalar_decodings_do_not_set_is_json_and_manual_url_scalar_stays_unquoted() {
        // Scalar PHP / CBOR / MsgPack must not claim is_json or json_doc.
        let php_scalar = decode_value(b"i:42;", DecodeFormat::PhpSerialized, 1000, true, &NoopViewer);
        assert_eq!(php_scalar.format, DataFormat::PhpSerialized);
        assert_eq!(php_scalar.text.as_deref(), Some("42"));
        assert!(!php_scalar.is_json);
        assert!(php_scalar.json_doc.is_none());

        // Auto-decoded CBOR scalar integer (via self-described CBOR tag)
        let cbor_auto = decode_value(
            &[0xd9, 0xd9, 0xf7, 0x18, 0x2a],
            DecodeFormat::Auto,
            1000,
            true,
            &NoopViewer,
        );
        assert_eq!(cbor_auto.format, DataFormat::Cbor);
        assert_eq!(cbor_auto.text.as_deref(), Some("42"));
        assert!(!cbor_auto.is_json);
        assert!(cbor_auto.json_doc.is_none());

        let mp_scalar = rmp_serde::to_vec(&json!(123)).expect("msgpack scalar");
        let mp_manual = decode_value(&mp_scalar, DecodeFormat::MessagePack, 1000, true, &NoopViewer);
        assert_eq!(mp_manual.format, DataFormat::MessagePack);
        assert!(!mp_manual.is_json);
        assert!(mp_manual.json_doc.is_none());

        // Structured objects/arrays keep is_json and json_doc.
        let mp_obj = rmp_serde::to_vec(&json!({"a": 1})).expect("msgpack obj");
        let mp_obj_res = decode_value(&mp_obj, DecodeFormat::MessagePack, 1000, true, &NoopViewer);
        assert!(mp_obj_res.is_json);
        assert_eq!(mp_obj_res.json_doc, Some(json!({"a": 1})));

        // Manual URL-encoded scalar string must not be JSON-quoted.
        let url_scalar = decode_value(b"hello%20world", DecodeFormat::UrlEncoded, 1000, true, &NoopViewer);
        assert_eq!(url_scalar.format, DataFormat::UrlEncoded);
        assert_eq!(url_scalar.text.as_deref(), Some("hello world"));
        assert!(!url_scalar.is_json);
        assert!(url_scalar.json_doc.is_none());

        // Structured URL-encoded query still yields JSON object.
        let url_obj = decode_value(b"a=1&b=2", DecodeFormat::UrlEncoded, 1000, true, &NoopViewer);
        assert_eq!(url_obj.format, DataFormat::UrlEncoded);
        assert!(url_obj.is_json);
        assert_eq!(url_obj.json_doc, Some(json!({"a": "1", "b": "2"})));
    }

    #[test]
    fn auto_decode_reads_all_members_of_multi_member_gzip() {
        let mut gz1 = GzEncoder::new(Vec::new(), Compression::fast());
        gz1.write_all(br#"{"part":1,"#).expect("gz1");
        let mut combined = gz1.finish().expect("finish gz1");

        let mut gz2 = GzEncoder::new(Vec::new(), Compression::fast());
        gz2.write_all(br#""ok":true}"#).expect("gz2");
        combined.extend_from_slice(&gz2.finish().expect("finish gz2"));

        let res = decode_value(&combined, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.format, DataFormat::Preview);
        assert_eq!(res.mime.as_deref(), Some("gzip → json"));
        assert!(res.is_json);
        assert_eq!(res.json_doc, Some(json!({"part": 1, "ok": true})));
    }

    #[test]
    fn huge_json_clips_long_strings_and_clears_json_doc() {
        let huge = "a".repeat(200);
        let raw = format!(r#"{{"big":"{huge}"}}"#);
        let res = decode_value(raw.as_bytes(), DecodeFormat::Auto, 64, true, &NoopViewer);
        assert_eq!(res.format, DataFormat::Preview);
        assert_eq!(res.inner_format, DataFormat::Json);
        assert!(res.truncated);
        assert!(res.layers.is_empty());
        assert!(res.is_json);
        assert!(res.json_doc.is_none());
        assert!(res.text.as_deref().unwrap_or("").contains("...(Total 200 chars"));
    }

    #[test]
    fn exposes_exact_wrapper_layers_and_propagates_truncation() {
        // 1) Gzip wrapping clipped JSON -> truncated = true, layers = [Gzip], inner_format = Json
        let huge = "a".repeat(200);
        let raw_json = format!(r#"{{"big":"{huge}"}}"#);
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(raw_json.as_bytes()).expect("gz");
        let gz = gz.finish().expect("finish gz");
        let res = decode_value(&gz, DecodeFormat::Auto, 64, true, &NoopViewer);
        assert_eq!(res.layers, vec![WrapperLayer::Gzip]);
        assert_eq!(res.inner_format, DataFormat::Json);
        assert!(res.truncated);

        // 2) Compressed stream exceeding MAX_DECOMPRESSED_BYTES -> truncated = true
        let mut big_gz = GzEncoder::new(Vec::new(), Compression::fast());
        big_gz
            .write_all(&vec![b'a'; MAX_DECOMPRESSED_BYTES + 128])
            .expect("big gz");
        let big_gz = big_gz.finish().expect("finish big gz");
        let res = decode_value(&big_gz, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.layers, vec![WrapperLayer::Gzip]);
        assert_eq!(res.inner_format, DataFormat::Text);
        assert!(res.truncated);

        // 3) Snappy framed vs xerial distinction
        let mut sn_f = Vec::new();
        {
            let mut enc = SnapFrameEncoder::new(&mut sn_f);
            enc.write_all(br#"{"ok":true}"#).expect("snappy framed");
        }
        let res = decode_value(&sn_f, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.layers, vec![WrapperLayer::SnappyFramed]);
        assert_eq!(res.inner_format, DataFormat::Json);
        assert!(!res.truncated);

        let chunk = SnapRawEncoder::new().compress_vec(br#"{"x":3}"#).expect("chunk");
        let mut xerial = Vec::new();
        xerial.extend_from_slice(&XERIAL_SNAPPY_MAGIC);
        xerial.extend_from_slice(&1u32.to_be_bytes());
        xerial.extend_from_slice(&1u32.to_be_bytes());
        xerial.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
        xerial.extend_from_slice(&chunk);
        let res = decode_value(&xerial, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.layers, vec![WrapperLayer::SnappyXerial]);
        assert_eq!(res.inner_format, DataFormat::Json);
        assert!(!res.truncated);

        // 4) LZ4 frame vs block distinction
        let mut lz4_f = Vec::new();
        {
            let mut enc = Lz4FrameEncoder::new(&mut lz4_f);
            enc.write_all(br#"{"lz4f":2}"#).expect("lz4f");
            enc.finish().expect("finish lz4f");
        }
        let res = decode_value(&lz4_f, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.layers, vec![WrapperLayer::Lz4Frame]);
        assert_eq!(res.inner_format, DataFormat::Json);

        let lz4_b = compress_prepend_size(br#"{"lz4b":1}"#);
        let res = decode_value(&lz4_b, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(res.layers, vec![WrapperLayer::Lz4Block]);
        assert_eq!(res.inner_format, DataFormat::Json);
    }
}
