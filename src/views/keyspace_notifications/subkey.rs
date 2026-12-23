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

//! Redis 8.8 subkey notification channel/payload parsing, pattern builders,
//! subkey formatting, and `notify-keyspace-events` `S`/`T`/`I`/`V` flag helpers.

use crate::helpers::now_clock;
use gpui::SharedString;

pub(super) const KEYSPACE_PATTERN: &str = "__keyspace@*__:*";
pub(super) const KEYEVENT_PATTERN: &str = "__keyevent@*__:*";
pub(super) const SUBKEYSPACE_PATTERN: &str = "__subkeyspace@*__:*";
pub(super) const SUBKEYEVENT_PATTERN: &str = "__subkeyevent@*__:*";
pub(super) const SUBKEYSPACE_ITEM_PATTERN: &str = "__subkeyspaceitem@*__:*";
pub(super) const SUBKEYSPACE_EVENT_PATTERN: &str = "__subkeyspaceevent@*__:*";

/// Default Enable preset: K=keyspace, E=keyevent, A=all event classes.
pub(super) const ENABLE_FLAGS_AKE: &str = "AKE";
/// Alias form also accepted by Redis.
pub(super) const ENABLE_FLAGS_KEA: &str = "KEA";
/// String commands only (keyspace + keyevent + string class).
pub(super) const ENABLE_FLAGS_STRING: &str = "KEg$";
/// Redis 8.8 Enable preset: A=all event classes (includes h/s), K=keyspace,
/// E=keyevent, S=subkeyspace.
pub(super) const ENABLE_FLAGS_AKES: &str = "AKES"; // spellchecker:disable-line

/// Case-sensitive `notify-keyspace-events` flags introduced in Redis 8.8.
const SUBKEY_FLAGS: [char; 4] = ['S', 'T', 'I', 'V'];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NotificationRow {
    pub(super) timestamp: SharedString,
    pub(super) db: u32,
    pub(super) key: SharedString,
    pub(super) subkeys: Vec<SharedString>,
    pub(super) event: SharedString,
    pub(super) source: NotificationSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NotificationSource {
    Keyspace,
    Keyevent,
    Subkeyspace,
    Subkeyevent,
    SubkeyspaceItem,
    SubkeyspaceEvent,
}

impl NotificationSource {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Keyspace => "keyspace",
            Self::Keyevent => "keyevent",
            Self::Subkeyspace => "subkeyspace",
            Self::Subkeyevent => "subkeyevent",
            Self::SubkeyspaceItem => "subkeyspaceitem",
            Self::SubkeyspaceEvent => "subkeyspaceevent",
        }
    }

    pub(super) fn is_subkey(value: &str) -> bool {
        matches!(
            value,
            "subkeyspace" | "subkeyevent" | "subkeyspaceitem" | "subkeyspaceevent"
        )
    }
}

/// Inspects `notify-keyspace-events` for active Redis 8.8 subkey flags (`S`/`T`/`I`/`V`).
/// Case-sensitive: lowercase `s` means Set commands, whereas `S` means subkeyspace.
pub(super) fn active_subkey_flags(flags: &str) -> Vec<char> {
    SUBKEY_FLAGS.into_iter().filter(|f| flags.contains(*f)).collect()
}

/// Returns the updated `notify-keyspace-events` string with Redis 8.8 subkey
/// notifications enabled while preserving compatible event classes when present.
pub(super) fn enable_subkey_flags(existing: &str) -> String {
    if existing.is_empty() {
        return ENABLE_FLAGS_AKES.to_string(); // spellchecker:disable-line
    }
    if !active_subkey_flags(existing).is_empty() {
        return existing.to_string();
    }
    if existing.contains('A') || (existing.contains('h') && existing.contains('s')) {
        format!("{existing}S")
    } else {
        ENABLE_FLAGS_AKES.to_string() // spellchecker:disable-line
    }
}

fn escape_keyspace_glob(prefix: &str) -> String {
    let mut escaped = String::with_capacity(prefix.len());
    for ch in prefix.chars() {
        if matches!(ch, '\\' | '*' | '?' | '[' | ']') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

/// Builds the `PSUBSCRIBE` pattern list for keyspace and subkey notifications.
/// When `prefix_filter` is set, narrows to keyspace/subkeyspace/subkeyspaceitem
/// patterns on `db` matching `<prefix>*`.
pub(super) fn subscription_patterns(db: usize, prefix_filter: Option<&str>) -> Vec<String> {
    if let Some(prefix) = prefix_filter.filter(|p| !p.is_empty()) {
        let escaped = escape_keyspace_glob(prefix);
        vec![
            format!("__keyspace@{db}__:{escaped}*"),
            format!("__subkeyspace@{db}__:{escaped}*"),
            format!("__subkeyspaceitem@{db}__:{escaped}*"),
        ]
    } else {
        vec![
            KEYSPACE_PATTERN.to_string(),
            KEYEVENT_PATTERN.to_string(),
            SUBKEYSPACE_PATTERN.to_string(),
            SUBKEYEVENT_PATTERN.to_string(),
            SUBKEYSPACE_ITEM_PATTERN.to_string(),
            SUBKEYSPACE_EVENT_PATTERN.to_string(),
        ]
    }
}

/// Parses one `<byte_len>:<raw_bytes>` item, returning `(item_bytes, remaining_bytes)`.
fn parse_length_prefixed_item(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let colon = input.iter().position(|&b| b == b':')?;
    if colon == 0 {
        return None;
    }
    let len_str = std::str::from_utf8(&input[..colon]).ok()?;
    let len: usize = len_str.parse().ok()?;
    let rest = input.get(colon + 1..)?;
    if rest.len() < len {
        return None;
    }
    Some(rest.split_at(len))
}

/// Decodes `<len>:<subkey>[,<len>:<subkey>...]` strictly when valid.
fn decode_length_prefixed_list(mut input: &[u8]) -> Option<Vec<SharedString>> {
    if input.is_empty() {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    loop {
        let (item, tail) = parse_length_prefixed_item(input)?;
        out.push(String::from_utf8_lossy(item).into_owned().into());
        if tail.is_empty() {
            return Some(out);
        }
        input = tail.strip_prefix(b",")?;
        if input.is_empty() {
            return None;
        }
    }
}

/// Decodes length-prefixed subkeys, falling back to lossy raw text on malformed payloads
/// without panicking.
pub(super) fn decode_subkeys(input: &[u8]) -> Vec<SharedString> {
    if input.is_empty() {
        return Vec::new();
    }
    if let Some(list) = decode_length_prefixed_list(input) {
        return list;
    }
    vec![String::from_utf8_lossy(input).into_owned().into()]
}

pub(super) fn format_subkeys_summary(subkeys: &[SharedString]) -> SharedString {
    match subkeys {
        [] => "--".into(),
        [only] => only.clone(),
        [first, second] => format!("{first}, {second}").into(),
        [first, second, rest @ ..] => format!("{first}, {second} (+{})", rest.len()).into(),
    }
}

pub(super) fn format_subkeys_full(subkeys: &[SharedString]) -> SharedString {
    if subkeys.is_empty() {
        SharedString::default()
    } else {
        subkeys.iter().map(AsRef::as_ref).collect::<Vec<_>>().join(", ").into()
    }
}

/// Parses a Redis keyspace or Redis 8.8 subkey notification message into a table row.
pub(super) fn parse_notification(channel: &str, payload: &[u8]) -> Option<NotificationRow> {
    parse_notification_with_timestamp(channel, payload, now_clock(true).into())
}

fn parse_notification_with_timestamp(
    channel: &str,
    payload: &[u8],
    timestamp: SharedString,
) -> Option<NotificationRow> {
    let inner = channel.strip_prefix("__")?;
    let (kind, rest) = inner.split_once('@')?;
    let (db_str, after_db) = rest.split_once("__:")?;
    let db: u32 = db_str.parse().ok()?;
    if after_db.is_empty() {
        return None;
    }

    let (key, subkeys, event, source) = match kind {
        "keyspace" => (
            after_db.to_string(),
            Vec::new(),
            String::from_utf8_lossy(payload).into_owned(),
            NotificationSource::Keyspace,
        ),
        "keyevent" => (
            String::from_utf8_lossy(payload).into_owned(),
            Vec::new(),
            after_db.to_string(),
            NotificationSource::Keyevent,
        ),
        "subkeyspace" => {
            let (ev, subkeys) = match payload.iter().position(|&b| b == b'|') {
                Some(pipe) if pipe > 0 => (
                    String::from_utf8_lossy(&payload[..pipe]).into_owned(),
                    decode_subkeys(&payload[pipe + 1..]),
                ),
                _ => (String::from_utf8_lossy(payload).into_owned(), Vec::new()),
            };
            (after_db.to_string(), subkeys, ev, NotificationSource::Subkeyspace)
        }
        "subkeyevent" => {
            let (k, subkeys) = match parse_length_prefixed_item(payload) {
                Some((key_bytes, tail)) => {
                    let key_str = String::from_utf8_lossy(key_bytes).into_owned();
                    let subkeys = if tail.is_empty() {
                        Vec::new()
                    } else if let Some(rest) = tail.strip_prefix(b"|") {
                        decode_subkeys(rest)
                    } else {
                        decode_subkeys(tail)
                    };
                    (key_str, subkeys)
                }
                None => match payload.iter().position(|&b| b == b'|') {
                    Some(pipe) => (
                        String::from_utf8_lossy(&payload[..pipe]).into_owned(),
                        decode_subkeys(&payload[pipe + 1..]),
                    ),
                    None => (String::from_utf8_lossy(payload).into_owned(), Vec::new()),
                },
            };
            (k, subkeys, after_db.to_string(), NotificationSource::Subkeyevent)
        }
        "subkeyspaceitem" => {
            let (k, subkeys) = match after_db.split_once('\n') {
                Some((key_part, subkey_part)) => {
                    if key_part.is_empty() {
                        return None;
                    }
                    (key_part.to_string(), vec![subkey_part.to_string().into()])
                }
                None => (after_db.to_string(), Vec::new()),
            };
            (
                k,
                subkeys,
                String::from_utf8_lossy(payload).into_owned(),
                NotificationSource::SubkeyspaceItem,
            )
        }
        "subkeyspaceevent" => {
            let (ev, k) = after_db.split_once('|')?;
            if ev.is_empty() || k.is_empty() {
                return None;
            }
            (
                k.to_string(),
                decode_subkeys(payload),
                ev.to_string(),
                NotificationSource::SubkeyspaceEvent,
            )
        }
        _ => return None,
    };

    Some(NotificationRow {
        timestamp,
        db,
        key: key.into(),
        subkeys,
        event: event.to_lowercase().into(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(channel: &str, payload: &[u8]) -> Option<NotificationRow> {
        parse_notification_with_timestamp(channel, payload, "12:00:00".into())
    }

    #[test]
    fn parses_keyspace_and_keyevent_channels() {
        let ks = parse("__keyspace@0__:user:42", b"del").expect("keyspace");
        assert_eq!(ks.db, 0);
        assert_eq!(ks.key.as_ref(), "user:42");
        assert!(ks.subkeys.is_empty());
        assert_eq!(ks.event.as_ref(), "del");
        assert_eq!(ks.source, NotificationSource::Keyspace);

        let ke = parse("__keyevent@3__:EXPIRE", b"session:abc").expect("keyevent");
        assert_eq!(ke.db, 3);
        assert_eq!(ke.key.as_ref(), "session:abc");
        assert!(ke.subkeys.is_empty());
        assert_eq!(ke.event.as_ref(), "expire");
        assert_eq!(ke.source, NotificationSource::Keyevent);
    }

    #[test]
    fn parses_subkeyspace_s_channel_with_special_chars_and_utf8() {
        // Contains ',', ':', '|' inside subkey and multi-byte UTF-8.
        let utf8 = "你好";
        let payload = format!("hset|2:f1,7:f,2:x|y,{}:{}", utf8.len(), utf8);
        let row = parse("__subkeyspace@0__:h:sub", payload.as_bytes()).expect("S channel");
        assert_eq!(row.db, 0);
        assert_eq!(row.key.as_ref(), "h:sub");
        assert_eq!(row.event.as_ref(), "hset");
        assert_eq!(row.source, NotificationSource::Subkeyspace);
        assert_eq!(
            row.subkeys.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
            vec!["f1", "f,2:x|y", "你好"]
        );
    }

    #[test]
    fn parses_subkeyevent_t_channel_with_pipe_colon_comma_in_key_and_subkeys() {
        let key = "a|b:c,d";
        let sub1 = "x,y:z|w";
        let sub2 = "";
        let payload = format!("{}:{}|{}:{},{}:{}", key.len(), key, sub1.len(), sub1, sub2.len(), sub2);
        let row = parse("__subkeyevent@2__:HEXPIRE", payload.as_bytes()).expect("T channel");
        assert_eq!(row.db, 2);
        assert_eq!(row.key.as_ref(), "a|b:c,d");
        assert_eq!(row.event.as_ref(), "hexpire");
        assert_eq!(row.source, NotificationSource::Subkeyevent);
        assert_eq!(
            row.subkeys.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
            vec!["x,y:z|w", ""]
        );
    }

    #[test]
    fn parses_subkeyspaceitem_i_and_subkeyspaceevent_v_channels() {
        let i_row = parse("__subkeyspaceitem@0__:h:sub\nf,1:2", b"hset").expect("I channel");
        assert_eq!(i_row.db, 0);
        assert_eq!(i_row.key.as_ref(), "h:sub");
        assert_eq!(i_row.event.as_ref(), "hset");
        assert_eq!(i_row.source, NotificationSource::SubkeyspaceItem);
        assert_eq!(
            i_row.subkeys.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
            vec!["f,1:2"]
        );

        let v_row = parse("__subkeyspaceevent@1__:hexpired|user|42", b"2:f1,7:f,2:x|y").expect("V channel");
        assert_eq!(v_row.db, 1);
        assert_eq!(v_row.key.as_ref(), "user|42");
        assert_eq!(v_row.event.as_ref(), "hexpired");
        assert_eq!(v_row.source, NotificationSource::SubkeyspaceEvent);
        assert_eq!(
            v_row.subkeys.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
            vec!["f1", "f,2:x|y"]
        );
    }

    #[test]
    fn handles_binary_and_malformed_subkey_payloads_without_panicking() {
        // Non-UTF-8 bytes inside a valid length-prefixed frame.
        let binary_row = parse("__subkeyspace@0__:k", b"hset|3:\xff\xfe\xfd").expect("binary subkey");
        assert_eq!(binary_row.subkeys.len(), 1);
        assert_eq!(binary_row.subkeys[0].as_ref(), "\u{fffd}\u{fffd}\u{fffd}");

        // Malformed lengths, truncated frames, trailing commas, missing pipes: never panic.
        for payload in [
            b"hset|999:short".as_slice(),
            b"hset|2:ab,".as_slice(),
            b"hset|:nope".as_slice(),
            b"hset|abc:nope".as_slice(),
            b"hset".as_slice(),
            b"".as_slice(),
        ] {
            let row = parse("__subkeyspace@0__:k", payload).expect("S fallback");
            assert_eq!(row.key.as_ref(), "k");
        }

        for payload in [
            b"999:short|2:f1".as_slice(),
            b"bad_key|99:trunc".as_slice(),
            b"not_framed".as_slice(),
            b"".as_slice(),
        ] {
            let row = parse("__subkeyevent@0__:hset", payload).expect("T fallback");
            assert_eq!(row.event.as_ref(), "hset");
        }

        assert!(parse("__subkeyspaceitem@0__:\nf1", b"hset").is_none());
        let i_fallback = parse("__subkeyspaceitem@0__:justkey", b"hset").expect("I fallback");
        assert_eq!(i_fallback.key.as_ref(), "justkey");
        assert!(i_fallback.subkeys.is_empty());

        assert!(parse("__subkeyspaceevent@0__:hset", b"2:f1").is_none());
        assert!(parse("__subkeyspaceevent@0__:hset|", b"2:f1").is_none());
    }

    #[test]
    fn formats_subkeys_summary_and_full() {
        let empty: Vec<SharedString> = vec![];
        assert_eq!(format_subkeys_summary(&empty).as_ref(), "--");
        assert_eq!(format_subkeys_full(&empty).as_ref(), "");

        let one: Vec<SharedString> = vec!["f1".into()];
        assert_eq!(format_subkeys_summary(&one).as_ref(), "f1");
        assert_eq!(format_subkeys_full(&one).as_ref(), "f1");

        let two: Vec<SharedString> = vec!["f1".into(), "f2".into()];
        assert_eq!(format_subkeys_summary(&two).as_ref(), "f1, f2");
        assert_eq!(format_subkeys_full(&two).as_ref(), "f1, f2");

        let five: Vec<SharedString> = vec!["f1".into(), "f2".into(), "f3".into(), "f4".into(), "f5".into()];
        assert_eq!(format_subkeys_summary(&five).as_ref(), "f1, f2 (+3)");
        assert_eq!(format_subkeys_full(&five).as_ref(), "f1, f2, f3, f4, f5");
    }

    #[test]
    fn inspects_and_updates_subkey_flags() {
        assert!(active_subkey_flags("").is_empty());
        assert!(active_subkey_flags("AKEhs").is_empty());
        assert_eq!(active_subkey_flags("shSTIV"), vec!['S', 'T', 'I', 'V']);
        assert_eq!(active_subkey_flags("AKES"), vec!['S']);

        assert_eq!(enable_subkey_flags(""), "AKES"); // spellchecker:disable-line
        assert_eq!(enable_subkey_flags("AKE"), "AKES"); // spellchecker:disable-line
        assert_eq!(enable_subkey_flags("KEhs"), "KEhsS");
        assert_eq!(enable_subkey_flags("KEg$"), "AKES"); // spellchecker:disable-line
        assert_eq!(enable_subkey_flags("KET"), "KET"); // spellchecker:disable-line
    }

    #[test]
    fn subscription_patterns_includes_subkey_channels_and_narrows_prefix() {
        assert_eq!(
            subscription_patterns(0, None),
            vec![
                KEYSPACE_PATTERN.to_string(),
                KEYEVENT_PATTERN.to_string(),
                SUBKEYSPACE_PATTERN.to_string(),
                SUBKEYEVENT_PATTERN.to_string(),
                SUBKEYSPACE_ITEM_PATTERN.to_string(),
                SUBKEYSPACE_EVENT_PATTERN.to_string(),
            ]
        );
        assert_eq!(
            subscription_patterns(0, Some("")),
            vec![
                KEYSPACE_PATTERN.to_string(),
                KEYEVENT_PATTERN.to_string(),
                SUBKEYSPACE_PATTERN.to_string(),
                SUBKEYEVENT_PATTERN.to_string(),
                SUBKEYSPACE_ITEM_PATTERN.to_string(),
                SUBKEYSPACE_EVENT_PATTERN.to_string(),
            ]
        );
        assert_eq!(
            subscription_patterns(3, Some("orders:[2026]*?\\")),
            vec![
                r"__keyspace@3__:orders:\[2026\]\*\?\\*".to_string(),
                r"__subkeyspace@3__:orders:\[2026\]\*\?\\*".to_string(),
                r"__subkeyspaceitem@3__:orders:\[2026\]\*\?\\*".to_string(),
            ]
        );
    }
}
