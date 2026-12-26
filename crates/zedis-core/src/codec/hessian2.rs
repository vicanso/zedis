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

//! Pure-Rust Hessian 2.0 (`hessian-lite` / Apache Dubbo) binary decoder → JSON
//! for read-only value inspection, with strict auto-detection for Dubbo POJOs
//! and non-UTF-8 structured containers.

use serde_json::{Map, Number, Value, json};

use super::{float, hex, rfc3339_millis, tagged};

const MAX_DEPTH: usize = 64;
const MAX_COLLECTION_ITEMS: usize = 65_536;
const MAX_EXPANDED: usize = 100_000;
const AUTO_MIN_LEN: usize = 9;

struct ClassDef(String, Vec<String>);

enum RefSlot {
    Pending,
    Ready(Value, usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RootKind {
    ClassInstance,
    Map,
    TypedList,
    Other,
}

#[derive(Default)]
struct AutoStats {
    class_defs: Vec<String>,
    saw_class_instance: bool,
    saw_field_or_entry: bool,
    root: Option<(RootKind, usize)>,
    all_printable: bool,
}

/// Strictly auto-detects Hessian 2.0 payloads (`len > 8`, 100% consumed) ONLY
/// for `'C'` + dotted Java class instance/fields or non-ASCII invalid UTF-8
/// structured containers with printable UTF-8 keys and class names.
pub fn try_auto_decode_hessian2(bytes: &[u8]) -> Option<Value> {
    if bytes.len() < AUTO_MIN_LEN {
        return None;
    }
    // O(1) prefilter: auto-detected Hessian2 roots can only begin with a
    // class definition ('C'), object instance ('O' or 0x60..=0x6f), map ('M'/'H'),
    // or typed list (0x55..=0x58, 0x70..=0x77). Reject all other leading bytes
    // before scanning the full payload with is_ascii() / from_utf8().
    let first = bytes[0];
    if !matches!(
        first,
        b'C' | b'O' | 0x60..=0x6f | b'M' | b'H' | 0x55..=0x58 | 0x70..=0x77
    ) {
        return None;
    }
    let is_leading_class = first == b'C';
    let non_utf8 = !bytes.is_ascii() && std::str::from_utf8(bytes).is_err();
    if !is_leading_class && !non_utf8 {
        return None;
    }
    let (value, stats) = decode_internal(bytes, true).ok()?;
    let stats = stats?;
    let root = stats.root.filter(|_| stats.all_printable)?;
    let valid_pojo = is_leading_class
        && stats.class_defs.first().is_some_and(|n| n.contains('.'))
        && stats.saw_class_instance
        && (stats.saw_field_or_entry || root.0 == RootKind::ClassInstance);
    let valid_binary_struct = non_utf8
        && matches!(
            root,
            (RootKind::ClassInstance, _) | (RootKind::Map, 1..) | (RootKind::TypedList, 2..)
        );
    (valid_pojo || valid_binary_struct).then_some(value)
}

/// Decodes any complete Hessian 2.0 stream requiring 100% consumption.
pub fn decode_result(bytes: &[u8]) -> Result<Value, String> {
    decode_internal(bytes, false).map(|(value, _)| value)
}

fn decode_internal(bytes: &[u8], track_auto: bool) -> Result<(Value, Option<AutoStats>), String> {
    if bytes.is_empty() {
        return Err("empty input".to_string());
    }
    let stats = track_auto.then(|| AutoStats {
        all_printable: true,
        ..Default::default()
    });
    let mut reader = Reader {
        bytes,
        stats,
        ..Default::default()
    };
    let value = reader.read_value()?;
    if reader.pos != bytes.len() {
        return Err(format!("trailing bytes at offset {}", reader.pos));
    }
    Ok((value, reader.stats))
}

#[derive(Default)]
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
    expanded: usize,
    types: Vec<String>,
    class_defs: Vec<ClassDef>,
    refs: Vec<RefSlot>,
    stats: Option<AutoStats>,
}

impl<'a> Reader<'a> {
    fn read_u8(&mut self) -> Result<u8, String> {
        let b = *self.bytes.get(self.pos).ok_or_else(|| format!("EOF at {}", self.pos))?;
        self.pos += 1;
        Ok(b)
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|&e| e <= self.bytes.len())
            .ok_or_else(|| format!("truncated payload at {} (need {len})", self.pos))?;
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_be<const N: usize>(&mut self) -> Result<[u8; N], String> {
        self.read_slice(N)?.try_into().map_err(|_| "slice mismatch".to_string())
    }

    fn read_cont(&mut self) -> Result<u8, String> {
        let b = self.read_u8()?;
        if (b & 0xC0) != 0x80 {
            return Err(format!("invalid UTF-8 continuation 0x{b:02x}"));
        }
        Ok(b & 0x3F)
    }

    fn note_root(&mut self, is_root: bool, kind: RootKind, items: usize) {
        if is_root
            && let Some(s) = &mut self.stats
            && s.root.is_none()
        {
            s.root = Some((kind, items));
        }
    }

    fn read_value(&mut self) -> Result<Value, String> {
        while self.bytes.get(self.pos) == Some(&0x43) {
            self.pos += 1;
            self.read_class_def()?;
        }
        let is_root = self.depth == 0;
        let tag = self.read_u8()?;
        match tag {
            0x4F | 0x60..=0x6F => {
                let idx = if tag == 0x4F {
                    self.read_nonneg_int("class index")?
                } else {
                    usize::from(tag - 0x60)
                };
                return self.read_object_instance(idx, is_root);
            }
            0x4D | 0x48 => return self.read_map(tag == 0x4D, is_root),
            0x55..=0x58 => {
                return self.read_list(
                    matches!(tag, 0x55 | 0x56),
                    matches!(tag, 0x56 | 0x58).then_some(None),
                    is_root,
                );
            }
            0x70..=0x7F => return self.read_list(tag < 0x78, Some(Some(usize::from(tag & 0x07))), is_root),
            _ => {}
        }
        self.note_root(is_root, RootKind::Other, 0);
        match tag {
            0x4E => Ok(Value::Null),
            0x54 | 0x46 => Ok(Value::Bool(tag == 0x54)),
            0x49 | 0x80..=0xD7 => Ok(Value::Number(Number::from(self.read_int_with_tag(tag)?))),
            0x4C | 0xD8..=0xFF | 0x38..=0x3F | 0x59 => Ok(Value::Number(Number::from(self.read_long_with_tag(tag)?))),
            0x44 | 0x5B..=0x5F => Ok(float(self.read_double_with_tag(tag)?)),
            0x4A | 0x4B => {
                let ms = if tag == 0x4A {
                    i64::from_be_bytes(self.read_be()?)
                } else {
                    i64::from(i32::from_be_bytes(self.read_be()?)) * 60_000
                };
                Ok(tagged(
                    "$date",
                    rfc3339_millis(ms).map_or_else(|| json!(ms), Value::String),
                ))
            }
            0x00..=0x1F | 0x30..=0x33 | 0x52 | 0x53 => Ok(Value::String(self.read_string_with_tag(tag)?)),
            0x20..=0x2F | 0x34..=0x37 | 0x41 | 0x42 => {
                Ok(tagged("$bytes", Value::String(hex(&self.read_binary_with_tag(tag)?))))
            }
            0x51 => self.read_ref(),
            other => Err(format!("unsupported tag 0x{other:02x} at {}", self.pos - 1)),
        }
    }

    fn read_nonneg_int(&mut self, label: &str) -> Result<usize, String> {
        let tag = self.read_u8()?;
        self.read_nonneg_int_with_tag(tag, label)
    }

    fn read_nonneg_int_with_tag(&mut self, tag: u8, label: &str) -> Result<usize, String> {
        usize::try_from(self.read_int_with_tag(tag)?).map_err(|_| format!("negative {label}"))
    }

    fn read_int_with_tag(&mut self, tag: u8) -> Result<i32, String> {
        match tag {
            0x49 => Ok(i32::from_be_bytes(self.read_be()?)),
            0x80..=0xBF => Ok(i32::from(tag) - 0x90),
            0xC0..=0xCF => Ok(((i32::from(tag) - 0xC8) << 8) | i32::from(self.read_u8()?)),
            0xD0..=0xD7 => {
                let [b1, b0] = self.read_be()?;
                Ok(((i32::from(tag) - 0xD4) << 16) | (i32::from(b1) << 8) | i32::from(b0))
            }
            other => Err(format!("expected int tag, got 0x{other:02x}")),
        }
    }

    fn read_long_with_tag(&mut self, tag: u8) -> Result<i64, String> {
        match tag {
            0x4C => Ok(i64::from_be_bytes(self.read_be()?)),
            0xD8..=0xEF => Ok(i64::from(tag) - 0xE0),
            0xF0..=0xFF => Ok(((i64::from(tag) - 0xF8) << 8) | i64::from(self.read_u8()?)),
            0x38..=0x3F => {
                let [b1, b0] = self.read_be()?;
                Ok(((i64::from(tag) - 0x3C) << 16) | (i64::from(b1) << 8) | i64::from(b0))
            }
            0x59 => Ok(i64::from(i32::from_be_bytes(self.read_be()?))),
            other => Err(format!("expected long tag, got 0x{other:02x}")),
        }
    }

    fn read_double_with_tag(&mut self, tag: u8) -> Result<f64, String> {
        match tag {
            0x44 => Ok(f64::from_be_bytes(self.read_be()?)),
            0x5B => Ok(0.0),
            0x5C => Ok(1.0),
            0x5D => Ok(f64::from(self.read_u8()? as i8)),
            0x5E => Ok(f64::from(i16::from_be_bytes(self.read_be()?))),
            0x5F => Ok(0.001_f64 * f64::from(i32::from_be_bytes(self.read_be()?))),
            other => Err(format!("expected double tag, got 0x{other:02x}")),
        }
    }

    fn read_string(&mut self) -> Result<String, String> {
        let tag = self.read_u8()?;
        self.read_string_with_tag(tag)
    }

    fn read_string_with_tag(&mut self, mut tag: u8) -> Result<String, String> {
        let mut units = Vec::new();
        loop {
            let (code_units, is_final) = match tag {
                0x00..=0x1F => (usize::from(tag), true),
                0x30..=0x33 => (((usize::from(tag - 0x30)) << 8) | usize::from(self.read_u8()?), true),
                0x52 | 0x53 => (usize::from(u16::from_be_bytes(self.read_be()?)), tag == 0x53),
                other => return Err(format!("expected string tag, got 0x{other:02x}")),
            };
            self.read_utf16_chunk(code_units, &mut units)?;
            if is_final {
                return String::from_utf16(&units).map_err(|_| "invalid UTF-16 surrogate".to_string());
            }
            tag = self.read_u8()?;
        }
    }

    fn read_utf16_chunk(&mut self, code_units: usize, out: &mut Vec<u16>) -> Result<(), String> {
        let mut read_units = 0usize;
        out.reserve(code_units.min(self.bytes.len() - self.pos));
        while read_units < code_units {
            let b0 = self.read_u8()?;
            let unit = match b0 {
                0x00..=0x7F => u16::from(b0),
                0xC2..=0xDF => (u16::from(b0 & 0x1F) << 6) | u16::from(self.read_cont()?),
                0xE0..=0xEF => {
                    let (b1, b2) = (self.read_cont()?, self.read_cont()?);
                    if b0 == 0xE0 && b1 < 0x20 {
                        return Err("overlong 3-byte UTF-8".to_string());
                    }
                    (u16::from(b0 & 0x0F) << 12) | (u16::from(b1) << 6) | u16::from(b2)
                }
                0xF0..=0xF4 if read_units + 2 <= code_units => {
                    let (b1, b2, b3) = (self.read_cont()?, self.read_cont()?, self.read_cont()?);
                    let cp =
                        (u32::from(b0 & 0x07) << 18) | (u32::from(b1) << 12) | (u32::from(b2) << 6) | u32::from(b3);
                    if !(0x10000..=0x10FFFF).contains(&cp) {
                        return Err("invalid supplementary codepoint".to_string());
                    }
                    let adj = cp - 0x10000;
                    out.extend([(0xD800 + (adj >> 10)) as u16, (0xDC00 + (adj & 0x3FF)) as u16]);
                    read_units += 2;
                    continue;
                }
                _ => return Err(format!("invalid UTF-8 lead 0x{b0:02x}")),
            };
            out.push(unit);
            read_units += 1;
        }
        Ok(())
    }

    fn read_binary_with_tag(&mut self, mut tag: u8) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        loop {
            let (len, is_final) = match tag {
                0x20..=0x2F => (usize::from(tag - 0x20), true),
                0x34..=0x37 => (((usize::from(tag - 0x34)) << 8) | usize::from(self.read_u8()?), true),
                0x41 | 0x42 => (usize::from(u16::from_be_bytes(self.read_be()?)), tag == 0x42),
                other => return Err(format!("expected binary tag, got 0x{other:02x}")),
            };
            out.extend_from_slice(self.read_slice(len)?);
            if is_final {
                return Ok(out);
            }
            tag = self.read_u8()?;
        }
    }

    fn read_type(&mut self) -> Result<String, String> {
        let tag = self.read_u8()?;
        if matches!(tag, 0x49 | 0x80..=0xD7) {
            let idx = self.read_nonneg_int_with_tag(tag, "type idx")?;
            return self
                .types
                .get(idx)
                .cloned()
                .ok_or_else(|| format!("bad type idx {idx}"));
        }
        let name = self.read_string_with_tag(tag)?;
        self.types.push(name.clone());
        Ok(name)
    }

    fn read_class_def(&mut self) -> Result<(), String> {
        if self.class_defs.len() >= MAX_COLLECTION_ITEMS {
            return Err("class definition limit exceeded".to_string());
        }
        let name = self.read_string()?;
        let count = self.read_nonneg_int("field count")?;
        if count > MAX_COLLECTION_ITEMS || count > self.bytes.len() - self.pos {
            return Err("class field count out of bounds".to_string());
        }
        let fields = (0..count).map(|_| self.read_string()).collect::<Result<Vec<_>, _>>()?;
        if let Some(s) = &mut self.stats {
            s.all_printable &= is_printable(&name, false) && fields.iter().all(|f| is_printable(f, false));
            s.saw_field_or_entry |= !fields.is_empty();
            s.class_defs.push(name.clone());
        }
        self.class_defs.push(ClassDef(name, fields));
        Ok(())
    }

    fn with_container(&mut self, f: impl FnOnce(&mut Self) -> Result<Value, String>) -> Result<Value, String> {
        if self.depth >= MAX_DEPTH || self.refs.len() >= MAX_COLLECTION_ITEMS {
            return Err("nesting depth or ref table limit exceeded".to_string());
        }
        let idx = self.refs.len();
        self.refs.push(RefSlot::Pending);
        self.depth += 1;
        let res = f(self);
        self.depth -= 1;
        let value = res?;
        if let Some(slot) = self.refs.get_mut(idx) {
            *slot = RefSlot::Ready(value.clone(), iterative_node_count(&value));
        }
        Ok(value)
    }

    fn read_object_instance(&mut self, class_idx: usize, is_root: bool) -> Result<Value, String> {
        let def = self
            .class_defs
            .get(class_idx)
            .ok_or_else(|| format!("unknown class index {class_idx}"))?;
        let (class_name, fields) = (def.0.clone(), def.1.clone());
        if let Some(s) = &mut self.stats {
            s.saw_class_instance = true;
            s.saw_field_or_entry |= !fields.is_empty();
        }
        self.note_root(is_root, RootKind::ClassInstance, fields.len());
        self.with_container(|r| {
            let mut map = Map::with_capacity(fields.len() + 1);
            map.insert("$class".to_string(), Value::String(class_name));
            for field in fields {
                map.insert(field, r.read_value()?);
            }
            Ok(Value::Object(map))
        })
    }

    fn read_map(&mut self, typed: bool, is_root: bool) -> Result<Value, String> {
        let type_name = if typed { Some(self.read_type()?) } else { None };
        self.with_container(|r| {
            let mut map = Map::new();
            if let Some(name) = type_name.filter(|n| !n.is_empty()) {
                if let Some(s) = &mut r.stats {
                    s.all_printable &= is_printable(&name, false);
                }
                map.insert("$type".to_string(), Value::String(name));
            }
            let mut entries = 0usize;
            while r.bytes.get(r.pos) != Some(&0x5A) {
                if entries >= MAX_COLLECTION_ITEMS {
                    return Err("map item limit exceeded".to_string());
                }
                let (k, v) = (r.read_value()?, r.read_value()?);
                if let Some(s) = &mut r.stats {
                    s.saw_field_or_entry = true;
                    s.all_printable &= matches!(&k, Value::String(text) if is_printable(text, true));
                }
                map.insert(if let Value::String(s) = k { s } else { k.to_string() }, v);
                entries += 1;
            }
            r.pos += 1;
            r.note_root(is_root, RootKind::Map, entries);
            Ok(Value::Object(map))
        })
    }

    fn read_list(&mut self, typed: bool, fixed: Option<Option<usize>>, is_root: bool) -> Result<Value, String> {
        if typed {
            let type_name = self.read_type()?;
            if let Some(s) = &mut self.stats {
                s.all_printable &= is_printable(&type_name, false);
            }
        }
        let fixed_len = match fixed {
            None => None,
            Some(Some(n)) => Some(n),
            Some(None) => Some(self.read_nonneg_int("list len")?),
        };
        if let Some(len) = fixed_len
            && (len > MAX_COLLECTION_ITEMS || len > self.bytes.len() - self.pos)
        {
            return Err("list length out of bounds".to_string());
        }
        self.with_container(|r| {
            let mut items = Vec::with_capacity(fixed_len.unwrap_or(0).min(1024));
            while fixed_len.map_or_else(|| r.bytes.get(r.pos) != Some(&0x5A), |n| items.len() < n) {
                if items.len() >= MAX_COLLECTION_ITEMS {
                    return Err("list item limit exceeded".to_string());
                }
                items.push(r.read_value()?);
            }
            if fixed_len.is_none() {
                r.pos += 1;
            }
            let kind = if typed { RootKind::TypedList } else { RootKind::Other };
            r.note_root(is_root, kind, items.len());
            Ok(Value::Array(items))
        })
    }

    fn read_ref(&mut self) -> Result<Value, String> {
        let idx = self.read_nonneg_int("ref index")?;
        match self.refs.get(idx) {
            Some(RefSlot::Ready(value, nodes)) if self.expanded + *nodes <= MAX_EXPANDED => {
                self.expanded += *nodes;
                Ok(value.clone())
            }
            Some(_) => Ok(tagged("$ref", Value::from(idx))),
            None => Err(format!("out-of-bounds ref index {idx}")),
        }
    }
}

fn is_printable(text: &str, allow_ws: bool) -> bool {
    !text.is_empty() && !text.chars().any(|c| c.is_control() || (!allow_ws && c.is_whitespace()))
}

fn iterative_node_count(root: &Value) -> usize {
    let (mut stack, mut count) = (vec![root], 0usize);
    while let Some(node) = stack.pop() {
        count += 1;
        if count > MAX_EXPANDED {
            return count;
        }
        match node {
            Value::Array(items) => stack.extend(items.iter()),
            Value::Object(map) => stack.extend(map.values()),
            _ => {}
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_short_str(out: &mut Vec<u8>, s: &str) {
        let units: usize = s.encode_utf16().count();
        assert!(units <= 31);
        out.push(units as u8);
        out.extend_from_slice(s.as_bytes());
    }

    #[test]
    fn decodes_dubbo_pojo_compact_and_long_object_instances() {
        let mut buf = vec![b'C'];
        push_short_str(&mut buf, "com.example.User");
        buf.push(0x93);
        push_short_str(&mut buf, "id");
        push_short_str(&mut buf, "name");
        push_short_str(&mut buf, "active");
        buf.push(0x60);
        buf.push(0x59);
        buf.extend_from_slice(&42_i32.to_be_bytes());
        push_short_str(&mut buf, "alice");
        buf.push(b'T');

        let auto = try_auto_decode_hessian2(&buf).expect("auto-detect Dubbo POJO");
        assert_eq!(
            auto,
            json!({
                "$class": "com.example.User",
                "id": 42,
                "name": "alice",
                "active": true,
            })
        );

        let mut long_obj = vec![b'C'];
        push_short_str(&mut long_obj, "com.example.Box");
        long_obj.push(0x91);
        push_short_str(&mut long_obj, "val");
        long_obj.push(b'O');
        long_obj.push(0x90);
        long_obj.push(0x4E);
        assert_eq!(
            try_auto_decode_hessian2(&long_obj),
            Some(json!({
                "$class": "com.example.Box",
                "val": null,
            }))
        );
    }

    #[test]
    fn decodes_cjk_and_supplementary_emoji_utf16_string_chunks() {
        let mut s = vec![0x04];
        s.extend_from_slice("😀中a".as_bytes());
        assert_eq!(decode_result(&s).expect("short utf16"), json!("😀中a"));

        let mut chunked = vec![b'R', 0x00, 0x03];
        chunked.extend_from_slice("A😀".as_bytes());
        chunked.push(0x30);
        chunked.push(0x02);
        chunked.extend_from_slice("中B".as_bytes());
        assert_eq!(decode_result(&chunked).expect("chunked utf16"), json!("A😀中B"));

        let mut cesu = vec![b'S', 0x00, 0x03];
        cesu.extend_from_slice(&[0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80, b'!']);
        assert_eq!(decode_result(&cesu).expect("cesu8 surrogate"), json!("😀!"));

        assert_eq!(try_auto_decode_hessian2(&chunked), None);
    }

    #[test]
    fn decodes_scalars_dates_binaries_maps_and_lists() {
        assert_eq!(decode_result(&[0x80]).expect("int -16"), json!(-16));
        assert_eq!(decode_result(&[0xBF]).expect("int 47"), json!(47));
        assert_eq!(decode_result(&[0xCF, 0xFF]).expect("int 2047"), json!(2047));
        assert_eq!(decode_result(&[0xD0, 0x00, 0x00]).expect("int -262144"), json!(-262144));
        assert_eq!(
            decode_result(&[b'I', 0x7F, 0xFF, 0xFF, 0xFF]).expect("i32 max"),
            json!(i32::MAX)
        );

        assert_eq!(decode_result(&[0xD8]).expect("long -8"), json!(-8));
        assert_eq!(decode_result(&[0xEF]).expect("long 15"), json!(15));
        assert_eq!(decode_result(&[0xF0, 0x00]).expect("long -2048"), json!(-2048));
        assert_eq!(decode_result(&[0x3F, 0xFF, 0xFF]).expect("long 262143"), json!(262143));
        assert_eq!(
            decode_result(&[b'L', 0, 0, 0, 1, 0, 0, 0, 2]).expect("i64"),
            json!(0x0000_0001_0000_0002_i64)
        );

        assert_eq!(decode_result(&[0x5B]).expect("0.0"), json!(0.0));
        assert_eq!(decode_result(&[0x5C]).expect("1.0"), json!(1.0));
        assert_eq!(decode_result(&[0x5D, 0xFE]).expect("-2.0"), json!(-2.0));
        assert_eq!(decode_result(&[0x5E, 0x01, 0x00]).expect("256.0"), json!(256.0));
        assert_eq!(
            decode_result(&[0x5F, 0x00, 0x00, 0x30, 0x39]).expect("12.345"),
            json!(12.345)
        );
        let mut d_full = vec![b'D'];
        d_full.extend_from_slice(&3.25_f64.to_be_bytes());
        assert_eq!(decode_result(&d_full).expect("f64"), json!(3.25));

        let mut d_ms = vec![b'J'];
        d_ms.extend_from_slice(&1_700_000_000_000_i64.to_be_bytes());
        assert_eq!(
            decode_result(&d_ms).expect("date ms"),
            json!({"$date": "2023-11-14T22:13:20Z"})
        );
        let mut d_min = vec![b'K'];
        d_min.extend_from_slice(&28_333_333_i32.to_be_bytes());
        assert_eq!(
            decode_result(&d_min).expect("date min"),
            json!({"$date": "2023-11-14T22:13:00Z"})
        );

        let bin = vec![b'A', 0x00, 0x02, 0xCA, 0xFE, 0x22, 0xBA, 0xBE];
        assert_eq!(decode_result(&bin).expect("bin"), json!({"$bytes": "cafebabe"}));

        let mut map_bytes = vec![b'M'];
        push_short_str(&mut map_bytes, "java.util.HashMap");
        push_short_str(&mut map_bytes, "count");
        map_bytes.push(0x95);
        map_bytes.push(b'Z');
        assert_eq!(
            try_auto_decode_hessian2(&map_bytes),
            Some(json!({"$type": "java.util.HashMap", "count": 5}))
        );

        let mut var_list = vec![b'W', 0x91, 0x92, b'Z'];
        assert_eq!(decode_result(&var_list).expect("var list"), json!([1, 2]));
        var_list[0] = 0x7A;
        let _ = var_list.pop();
        assert_eq!(decode_result(&var_list).expect("compact list"), json!([1, 2]));

        let mut typed_list = vec![0x72];
        push_short_str(&mut typed_list, "[java.lang.Integer");
        typed_list.extend_from_slice(&[0x91, 0x92]);
        assert_eq!(try_auto_decode_hessian2(&typed_list), Some(json!([1, 2])));
    }

    #[test]
    fn handles_back_references_cycles_and_guards() {
        let mut shared = vec![b'H'];
        push_short_str(&mut shared, "a");
        shared.extend_from_slice(&[0x7A, 0x91, 0x92]);
        push_short_str(&mut shared, "b");
        shared.extend_from_slice(&[b'Q', 0x91]);
        shared.push(b'Z');
        assert_eq!(
            try_auto_decode_hessian2(&shared),
            Some(json!({"a": [1, 2], "b": [1, 2]}))
        );

        let mut cyclic = vec![b'C'];
        push_short_str(&mut cyclic, "com.example.Node");
        cyclic.push(0x91);
        push_short_str(&mut cyclic, "next");
        cyclic.extend_from_slice(&[0x60, b'Q', 0x90]);
        assert_eq!(
            decode_result(&cyclic).expect("cyclic object terminates"),
            json!({"$class": "com.example.Node", "next": {"$ref": 0}})
        );

        let oob = vec![0x79, b'Q', 0x91];
        assert!(decode_result(&oob).is_err());

        let deep = vec![0x79; 70];
        assert!(decode_result(&deep).is_err());
    }

    #[test]
    fn safe_auto_detect_rejects_ascii_json_scalars_and_random_binary() {
        for plain in [
            &b"hello world"[..],
            br#"{"id":1,"name":"zedis"}"#,
            b"[1, 2, 3, 4, 5]",
            b"1700000000",
            b"Customer.Order\n12345",
            &[0x4E],
            &[0x54],
            &[0x91],
        ] {
            assert_eq!(
                try_auto_decode_hessian2(plain),
                None,
                "unexpectedly auto-detected {:?}",
                String::from_utf8_lossy(plain)
            );
        }

        let ascii_map = b"H\x03foo\x03barZ";
        assert!(decode_result(ascii_map).is_ok());
        assert_eq!(try_auto_decode_hessian2(ascii_map), None);

        let mut no_dot_ascii = vec![b'C'];
        push_short_str(&mut no_dot_ascii, "SimpleUser");
        no_dot_ascii.extend_from_slice(&[b'I', 0, 0, 0, 1, 0x02, b'i', b'd', 0x60, 0x01, b'1']);
        assert!(decode_result(&no_dot_ascii).is_ok());
        assert_eq!(try_auto_decode_hessian2(&no_dot_ascii), None);

        let mut dotted_ascii = vec![b'C'];
        push_short_str(&mut dotted_ascii, "com.example.SimpleUser");
        dotted_ascii.extend_from_slice(&[b'I', 0, 0, 0, 1, 0x02, b'i', b'd', 0x60, 0x01, b'1']);
        assert!(try_auto_decode_hessian2(&dotted_ascii).is_some());

        let mut no_instance = vec![b'C'];
        push_short_str(&mut no_instance, "com.example.NoInst");
        no_instance.extend_from_slice(&[0x91, 0x02, b'i', b'd', b'N']);
        assert_eq!(try_auto_decode_hessian2(&no_instance), None);

        for noise in [
            &[0xFF, 0x00, 0xFE, 0x81, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC][..],
            &[0x48, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x5A],
            &[0x48, 0x02, 0x01, 0x02, 0x91, 0x5A, 0x80, 0x81, 0x82],
        ] {
            assert_eq!(try_auto_decode_hessian2(noise), None);
        }
    }

    #[test]
    fn o1_prefilter_rejects_non_container_leading_bytes_even_with_non_utf8() {
        // JSON leading byte '{' (0x7b), '[' (0x5b), untyped compact list (0x78),
        // raw scalar/binary leading bytes with invalid UTF-8 sequences must all
        // be rejected immediately by the leading-byte prefilter.
        let json_like = br#"{"id":1,"name":"zedis"}"#;
        assert_eq!(try_auto_decode_hessian2(json_like), None);

        for lead in [b'{', b'[', b'"', b'<', b'0', 0x00, 0x4E, 0x54, 0x59, 0x78, 0xFF] {
            let mut payload = vec![lead, 0xFF, 0xFE, 0x80, 0x81, 0x02, b'i', b'd', 0x91, b'Z'];
            assert_eq!(
                try_auto_decode_hessian2(&payload),
                None,
                "expected immediate rejection for leading byte 0x{lead:02x}"
            );
            payload.extend([0xC3, 0x28].repeat(16));
            assert_eq!(
                try_auto_decode_hessian2(&payload),
                None,
                "expected immediate rejection for long payload with leading byte 0x{lead:02x}"
            );
        }
    }
}
