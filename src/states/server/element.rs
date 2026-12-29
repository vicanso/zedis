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

//! One element of a collection — a hash field or value, a list item, a set
//! or sorted-set member — holding both stored Redis bytes and cell summary text.

use super::string::{ConfiguredViewer, into_decoded_view, is_wrapper_editable, script_viewer_has_encoder};
use super::value::{DataFormat, DecodedView};
use crate::db::ViewAsRuleManager;
use bytes::Bytes;
use gpui::SharedString;
use zedis_core::codec::{DecodeFormat, decode_summary, decode_value};
use zedis_core::hex::{bytes_to_hex_text, parse_hex_text};

/// Bytes per row when a binary element is edited as a hex dump.
const EDIT_HEX_BYTES_PER_ROW: usize = 16;

#[derive(Debug, Clone, PartialEq)]
pub struct KvElement {
    raw: Bytes,
    format: DataFormat,
    text: SharedString,
}

impl KvElement {
    /// The bytes Redis answered with.
    pub fn from_raw(raw: impl Into<Bytes>) -> Self {
        let raw = raw.into();
        let (format, text) = decode_element(&raw);
        Self { raw, format, text }
    }

    /// What the user typed into a form.
    pub fn from_text(text: &str) -> Self {
        Self::from_raw(Bytes::copy_from_slice(text.as_bytes()))
    }

    /// The stored bytes — what every command names the element by.
    pub fn raw(&self) -> &Bytes {
        &self.raw
    }

    /// What the table shows.
    pub fn text(&self) -> &SharedString {
        &self.text
    }

    /// What the bytes were recognised as.
    pub fn format(&self) -> DataFormat {
        self.format
    }

    /// Not UTF-8 text (or holding NUL): shown and edited as hex.
    pub fn is_binary(&self) -> bool {
        self.raw.contains(&0) || std::str::from_utf8(&self.raw).is_err()
    }

    /// The text is a decoding rather than the bytes themselves.
    pub fn is_decoded(&self) -> bool {
        !matches!(
            self.format,
            DataFormat::Text | DataFormat::Json | DataFormat::Xml | DataFormat::Yaml | DataFormat::Bytes
        ) && !self.format.is_image()
    }

    /// What the edit form starts from in raw mode: the text itself, or a hex
    /// dump of a binary element.
    pub fn edit_text(&self) -> SharedString {
        if self.is_binary() {
            bytes_to_hex_text(&self.raw, EDIT_HEX_BYTES_PER_ROW).into()
        } else {
            SharedString::new(String::from_utf8_lossy(&self.raw))
        }
    }

    /// Stored bytes formatted for editing (raw UTF-8 text or hex dump).
    pub fn raw_edit_text(&self) -> SharedString {
        self.edit_text()
    }

    /// Edit field seed for `detail`: decoded text when `detail` supports
    /// write-back and `raw_mode` is `false`, otherwise [`Self::raw_edit_text`].
    pub fn edit_text_for_detail(&self, detail: Option<&DecodedView>, raw_mode: bool) -> SharedString {
        if !raw_mode && let Some(decoded) = detail.and_then(DecodedView::decoded_edit_text) {
            return decoded.clone();
        }
        self.raw_edit_text()
    }

    /// The bytes an edited form value means: parsed hex when this element
    /// is edited as hex, the text's bytes otherwise.
    pub fn bytes_from_edit(&self, edited: &str) -> Result<Bytes, String> {
        if self.is_binary() {
            parse_hex_text(edited).map(Bytes::from)
        } else {
            Ok(Bytes::copy_from_slice(edited.as_bytes()))
        }
    }

    /// Decodes this element for the collection detail panel using manual
    /// `view_as_override`, matched [`ViewAsRuleManager`] binding, `.proto` /
    /// desktop script viewers, or full native wrapper peeling (never called per table cell).
    pub(crate) fn decode_detail(
        &self,
        server_id: &str,
        key: &str,
        view_as_override: Option<DecodeFormat>,
        allow_script: bool,
        max_truncate_length: usize,
    ) -> DecodedView {
        let rule_format = if view_as_override.is_none() {
            ViewAsRuleManager::match_format(server_id, key)
        } else {
            None
        };
        let effective_view_as = view_as_override.or(rule_format).unwrap_or(DecodeFormat::Auto);
        if effective_view_as != DecodeFormat::Auto && self.raw.is_empty() {
            return DecodedView {
                format: DataFormat::Bytes,
                view_as_error: Some("empty input".into()),
                ..Default::default()
            };
        }
        let viewer = ConfiguredViewer {
            server_id,
            key,
            allow_script,
        };
        let mut view = into_decoded_view(decode_value(
            &self.raw,
            effective_view_as,
            max_truncate_length,
            true,
            &viewer,
        ));
        view.wrapper_editable = is_wrapper_editable(
            effective_view_as,
            view.view_as_error.as_ref(),
            view.truncated,
            &view.layers,
            view.inner_format,
        );
        view.script_editable = allow_script
            && effective_view_as == DecodeFormat::Auto
            && view.format == DataFormat::Script
            && view.viewer_failure.is_none()
            && script_viewer_has_encoder(server_id, key);
        view
    }
}

/// One-line cell summary via [`zedis_core::codec::decode_summary`].
pub(super) fn decode_element(raw: &[u8]) -> (DataFormat, SharedString) {
    let (format, text) = decode_summary(raw);
    (format, SharedString::from(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    #[test]
    fn text_and_binary_round_trip_edit_correctly() {
        let plain = KvElement::from_raw(Bytes::from_static(b"hello world"));
        assert_eq!(plain.format(), DataFormat::Text);
        assert_eq!(plain.text().as_ref(), "hello world");
        assert!(!plain.is_binary() && !plain.is_decoded());
        assert_eq!(plain.edit_text().as_ref(), "hello world");
        assert_eq!(plain.bytes_from_edit("xyz").expect("text").as_ref(), b"xyz");

        let element = KvElement::from_raw(Bytes::from_static(&[0x00, 0xff, 0x10]));
        assert_eq!(element.format(), DataFormat::Bytes);
        assert!(element.is_binary());
        assert_eq!(element.text().as_ref(), "00 ff 10");
        assert_eq!(element.edit_text().as_ref(), "00 ff 10");
        assert_eq!(element.bytes_from_edit("00, ff").expect("hex").as_ref(), &[0x00, 0xff]);
        assert!(element.bytes_from_edit("zz").is_err());
    }

    #[test]
    fn binary_with_readable_strings_shows_mixed_plaintext_and_edits_as_hex() {
        let mut raw = vec![0x00, 0x0f, 0xfc, 0x07];
        raw.extend_from_slice(b"EV-H606");
        raw.extend_from_slice(&[0xf7, 0x28]);
        raw.extend_from_slice("温度".as_bytes());
        let element = KvElement::from_raw(raw.clone());

        assert_eq!(element.format(), DataFormat::Bytes);
        assert!(element.is_binary());
        assert!(!element.is_decoded());
        assert_eq!(element.text().as_ref(), "\\x00\\x0f\\xfc\\x07EV-H606\\xf7(温度");

        let edit_hex = element.edit_text();
        assert_eq!(
            element.bytes_from_edit(edit_hex.as_ref()).expect("round-trip").as_ref(),
            raw.as_slice()
        );
    }

    #[test]
    fn detail_panel_decodes_proto_schema_and_wrapped_images_while_cell_stays_native() {
        use super::super::value::init_test_db;
        use crate::db::{MatchMode, ProtoConfig, ProtoManager};

        init_test_db();
        let config = ProtoConfig {
            server_id: "srv-elem-proto".to_string(),
            name: "elem-ping".to_string(),
            match_pattern: "hash:proto:".to_string(),
            mode: MatchMode::Prefix,
            includes: None,
            content: Some("syntax = \"proto3\"; message ElemPing { string msg = 1; }".to_string()),
            target_message: Some("ElemPing".to_string()),
        };
        ProtoManager::upsert_proto("test-elem-proto", config).expect("upsert proto");

        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(&[0x0a, 0x04, b'p', b'o', b'n', b'g']).expect("gz proto");
        let el = KvElement::from_raw(gz.finish().expect("finish gz proto"));

        // Table cell stays native (no schema lookup per cell).
        assert_eq!(el.format(), DataFormat::Gzip);

        // Detail panel applies configured Protobuf schema even inside gzip.
        let detail = el.decode_detail("srv-elem-proto", "hash:proto:1", None, true, 1000);
        assert_eq!(detail.mime.as_deref(), Some("gzip → protobuf"));
        assert!(detail.is_json);
        assert!(detail.text.as_deref().unwrap_or("").contains("\"msg\": \"pong\""));
    }

    #[test]
    fn detail_panel_honors_persisted_rule_and_manual_override_precedence() {
        use super::super::value::init_test_db;
        use crate::db::{MatchMode, ProtoConfig, ProtoManager, ViewAsRuleManager};

        init_test_db();
        let srv = "srv-elem-rule";
        let key = "hash:rule:1";
        ProtoManager::upsert_proto(
            "elem-rule-proto",
            ProtoConfig {
                server_id: srv.to_string(),
                name: "elem-rule".to_string(),
                match_pattern: "hash:rule:".to_string(),
                mode: MatchMode::Prefix,
                includes: None,
                content: Some("syntax = \"proto3\"; message ElemRule { string msg = 1; }".to_string()),
                target_message: Some("ElemRule".to_string()),
            },
        )
        .expect("proto");
        let rule_id =
            ViewAsRuleManager::upsert_rule(srv, MatchMode::Prefix, "hash:rule:", DecodeFormat::Base64).expect("rule");

        let el = KvElement::from_raw(Bytes::from_static(b"eyJrIjoxfQ=="));
        // Table cell remains undecoded plain text (`from_raw` does no per-cell rule lookup).
        assert_eq!(el.format(), DataFormat::Text);

        // With no override, persisted ViewAsRule beats proto & auto-detect.
        let by_rule = el.decode_detail(srv, key, None, true, 1000);
        assert_eq!(by_rule.mime.as_deref(), Some("base64 → json"));
        assert!(by_rule.text.as_deref().unwrap_or("").contains("\"k\": 1"));

        // Manual session override beats persisted ViewAsRule.
        let overridden = el.decode_detail(srv, key, Some(DecodeFormat::Json), true, 1000);
        assert!(overridden.view_as_error.is_some());

        ViewAsRuleManager::delete(&rule_id).expect("delete rule");
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn detail_panel_runs_desktop_script_viewer_while_table_cell_stays_native() {
        use super::super::value::init_test_db;
        use crate::db::{MatchMode, ScriptConfig, ScriptManager};

        init_test_db();
        let script_id = "test-elem-script";
        let config = ScriptConfig {
            server_id: "srv-elem-script".to_string(),
            name: "echo-prefix".to_string(),
            shell_command: "echo script:{VALUE}".to_string(),
            encode_command: String::new(),
            match_pattern: "hash:custom:".to_string(),
            mode: MatchMode::Prefix,
        };
        ScriptManager::upsert(script_id, config).expect("upsert script");

        let el = KvElement::from_text("hello");
        assert_eq!(el.format(), DataFormat::Text);
        assert_eq!(el.text().as_ref(), "hello");

        let detail = el.decode_detail("srv-elem-script", "hash:custom:1", None, true, 1000);
        assert_eq!(detail.format, DataFormat::Script);
        assert_eq!(detail.text.as_deref().map(str::trim), Some("script:hello"));
        assert!(!detail.script_editable);

        let _ = ScriptManager::delete(script_id);
    }

    #[test]
    fn detail_marks_exact_inverse_wrappers_editable_while_keeping_overrides_and_serialization_readonly() {
        use zedis_core::codec::{WrapperLayer, encode_layers};

        let gz_json = encode_layers(&[WrapperLayer::Gzip], br#"{"k":1}"#).expect("gz json");
        let el = KvElement::from_raw(Bytes::from(gz_json));
        let auto = el.decode_detail("srv-elem-wrap", "hash:wrap:1", None, true, 1000);
        assert!(auto.wrapper_editable);
        assert!(auto.is_decoded_editable());
        assert_eq!(auto.layers, vec![WrapperLayer::Gzip]);
        assert_eq!(el.edit_text_for_detail(Some(&auto), false).as_ref(), "{\n  \"k\": 1\n}");
        assert_eq!(el.edit_text_for_detail(Some(&auto), true), el.raw_edit_text());

        let manual = el.decode_detail("srv-elem-wrap", "hash:wrap:1", Some(DecodeFormat::Gzip), true, 1000);
        assert!(!manual.wrapper_editable);

        let long_json = format!(r#"{{"payload":"{}"}}"#, "a".repeat(200));
        let gz_clipped = encode_layers(&[WrapperLayer::Gzip], long_json.as_bytes()).expect("gz clipped");
        let clipped_el = KvElement::from_raw(Bytes::from(gz_clipped));
        let truncated = clipped_el.decode_detail("srv-elem-wrap", "hash:wrap:1", None, true, 64);
        assert!(truncated.truncated);
        assert!(!truncated.wrapper_editable);

        let packed = rmp_serde::to_vec(&serde_json::json!({"ok": true})).expect("msgpack");
        let gz_mp = encode_layers(&[WrapperLayer::Gzip], &packed).expect("gz mp");
        let mp_el = KvElement::from_raw(Bytes::from(gz_mp));
        let mp_detail = mp_el.decode_detail("srv-elem-wrap", "hash:wrap:1", None, true, 1000);
        assert!(!mp_detail.wrapper_editable);
    }
}
