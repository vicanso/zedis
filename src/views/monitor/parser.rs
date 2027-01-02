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

//! Wire-line parser, command/db interning, and table delegate builder for
//! [`super::ZedisMonitor`].

use crate::helpers::format_clock;
use crate::states::{ZedisServerState, content_area_width, i18n_common, i18n_monitor};
use crate::views::open_key_in_editor_on_db;
use gpui::{App, Entity, SharedString, Window};
use gpui_kit::assets::IconName;
use jiff::Timestamp;
use std::rc::Rc;
use zedis_core::tally::first_arg_is_key;
use zedis_ui::{CellAction, CellActionProvider, CellStyle, CellStyleProvider, TextColumn, ZedisTextTable};

/// Maximum number of monitor records to keep in memory.
const MAX_RECORDS: usize = 10_000;

const COL_TIMESTAMP: &str = "timestamp";
const COL_NODE: &str = "node";
const COL_DB: &str = "db";
const COL_CLIENT: &str = "client";
const COL_COMMAND: &str = "command";
const COL_ARGS: &str = "args";
pub(super) const COLUMN_KEYS: [&str; 6] = [COL_TIMESTAMP, COL_NODE, COL_DB, COL_CLIENT, COL_COMMAND, COL_ARGS];
/// Hidden payload cell index storing the raw captured MONITOR line for replay.
pub(super) const RAW_LINE_CELL: usize = COLUMN_KEYS.len();
/// Hidden payload cell index storing `"1"` when the line came from Zedis itself.
pub(super) const IS_OWN_CELL: usize = RAW_LINE_CELL + 1;
/// Hidden payload cell index storing the exact parsed first argument (key).
pub(super) const KEY_CELL: usize = IS_OWN_CELL + 1;
/// Index of the database column in [`COLUMN_KEYS`].
const DB_COLUMN: usize = 2;
/// Index of the client column in [`COLUMN_KEYS`].
const CLIENT_COLUMN: usize = 3;
/// Index of the command column in [`COLUMN_KEYS`].
const COMMAND_COLUMN: usize = 4;
/// Index of the args column in [`COLUMN_KEYS`] — the cell with the
/// open-first-arg-as-key jump.
const ARGS_COLUMN: usize = 5;

/// A single parsed MONITOR output line.
///
/// Redis MONITOR format:
///   `+1339518083.107412 [0 127.0.0.1:60866] "keys" "*"`
#[derive(Clone, Debug)]
pub(super) struct MonitorEntry {
    pub(super) timestamp: SharedString,
    pub(super) node: SharedString,
    pub(super) db: SharedString,
    pub(super) client: SharedString,
    pub(super) command: SharedString,
    pub(super) args: SharedString,
    /// The first argument as the server printed it: the key, for most
    /// commands — what a sample groups by prefix.
    pub(super) key: Option<SharedString>,
    /// Unmodified wire line (kept in hidden cell [`RAW_LINE_CELL`] so replay
    /// preserves timestamps and `sdscatrepr` quoted arguments).
    pub(super) raw_line: SharedString,
    /// True when the line came from one of Zedis's own connections.
    pub(super) is_own: bool,
}

impl MonitorEntry {
    pub(super) fn cells(&self) -> Vec<SharedString> {
        vec![
            self.timestamp.clone(),
            self.node.clone(),
            self.db.clone(),
            self.client.clone(),
            self.command.clone(),
            self.args.clone(),
            self.raw_line.clone(),
            if self.is_own {
                "1".into()
            } else {
                SharedString::default()
            },
            self.key.clone().unwrap_or_default(),
        ]
    }
}

/// Resolve `(db, key)` for the `"Open key"` hover jump from a MONITOR table row.
///
/// Returns `None` when the command's first argument is not a Redis key (e.g.
/// `PING`, `INFO`, `SCAN`, `CONFIG`, `CLIENT`, `SELECT`, `PUBLISH`,
/// `SUBSCRIBE`) or when no key is present; otherwise returns the exact parsed
/// key stored in [`KEY_CELL`] (preserving spaces) together with its row `db`.
pub(super) fn extract_open_key_target(cells: &[SharedString]) -> Option<(Option<usize>, SharedString)> {
    let command = cells.get(COMMAND_COLUMN)?;
    if !first_arg_is_key(command) {
        return None;
    }
    let key = cells.get(KEY_CELL).filter(|s| !s.is_empty())?.clone();
    let db = cells.get(DB_COLUMN).and_then(|s| s.parse::<usize>().ok());
    Some((db, key))
}

/// Inline-backed quoted-token buffer so `MONITOR` commands with <=8 tokens avoid
/// a heap `Vec` per line.
struct PartsBuf<'a> {
    inline: [&'a str; 8],
    len: usize,
    spill: Option<Vec<&'a str>>,
}

impl<'a> PartsBuf<'a> {
    fn new() -> Self {
        Self {
            inline: [""; 8],
            len: 0,
            spill: None,
        }
    }

    fn push(&mut self, part: &'a str) {
        if let Some(vec) = &mut self.spill {
            vec.push(part);
        } else if self.len < self.inline.len() {
            self.inline[self.len] = part;
            self.len += 1;
        } else {
            let mut vec = Vec::with_capacity(16);
            vec.extend_from_slice(&self.inline);
            vec.push(part);
            self.spill = Some(vec);
        }
    }

    fn as_slice(&self) -> &[&'a str] {
        if let Some(vec) = &self.spill {
            vec.as_slice()
        } else {
            &self.inline[..self.len]
        }
    }
}

fn intern_db(db: &str) -> SharedString {
    match db {
        "0" => SharedString::new_static("0"),
        "1" => SharedString::new_static("1"),
        "2" => SharedString::new_static("2"),
        "3" => SharedString::new_static("3"),
        "4" => SharedString::new_static("4"),
        "5" => SharedString::new_static("5"),
        "6" => SharedString::new_static("6"),
        "7" => SharedString::new_static("7"),
        "8" => SharedString::new_static("8"),
        "9" => SharedString::new_static("9"),
        "10" => SharedString::new_static("10"),
        "11" => SharedString::new_static("11"),
        "12" => SharedString::new_static("12"),
        "13" => SharedString::new_static("13"),
        "14" => SharedString::new_static("14"),
        "15" => SharedString::new_static("15"),
        _ => SharedString::from(db),
    }
}

fn intern_command(cmd: &str) -> SharedString {
    match cmd.len() {
        3 => {
            if cmd.eq_ignore_ascii_case("GET") {
                return SharedString::new_static("GET");
            }
            if cmd.eq_ignore_ascii_case("SET") {
                return SharedString::new_static("SET");
            }
            if cmd.eq_ignore_ascii_case("DEL") {
                return SharedString::new_static("DEL");
            }
            if cmd.eq_ignore_ascii_case("TTL") {
                return SharedString::new_static("TTL");
            }
        }
        4 => {
            for kw in [
                "HGET", "HSET", "HDEL", "LPOP", "RPOP", "SADD", "SREM", "ZADD", "ZREM", "PING", "SCAN", "PTTL", "TYPE",
                "INCR", "DECR", "MGET", "MSET", "EVAL", "INFO", "AUTH",
            ] {
                if cmd.eq_ignore_ascii_case(kw) {
                    return SharedString::new_static(kw);
                }
            }
        }
        5 => {
            for kw in ["HMGET", "HMSET", "LPUSH", "RPUSH", "HSCAN", "SSCAN", "ZSCAN"] {
                if cmd.eq_ignore_ascii_case(kw) {
                    return SharedString::new_static(kw);
                }
            }
        }
        6 => {
            for kw in [
                "LRANGE", "ZRANGE", "EXISTS", "EXPIRE", "SELECT", "CLIENT", "CONFIG", "UNLINK",
            ] {
                if cmd.eq_ignore_ascii_case(kw) {
                    return SharedString::new_static(kw);
                }
            }
        }
        7 => {
            for kw in ["HGETALL", "PEXPIRE", "PUBLISH", "EVALSHA"] {
                if cmd.eq_ignore_ascii_case(kw) {
                    return SharedString::new_static(kw);
                }
            }
        }
        8 => {
            for kw in ["SMEMBERS", "JSON.GET", "JSON.SET"] {
                if cmd.eq_ignore_ascii_case(kw) {
                    return SharedString::new_static(kw);
                }
            }
        }
        9 => {
            if cmd.eq_ignore_ascii_case("SISMEMBER") {
                return SharedString::new_static("SISMEMBER");
            }
            if cmd.eq_ignore_ascii_case("SUBSCRIBE") {
                return SharedString::new_static("SUBSCRIBE");
            }
        }
        13 if cmd.eq_ignore_ascii_case("ZRANGEBYSCORE") => {
            return SharedString::new_static("ZRANGEBYSCORE");
        }
        _ => {}
    }
    cmd.to_ascii_uppercase().into()
}

/// Parse a raw MONITOR output line into a `MonitorEntry`.
///
/// Format: `+<unix_ts> [<db> <client_addr>] "<cmd>" "<arg1>" ...`
pub(super) fn parse_monitor_line(line: &str, node_label: impl Into<SharedString>) -> Option<MonitorEntry> {
    let raw_line = SharedString::from(line.trim());
    // The RESP '+' prefix is already stripped by the redis library.
    // Skip preamble lines like "OK".
    let line = line.strip_prefix('+').unwrap_or(line);
    if !line.contains('[') {
        return None;
    }

    // Split at '[' to get timestamp and the rest. The client block ends at
    // the `]` before the first quoted word, not the first `]`: an IPv6
    // client is written `[::1]:60866`, which cut the address in two.
    let (ts_part, rest) = line.split_once('[')?;
    let (meta, cmd_part) = match rest.find("] \"") {
        Some(end) => (&rest[..end], &rest[end + 1..]),
        None => rest.split_once(']')?,
    };

    // Parse timestamp
    let ts_str = ts_part.trim();
    let timestamp: SharedString = if let Ok(secs) = ts_str.parse::<f64>() {
        let dt = Timestamp::new(secs as i64, ((secs.fract()) * 1_000_000_000.0) as i32).ok();
        dt.map(|d| SharedString::from(format_clock(d, true)))
            .unwrap_or_else(|| SharedString::from(ts_str))
    } else {
        SharedString::from(ts_str)
    };

    // Parse db and client from meta: "0 127.0.0.1:60866"
    let meta = meta.trim();
    let (db, client) = meta.split_once(' ').unwrap_or((meta, ""));

    // Parse command and args from the remainder: " "keys" "*""
    let cmd_part = cmd_part.trim();
    let mut parts = PartsBuf::new();
    let mut in_quote = false;
    let mut start = 0;
    let bytes = cmd_part.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            // Inside a word the server escapes a quote (and a backslash)
            // with a backslash: `\"` is part of the word, not its end —
            // taking it as one shifted every later argument a column.
            b'\\' if in_quote => i += 1,
            b'"' if in_quote => {
                parts.push(&cmd_part[start..i]);
                in_quote = false;
            }
            b'"' => {
                in_quote = true;
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }

    let parts = parts.as_slice();
    let (command, args, key) = match parts.len() {
        0 => (SharedString::from(cmd_part), SharedString::default(), None),
        1 => (intern_command(parts[0]), SharedString::default(), None),
        2 => {
            let first = SharedString::from(parts[1]);
            (intern_command(parts[0]), first.clone(), Some(first))
        }
        _ => (
            intern_command(parts[0]),
            parts[1..].join(" ").into(),
            Some(SharedString::from(parts[1])),
        ),
    };

    Some(MonitorEntry {
        timestamp,
        node: node_label.into(),
        db: intern_db(db),
        client: SharedString::from(client),
        command,
        args,
        key,
        raw_line,
        is_own: false,
    })
}

/// The MONITOR grid: six text columns, newest row first, capped at
/// [`MAX_RECORDS`], with a hover jump from an args cell to its key.
pub(super) fn build_table(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &App) -> ZedisTextTable {
    let content_width = content_area_width(window, cx);

    // Cells are `[label ..flex_1..][copy button ..flex_none..]`, and the copy
    // button only appears on hover — it takes ~36px out of the label's box, so
    // text that fits at rest is clipped the moment the pointer lands on the
    // row. These budget for it, on top of the 20px of side padding:
    //   timestamp: "22:31:05.123" — 12 mono chars (~101px)
    //   node:      "192.168.1.10:31545" — the master's host:port, ~18 (~151px)
    //   client:    "127.0.0.1:60866" — ~15 (~126px)
    let ts_width = 190.;
    let node_width = 240.;
    let db_width = 80.;
    let client_width = 220.;
    let cmd_width = 120.;
    // The arguments have what the others leave, and no less than this.
    let args_width = 200.;
    let widths = [ts_width, node_width, db_width, client_width, cmd_width, args_width];

    let columns = COLUMN_KEYS
        .iter()
        .zip(widths)
        .enumerate()
        .map(|(ix, (&key, width))| {
            let column = TextColumn::new(key, i18n_monitor(cx, key), width).sortable();
            if ix == ARGS_COLUMN { column.fills() } else { column }
        })
        .collect();

    // Args cell: offer a hover jump straight to the exact parsed key on its DB
    // in the editor, suppressing commands whose first argument is not a key.
    let open_key_tooltip = i18n_common(cx, "open_key_tooltip");
    let jump: CellActionProvider = Rc::new(move |col_ix, cells| {
        let action = || -> Option<CellAction> {
            if col_ix != ARGS_COLUMN {
                return None;
            }
            let (db, key) = extract_open_key_target(cells)?;
            let server_state = server_state.clone();
            Some(CellAction {
                icon: IconName::Search,
                tooltip: open_key_tooltip.clone(),
                on_click: Rc::new(move |_window, cx| open_key_in_editor_on_db(&server_state, db, key.clone(), cx)),
            })
        };
        action().into_iter().collect()
    });

    let this_app_label = i18n_common(cx, "this_app");
    let style: CellStyleProvider = Rc::new(move |col_ix, cells, _cx| {
        if col_ix == CLIENT_COLUMN && cells.get(IS_OWN_CELL).is_some_and(|v| v.as_ref() == "1") {
            CellStyle {
                badge: Some(this_app_label.clone()),
                ..Default::default()
            }
        } else {
            CellStyle::default()
        }
    });

    ZedisTextTable::new(columns, i18n_common(cx, "copied_to_clipboard"))
        .copy_tooltip(i18n_common(cx, "copy_cell_tooltip"))
        .max_rows(MAX_RECORDS)
        // The timestamp is never what someone searches for.
        .filter_columns(&[COL_NODE, COL_DB, COL_CLIENT, COL_COMMAND, COL_ARGS])
        .cell_style(style)
        .cell_action(jump)
        .fitted_to(content_width)
}

#[cfg(test)]
mod tests {
    use super::{extract_open_key_target, parse_monitor_line};

    #[test]
    fn a_line_splits_into_its_columns() {
        let entry = parse_monitor_line(r#"1339518083.107412 [0 127.0.0.1:60866] "keys" "*""#, "n").expect("a line");
        assert_eq!((entry.db.as_ref(), entry.client.as_ref()), ("0", "127.0.0.1:60866"));
        assert_eq!((entry.command.as_ref(), entry.args.as_ref()), ("KEYS", "*"));
    }

    /// A sample groups by the first argument, as the server printed it; a
    /// command without one has none.
    #[test]
    fn the_first_argument_is_kept_for_a_sample() {
        let entry = parse_monitor_line(r#"1.0 [0 10.0.0.1:5000] "hgetall" "user:profile:7""#, "n").expect("a line");
        assert_eq!(entry.key.as_deref(), Some("user:profile:7"));
        let entry = parse_monitor_line(r#"1.0 [0 10.0.0.1:5000] "ping""#, "n").expect("a line");
        assert_eq!(entry.key, None);
    }

    /// An IPv6 client brings brackets of its own, and a quote inside a word
    /// is escaped: neither may move a column.
    #[test]
    fn an_ipv6_client_and_an_escaped_quote_stay_in_their_columns() {
        let entry = parse_monitor_line(r#"1339518083.1 [3 [::1]:60866] "set" "k" "a\"b" "c""#, "n").expect("a line");
        assert_eq!((entry.db.as_ref(), entry.client.as_ref()), ("3", "[::1]:60866"));
        assert_eq!(entry.command.as_ref(), "SET");
        assert_eq!(entry.args.as_ref(), r#"k a\"b c"#);
    }

    #[test]
    fn parse_monitor_line_interns_common_commands_and_handles_spill_tokens() {
        let common = [
            "get",
            "set",
            "del",
            "ttl",
            "hget",
            "hset",
            "hdel",
            "lpop",
            "rpop",
            "sadd",
            "srem",
            "zadd",
            "zrem",
            "ping",
            "scan",
            "pttl",
            "type",
            "incr",
            "decr",
            "mget",
            "mset",
            "eval",
            "info",
            "auth",
            "hmget",
            "hmset",
            "lpush",
            "rpush",
            "hscan",
            "sscan",
            "zscan",
            "lrange",
            "zrange",
            "exists",
            "expire",
            "select",
            "client",
            "config",
            "unlink",
            "hgetall",
            "pexpire",
            "publish",
            "evalsha",
            "smembers",
            "json.get",
            "json.set",
            "sismember",
            "subscribe",
            "zrangebyscore",
        ];
        for kw in common {
            let line = format!(r#"1700000001.000 [15 127.0.0.1:5000] "{kw}" "k:1""#);
            let parsed = parse_monitor_line(&line, "primary").expect("valid line");
            assert_eq!(parsed.command.as_ref(), kw.to_ascii_uppercase());
            assert_eq!(parsed.db.as_ref(), "15");
            assert_eq!(parsed.args.as_ref(), "k:1");
            assert_eq!(parsed.key.as_ref().map(|s| s.as_ref()), Some("k:1"));
        }

        // Uncommon command uppercases properly and >8 quoted tokens spill cleanly without truncation.
        let spill = r#"1700000001.000 [16 127.0.0.1:5000] "xgroup" "k" "a" "b" "c" "d" "e" "f" "g" "h" "i""#;
        let parsed = parse_monitor_line(spill, "primary").expect("spill line");
        assert_eq!(parsed.db.as_ref(), "16");
        assert_eq!(parsed.command.as_ref(), "XGROUP");
        assert_eq!(parsed.key.as_ref().map(|s| s.as_ref()), Some("k"));
        assert_eq!(parsed.args.as_ref(), "k a b c d e f g h i");
    }

    #[test]
    fn open_key_target_preserves_spaces_extracts_db_and_skips_non_key_commands() {
        let get_space = parse_monitor_line(r#"1.0 [3 127.0.0.1:5000] "get" "user profile:1""#, "n").expect("get");
        assert_eq!(
            extract_open_key_target(&get_space.cells()),
            Some((Some(3), "user profile:1".into()))
        );

        let hset_space =
            parse_monitor_line(r#"1.0 [2 127.0.0.1:5000] "hset" "user key" "field 1" "val 2""#, "n").expect("hset");
        assert_eq!(
            extract_open_key_target(&hset_space.cells()),
            Some((Some(2), "user key".into()))
        );

        for line in [
            r#"1.0 [0 127.0.0.1:5000] "ping" "hello""#,
            r#"1.0 [0 127.0.0.1:5000] "info" "memory""#,
            r#"1.0 [0 127.0.0.1:5000] "scan" "0" "MATCH" "user:*""#,
            r#"1.0 [0 127.0.0.1:5000] "config" "get" "save""#,
            r#"1.0 [0 127.0.0.1:5000] "client" "list""#,
            r#"1.0 [0 127.0.0.1:5000] "select" "3""#,
            r#"1.0 [0 127.0.0.1:5000] "publish" "events" "payload""#,
            r#"1.0 [0 127.0.0.1:5000] "subscribe" "events""#,
            r#"1.0 [0 127.0.0.1:5000] "psubscribe" "events:*""#,
            r#"1.0 [0 127.0.0.1:5000] "unsubscribe" "events""#,
            r#"1.0 [0 127.0.0.1:5000] "punsubscribe" "*""#,
            r#"1.0 [0 127.0.0.1:5000] "auth" "secret""#,
            r#"1.0 [0 127.0.0.1:5000] "hello" "3""#,
            r#"1.0 [0 127.0.0.1:5000] "quit""#,
            r#"1.0 [0 127.0.0.1:5000] "command" "docs""#,
        ] {
            let entry = parse_monitor_line(line, "n").expect("line");
            assert_eq!(extract_open_key_target(&entry.cells()), None, "{line}");
        }
    }
}
