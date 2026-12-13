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

//! Schema-less Protobuf wire decoder (`protobuf (raw)`).
//!
//! Walks varint tags and wire types (`0` varint, `1` 64-bit, `2` length-delimited,
//! `3`/`4` groups, `5` 32-bit), recursively parses length-delimited payloads that
//! form complete nested messages, renders UTF-8 strings cleanly, and hex-encodes
//! raw opaque byte payloads. Every byte of the message must be consumed.

use serde_json::{Map, Number, Value};

const MAX_DEPTH: usize = 32;
const MAX_FIELD_NUMBER: u32 = 536_870_911;
const AUTO_MIN_LEN: usize = 11;
const AUTO_MAX_FIELD_NUMBER: u32 = 1024;
const AUTO_MAX_LOWEST_FIELD: u32 = 16;

#[derive(Default)]
struct WalkStats {
    top_fields: usize,
    varint_fields: usize,
    fixed_fields: usize,
    raw_len_fields: usize,
    max_field: u32,
    min_field: u32,
    saw_group: bool,
    saw_overlong_varint: bool,
    saw_len_text_or_nested: bool,
}

impl WalkStats {
    fn note_field(&mut self, field: u32) {
        self.top_fields += 1;
        self.max_field = self.max_field.max(field);
        self.min_field = if self.min_field == 0 {
            field
        } else {
            self.min_field.min(field)
        };
    }
}

/// Auto-detection gate: strictly requires non-UTF-8 input of length `> 10`,
/// clean 100%-consumed wire decoding, canonical varints, no deprecated proto2
/// groups, reasonable field numbers, and structural sanity so random binary blobs
/// are rejected.
pub fn looks_like_auto(bytes: &[u8]) -> bool {
    if bytes.len() < AUTO_MIN_LEN {
        return false;
    }
    let is_utf8 = !bytes.contains(&0) && simdutf8::basic::from_utf8(bytes).is_ok();
    if is_utf8 {
        return false;
    }
    let mut stats = WalkStats::default();
    let Ok(value) = decode_message(bytes, 0, Some(&mut stats)) else {
        return false;
    };
    if stats.saw_group || stats.saw_overlong_varint || stats.top_fields == 0 {
        return false;
    }
    if stats.max_field > AUTO_MAX_FIELD_NUMBER || stats.min_field == 0 || stats.min_field > AUTO_MAX_LOWEST_FIELD {
        return false;
    }
    if stats.saw_len_text_or_nested {
        return stats.top_fields >= 2 || has_meaningful_single_field(&value);
    }
    // Without any readable UTF-8 or nested message field, unconstrained fixed32/64
    // or opaque byte slices look like random noise unless backed by 3+ varint fields
    // with small schema-like field numbers.
    stats.varint_fields >= 3 && stats.raw_len_fields == 0 && stats.fixed_fields <= 1 && stats.max_field <= 64
}

/// Strictly decodes a raw Protobuf wire message into a JSON object keyed by
/// field number (`{"1": 42, "2": {"1": "abc"}}`), consuming 100% of `bytes`.
pub fn decode_result(bytes: &[u8]) -> Result<Value, String> {
    if bytes.is_empty() {
        return Err("empty input".to_string());
    }
    decode_message(bytes, 0, None)
}

fn has_meaningful_single_field(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    let Some(only) = map.values().next() else {
        return false;
    };
    match only {
        Value::String(s) => s.len() >= 4 && !s.starts_with("0x"),
        Value::Object(inner) => inner.len() >= 2,
        Value::Array(items) => items.len() >= 2,
        _ => false,
    }
}

fn decode_message(bytes: &[u8], depth: usize, mut stats: Option<&mut WalkStats>) -> Result<Value, String> {
    let mut cursor = Cursor {
        bytes,
        pos: 0,
        saw_overlong_varint: false,
    };
    let value = cursor.read_fields(depth, None, stats.as_deref_mut())?;
    if cursor.pos != bytes.len() {
        return Err(format!("trailing bytes at offset {}", cursor.pos));
    }
    if let Some(stats) = stats
        && cursor.saw_overlong_varint
    {
        stats.saw_overlong_varint = true;
    }
    Ok(value)
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
    saw_overlong_varint: bool,
}

impl<'a> Cursor<'a> {
    fn read_varint(&mut self) -> Result<u64, String> {
        let mut value = 0_u64;
        for index in 0..10usize {
            let b = *self
                .bytes
                .get(self.pos)
                .ok_or_else(|| format!("truncated varint at byte {}", self.pos))?;
            self.pos += 1;
            if index == 9 && ((b & 0x80) != 0 || b > 0x01) {
                return Err(format!("varint overflow at byte {}", self.pos - 1));
            }
            if index > 0 && b == 0 {
                self.saw_overlong_varint = true;
            }
            value |= u64::from(b & 0x7F) << (index * 7);
            if (b & 0x80) == 0 {
                return Ok(value);
            }
        }
        Err("varint exceeded 10 bytes".to_string())
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|&end| end <= self.bytes.len())
            .ok_or_else(|| format!("length {len} exceeds remaining bytes at offset {}", self.pos))?;
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_fields(
        &mut self,
        depth: usize,
        end_group_field: Option<u32>,
        mut stats: Option<&mut WalkStats>,
    ) -> Result<Value, String> {
        if depth > MAX_DEPTH {
            return Err("maximum protobuf nesting depth exceeded".to_string());
        }
        let mut map = Map::new();
        while self.pos < self.bytes.len() {
            let tag = self.read_varint()?;
            if tag > u64::from(u32::MAX) {
                return Err(format!("field tag overflow at byte {}", self.pos));
            }
            let wire_type = (tag & 0x07) as u8;
            let field_number = (tag >> 3) as u32;
            if field_number == 0 || field_number > MAX_FIELD_NUMBER {
                return Err(format!("invalid field number {field_number}"));
            }

            if wire_type == 4 {
                if let Some(stats) = stats.as_deref_mut() {
                    stats.saw_group = true;
                }
                return match end_group_field {
                    Some(expected) if expected == field_number => Ok(Value::Object(map)),
                    Some(expected) => Err(format!("mismatched EGROUP {field_number} (expected {expected})")),
                    None => Err(format!("unexpected EGROUP for field {field_number}")),
                };
            }

            if let Some(stats) = stats.as_deref_mut()
                && depth == 0
            {
                stats.note_field(field_number);
            }

            let val = match wire_type {
                0 => {
                    if let Some(stats) = stats.as_deref_mut()
                        && depth == 0
                    {
                        stats.varint_fields += 1;
                    }
                    let v = self.read_varint()?;
                    Value::Number(Number::from(v))
                }
                1 => {
                    if let Some(stats) = stats.as_deref_mut()
                        && depth == 0
                    {
                        stats.fixed_fields += 1;
                    }
                    let s = self.read_slice(8)?;
                    let v = u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]);
                    Value::Number(Number::from(v))
                }
                2 => {
                    let len_u64 = self.read_varint()?;
                    let len = usize::try_from(len_u64).map_err(|_| "length overflow".to_string())?;
                    let payload = self.read_slice(len)?;
                    decode_length_delimited(payload, depth + 1, stats.as_deref_mut())
                }
                3 => {
                    if let Some(stats) = stats.as_deref_mut() {
                        stats.saw_group = true;
                    }
                    self.read_fields(depth + 1, Some(field_number), None)?
                }
                5 => {
                    if let Some(stats) = stats.as_deref_mut()
                        && depth == 0
                    {
                        stats.fixed_fields += 1;
                    }
                    let s = self.read_slice(4)?;
                    let v = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                    Value::Number(Number::from(v))
                }
                other => return Err(format!("unsupported wire type {other}")),
            };

            insert_field(&mut map, field_number, val);
        }

        if let Some(expected) = end_group_field {
            return Err(format!("unclosed SGROUP for field {expected}"));
        }
        Ok(Value::Object(map))
    }
}

fn decode_length_delimited(payload: &[u8], depth: usize, stats: Option<&mut WalkStats>) -> Value {
    if payload.is_empty() {
        return Value::String(String::new());
    }
    // Check single-line printable UTF-8 first so short ASCII strings like "haha"
    // (`0x68 0x61 0x68 0x61`, syntactically valid `{13: [97, 97]}`) stay text,
    // while nested messages starting with field 1 wire type 2 (`0x0a` == '\n')
    // still fall through to recursive message parsing.
    if is_single_line_printable_utf8(payload)
        && let Ok(text) = std::str::from_utf8(payload)
    {
        if let Some(stats) = stats {
            stats.saw_len_text_or_nested = true;
        }
        return Value::String(text.to_string());
    }
    if depth <= MAX_DEPTH {
        let mut nested_stats = WalkStats::default();
        if let Ok(nested) = decode_message(payload, depth, Some(&mut nested_stats)) {
            let clean_nested = !nested_stats.saw_overlong_varint && !nested_stats.saw_group;
            let multiline_text = is_multiline_printable_utf8(payload);
            // Only prefer multiline UTF-8 over nested message if the nested parse looks suspicious.
            if !multiline_text || (clean_nested && payload.starts_with(&[0x0A])) {
                if let Some(stats) = stats
                    && clean_nested
                {
                    stats.saw_len_text_or_nested = true;
                }
                return nested;
            }
        }
    }
    if is_multiline_printable_utf8(payload)
        && let Ok(text) = std::str::from_utf8(payload)
    {
        if let Some(stats) = stats {
            stats.saw_len_text_or_nested = true;
        }
        return Value::String(text.to_string());
    }
    if let Some(stats) = stats {
        stats.raw_len_fields += 1;
    }
    Value::String(format!("0x{}", super::hex(payload)))
}

fn is_single_line_printable_utf8(bytes: &[u8]) -> bool {
    if bytes.contains(&0) {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    !text.is_empty() && text.chars().all(|ch| !ch.is_control())
}

fn is_multiline_printable_utf8(bytes: &[u8]) -> bool {
    if bytes.contains(&0) {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    !text.is_empty()
        && text
            .chars()
            .all(|ch| !ch.is_control() || matches!(ch, '\n' | '\r' | '\t'))
}

fn insert_field(map: &mut Map<String, Value>, field_number: u32, value: Value) {
    let key = field_number.to_string();
    match map.get_mut(&key) {
        Some(Value::Array(items)) => items.push(value),
        Some(existing) => {
            let prev = existing.take();
            *existing = Value::Array(vec![prev, value]);
        }
        None => {
            map.insert(key, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use prost::Message;
    use serde_json::json;

    use super::*;

    #[derive(Clone, PartialEq, Message)]
    struct Inner {
        #[prost(string, tag = "1")]
        label: String,
        #[prost(fixed32, tag = "2")]
        flags: u32,
    }

    #[derive(Clone, PartialEq, Message)]
    struct Outer {
        #[prost(int32, tag = "1")]
        id: i32,
        #[prost(message, optional, tag = "2")]
        inner: Option<Inner>,
        #[prost(string, repeated, tag = "3")]
        tags: Vec<String>,
        #[prost(bytes = "vec", tag = "4")]
        raw: Vec<u8>,
    }

    #[test]
    fn decodes_prost_nested_and_repeated_messages() {
        let msg = Outer {
            id: 42,
            inner: Some(Inner {
                label: "abc".to_string(),
                flags: 0x0102_0304,
            }),
            tags: vec!["haha".to_string(), "line1\nline2".to_string()],
            raw: vec![0xDE, 0xAD, 0xBE, 0xEF],
        };
        let encoded = msg.encode_to_vec();
        assert!(looks_like_auto(&encoded));

        let decoded = decode_result(&encoded).expect("decode proto");
        assert_eq!(decoded["1"], json!(42));
        assert_eq!(decoded["2"]["1"], json!("abc"));
        assert_eq!(decoded["2"]["2"], json!(0x0102_0304));
        assert_eq!(decoded["3"], json!(["haha", "line1\nline2"]));
        assert_eq!(decoded["4"], json!("0xdeadbeef"));
    }

    #[test]
    fn handles_32_byte_string_nested_message_starting_with_newline() {
        #[derive(Clone, PartialEq, Message)]
        struct Boxed {
            #[prost(int32, tag = "1")]
            kind: i32,
            #[prost(message, optional, tag = "2")]
            inner: Option<InnerLong>,
        }
        #[derive(Clone, PartialEq, Message)]
        struct InnerLong {
            #[prost(string, tag = "1")]
            text: String,
        }
        let msg = Boxed {
            kind: 7,
            inner: Some(InnerLong {
                // Length 32 = 0x20 (' '), preceded by tag 0x0a ('\n')
                text: "12345678901234567890123456789012".to_string(),
            }),
        };
        let encoded = msg.encode_to_vec();
        let decoded = decode_result(&encoded).expect("decode boxed");
        assert_eq!(decoded["2"]["1"], json!("12345678901234567890123456789012"));
    }

    #[test]
    fn supports_proto2_groups_and_fixed64_manually() {
        // Field 1 SGROUP (0x0b), inside field 1 varint 9 (0x08 0x09), Field 1 EGROUP (0x0c),
        // Field 2 fixed64 0x0102030405060708 (0x11 ...)
        let bytes = [
            0x0B, 0x08, 0x09, 0x0C, 0x11, 0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01,
        ];
        // Groups stay out of auto-detect
        assert!(!looks_like_auto(&bytes));
        let decoded = decode_result(&bytes).expect("manual group decode");
        assert_eq!(decoded["1"]["1"], json!(9));
        assert_eq!(decoded["2"], json!(0x0102_0304_0506_0708_u64));
    }

    #[test]
    fn auto_detect_rejects_utf8_short_values_and_random_binary_blobs() {
        // Valid UTF-8 must never auto-detect as raw protobuf even if syntactically valid
        assert!(!looks_like_auto(b"hahahahahaha"));
        // Short (<= 10 bytes) binary must never auto-detect
        assert!(!looks_like_auto(&[0x08, 0x01, 0x10, 0x02, 0x18, 0x03]));
        // Random PRNG binary payloads must produce 0 false positives across 20,000 samples
        let mut seed = 0x1234_5678_9ABC_DEF0_u64;
        let mut next_byte = || -> u8 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 56) as u8
        };
        let mut false_positives = 0usize;
        for i in 0..20_000usize {
            let len = 11 + (i % 53);
            let buf: Vec<u8> = (0..len).map(|_| next_byte()).collect();
            if looks_like_auto(&buf) {
                false_positives += 1;
            }
        }
        assert_eq!(false_positives, 0, "random binary blobs triggered protobuf auto-detect");
    }

    #[test]
    fn rejects_invalid_wire_data_and_trailing_bytes() {
        assert!(decode_result(&[]).is_err());
        assert!(decode_result(&[0x00, 0x01]).is_err()); // field 0
        assert!(decode_result(&[0x0E, 0x01]).is_err()); // wire type 6
        assert!(decode_result(&[0x0F, 0x01]).is_err()); // wire type 7
        assert!(decode_result(&[0x0B, 0x08, 0x01]).is_err()); // unclosed group
        assert!(decode_result(&[0x0C]).is_err()); // stray EGROUP
        assert!(decode_result(&[0x0A, 0x05, b'a', b'b']).is_err()); // truncated LEN
    }
}
