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

//! String-value loading and GUI adapter connecting [`zedis_core::codec`] to
//! [`ProtoManager`], desktop [`ScriptManager`], and configured display timezones.

use super::value::{DataFormat, DecodedView, RedisBytesValue, ViewMode, ViewerFailure, ViewerKind, WrapperLayer};
#[cfg(not(target_family = "wasm"))]
use crate::db::ScriptManager;
use crate::db::{ProtoManager, ViewAsRuleManager};
use crate::helpers::{configured_time_zone, format_datetime_in, format_datetime_other_zone};
use crate::{
    connection::{ServerDb, string_get, string_range},
    error::Error,
};
use bytes::Bytes;
use gpui::SharedString;
use jiff::Timestamp;
use tracing::warn;
use zedis_core::codec::{
    CoreViewerFailure, CustomViewer, DecodeFormat, DecodedValue, NoopViewer, TimestampInfo, decode_value,
    layer_is_encodable, layers_compatible,
};

type Result<T, E = Error> = std::result::Result<T, E>;

/// GUI-layer [`CustomViewer`] adapter wiring [`ProtoManager`] schemas and
/// (on desktop) [`ScriptManager`] rules into [`zedis_core::codec::decode_value`].
pub(crate) struct ConfiguredViewer<'a> {
    pub(crate) server_id: &'a str,
    pub(crate) key: &'a str,
    pub(crate) allow_script: bool,
}

impl CustomViewer for ConfiguredViewer<'_> {
    fn has_proto_binding(&self) -> bool {
        !self.server_id.is_empty()
            && !self.key.is_empty()
            && ProtoManager::match_key_to_name(self.server_id, self.key).is_some()
    }

    fn decode_proto(&self, bytes: &[u8]) -> std::result::Result<Option<String>, CoreViewerFailure> {
        if self.server_id.is_empty() || self.key.is_empty() {
            return Ok(None);
        }
        let Some(id) = ProtoManager::match_key_to_name(self.server_id, self.key) else {
            return Ok(None);
        };
        match ProtoManager::decode_data(&id, bytes) {
            Ok(decoded) => Ok(Some(decoded)),
            Err(e) => {
                warn!(id, key = self.key, error = %e, "proto binding could not decode the value, falling back");
                let rule = ProtoManager::get_proto(&id).map_or(id, |config| config.name);
                Err(CoreViewerFailure::new(ViewerKind::Proto, rule, &e.to_string()))
            }
        }
    }

    fn decode_script(&self, bytes: &[u8]) -> std::result::Result<Option<String>, CoreViewerFailure> {
        if !self.allow_script || self.server_id.is_empty() || self.key.is_empty() {
            return Ok(None);
        }
        execute_script_viewer(self.server_id, self.key, bytes)
    }
}

#[cfg(not(target_family = "wasm"))]
fn execute_script_viewer(
    server_id: &str,
    key: &str,
    data: &[u8],
) -> std::result::Result<Option<String>, CoreViewerFailure> {
    let Some(id) = ScriptManager::match_key_to_id(server_id, key) else {
        return Ok(None);
    };
    match ScriptManager::execute(&id, key, data) {
        Ok(output) => Ok(Some(output)),
        Err(e) => {
            warn!(
                id,
                key,
                error = %e,
                "script viewer failed, falling back to native formatting"
            );
            let rule = ScriptManager::get(&id).map_or(id, |config| config.name);
            Err(CoreViewerFailure::new(ViewerKind::Script, rule, &e.to_string()))
        }
    }
}

#[cfg(target_family = "wasm")]
fn execute_script_viewer(
    _server_id: &str,
    _key: &str,
    _data: &[u8],
) -> std::result::Result<Option<String>, CoreViewerFailure> {
    Ok(None)
}

/// Returns `true` when `(server_id, key)` matches an enabled desktop script viewer.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn has_script_viewer(server_id: &str, key: &str) -> bool {
    !server_id.is_empty() && !key.is_empty() && ScriptManager::match_key_to_id(server_id, key).is_some()
}

#[cfg(target_family = "wasm")]
pub(crate) fn has_script_viewer(_server_id: &str, _key: &str) -> bool {
    false
}

/// Returns `true` when auto-detected wrappers are exact-inverse encodable,
/// untruncated, and wrap UTF-8 text (ADR 8 amendment).
pub(crate) fn is_wrapper_editable(
    effective: DecodeFormat,
    view_as_error: Option<&SharedString>,
    truncated: bool,
    layers: &[WrapperLayer],
    inner_format: DataFormat,
) -> bool {
    effective == DecodeFormat::Auto
        && view_as_error.is_none()
        && !truncated
        && !layers.is_empty()
        && layers.iter().all(layer_is_encodable)
        && inner_format.is_utf8_text()
}

/// Converts a core [`DecodedValue`] into GUI [`DecodedView`], formatting Unix
/// timestamps using the user's configured local/UTC display zone.
pub(crate) fn into_decoded_view(decoded: DecodedValue) -> DecodedView {
    let text = if let Some(ref ts) = decoded.timestamp {
        format_timestamp_info(ts).or_else(|| decoded.text.map(SharedString::from))
    } else {
        decoded.text.map(SharedString::from)
    };
    DecodedView {
        format: decoded.format,
        mime: decoded.mime.map(SharedString::from),
        text,
        decoded_bytes: decoded.decoded_bytes.map(Bytes::from),
        json_doc: decoded.json_doc,
        is_json: decoded.is_json,
        vector_stats: decoded.vector_stats,
        view_as_error: decoded.view_as_error.map(SharedString::from),
        viewer_failure: decoded.viewer_failure.map(ViewerFailure::from),
        viewer_hit: decoded.viewer_hit,
        layers: decoded.layers,
        inner_format: decoded.inner_format,
        truncated: decoded.truncated,
        wrapper_editable: false,
        script_editable: false,
    }
}

/// Decodes `data` for one-off UI read-only previews (bitmaps, pub/sub payloads,
/// and non-custom-viewer call sites) through the shared core pipeline.
pub fn detect_and_decode(data: &[u8], max_truncate_length: usize) -> (DataFormat, SharedString) {
    let decoded = decode_value(data, DecodeFormat::Auto, max_truncate_length, false, &NoopViewer);
    let text = match decoded.text {
        Some(text) => SharedString::from(text),
        None => SharedString::new(String::from_utf8_lossy(data)),
    };
    (decoded.format, text)
}

impl RedisBytesValue {
    /// Runs full auto-detection (with persisted `ViewAsRule` and Proto/script viewers)
    /// on [`Self::bytes`].
    pub fn detect_and_update(&mut self, server_id: &str, key: &str, max_truncate_length: usize) {
        self.apply_view_as_override(server_id, key, None, max_truncate_length);
    }

    /// Re-decodes [`Self::bytes`] using an explicit `"View as"` format (`Auto`
    /// clears session override and re-evaluates rule + auto pipeline).
    pub fn apply_view_as(&mut self, server_id: &str, key: &str, format: DecodeFormat, max_truncate_length: usize) {
        let override_opt = (format != DecodeFormat::Auto).then_some(format);
        self.apply_view_as_override(server_id, key, override_opt, max_truncate_length);
    }

    /// Re-decodes [`Self::bytes`] with an explicit session override (`Some(...)`
    /// wins over persisted [`ViewAsRuleManager`] bindings; `None` falls back to rule
    /// -> proto/script -> auto-detect).
    pub fn apply_view_as_override(
        &mut self,
        server_id: &str,
        key: &str,
        session_override: Option<DecodeFormat>,
        max_truncate_length: usize,
    ) {
        let rule_format = ViewAsRuleManager::match_format(server_id, key);
        let effective = session_override.or(rule_format).unwrap_or(DecodeFormat::Auto);
        if effective == DecodeFormat::Auto {
            self.text = None;
        } else if session_override.is_some() && self.view_mode == ViewMode::Hex {
            self.view_mode = ViewMode::Auto;
        }
        self.view_as_override = session_override;
        self.view_as_rule = rule_format;
        self.view_as = effective;
        if self.bytes.is_empty() && effective == DecodeFormat::Auto {
            self.view_as_error = None;
            self.vector_stats = None;
            self.decoded_bytes = None;
            self.viewer_failure = None;
            self.script_editable = false;
            self.wrapper_layers.clear();
            self.inner_format = DataFormat::Bytes;
            self.wrapper_editable = false;
            return;
        }

        let viewer = ConfiguredViewer {
            server_id,
            key,
            allow_script: true,
        };
        let view = into_decoded_view(decode_value(
            self.bytes.as_ref(),
            effective,
            max_truncate_length,
            true,
            &viewer,
        ));
        self.format = view.format;
        self.mime = view.mime;
        self.text = view.text;
        self.decoded_bytes = view.decoded_bytes;
        self.vector_stats = view.vector_stats;
        self.view_as_error = view.view_as_error;
        self.viewer_failure = view.viewer_failure;
        self.wrapper_layers = view.layers;
        self.inner_format = view.inner_format;
        self.script_editable = effective == DecodeFormat::Auto
            && self.format == DataFormat::Script
            && script_viewer_has_encoder(server_id, key);
        self.wrapper_editable = is_wrapper_editable(
            effective,
            self.view_as_error.as_ref(),
            view.truncated,
            &self.wrapper_layers,
            self.inner_format,
        );
    }

    /// Decodes a historical byte snapshot when `self` is in `Auto`
    /// `wrapper_editable` mode, returning `Some(decoded_text)` only when the
    /// snapshot decodes untruncated with a compatible wrapper chain and UTF-8
    /// text inner format.
    pub(crate) fn decode_compatible_wrapped_bytes(
        &self,
        server_id: &str,
        key: &str,
        raw: &[u8],
        max_truncate_length: usize,
    ) -> Option<SharedString> {
        let viewer = ConfiguredViewer {
            server_id,
            key,
            allow_script: true,
        };
        let decoded = decode_value(raw, DecodeFormat::Auto, max_truncate_length, true, &viewer);
        if decoded.truncated
            || decoded.viewer_hit.is_some()
            || !decoded.inner_format.is_utf8_text()
            || !layers_compatible(&self.wrapper_layers, &decoded.layers)
        {
            return None;
        }
        decoded.text.map(SharedString::from)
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

/// Up to `len` bytes of a string starting at `offset`, as its preview shows
/// them, plus `(total_len, actual_offset)`.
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
/// against `edited_text`, returning the encoded raw bytes plus freshly decoded text.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn encode_with_script_viewer(
    server_id: &str,
    key: &str,
    edited_text: &str,
) -> Result<(Vec<u8>, Option<SharedString>)> {
    let encoded = ScriptManager::encode_for_key(server_id, key, edited_text)?;
    let redecoded = execute_script_viewer(server_id, key, &encoded)
        .ok()
        .flatten()
        .map(SharedString::from);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_ui;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use gpui::TestAppContext;
    use snap::raw::Encoder as SnapRawEncoder;
    use std::io::Write;
    use zedis_core::codec::compression::{MAX_DECOMPRESSED_BYTES, XERIAL_SNAPPY_MAGIC};
    use zedis_core::codec::{WrapperLayer, encode_layers};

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
        let full = "你好世界hello".as_bytes();
        let (text_chunk, actual_offset) = preview_bytes_value_at(full[1..11].to_vec(), 1);
        assert_eq!(text_chunk.format, DataFormat::Text);
        assert_eq!(actual_offset, 3);
        assert_eq!(text_chunk.bytes.as_ref(), "好世".as_bytes());

        let (bin_chunk, bin_offset) = preview_bytes_value_at(vec![0x80, 0xff, 0x00, 0xfe], 256);
        assert_eq!(bin_chunk.format, DataFormat::Bytes);
        assert_eq!(bin_offset, 256);
        assert_eq!(bin_chunk.bytes.as_ref(), &[0x80, 0xff, 0x00, 0xfe]);
    }

    #[test]
    fn gzip_wrapped_protobuf_and_manual_view_as_adapter_work() {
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

        // Bound proto rule failure surfaces ViewerFailure with stripped "Invalid: " prefix.
        let mut bad_val = RedisBytesValue {
            bytes: Bytes::from_static(&[0x08, 0x96, 0x01, 0x12, 0x07, 0x0a, 0x03, b'a', b'b', b'c', 0x10, 0x05]),
            ..Default::default()
        };
        bad_val.detect_and_update("srv-gz-pb", "pb:gz:bad", 1000);
        assert_ne!(bad_val.format, DataFormat::ProtobufRaw);

        // Manual View as keeps decoded payload read-only & surfaces errors.
        bad_val.apply_view_as("srv-none", "item:raw", DecodeFormat::Json, 1000);
        assert!(bad_val.view_as_error.is_some());
        assert!(!bad_val.is_text_editable());
        bad_val.apply_view_as("srv-none", "item:raw", DecodeFormat::Auto, 1000);
        assert!(bad_val.view_as_error.is_none());
        assert_eq!(bad_val.format, DataFormat::ProtobufRaw);
    }

    #[test]
    fn precedence_prefers_session_override_over_rule_over_proto_over_auto() {
        use super::super::value::init_test_db;
        use crate::db::{MatchMode, ProtoConfig, ViewAsRuleManager};

        init_test_db();
        let srv = "srv-precedence";
        let key = "pb:prec:1";
        ProtoManager::upsert_proto(
            "prec-proto",
            ProtoConfig {
                server_id: srv.to_string(),
                name: "prec".to_string(),
                match_pattern: "pb:prec:".to_string(),
                mode: MatchMode::Prefix,
                includes: None,
                content: Some("syntax = \"proto3\"; message Prec { string msg = 1; }".to_string()),
                target_message: Some("Prec".to_string()),
            },
        )
        .expect("proto");
        // Base64-encoded JSON {"v":1} -> proto cannot parse valid base64 JSON text as `msg`,
        // while manual rule `Base64` decodes `{"v": 1}` cleanly and manual session `Json` tries JSON.
        let mut val = RedisBytesValue {
            bytes: Bytes::from_static(b"eyJ2IjoxfQ=="),
            ..Default::default()
        };
        let rule_id =
            ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "pb:prec:", DecodeFormat::Base64).expect("rule");

        // 1) Matched persisted ViewAsRule beats proto viewer and auto-detect (stays read-only).
        val.detect_and_update(srv, key, 1000);
        assert_eq!(val.view_as, DecodeFormat::Base64);
        assert_eq!(val.view_as_rule, Some(DecodeFormat::Base64));
        assert!(val.view_as_override.is_none());
        assert!(!val.is_text_editable());
        assert!(val.text.as_deref().unwrap_or("").contains("\"v\": 1"));

        // 2) Manual session override beats persisted ViewAsRule.
        val.apply_view_as_override(srv, key, Some(DecodeFormat::ProtobufRaw), 1000);
        assert_eq!(val.view_as, DecodeFormat::ProtobufRaw);
        assert_eq!(val.view_as_override, Some(DecodeFormat::ProtobufRaw));
        assert!(val.view_as_error.is_some());

        // 3) Manual session override `Some(Auto)` bypasses persisted rule to run proto > auto-detect.
        val.apply_view_as_override(srv, key, Some(DecodeFormat::Auto), 1000);
        assert_eq!(val.view_as, DecodeFormat::Auto);
        assert!(val.viewer_failure.is_some());

        // 4) Deleting persisted rule + clearing override returns cleanly to proto > auto-detect.
        ViewAsRuleManager::delete(&rule_id).expect("delete rule");
        val.detect_and_update(srv, key, 1000);
        assert_eq!(val.view_as, DecodeFormat::Auto);
        assert_eq!(val.view_as_rule, None);
    }

    #[gpui::test]
    fn wrapper_editability_distinguishes_exact_inverse_from_readonly_formats(cx: &mut TestAppContext) {
        init_ui(cx);

        // 1) gzip + JSON -> editable
        let gz_json = encode_layers(&[WrapperLayer::Gzip], br#"{"ok":true}"#).expect("encode gz json");
        let mut val = RedisBytesValue {
            bytes: Bytes::from(gz_json),
            ..Default::default()
        };
        val.detect_and_update("srv-wrap", "k:gz:json", 1000);
        assert!(val.wrapper_editable);
        assert!(val.is_text_editable());
        assert_eq!(val.wrapper_layers, vec![WrapperLayer::Gzip]);
        assert_eq!(val.inner_format, DataFormat::Json);

        // Switching to ViewMode::Plain keeps wrapper bytes safe from double-encoding.
        val.view_mode = ViewMode::Plain;
        assert!(!val.is_text_editable());
        val.view_mode = ViewMode::Auto;
        assert!(val.is_text_editable());

        // 2) Truncated JSON string inside gzip -> NOT editable
        let huge = "x".repeat(200);
        let clipped_json = format!(r#"{{"big":"{huge}"}}"#);
        let gz_clipped = encode_layers(&[WrapperLayer::Gzip], clipped_json.as_bytes()).expect("encode gz clipped");
        let mut truncated_json_val = RedisBytesValue {
            bytes: Bytes::from(gz_clipped),
            ..Default::default()
        };
        truncated_json_val.detect_and_update("srv-wrap", "k:gz:clipped", 64);
        assert!(!truncated_json_val.wrapper_editable);
        assert!(!truncated_json_val.is_text_editable());

        // 3) Stream exceeding MAX_DECOMPRESSED_BYTES -> NOT editable
        let mut huge_gz = GzEncoder::new(Vec::new(), Compression::fast());
        huge_gz
            .write_all(&vec![b'a'; MAX_DECOMPRESSED_BYTES + 64])
            .expect("write huge");
        let mut truncated_stream_val = RedisBytesValue {
            bytes: Bytes::from(huge_gz.finish().expect("finish huge")),
            ..Default::default()
        };
        truncated_stream_val.detect_and_update("srv-wrap", "k:gz:stream_cap", 1000);
        assert!(!truncated_stream_val.wrapper_editable);
        assert!(!truncated_stream_val.is_text_editable());

        // 4) MessagePack (raw & gzip-wrapped) -> NOT editable
        let msgpack_bytes = rmp_serde::to_vec(&serde_json::json!({"user": "alice"})).expect("msgpack");
        let mut mp_val = RedisBytesValue {
            bytes: Bytes::from(msgpack_bytes.clone()),
            ..Default::default()
        };
        mp_val.detect_and_update("srv-wrap", "k:mp", 1000);
        assert!(!mp_val.wrapper_editable);
        assert!(!mp_val.is_text_editable());

        let gz_mp = encode_layers(&[WrapperLayer::Gzip], &msgpack_bytes).expect("encode gz mp");
        let mut gz_mp_val = RedisBytesValue {
            bytes: Bytes::from(gz_mp),
            ..Default::default()
        };
        gz_mp_val.detect_and_update("srv-wrap", "k:gz:mp", 1000);
        assert!(!gz_mp_val.wrapper_editable);
        assert!(!gz_mp_val.is_text_editable());

        // 5) Xerial Snappy -> NOT editable
        let chunk = SnapRawEncoder::new().compress_vec(br#"{"x":3}"#).expect("xerial chunk");
        let mut xerial = Vec::new();
        xerial.extend_from_slice(&XERIAL_SNAPPY_MAGIC);
        xerial.extend_from_slice(&1u32.to_be_bytes());
        xerial.extend_from_slice(&1u32.to_be_bytes());
        xerial.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
        xerial.extend_from_slice(&chunk);
        let mut xerial_val = RedisBytesValue {
            bytes: Bytes::from(xerial),
            ..Default::default()
        };
        xerial_val.detect_and_update("srv-wrap", "k:xerial", 1000);
        assert_eq!(xerial_val.wrapper_layers, vec![WrapperLayer::SnappyXerial]);
        assert!(!xerial_val.wrapper_editable);
        assert!(!xerial_val.is_text_editable());

        // 6) Brotli via View as -> NOT editable
        let valid_br: &[u8] = &[
            0xD0, 0x00, 0x10, b'h', b'e', b'l', b'l', b'o', b' ', b'b', b'r', b'o', b't', b'l', b'i', b'!', b'\n', 0x03,
        ];
        let mut brotli_val = RedisBytesValue {
            bytes: Bytes::from_static(valid_br),
            ..Default::default()
        };
        brotli_val.apply_view_as("srv-wrap", "k:br", DecodeFormat::Brotli, 1000);
        assert!(!brotli_val.wrapper_editable);
        assert!(!brotli_val.is_text_editable());

        // 7) Manual View as override on gzip+JSON -> NOT editable
        val.apply_view_as("srv-wrap", "k:gz:json", DecodeFormat::Gzip, 1000);
        assert!(!val.wrapper_editable);
        assert!(!val.is_text_editable());
    }
}
