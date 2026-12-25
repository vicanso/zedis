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

//! Reading a [`redis::Value`] by hand.
//!
//! Most replies are typed by `FromRedisValue`. The ones that are not — `ACL
//! GETUSER`, `FUNCTION LIST`, `FT.INFO`, `LATENCY LATEST`, `HOTKEYS`, `CLUSTER
//! SLOT-STATS`, a module's `*.INFO` — are nested, loosely specified, and change
//! shape between RESP2 and RESP3 and between server versions, so they are
//! walked as `Value`s. Every file that did so had its own copy of these few
//! functions, and the copies had drifted: one accepted a `SimpleString` where
//! its twin did not, one knew `VerbatimString`, one cast a negative count where
//! another refused it. None of that was a decision. This is the one copy, and
//! it takes the *widest* reading each of them had — a new RESP3 shape is
//! taught here once.
//!
//! The one distinction that is a decision is [`text`] against [`text_lossy`].

use redis::{RedisError, Value};

/// Transparently unwraps any RESP3 `Value::Attribute` wrapper to reach the
/// underlying reply value.
pub fn unwrap_attribute(mut value: &Value) -> &Value {
    while let Value::Attribute { data, .. } = value {
        value = data;
    }
    value
}

/// A scalar as text, strictly: a bulk string that is not UTF-8 is `None`.
/// For field names, enum-like values and anything about to be parsed.
pub fn text(value: &Value) -> Option<String> {
    match unwrap_attribute(value) {
        Value::SimpleString(s) | Value::VerbatimString { text: s, .. } => Some(s.clone()),
        Value::BulkString(bytes) => String::from_utf8(bytes.clone()).ok(),
        Value::Int(n) => Some(n.to_string()),
        Value::Double(n) => Some(format!("{n}")),
        Value::BigNumber(n) => Some(n.to_string()),
        Value::Boolean(b) => Some(b.to_string()),
        Value::Okay => Some("OK".to_string()),
        _ => None,
    }
}

/// A string as text, whatever its bytes: invalid UTF-8 becomes U+FFFD instead
/// of `None`. For what the *user* named — a key in a hot-keys report, a
/// module's item — where dropping the row is worse than showing it
/// imperfectly. Strings only: a number is not a name.
pub fn text_lossy(value: &Value) -> Option<String> {
    match unwrap_attribute(value) {
        Value::BulkString(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        Value::SimpleString(s) | Value::VerbatimString { text: s, .. } => Some(s.clone()),
        _ => None,
    }
}

/// A string as the bytes it is: what the user stored, undecoded. For a value
/// that may be MessagePack or a compressed payload as readily as text, where
/// [`text_lossy`] would destroy what a decoder needs. Strings only.
pub fn bytes(value: &Value) -> Option<Vec<u8>> {
    match unwrap_attribute(value) {
        Value::BulkString(bytes) => Some(bytes.clone()),
        Value::SimpleString(s) | Value::VerbatimString { text: s, .. } => Some(s.clone().into_bytes()),
        _ => None,
    }
}

/// An integer, from an `Int`, a `BigNumber`, a `Double` (truncated — RESP3
/// reports some counters that way) or a numeric string.
pub fn int(value: &Value) -> Option<i64> {
    match unwrap_attribute(value) {
        Value::Int(n) => Some(*n),
        Value::Double(d) => Some(*d as i64),
        Value::BigNumber(n) => i64::try_from(n).ok(),
        other => text(other)?.trim().parse().ok(),
    }
}

/// A count: like [`int`], and `None` for a negative one rather than a wrapped
/// cast.
pub fn uint(value: &Value) -> Option<u64> {
    match unwrap_attribute(value) {
        Value::Int(n) => u64::try_from(*n).ok(),
        Value::BigNumber(n) => u64::try_from(n).ok(),
        other => text(other)?.trim().parse().ok(),
    }
}

/// A float, from a `Double`, an `Int`, a `BigNumber` or a numeric string.
pub fn float(value: &Value) -> Option<f64> {
    match unwrap_attribute(value) {
        Value::Double(d) => Some(*d),
        Value::Int(n) => Some(*n as f64),
        other => text(other)?.trim().parse().ok(),
    }
}

/// A list of strings, from an array or (RESP3) a set; entries that are not
/// text are skipped. `None` when the value is neither.
pub fn string_array(value: &Value) -> Option<Vec<String>> {
    match unwrap_attribute(value) {
        Value::Array(items) | Value::Set(items) => Some(items.iter().filter_map(text).collect()),
        _ => None,
    }
}

/// A field → value listing: RESP2's flat `[k, v, k, v, …]` array or RESP3's
/// map. `None` for anything else, and for an array with a key left over or a
/// key that is not text — a reply this cannot read is better reported than
/// half-read.
pub fn pairs(value: &Value) -> Option<Vec<(String, Value)>> {
    match unwrap_attribute(value) {
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len() / 2);
            for pair in items.chunks(2) {
                let [key, val] = pair else { return None };
                out.push((text(key)?, unwrap_attribute(val).clone()));
            }
            Some(out)
        }
        Value::Map(items) => Some(
            items
                .iter()
                .filter_map(|(k, v)| Some((text(k)?, unwrap_attribute(v).clone())))
                .collect(),
        ),
        _ => None,
    }
}

/// Any value as one line for a details pane: scalars as themselves, nil as a
/// dash, anything nested in its debug form (it is shown, not parsed).
pub fn display(value: &Value) -> String {
    match unwrap_attribute(value) {
        Value::Int(i) => i.to_string(),
        Value::Double(d) => format!("{d}"),
        Value::BigNumber(n) => n.to_string(),
        Value::Boolean(b) => b.to_string(),
        Value::Okay => "OK".to_string(),
        Value::Nil => "—".to_string(),
        other => text_lossy(other).unwrap_or_else(|| format!("{other:?}")),
    }
}

/// A module's `*.INFO` reply as rows for a details pane: field names with
/// their values [`display`]ed. Lenient where [`pairs`] is strict — a row that
/// cannot be read is skipped, because a partial listing is still worth showing.
pub fn display_pairs(value: &Value) -> Vec<(String, String)> {
    let named = |key: &Value, val: &Value| Some((text_lossy(key)?, display(val)));
    match unwrap_attribute(value) {
        Value::Map(items) => items.iter().filter_map(|(k, v)| named(k, v)).collect(),
        Value::Array(items) => items
            .chunks(2)
            .filter_map(|chunk| named(chunk.first()?, chunk.get(1)?))
            .collect(),
        _ => Vec::new(),
    }
}

/// The server does not have the command at all — an older version, a proxy, a
/// managed cloud, a missing module — as opposed to the command failing. Every
/// wording seen so far: Redis (`unknown command`), proxies that capitalise it
/// (`ERR Unknown`), and managed services (`not available`).
pub fn is_unsupported(err: &RedisError) -> bool {
    let msg = err.to_string();
    ["unknown command", "ERR unknown", "ERR Unknown", "not available"]
        .iter()
        .any(|wording| msg.contains(wording))
}

/// Whether `err` is the cluster refusal for a multi-key command whose keys
/// hash to different slots (`CrossSlot` on a direct cluster connection, or the
/// same text forwarded by the web bridge).
pub fn is_cross_slot(err: &RedisError) -> bool {
    if err.kind() == redis::ErrorKind::Server(redis::ServerErrorKind::CrossSlot) || err.code() == Some("CROSSSLOT") {
        return true;
    }
    let msg = err.to_string();
    msg.contains("CrossSlot") || msg.contains("CROSSSLOT")
}

/// Computes the Redis Cluster hash slot (`0..16384`) for `key` using
/// CRC16-XMODEM, honoring `{tag}` hash tags when `{` and `}` enclose at
/// least one byte.
pub fn cluster_key_slot(key: &str) -> u16 {
    cluster_key_slot_bytes(key.as_bytes())
}

/// Byte-slice variant of [`cluster_key_slot`] for raw binary Redis keys.
pub fn cluster_key_slot_bytes(bytes: &[u8]) -> u16 {
    let hashed = if let Some(open) = bytes.iter().position(|&b| b == b'{') {
        if let Some(close_rel) = bytes[open + 1..].iter().position(|&b| b == b'}') {
            if close_rel > 0 {
                &bytes[open + 1..open + 1 + close_rel]
            } else {
                bytes
            }
        } else {
            bytes
        }
    } else {
        bytes
    };

    let mut crc: u16 = 0;
    for &byte in hashed {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc & 0x3FFF
}

/// Returns a `{…}` hash-tag prefix guaranteed to map to the exact same Redis
/// Cluster hash slot as `key`.
pub fn same_slot_hash_tag(key: &str) -> String {
    let target_slot = cluster_key_slot(key);
    let tag = if let Some(open) = key.find('{')
        && let Some(close_rel) = key[open + 1..].find('}')
        && close_rel > 0
    {
        &key[open + 1..open + 1 + close_rel]
    } else {
        key
    };
    let candidate = format!("{{{tag}}}");
    if cluster_key_slot(&candidate) == target_slot {
        return candidate;
    }
    for n in 0u32.. {
        let fallback = format!("{{s{n:x}}}");
        if cluster_key_slot(&fallback) == target_slot {
            return fallback;
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bulk(s: &str) -> Value {
        Value::BulkString(s.as_bytes().to_vec())
    }
    fn simple(s: &str) -> Value {
        Value::SimpleString(s.to_string())
    }
    fn verbatim(s: &str) -> Value {
        Value::VerbatimString {
            format: redis::VerbatimFormat::Text,
            text: s.to_string(),
        }
    }

    #[test]
    fn text_is_strict_about_bytes_and_text_lossy_is_not() {
        for v in [bulk("abc"), simple("abc"), verbatim("abc")] {
            assert_eq!(text(&v).as_deref(), Some("abc"));
            assert_eq!(text_lossy(&v).as_deref(), Some("abc"));
        }
        let binary = Value::BulkString(vec![b'k', 0xff, b'1']);
        assert_eq!(text(&binary), None, "not UTF-8: nothing to parse");
        assert_eq!(
            text_lossy(&binary).as_deref(),
            Some("k\u{fffd}1"),
            "but still a row to show"
        );
        // A number is text to `text` (it may be about to be parsed) and not a
        // *name* to `text_lossy`.
        assert_eq!(text(&Value::Int(7)).as_deref(), Some("7"));
        assert_eq!(text_lossy(&Value::Int(7)), None);
        assert_eq!(text(&Value::Nil), None);
    }

    #[test]
    fn numbers_are_read_from_every_shape_a_server_sends_them_in() {
        for v in [
            Value::Int(42),
            bulk("42"),
            bulk(" 42 "),
            simple("42"),
            verbatim("42"),
            Value::Double(42.9),
        ] {
            assert_eq!(int(&v), Some(42), "{v:?}");
        }
        for v in [Value::Int(42), bulk("42"), simple("42")] {
            assert_eq!(uint(&v), Some(42), "{v:?}");
        }
        // A count is never a wrapped negative.
        assert_eq!(uint(&Value::Int(-1)), None);
        assert_eq!(uint(&bulk("-1")), None);
        assert_eq!(int(&Value::Int(-1)), Some(-1));
        for v in [Value::Double(1.5), bulk("1.5"), simple(" 1.5")] {
            assert_eq!(float(&v), Some(1.5), "{v:?}");
        }
        assert_eq!(float(&Value::Int(2)), Some(2.0));
        for v in [bulk("x"), Value::Nil, Value::Array(vec![])] {
            assert_eq!((int(&v), uint(&v), float(&v)), (None, None, None), "{v:?}");
        }
    }

    #[test]
    fn pairs_read_both_protocols_and_refuse_what_they_cannot_read() {
        let flat = Value::Array(vec![bulk("a"), Value::Int(1), simple("b"), bulk("two")]);
        let map = Value::Map(vec![(bulk("a"), Value::Int(1)), (simple("b"), bulk("two"))]);
        let expected = vec![("a".to_string(), Value::Int(1)), ("b".to_string(), bulk("two"))];
        assert_eq!(pairs(&flat), Some(expected.clone()));
        assert_eq!(pairs(&map), Some(expected));
        // An odd array is not a listing, and neither is a scalar.
        assert_eq!(pairs(&Value::Array(vec![bulk("a")])), None);
        assert_eq!(pairs(&Value::Array(vec![Value::Nil, Value::Int(1)])), None);
        assert_eq!(pairs(&Value::Int(1)), None);

        assert_eq!(
            string_array(&Value::Array(vec![bulk("x"), Value::Nil, simple("y")])),
            Some(vec!["x".to_string(), "y".to_string()])
        );
        assert_eq!(string_array(&Value::Set(vec![bulk("x")])), Some(vec!["x".to_string()]));
        assert_eq!(string_array(&bulk("x")), None);
    }

    #[test]
    fn display_shows_everything_and_display_pairs_skips_what_it_cannot_name() {
        assert_eq!(display(&Value::Nil), "—");
        assert_eq!(display(&Value::Boolean(true)), "true");
        assert_eq!(display(&Value::Double(0.5)), "0.5");
        assert_eq!(display(&bulk("v")), "v");
        assert!(
            display(&Value::Array(vec![Value::Int(1)])).contains("1"),
            "nested: shown, not dropped"
        );

        let info = Value::Array(vec![
            bulk("Capacity"),
            Value::Int(100),
            Value::Nil,
            Value::Int(1),
            bulk("Size"),
        ]);
        assert_eq!(
            display_pairs(&info),
            vec![("Capacity".to_string(), "100".to_string())],
            "a row without a name, and a name without a value, are skipped"
        );
        assert_eq!(
            display_pairs(&Value::Map(vec![(simple("k"), Value::Nil)])),
            vec![("k".to_string(), "—".to_string())]
        );
        assert!(display_pairs(&Value::Int(1)).is_empty());
    }

    #[test]
    fn resp3_attributes_big_numbers_and_booleans_are_unwrapped_and_read() {
        let big_val = redis::parse_redis_value(b"(99999999999999999999\r\n").expect("big");
        let small_big_val = redis::parse_redis_value(b"(42\r\n").expect("small big");
        let neg_big_val = redis::parse_redis_value(b"(-7\r\n").expect("neg big");

        let wrapped = Value::Attribute {
            data: Box::new(Value::Attribute {
                data: Box::new(bulk("hello")),
                attributes: vec![(simple("ttl"), Value::Int(10))],
            }),
            attributes: vec![(simple("source"), simple("cache"))],
        };
        assert_eq!(text(&wrapped).as_deref(), Some("hello"));
        assert_eq!(text_lossy(&wrapped).as_deref(), Some("hello"));
        assert_eq!(bytes(&wrapped).as_deref(), Some(b"hello".as_slice()));

        let wrapped_big = Value::Attribute {
            data: Box::new(big_val),
            attributes: vec![],
        };
        assert_eq!(text(&wrapped_big).as_deref(), Some("99999999999999999999"));
        assert_eq!(display(&wrapped_big), "99999999999999999999");
        assert_eq!(int(&wrapped_big), None);
        assert_eq!(uint(&wrapped_big), None);
        assert!(float(&wrapped_big).is_some());

        assert_eq!(int(&small_big_val), Some(42));
        assert_eq!(uint(&small_big_val), Some(42));
        assert_eq!(int(&neg_big_val), Some(-7));
        assert_eq!(uint(&neg_big_val), None);

        assert_eq!(text(&Value::Boolean(true)).as_deref(), Some("true"));
        assert_eq!(text(&Value::Okay).as_deref(), Some("OK"));
        assert_eq!(display(&Value::Okay), "OK");

        let attr_map = Value::Attribute {
            data: Box::new(Value::Map(vec![(
                simple("k"),
                Value::Attribute {
                    data: Box::new(Value::Int(9)),
                    attributes: vec![(simple("meta"), Value::Boolean(true))],
                },
            )])),
            attributes: vec![],
        };
        assert_eq!(pairs(&attr_map), Some(vec![("k".to_string(), Value::Int(9))]));
        assert_eq!(display_pairs(&attr_map), vec![("k".to_string(), "9".to_string())]);
    }

    #[test]
    fn same_slot_hash_tag_matches_every_key_shape() {
        for key in [
            "plain:key",
            "{user:100}:profile",
            "{}empty-braces:key",
            "unmatched}brace{in:key",
        ] {
            let tag = same_slot_hash_tag(key);
            let temp = format!("{tag}:zedis-pfmerge:test");
            assert_eq!(
                cluster_key_slot(&temp),
                cluster_key_slot(key),
                "temp key {temp} must share slot with {key}"
            );
        }
    }
}
