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

//! Strict RFC 8949 CBOR → JSON decoder for read-only value previews.
//!
//! Because CBOR values carry no fixed multi-byte magic by default, [`looks_like`]
//! rejects empty payloads and bare scalars (integers, short byte strings,
//! booleans) that commonly collide with plain counters or binary blobs,
//! accepting only non-empty CBOR maps/arrays or values tagged with the RFC 8949
//! self-described CBOR tag (`55799`, `0xd9 0xd9 0xf7`). As with every binary
//! codec here, [`decode`] succeeds only when the entire input is consumed with
//! zero trailing bytes.

use super::{describe_instant, float, hex, rfc3339_millis, tagged};
use serde_json::{Map, Number, Value};

const MAX_DEPTH: usize = 64;
const MAX_COLLECTION_ITEMS: usize = 65_536;
const SELF_DESCRIBED_TAG_PREFIX: [u8; 3] = [0xd9, 0xd9, 0xf7];

/// Whether `bytes` opens with a CBOR self-described tag (`55799`) or a
/// non-empty CBOR map/array header.
pub fn looks_like(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    if bytes.starts_with(&SELF_DESCRIBED_TAG_PREFIX) && bytes.len() > SELF_DESCRIBED_TAG_PREFIX.len() {
        return true;
    }
    let b0 = bytes[0];
    // Non-empty definite/indefinite Map (major 5: 0xa1..=0xbb, or 0xbf followed by non-break)
    // or non-empty definite/indefinite Array (major 4: 0x81..=0x9b, or 0x9f followed by non-break).
    (0xa1..=0xbb).contains(&b0)
        || (0x81..=0x9b).contains(&b0)
        || ((b0 == 0xbf || b0 == 0x9f) && bytes.get(1).is_some_and(|&next| next != 0xff))
}

/// Decodes a complete CBOR payload into JSON, returning `None` if [`looks_like`]
/// rejects the header, any item is malformed, or trailing bytes remain.
pub fn decode(bytes: &[u8]) -> Option<Value> {
    if !looks_like(bytes) {
        return None;
    }
    decode_result(bytes).ok()
}

/// Decodes any complete CBOR data item (scalars or containers), rejecting
/// truncated items or trailing bytes.
pub fn decode_result(bytes: &[u8]) -> Result<Value, String> {
    if bytes.is_empty() {
        return Err("empty input".to_string());
    }
    let mut reader = Reader {
        bytes,
        pos: 0,
        depth: 0,
    };
    let value = reader
        .read_value()
        .map_err(|()| format!("invalid CBOR item near byte {}", reader.pos))?;
    if reader.pos != bytes.len() {
        return Err(format!("trailing bytes at offset {}", reader.pos));
    }
    Ok(value)
}

type Parsed<T> = Result<T, ()>;

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl Reader<'_> {
    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn take(&mut self, n: usize) -> Parsed<&[u8]> {
        let end = self.pos.checked_add(n).ok_or(())?;
        let slice = self.bytes.get(self.pos..end).ok_or(())?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Parsed<u8> {
        Ok(self.take(1)?[0])
    }

    fn read_uint(&mut self, ai: u8) -> Parsed<u64> {
        match ai {
            0..=23 => Ok(u64::from(ai)),
            24 => Ok(u64::from(self.u8()?)),
            25 => {
                let b: [u8; 2] = self.take(2)?.try_into().map_err(|_| ())?;
                Ok(u64::from(u16::from_be_bytes(b)))
            }
            26 => {
                let b: [u8; 4] = self.take(4)?.try_into().map_err(|_| ())?;
                Ok(u64::from(u32::from_be_bytes(b)))
            }
            27 => {
                let b: [u8; 8] = self.take(8)?.try_into().map_err(|_| ())?;
                Ok(u64::from_be_bytes(b))
            }
            _ => Err(()),
        }
    }

    fn enter_nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        if self.depth >= MAX_DEPTH {
            return Err(());
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }

    fn read_value(&mut self) -> Parsed<Value> {
        let initial = self.u8()?;
        let major = initial >> 5;
        let ai = initial & 0x1f;
        match major {
            0 => Ok(Value::Number(Number::from(self.read_uint(ai)?))),
            1 => {
                let n = self.read_uint(ai)?;
                let signed = -1_i128 - i128::from(n);
                if let Ok(v) = i64::try_from(signed) {
                    Ok(Value::Number(Number::from(v)))
                } else {
                    Ok(Value::String(signed.to_string()))
                }
            }
            2 => {
                let bytes = self.read_bytes_raw(ai)?;
                Ok(tagged("$bytes", Value::String(hex(&bytes))))
            }
            3 => {
                let text = self.read_text_string(ai)?;
                Ok(Value::String(text))
            }
            4 => self.enter_nested(|r| r.read_array(ai)),
            5 => self.enter_nested(|r| r.read_map(ai)),
            6 => self.enter_nested(|r| r.read_tag(ai)),
            7 => self.read_simple_or_float(ai),
            _ => Err(()),
        }
    }

    fn read_bytes_raw(&mut self, ai: u8) -> Parsed<Vec<u8>> {
        if ai != 31 {
            let len = usize::try_from(self.read_uint(ai)?).map_err(|_| ())?;
            return Ok(self.take(len)?.to_vec());
        }
        let mut out = Vec::new();
        loop {
            match self.peek() {
                Some(0xff) => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(chunk_head) if (chunk_head >> 5) == 2 && (chunk_head & 0x1f) != 31 => {
                    self.pos += 1;
                    let len = usize::try_from(self.read_uint(chunk_head & 0x1f)?).map_err(|_| ())?;
                    out.extend_from_slice(self.take(len)?);
                }
                _ => return Err(()),
            }
        }
    }

    fn read_text_string(&mut self, ai: u8) -> Parsed<String> {
        if ai != 31 {
            let len = usize::try_from(self.read_uint(ai)?).map_err(|_| ())?;
            let slice = self.take(len)?;
            return std::str::from_utf8(slice).map(str::to_string).map_err(|_| ());
        }
        let mut out = String::new();
        loop {
            match self.peek() {
                Some(0xff) => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(chunk_head) if (chunk_head >> 5) == 3 && (chunk_head & 0x1f) != 31 => {
                    self.pos += 1;
                    let len = usize::try_from(self.read_uint(chunk_head & 0x1f)?).map_err(|_| ())?;
                    let slice = self.take(len)?;
                    let chunk = std::str::from_utf8(slice).map_err(|_| ())?;
                    out.push_str(chunk);
                }
                _ => return Err(()),
            }
        }
    }

    fn read_array(&mut self, ai: u8) -> Parsed<Value> {
        if ai != 31 {
            let count = usize::try_from(self.read_uint(ai)?).map_err(|_| ())?;
            if count > MAX_COLLECTION_ITEMS || count > self.remaining() {
                return Err(());
            }
            let mut items = Vec::with_capacity(count.min(1024));
            for _ in 0..count {
                items.push(self.read_value()?);
            }
            return Ok(Value::Array(items));
        }
        let mut items = Vec::new();
        loop {
            if self.peek() == Some(0xff) {
                self.pos += 1;
                return Ok(Value::Array(items));
            }
            if items.len() >= MAX_COLLECTION_ITEMS {
                return Err(());
            }
            items.push(self.read_value()?);
        }
    }

    fn read_map(&mut self, ai: u8) -> Parsed<Value> {
        if ai != 31 {
            let count = usize::try_from(self.read_uint(ai)?).map_err(|_| ())?;
            if count > MAX_COLLECTION_ITEMS || count.saturating_mul(2) > self.remaining() {
                return Err(());
            }
            let mut map = Map::with_capacity(count.min(1024));
            for _ in 0..count {
                let key = self.read_map_key()?;
                let value = self.read_value()?;
                map.insert(key, value);
            }
            return Ok(Value::Object(map));
        }
        let mut map = Map::new();
        loop {
            if self.peek() == Some(0xff) {
                self.pos += 1;
                return Ok(Value::Object(map));
            }
            if map.len() >= MAX_COLLECTION_ITEMS {
                return Err(());
            }
            let key = self.read_map_key()?;
            let value = self.read_value()?;
            map.insert(key, value);
        }
    }

    fn read_map_key(&mut self) -> Parsed<String> {
        match self.read_value()? {
            Value::String(s) => Ok(s),
            Value::Number(n) => Ok(n.to_string()),
            Value::Bool(b) => Ok(b.to_string()),
            Value::Null => Ok("null".to_string()),
            other => serde_json::to_string(&other).map_err(|_| ()),
        }
    }

    fn read_tag(&mut self, ai: u8) -> Parsed<Value> {
        let tag = self.read_uint(ai)?;
        let inner = self.read_value()?;
        match tag {
            // Tag 55799 (self-described CBOR) and Tag 0 (RFC 3339 string).
            55799 | 0 => Ok(inner),
            // Tag 1 (epoch-based date/time).
            1 => Ok(format_epoch_tag(inner)),
            // Tag 2/3 (unsigned/negative bignum encoded as big-endian byte string).
            2 | 3 => Ok(format_bignum_tag(tag == 3, inner)),
            _ => Ok(inner),
        }
    }

    fn read_simple_or_float(&mut self, ai: u8) -> Parsed<Value> {
        match ai {
            20 => Ok(Value::Bool(false)),
            21 => Ok(Value::Bool(true)),
            22 | 23 => Ok(Value::Null),
            25 => {
                let b: [u8; 2] = self.take(2)?.try_into().map_err(|_| ())?;
                Ok(float(f16_to_f64(u16::from_be_bytes(b))))
            }
            26 => {
                let b: [u8; 4] = self.take(4)?.try_into().map_err(|_| ())?;
                Ok(float(f64::from(f32::from_bits(u32::from_be_bytes(b)))))
            }
            27 => {
                let b: [u8; 8] = self.take(8)?.try_into().map_err(|_| ())?;
                Ok(float(f64::from_bits(u64::from_be_bytes(b))))
            }
            // Reject unassigned simple values (0..=19, 24), reserved (28..=30),
            // and stray break markers (31) outside an indefinite container.
            _ => Err(()),
        }
    }
}

fn format_epoch_tag(inner: Value) -> Value {
    if let Value::Number(ref num) = inner {
        if let Some(secs) = num.as_i64()
            && let Some(described) = describe_instant(secs)
        {
            return Value::String(described);
        }
        if let Some(secs_f) = num.as_f64()
            && secs_f.is_finite()
        {
            let millis_f = (secs_f * 1000.0).round();
            if millis_f >= i64::MIN as f64
                && millis_f <= i64::MAX as f64
                && let Some(stamp) = rfc3339_millis(millis_f as i64)
            {
                return Value::String(stamp);
            }
        }
    }
    tagged("$timestamp", inner)
}

fn format_bignum_tag(negative: bool, inner: Value) -> Value {
    if let Value::Object(ref map) = inner
        && let Some(Value::String(hex_str)) = map.get("$bytes")
        && hex_str.len() <= 32
        && let Ok(magnitude) = u128::from_str_radix(hex_str, 16)
    {
        if !negative {
            return tagged("$bignum", Value::String(magnitude.to_string()));
        }
        if let Some(val) = magnitude.checked_add(1) {
            return tagged("$bignum", Value::String(format!("-{val}")));
        }
    }
    tagged(if negative { "$negbignum" } else { "$bignum" }, inner)
}

fn f16_to_f64(bits: u16) -> f64 {
    let sign = if (bits & 0x8000) != 0 { -1.0_f64 } else { 1.0_f64 };
    let exp = (bits >> 10) & 0x1f;
    let frac = bits & 0x03ff;
    if exp == 0 {
        if frac == 0 {
            sign * 0.0
        } else {
            sign * (f64::from(frac) / 1024.0) * 2.0_f64.powi(-14)
        }
    } else if exp == 31 {
        if frac == 0 { sign * f64::INFINITY } else { f64::NAN }
    } else {
        sign * (1.0 + f64::from(frac) / 1024.0) * 2.0_f64.powi(i32::from(exp) - 15)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_maps_arrays_scalars_and_nested_structures() {
        // {"a": 1, "b": [-2, true, null, "ok"], 7: h'de ad'}
        let payload = [
            0xa3, // map(3)
            0x61, b'a', 0x01, // "a": 1
            0x61, b'b', // "b":
            0x84, // array(4)
            0x21, // -2
            0xf5, // true
            0xf6, // null
            0x62, b'o', b'k', // "ok"
            0x07, // integer map key 7
            0x42, 0xde, 0xad, // bstr(2)
        ];
        assert!(looks_like(&payload));
        let decoded = decode(&payload).expect("cbor map");
        assert_eq!(
            decoded,
            json!({
                "a": 1,
                "b": [-2, true, null, "ok"],
                "7": {"$bytes": "dead"}
            })
        );
    }

    #[test]
    fn decodes_self_described_tag_and_epoch_timestamps() {
        // Tag 55799 wrapping Tag 1 (epoch 1_700_000_000 = 0x6553_f100) inside a map.
        let payload = [
            0xd9, 0xd9, 0xf7, // tag(55799)
            0xa1, // map(1)
            0x62, b't', b's', // "ts"
            0xc1, 0x1a, 0x65, 0x53, 0xf1, 0x00, // tag(1) 1700000000
        ];
        let decoded = decode(&payload).expect("self-described cbor");
        let ts = decoded.get("ts").and_then(Value::as_str).expect("ts string");
        assert!(ts.starts_with("2023-11-14T22:13:20Z"), "{ts}");

        // Self-described scalar (tag 55799 wrapping string "hello").
        let scalar = [0xd9, 0xd9, 0xf7, 0x65, b'h', b'e', b'l', b'l', b'o'];
        assert_eq!(decode(&scalar), Some(json!("hello")));
    }

    #[test]
    fn decodes_floats_bignums_and_indefinite_containers() {
        // Indefinite map {"f16": 1.5 (0x3e00), "f32": 2.5, "big": tag(2) 0x0100}
        let mut payload = vec![
            0xbf, // indefinite map
            0x63, b'f', b'1', b'6', 0xf9, 0x3e, 0x00, // f16 1.5
            0x63, b'f', b'3', b'2', 0xfa,
        ];
        payload.extend_from_slice(&2.5_f32.to_be_bytes());
        payload.extend_from_slice(&[0x63, b'b', b'i', b'g', 0xc2, 0x42, 0x01, 0x00]); // tag(2) 256
        payload.push(0xff); // break
        let decoded = decode(&payload).expect("indefinite cbor");
        assert_eq!(decoded["f16"], json!(1.5));
        assert_eq!(decoded["f32"], json!(2.5));
        assert_eq!(decoded["big"], json!({"$bignum": "256"}));
    }

    #[test]
    fn rejects_bare_scalars_trailing_bytes_and_malformed_headers() {
        assert!(!looks_like(&[]));
        assert!(!looks_like(&[0x01])); // bare integer 1
        assert!(!looks_like(&[0xa0])); // empty map
        assert!(!looks_like(&[0x80])); // empty array
        assert!(!looks_like(&[0xbf, 0xff])); // empty indefinite map
        assert!(!looks_like(&[0x9f, 0xff])); // empty indefinite array
        assert_eq!(decode(&[0x01]), None);

        // Valid map with one trailing garbage byte must fail.
        assert_eq!(decode(&[0xa1, 0x61, b'a', 0x01, 0x00]), None);
        // Truncated header / huge length claim must fail without panicking or OOMing.
        assert_eq!(
            decode(&[0x9b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01]),
            None
        );
        // Unclosed indefinite array.
        assert_eq!(decode(&[0x9f, 0x01]), None);
        // Stray break outside indefinite container.
        assert_eq!(decode(&[0x81, 0xff]), None);
    }
}
