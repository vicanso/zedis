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

//! MessagePack wire decoder supporting containers, scalars, `bin`, `ext`, and
//! non-string map keys with a strict EOF check.

use serde_json::{Map, Number, Value, json};

use super::{float, hex, rfc3339_millis, tagged};

const MAX_DEPTH: usize = 64;

/// Heuristic + strict check for auto-detecting MessagePack containers (`map` or
/// `array` with at least one element) without misclassifying raw scalars or
/// random short binary blobs.
pub fn looks_like_container(bytes: &[u8]) -> bool {
    let Some(&first) = bytes.first() else {
        return false;
    };
    let is_non_empty_container = match first {
        0x81..=0x8f | 0x91..=0x9f => true,
        0xdc | 0xde => bytes.get(1..3).is_some_and(|s| u16::from_be_bytes([s[0], s[1]]) > 0),
        0xdd | 0xdf => bytes
            .get(1..5)
            .is_some_and(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]) > 0),
        _ => false,
    };
    is_non_empty_container && decode_result(bytes).is_ok()
}

/// Decodes any MessagePack value (containers, strings, numbers, booleans,
/// `nil`, `bin`, and `ext`) requiring exact consumption of all input bytes.
pub fn decode_result(bytes: &[u8]) -> Result<Value, String> {
    if bytes.is_empty() {
        return Err("empty input".to_string());
    }
    let mut reader = Reader {
        bytes,
        pos: 0,
        depth: 0,
    };
    let value = reader.read_value()?;
    if reader.pos != bytes.len() {
        return Err(format!("trailing bytes at offset {}", reader.pos));
    }
    Ok(value)
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Reader<'a> {
    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        let b = *self
            .bytes
            .get(self.pos)
            .ok_or_else(|| format!("unexpected EOF at byte {}", self.pos))?;
        self.pos += 1;
        Ok(b)
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|&end| end <= self.bytes.len())
            .ok_or_else(|| format!("truncated payload at byte {} (need {len} bytes)", self.pos))?;
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_be_u16(&mut self) -> Result<u16, String> {
        let s = self.read_slice(2)?;
        Ok(u16::from_be_bytes([s[0], s[1]]))
    }

    fn read_be_u32(&mut self) -> Result<u32, String> {
        let s = self.read_slice(4)?;
        Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }

    fn read_be_u64(&mut self) -> Result<u64, String> {
        let s = self.read_slice(8)?;
        Ok(u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
    }

    fn read_value(&mut self) -> Result<Value, String> {
        let marker = self.read_u8()?;
        match marker {
            0x00..=0x7f => Ok(Value::Number(Number::from(marker))),
            0xe0..=0xff => Ok(Value::Number(Number::from(i64::from(marker as i8)))),
            0x80..=0x8f => self.read_map(usize::from(marker & 0x0f)),
            0x90..=0x9f => self.read_array(usize::from(marker & 0x0f)),
            0xa0..=0xbf => self.read_str(usize::from(marker & 0x1f)),
            0xc0 => Ok(Value::Null),
            0xc1 => Err(format!("reserved MessagePack marker 0xc1 at byte {}", self.pos - 1)),
            0xc2 => Ok(Value::Bool(false)),
            0xc3 => Ok(Value::Bool(true)),
            0xc4 => {
                let len = usize::from(self.read_u8()?);
                self.read_bin(len)
            }
            0xc5 => {
                let len = usize::from(self.read_be_u16()?);
                self.read_bin(len)
            }
            0xc6 => {
                let len = self.read_be_u32()? as usize;
                self.read_bin(len)
            }
            0xc7 => {
                let len = usize::from(self.read_u8()?);
                let kind = self.read_u8()? as i8;
                self.read_ext(kind, len)
            }
            0xc8 => {
                let len = usize::from(self.read_be_u16()?);
                let kind = self.read_u8()? as i8;
                self.read_ext(kind, len)
            }
            0xc9 => {
                let len = self.read_be_u32()? as usize;
                let kind = self.read_u8()? as i8;
                self.read_ext(kind, len)
            }
            0xca => {
                let bits = self.read_be_u32()?;
                Ok(float(f64::from(f32::from_bits(bits))))
            }
            0xcb => {
                let bits = self.read_be_u64()?;
                Ok(float(f64::from_bits(bits)))
            }
            0xcc => Ok(Value::Number(Number::from(self.read_u8()?))),
            0xcd => Ok(Value::Number(Number::from(self.read_be_u16()?))),
            0xce => Ok(Value::Number(Number::from(self.read_be_u32()?))),
            0xcf => Ok(Value::Number(Number::from(self.read_be_u64()?))),
            0xd0 => {
                let v = self.read_u8()? as i8;
                Ok(Value::Number(Number::from(i64::from(v))))
            }
            0xd1 => {
                let s = self.read_slice(2)?;
                Ok(Value::Number(Number::from(i64::from(i16::from_be_bytes([s[0], s[1]])))))
            }
            0xd2 => {
                let s = self.read_slice(4)?;
                Ok(Value::Number(Number::from(i64::from(i32::from_be_bytes([
                    s[0], s[1], s[2], s[3],
                ])))))
            }
            0xd3 => {
                let s = self.read_slice(8)?;
                Ok(Value::Number(Number::from(i64::from_be_bytes([
                    s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
                ]))))
            }
            0xd4 => {
                let kind = self.read_u8()? as i8;
                self.read_ext(kind, 1)
            }
            0xd5 => {
                let kind = self.read_u8()? as i8;
                self.read_ext(kind, 2)
            }
            0xd6 => {
                let kind = self.read_u8()? as i8;
                self.read_ext(kind, 4)
            }
            0xd7 => {
                let kind = self.read_u8()? as i8;
                self.read_ext(kind, 8)
            }
            0xd8 => {
                let kind = self.read_u8()? as i8;
                self.read_ext(kind, 16)
            }
            0xd9 => {
                let len = usize::from(self.read_u8()?);
                self.read_str(len)
            }
            0xda => {
                let len = usize::from(self.read_be_u16()?);
                self.read_str(len)
            }
            0xdb => {
                let len = self.read_be_u32()? as usize;
                self.read_str(len)
            }
            0xdc => {
                let len = usize::from(self.read_be_u16()?);
                self.read_array(len)
            }
            0xdd => {
                let len = self.read_be_u32()? as usize;
                self.read_array(len)
            }
            0xde => {
                let len = usize::from(self.read_be_u16()?);
                self.read_map(len)
            }
            0xdf => {
                let len = self.read_be_u32()? as usize;
                self.read_map(len)
            }
        }
    }

    fn read_str(&mut self, len: usize) -> Result<Value, String> {
        let slice = self.read_slice(len)?;
        let text = std::str::from_utf8(slice).map_err(|_| "invalid UTF-8 in MessagePack string".to_string())?;
        Ok(Value::String(text.to_string()))
    }

    fn read_bin(&mut self, len: usize) -> Result<Value, String> {
        let slice = self.read_slice(len)?;
        Ok(tagged("$bytes", Value::String(hex(slice))))
    }

    fn read_ext(&mut self, kind: i8, len: usize) -> Result<Value, String> {
        let slice = self.read_slice(len)?;
        if kind == -1
            && let Some(ts) = decode_msgpack_timestamp(slice)
        {
            return Ok(Value::String(ts));
        }
        Ok(json!({
            "$ext": {
                "type": kind,
                "bytes": hex(slice),
            }
        }))
    }

    fn read_array(&mut self, len: usize) -> Result<Value, String> {
        if self.depth >= MAX_DEPTH {
            return Err("maximum MessagePack nesting depth exceeded".to_string());
        }
        if len > self.remaining() {
            return Err("MessagePack array length exceeds remaining bytes".to_string());
        }
        self.depth += 1;
        let mut items = Vec::with_capacity(len.min(1024));
        for _ in 0..len {
            items.push(self.read_value()?);
        }
        self.depth -= 1;
        Ok(Value::Array(items))
    }

    fn read_map(&mut self, len: usize) -> Result<Value, String> {
        if self.depth >= MAX_DEPTH {
            return Err("maximum MessagePack nesting depth exceeded".to_string());
        }
        if len.saturating_mul(2) > self.remaining() {
            return Err("MessagePack map length exceeds remaining bytes".to_string());
        }
        self.depth += 1;
        let mut map = Map::new();
        for _ in 0..len {
            let key = key_to_string(self.read_value()?);
            let value = self.read_value()?;
            map.insert(key, value);
        }
        self.depth -= 1;
        Ok(Value::Object(map))
    }
}

fn key_to_string(key: Value) -> String {
    match key {
        Value::String(s) => s,
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn decode_msgpack_timestamp(slice: &[u8]) -> Option<String> {
    let millis = match slice.len() {
        4 => i64::from(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]])).checked_mul(1000)?,
        8 => {
            let data = u64::from_be_bytes([
                slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
            ]);
            let nanos = (data >> 34) as i64;
            let secs = (data & 0x0003_FFFF_FFFF) as i64;
            secs.checked_mul(1000)?.checked_add(nanos / 1_000_000)?
        }
        12 => {
            let nanos = i64::from(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]));
            let secs = i64::from_be_bytes([
                slice[4], slice[5], slice[6], slice[7], slice[8], slice[9], slice[10], slice[11],
            ]);
            secs.checked_mul(1000)?.checked_add(nanos / 1_000_000)?
        }
        _ => return None,
    };
    rfc3339_millis(millis)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_scalars_containers_bin_ext_and_non_string_keys() {
        // Positive fixint scalar
        assert_eq!(decode_result(&[42]).expect("fixint"), json!(42));
        assert!(!looks_like_container(&[42]));

        // Fixstr scalar
        assert_eq!(decode_result(b"\xa5hello").expect("fixstr"), json!("hello"));
        assert!(!looks_like_container(b"\xa5hello"));

        // Map with int key, float, bin, timestamp ext (-1, 4 bytes: 1_700_000_000 = 0x6553_F100)
        let bytes = [
            0x83, // fixmap(3)
            0x01, 0xa2, b'o', b'k', // 1 => "ok"
            0xa3, b'b', b'i', b'n', 0xc4, 0x02, 0xde, 0xad, // "bin" => bin(2) dead
            0xa2, b't', b's', 0xd6, 0xff, 0x65, 0x53, 0xf1, 0x00, // "ts" => fixext4(-1)
        ];
        assert!(looks_like_container(&bytes));
        let decoded = decode_result(&bytes).expect("map");
        assert_eq!(decoded["1"], json!("ok"));
        assert_eq!(decoded["bin"], json!({ "$bytes": "dead" }));
        assert_eq!(decoded["ts"], json!("2023-11-14T22:13:20Z"));
    }

    #[test]
    fn rejects_trailing_bytes_reserved_marker_and_huge_lengths() {
        assert!(decode_result(&[42, 0]).is_err());
        assert!(decode_result(&[0xc1]).is_err());
        assert!(decode_result(&[0xdd, 0xff, 0xff, 0xff, 0xff, 0x01]).is_err());
        assert!(decode_result(&[]).is_err());
        assert!(!looks_like_container(&[0x80])); // empty map stays out of auto-detect
        assert_eq!(decode_result(&[0x80]).expect("empty map manual"), json!({}));
    }
}
