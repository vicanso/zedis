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

//! Bounded one-line cell and sample summary decoder atop [`crate::codec::pipeline`].
//!
//! Skips external viewers (`NoopViewer`), keeps plain numbers as numbers
//! (never timestamps), preserves compact JSON/XML/YAML verbatim when unclipped,
//! renders images as hex lines, and collapses decoded previews onto one line.

use serde::de::IgnoredAny;
use serde_json::Value;

use crate::hex::{bytes_to_hex_text, bytes_to_readable_preview, has_readable_text};

use super::dispatch::DecodeFormat;
use super::format::{DataFormat, NoopViewer, detect_format};
use super::pipeline::{decode_value, pretty_json_value};
use super::{base64_text, jwt, php, url, xml, yaml};

/// Characters a decoded rendering keeps in a one-line table summary.
pub const SUMMARY_TEXT_CAP: usize = 4096;
/// Bytes shown as hex in a summary before the rest is elided.
pub const SUMMARY_HEX_CAP: usize = 1024;

/// Decodes `raw` into a table-cell / sample summary `(format, text)` using the
/// default caps ([`SUMMARY_TEXT_CAP`], [`SUMMARY_HEX_CAP`]).
pub fn decode_summary(raw: &[u8]) -> (DataFormat, String) {
    decode_summary_capped(raw, SUMMARY_TEXT_CAP, SUMMARY_HEX_CAP)
}

/// Decodes `raw` into a one-line `(format, text)` summary capped at `text_cap`
/// characters and `hex_cap` hex bytes.
pub fn decode_summary_capped(raw: &[u8], text_cap: usize, hex_cap: usize) -> (DataFormat, String) {
    if raw.is_empty() {
        return (DataFormat::Text, String::new());
    }
    let (sniffed, _) = detect_format(raw);
    if sniffed.is_image() {
        return (sniffed, hex_line(raw, hex_cap));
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
                | DataFormat::Hessian2
                | DataFormat::ProtobufRaw
        )
        && let Some((format, decoded)) = classify_utf8_summary(text, sniffed, text_cap)
    {
        return match decoded {
            Some(decoded_text) => (format, one_line(&decoded_text, text_cap)),
            None => (format, text.to_string()),
        };
    }

    let binary = utf8_text.is_none();
    let decoded = decode_value(raw, DecodeFormat::Auto, text_cap, false, &NoopViewer);
    if decoded.format.is_image() {
        let img_bytes = decoded.decoded_bytes.as_deref().unwrap_or(raw);
        return (decoded.format, hex_line(img_bytes, hex_cap));
    }

    match decoded.format {
        DataFormat::Text
        | DataFormat::Json
        | DataFormat::Xml
        | DataFormat::Yaml
        | DataFormat::Timestamp
        | DataFormat::Bytes
            if !binary =>
        {
            let label = match decoded.format {
                DataFormat::Json | DataFormat::Xml | DataFormat::Yaml => decoded.format,
                _ => DataFormat::Text,
            };
            let text = utf8_text
                .map(str::to_string)
                .unwrap_or_else(|| String::from_utf8_lossy(raw).into_owned());
            (label, text)
        }
        DataFormat::Text | DataFormat::Json | DataFormat::Timestamp | DataFormat::Bytes => {
            undecoded_binary(raw, hex_cap)
        }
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
            let text = decoded
                .text
                .as_deref()
                .map(|s| one_line(s, text_cap))
                .unwrap_or_default();
            (label, text)
        }
        other => match decoded.text {
            Some(s) => (other, one_line(&s, text_cap)),
            None => undecoded_binary(raw, hex_cap),
        },
    }
}

fn classify_utf8_summary(text: &str, sniffed: DataFormat, text_cap: usize) -> Option<(DataFormat, Option<String>)> {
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
        if text.len() <= text_cap {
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
        return pretty_summary_json(value, text_cap).map(|t| (DataFormat::Jwt, Some(t)));
    }
    if let Some(value) = php::decode(trimmed.as_bytes()) {
        return pretty_summary_json(value, text_cap).map(|t| (DataFormat::PhpSerialized, Some(t)));
    }
    if let Some(value) = url::decode(trimmed) {
        let decoded = match value {
            Value::String(s) => Some(s),
            other => pretty_summary_json(other, text_cap),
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

fn pretty_summary_json(value: Value, text_cap: usize) -> Option<String> {
    pretty_json_value(value, text_cap).map(|(text, _, _)| text)
}

fn undecoded_binary(raw: &[u8], hex_cap: usize) -> (DataFormat, String) {
    let sample = &raw[..raw.len().min(hex_cap)];
    let text = if has_readable_text(sample) {
        bytes_to_readable_preview(raw, hex_cap)
    } else {
        hex_line(raw, hex_cap)
    };
    (DataFormat::Bytes, text)
}

fn one_line(text: &str, text_cap: usize) -> String {
    let mut out = String::with_capacity(text.len().min(text_cap + 4));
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
        if out.len() >= text_cap {
            out.push('…');
            break;
        }
    }
    out
}

fn hex_line(raw: &[u8], hex_cap: usize) -> String {
    let shown = &raw[..raw.len().min(hex_cap)];
    let mut text = bytes_to_hex_text(shown, usize::MAX);
    if shown.len() < raw.len() {
        text.push_str(" …");
    }
    text
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;

    #[test]
    fn plain_text_compact_json_and_numbers_keep_original_text() {
        assert_eq!(decode_summary(b"hello world"), (DataFormat::Text, "hello world".into()));

        let compact = br#"{"a":1,"b":[1,2]}"#;
        assert_eq!(
            decode_summary(compact),
            (DataFormat::Json, r#"{"a":1,"b":[1,2]}"#.into())
        );

        // Numeric IDs / counters must stay plain numbers in table summaries, not timestamps.
        assert_eq!(decode_summary(b"1700000000"), (DataFormat::Text, "1700000000".into()));
    }

    #[test]
    fn compressed_and_binary_formats_preserve_sniffed_label_on_one_line() {
        let packed = rmp_serde::to_vec(&serde_json::json!({"name": "zedis", "n": 7})).expect("msgpack");
        let (fmt, text) = decode_summary(&packed);
        assert_eq!(fmt, DataFormat::MessagePack);
        assert!(!text.contains('\n'));
        assert!(text.contains("\"name\": \"zedis\""));

        let mut gz_mp = GzEncoder::new(Vec::new(), Compression::default());
        gz_mp.write_all(&packed).expect("gz mp");
        let (fmt, text) = decode_summary(&gz_mp.finish().expect("finish gz mp"));
        assert_eq!(fmt, DataFormat::Gzip);
        assert!(text.contains("\"name\": \"zedis\""));

        let cbor_map: &[u8] = &[0xa1, 0x64, b'k', b'i', b'n', b'd', 0x64, b'c', b'b', b'o', b'r'];
        let (fmt, text) = decode_summary(cbor_map);
        assert_eq!(fmt, DataFormat::Cbor);
        assert!(text.contains("\"kind\": \"cbor\""));

        let mut h2 = vec![b'C', 0x0d];
        h2.extend_from_slice(b"com.acme.Item");
        h2.extend_from_slice(&[0x91, 0x02, b'i', b'd', 0x60, 0x99]);
        let (fmt, text) = decode_summary(&h2);
        assert_eq!(fmt, DataFormat::Hessian2);
        assert!(!text.contains('\n'));
        assert!(text.contains("\"id\": 9"));
    }

    #[test]
    fn oversized_json_distinguishes_wide_verbatim_from_clipped_inner_string() {
        let big_inner = "x".repeat(5000);
        let big_json = format!(r#"{{"payload":"{big_inner}"}}"#);
        let (fmt, text) = decode_summary(big_json.as_bytes());
        assert_eq!(fmt, DataFormat::Preview);
        assert!(text.ends_with('…'));

        let small_items: Vec<String> = (0..300).map(|i| format!(r#""k{i}":"val-{i}""#)).collect();
        let wide_json = format!("{{{}}}", small_items.join(","));
        assert!(wide_json.len() > SUMMARY_TEXT_CAP);
        assert_eq!(decode_summary(wide_json.as_bytes()), (DataFormat::Json, wide_json));
    }

    #[test]
    fn binary_images_and_wrapped_images_render_as_hex_lines() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&[0u8; 8]);
        let (fmt, text) = decode_summary(&png);
        assert_eq!(fmt, DataFormat::Png);
        assert!(text.starts_with("89 50 4e 47"));

        let b64_png = BASE64.encode(&png);
        let (fmt, text) = decode_summary(b64_png.as_bytes());
        assert_eq!(fmt, DataFormat::Png);
        assert!(text.starts_with("89 50 4e 47"));
    }
}
