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
//! or sorted-set member — as the editors hold it: the bytes Redis stores,
//! and the text the table shows.
//!
//! The text is decoded the way a string value is (MessagePack, gzip, JWT,
//! …) so a table reads like the value editor; the bytes are what every
//! write and delete sends back, so decoding never touches what is stored.
//! Images are named, not rendered — a cell is one line — and bytes that
//! are neither text nor a known format are shown as hex.

use super::string::{
    classify_utf8_element, detect_and_decode, detect_and_decode_detail, map_decoded_payload,
    run_script_viewer_for_element,
};
use super::value::{DataFormat, ElementDetail, detect_format};
use bytes::Bytes;
use gpui::SharedString;
use zedis_core::codec::compression::MAX_DECOMPRESSED_BYTES;
use zedis_core::codec::{DecodeFormat, decode_as_capped};
use zedis_core::hex::{bytes_to_hex_text, bytes_to_readable_preview, has_readable_text, parse_hex_text};

/// Characters a decoded rendering keeps for the table; the entry panel
/// decodes again, in full, from the bytes.
const ELEMENT_TEXT_CAP: usize = 4096;
/// Bytes shown as hex in a cell before the rest is elided.
const ELEMENT_HEX_CAP: usize = 1024;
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

    /// What the bytes were recognised as. `Text` and `Json` are shown as
    /// stored; `Bytes` and the image formats as hex; the rest decoded.
    pub fn format(&self) -> DataFormat {
        self.format
    }

    /// Not UTF-8 text (or holding NUL): shown and edited as hex.
    pub fn is_binary(&self) -> bool {
        is_binary(&self.raw)
    }

    /// The text is a decoding rather than the bytes themselves.
    pub fn is_decoded(&self) -> bool {
        !matches!(
            self.format,
            DataFormat::Text | DataFormat::Json | DataFormat::Xml | DataFormat::Yaml | DataFormat::Bytes
        ) && !is_image(self.format)
    }

    /// What the edit form starts from: the text itself, or a hex dump of a
    /// binary element.
    pub fn edit_text(&self) -> SharedString {
        if self.is_binary() {
            bytes_to_hex_text(&self.raw, EDIT_HEX_BYTES_PER_ROW).into()
        } else {
            SharedString::new(String::from_utf8_lossy(&self.raw))
        }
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

    /// Decodes this element for the collection element detail panel using either
    /// `view_as` (when manual) or desktop `ScriptManager` + native auto-decode
    /// (when `DecodeFormat::Auto`). Never called per table cell.
    pub(crate) fn decode_detail(
        &self,
        server_id: &str,
        key: &str,
        view_as: DecodeFormat,
        max_truncate_length: usize,
    ) -> ElementDetail {
        decode_element_detail(server_id, key, self, view_as, max_truncate_length)
    }
}

fn is_binary(raw: &[u8]) -> bool {
    raw.contains(&0) || std::str::from_utf8(raw).is_err()
}

fn is_image(format: DataFormat) -> bool {
    matches!(
        format,
        DataFormat::Svg | DataFormat::Jpeg | DataFormat::Png | DataFormat::Webp | DataFormat::Gif
    )
}

/// The label and the one-line text a cell shows for `raw`.
pub(super) fn decode_element(raw: &[u8]) -> (DataFormat, SharedString) {
    if raw.is_empty() {
        return (DataFormat::Text, SharedString::default());
    }
    let (sniffed, _) = detect_format(raw);
    if is_image(sniffed) {
        return (sniffed, hex_line(raw));
    }
    let utf8_text = (!raw.contains(&0)).then(|| std::str::from_utf8(raw).ok()).flatten();
    if let Some(text) = utf8_text
        && !matches!(
            sniffed,
            DataFormat::Gzip
                | DataFormat::Zlib
                | DataFormat::Zstd
                | DataFormat::Snappy
                | DataFormat::Lz4
                | DataFormat::MessagePack
                | DataFormat::JavaSerialized
                | DataFormat::Pickle
                | DataFormat::Bson
                | DataFormat::Cbor
                | DataFormat::ProtobufRaw
        )
        && let Some((format, decoded)) = classify_utf8_element(text, sniffed, ELEMENT_TEXT_CAP)
    {
        return match decoded {
            Some(decoded_text) => (format, one_line(&decoded_text)),
            None => (format, SharedString::from(text)),
        };
    }
    let binary = utf8_text.is_none();
    let (format, decoded) = detect_and_decode(raw, ELEMENT_TEXT_CAP);
    match format {
        // Text stays as stored, JSON included: the cell shows what Redis
        // holds and the form edits exactly that. A number that looks like
        // a timestamp stays the number — a column of counters must not
        // turn into dates.
        DataFormat::Text
        | DataFormat::Json
        | DataFormat::Xml
        | DataFormat::Yaml
        | DataFormat::Timestamp
        | DataFormat::Bytes
            if !binary =>
        {
            let label = match format {
                DataFormat::Json | DataFormat::Xml | DataFormat::Yaml => format,
                _ => DataFormat::Text,
            };
            let text = utf8_text
                .map(SharedString::from)
                .unwrap_or_else(|| SharedString::new(String::from_utf8_lossy(raw)));
            (label, text)
        }
        // Nothing decoded and not text: readable mixed text when the bytes carry
        // printable strings (e.g. FST / Kryo / Protobuf), else hex.
        DataFormat::Text | DataFormat::Json | DataFormat::Timestamp | DataFormat::Bytes => {
            let sample = &raw[..raw.len().min(ELEMENT_HEX_CAP)];
            let text = if has_readable_text(sample) {
                bytes_to_readable_preview(raw, ELEMENT_HEX_CAP).into()
            } else {
                hex_line(raw)
            };
            (DataFormat::Bytes, text)
        }
        // A rendering the pipeline calls a preview is named by what the
        // bytes were sniffed as — MessagePack, gzip, … — where it knows.
        DataFormat::Preview => {
            let label = if matches!(
                sniffed,
                DataFormat::MessagePack
                    | DataFormat::Gzip
                    | DataFormat::Zlib
                    | DataFormat::Zstd
                    | DataFormat::Snappy
                    | DataFormat::Lz4
            ) {
                sniffed
            } else {
                DataFormat::Preview
            };
            (label, one_line(&decoded))
        }
        other => (other, one_line(&decoded)),
    }
}

/// Decodes `element` for the collection element detail panel using either
/// `view_as` (when manual) or desktop `ScriptManager` + native auto-decode
/// (when `DecodeFormat::Auto`). Never called per table cell.
fn decode_element_detail(
    server_id: &str,
    key: &str,
    element: &KvElement,
    view_as: DecodeFormat,
    max_truncate_length: usize,
) -> ElementDetail {
    let raw = element.raw();
    if view_as != DecodeFormat::Auto {
        if raw.is_empty() {
            return ElementDetail {
                format: DataFormat::Bytes,
                mime: None,
                text: None,
                decoded_bytes: None,
                vector_stats: None,
                view_as_error: Some("empty input".into()),
                viewer_failure: None,
                is_image: false,
                is_json: false,
            };
        }
        return match decode_as_capped(view_as, raw, MAX_DECOMPRESSED_BYTES) {
            Ok(payload) => {
                let mapped = map_decoded_payload(payload, max_truncate_length);
                let is_image = is_image(mapped.format);
                let is_json = mapped.text.as_ref().is_some_and(|t| is_json_shaped(t.as_ref()));
                ElementDetail {
                    format: mapped.format,
                    mime: mapped.mime,
                    text: mapped.text,
                    decoded_bytes: mapped.decoded_bytes,
                    vector_stats: mapped.vector_stats,
                    view_as_error: None,
                    viewer_failure: None,
                    is_image,
                    is_json,
                }
            }
            Err(err) => ElementDetail {
                format: DataFormat::Bytes,
                mime: None,
                text: None,
                decoded_bytes: None,
                vector_stats: None,
                view_as_error: Some(err.reason.into()),
                viewer_failure: None,
                is_image: false,
                is_json: false,
            },
        };
    }

    let (script_text, viewer_failure) = if !server_id.is_empty() && !key.is_empty() {
        run_script_viewer_for_element(server_id, key, raw)
    } else {
        (None, None)
    };
    if let Some(text) = script_text {
        let is_json = is_json_shaped(text.as_ref());
        return ElementDetail {
            format: DataFormat::Script,
            mime: None,
            text: Some(text),
            decoded_bytes: None,
            vector_stats: None,
            view_as_error: None,
            viewer_failure: None,
            is_image: false,
            is_json,
        };
    }

    let mapped = detect_and_decode_detail(raw, max_truncate_length);
    let is_image = is_image(mapped.format);
    let is_json = mapped.text.as_ref().is_some_and(|t| is_json_shaped(t.as_ref()));
    ElementDetail {
        format: mapped.format,
        mime: mapped.mime,
        text: mapped.text,
        decoded_bytes: mapped.decoded_bytes,
        vector_stats: mapped.vector_stats,
        view_as_error: None,
        viewer_failure,
        is_image,
        is_json,
    }
}

fn is_json_shaped(text: &str) -> bool {
    let trimmed = text.trim();
    (trimmed.starts_with('{') && trimmed.ends_with('}')) || (trimmed.starts_with('[') && trimmed.ends_with(']'))
}

/// `text` on one line, whitespace runs collapsed, cut at the cap.
fn one_line(text: &str) -> SharedString {
    let mut out = String::with_capacity(text.len().min(ELEMENT_TEXT_CAP + 4));
    let mut pending_space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(c);
        if out.len() >= ELEMENT_TEXT_CAP {
            out.push('…');
            break;
        }
    }
    out.into()
}

fn hex_line(raw: &[u8]) -> SharedString {
    let shown = &raw[..raw.len().min(ELEMENT_HEX_CAP)];
    let mut text = bytes_to_hex_text(shown, usize::MAX);
    if shown.len() < raw.len() {
        text.push_str(" …");
    }
    text.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    #[test]
    fn text_and_json_are_shown_as_stored() {
        let plain = KvElement::from_raw(Bytes::from_static(b"hello world"));
        assert_eq!(plain.format(), DataFormat::Text);
        assert_eq!(plain.text().as_ref(), "hello world");
        assert!(!plain.is_binary() && !plain.is_decoded());
        assert_eq!(plain.edit_text().as_ref(), "hello world");

        let json = KvElement::from_raw(Bytes::from_static(br#"{"a":1,"b":[1,2]}"#));
        assert_eq!(json.format(), DataFormat::Json);
        assert_eq!(
            json.text().as_ref(),
            r#"{"a":1,"b":[1,2]}"#,
            "compact, not pretty-printed"
        );
        assert!(!json.is_decoded());

        let epoch = KvElement::from_raw(Bytes::from_static(b"1700000000"));
        assert_eq!(epoch.format(), DataFormat::Text);
        assert_eq!(epoch.text().as_ref(), "1700000000", "a number stays a number");
    }

    #[test]
    fn messagepack_and_gzip_decode_to_one_line() {
        let packed = rmp_serde::to_vec(&serde_json::json!({"name": "zedis", "n": 7})).expect("msgpack");
        let element = KvElement::from_raw(packed.clone());
        assert_eq!(element.format(), DataFormat::MessagePack);
        assert!(element.is_decoded());
        assert!(!element.text().contains('\n'), "{}", element.text());
        assert!(element.text().contains("\"name\": \"zedis\""), "{}", element.text());
        assert_eq!(element.raw().as_ref(), packed.as_slice(), "the bytes are untouched");

        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"line one\nline two").expect("gzip");
        let gz = encoder.finish().expect("gzip");
        let element = KvElement::from_raw(gz);
        assert_eq!(element.format(), DataFormat::Gzip);
        assert_eq!(element.text().as_ref(), "line one line two");

        let mut gz_mp = GzEncoder::new(Vec::new(), Compression::default());
        gz_mp.write_all(&packed).expect("gzip msgpack");
        let element = KvElement::from_raw(gz_mp.finish().expect("finish gzip msgpack"));
        assert_eq!(element.format(), DataFormat::Gzip);
        assert!(element.is_decoded());
        assert!(element.text().contains("\"name\": \"zedis\""), "{}", element.text());

        let cbor_map: &[u8] = &[0xa1, 0x64, b'k', b'i', b'n', b'd', 0x64, b'c', b'b', b'o', b'r'];
        let element = KvElement::from_raw(cbor_map.to_vec());
        assert_eq!(element.format(), DataFormat::Cbor);
        assert!(element.is_decoded());
        assert!(element.text().contains("\"kind\": \"cbor\""), "{}", element.text());
    }

    #[test]
    fn binary_is_hex_and_edits_as_hex() {
        let element = KvElement::from_raw(Bytes::from_static(&[0x00, 0xff, 0x10]));
        assert_eq!(element.format(), DataFormat::Bytes);
        assert!(element.is_binary());
        assert_eq!(element.text().as_ref(), "00 ff 10");
        assert_eq!(element.edit_text().as_ref(), "00 ff 10");
        assert_eq!(element.bytes_from_edit("00, ff").expect("hex").as_ref(), &[0x00, 0xff]);
        assert!(element.bytes_from_edit("zz").is_err());

        let text = KvElement::from_text("abc");
        assert_eq!(text.bytes_from_edit("xyz").expect("text").as_ref(), b"xyz");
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
    fn an_image_is_named_but_shown_as_hex() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&[0u8; 16]);
        let element = KvElement::from_raw(png);
        assert_eq!(element.format(), DataFormat::Png);
        assert!(element.text().starts_with("89 50 4e 47"), "{}", element.text());
        assert!(!element.is_decoded());
    }

    #[test]
    fn utf8_fast_path_preserves_encoded_and_oversized_formats() {
        use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};

        // JWT (header.payload.sig)
        let header = BASE64
            .encode(br#"{"alg":"HS256","typ":"JWT"}"#)
            .trim_end_matches('=')
            .to_string();
        let payload = BASE64
            .encode(br#"{"sub":"42","name":"zedis"}"#)
            .trim_end_matches('=')
            .to_string();
        let jwt_raw = format!("{header}.{payload}.sig");
        let jwt_el = KvElement::from_raw(jwt_raw.into_bytes());
        assert_eq!(jwt_el.format(), DataFormat::Jwt);
        assert!(jwt_el.is_decoded());
        assert!(jwt_el.text().contains("\"sub\": \"42\""), "{}", jwt_el.text());

        // URL form pairs
        let url_el = KvElement::from_raw(Bytes::from_static(b"a=1&name=hello%20world"));
        assert_eq!(url_el.format(), DataFormat::UrlEncoded);
        assert!(url_el.is_decoded());
        assert!(url_el.text().contains("\"name\": \"hello world\""), "{}", url_el.text());

        // Base64 encoded JSON (min len 16)
        let b64_json = BASE64.encode(br#"{"hello":"world","n":123}"#);
        let b64_el = KvElement::from_raw(b64_json.into_bytes());
        assert_eq!(b64_el.format(), DataFormat::Base64);
        assert!(b64_el.is_decoded());
        assert!(b64_el.text().contains("\"hello\": \"world\""), "{}", b64_el.text());

        // XML stays verbatim with Xml format
        let xml = r#"<root><item id="1">ok</item></root>"#;
        let xml_el = KvElement::from_raw(xml.as_bytes().to_vec());
        assert_eq!(xml_el.format(), DataFormat::Xml);
        assert_eq!(xml_el.text().as_ref(), xml);
        assert!(!xml_el.is_decoded());

        // Multi-line YAML stays verbatim with Yaml format
        let yaml = "server:\n  host: 127.0.0.1\n  port: 6379\n";
        let yaml_el = KvElement::from_raw(yaml.as_bytes().to_vec());
        assert_eq!(yaml_el.format(), DataFormat::Yaml);
        assert_eq!(yaml_el.text().as_ref(), yaml);
        assert!(!yaml_el.is_decoded());

        // Oversized JSON (> 4096 bytes) with an oversized inner string (> 4096 chars) triggers Preview
        let big_inner = "x".repeat(5000);
        let big_json = format!(r#"{{"payload":"{big_inner}"}}"#);
        let big_el = KvElement::from_raw(big_json.into_bytes());
        assert_eq!(big_el.format(), DataFormat::Preview);
        assert!(big_el.is_decoded());
        assert!(big_el.text().ends_with('…'), "{}", big_el.text());

        // Oversized JSON (> 4096 bytes) made of many small fields stays Json & verbatim
        let small_items: Vec<String> = (0..300).map(|i| format!(r#""k{i}":"val-{i}""#)).collect();
        let wide_json = format!("{{{}}}", small_items.join(","));
        assert!(wide_json.len() > ELEMENT_TEXT_CAP);
        let wide_el = KvElement::from_raw(wide_json.clone().into_bytes());
        assert_eq!(wide_el.format(), DataFormat::Json);
        assert_eq!(wide_el.text().as_ref(), wide_json);
        assert!(!wide_el.is_decoded());

        // Invalid JSON-like string degrades to plain Text
        let not_json = KvElement::from_raw(Bytes::from_static(b"{not valid json}"));
        assert_eq!(not_json.format(), DataFormat::Text);
        assert_eq!(not_json.text().as_ref(), "{not valid json}");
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

        // Table cell decoding stays native and does not invoke external scripts.
        let el = KvElement::from_text("hello");
        assert_eq!(el.format(), DataFormat::Text);
        assert_eq!(el.text().as_ref(), "hello");

        // Detail panel runs the script viewer on desktop.
        let detail = el.decode_detail("srv-elem-script", "hash:custom:1", DecodeFormat::Auto, 1000);
        assert_eq!(detail.format, DataFormat::Script);
        assert_eq!(detail.text.as_deref().map(str::trim), Some("script:hello"));

        let _ = ScriptManager::delete(script_id);
    }
}
