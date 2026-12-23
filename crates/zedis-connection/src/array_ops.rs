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

//! Redis 8.8 native `Array` (`AR*` command family) operations.
//!
//! Every public operation verifies `floors::ARRAY` (`Redis >= 8.8.0`) before
//! issuing an `AR*` command so older Redis servers and Valkey never see an
//! unsupported command.

#[cfg(target_family = "wasm")]
use crate::bridge::BridgeQuery as _;
use crate::conn::RedisAsyncConn;
use crate::error::Error;
use crate::floors;
use crate::reply;
use crate::server_db::ServerDb;
use redis::{Cmd, Value, cmd};

type Result<T, E = Error> = std::result::Result<T, E>;

/// Metadata reported by `ARINFO`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArrayInfo {
    /// Number of non-empty elements (`count` / `ARCOUNT`).
    pub count: usize,
    /// Logical length: `max_index + 1` (`len` / `ARLEN`).
    pub len: usize,
    /// Next index that `ARINSERT` / `ARRING` will write at (`next-insert-index`).
    pub next_insert_index: i64,
    /// Number of allocated slices (`slices`).
    pub slices: usize,
    /// Directory size (`directory-size`).
    pub directory_size: usize,
    /// Super-directory entries (`super-dir-entries`).
    pub super_dir_entries: usize,
    /// Elements per slice (`slice-size`).
    pub slice_size: usize,
    /// Ring capacity if reported by `ARINFO`.
    pub ring_capacity: Option<usize>,
    /// Any remaining `ARINFO` key-value pairs.
    pub extra: Vec<(String, String)>,
}

impl ArrayInfo {
    /// Percentage of sparse (empty) slots when `len > count`, else `None`.
    pub fn sparsity_percent(&self) -> Option<f64> {
        if self.len > self.count && self.len > 0 {
            Some(((self.len - self.count) as f64 / self.len as f64) * 100.0)
        } else {
            None
        }
    }
}

/// One populated slot in a Redis Array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrayEntry {
    pub index: i64,
    pub value: Vec<u8>,
}

/// One paginated `ARSCAN` slice together with refreshed `ARINFO`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArrayPage {
    pub info: ArrayInfo,
    pub entries: Vec<ArrayEntry>,
    /// Start index to request the next page, or `None` when exhausted.
    pub next_index: Option<i64>,
    pub done: bool,
}

/// Predicate kind for `ARGREP`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ArrayGrepMode {
    #[default]
    Match,
    Exact,
    Glob,
    Regex,
}

impl ArrayGrepMode {
    /// Redis `ARGREP` predicate keyword.
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Match => "MATCH",
            Self::Exact => "EXACT",
            Self::Glob => "GLOB",
            Self::Regex => "RE",
        }
    }
}

/// Parameters for `ARGREP`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArrayGrepOptions {
    /// Inclusive lower bound (`None` sends `"-"`).
    pub start: Option<i64>,
    /// Inclusive upper bound (`None` sends `"+"`).
    pub end: Option<i64>,
    pub mode: ArrayGrepMode,
    pub pattern: String,
    pub nocase: bool,
    pub limit: Option<usize>,
}

async fn ensure_array_support(at: &ServerDb) -> Result<RedisAsyncConn> {
    let client = at.client().await?;
    if !client.supports(floors::ARRAY) {
        return Err(Error::Invalid {
            message: "Redis Array (AR*) commands require Redis 8.8+".to_string(),
        });
    }
    Ok(client.connection())
}

fn validate_index(index: i64) -> Result<i64> {
    if index < 0 {
        return Err(Error::Invalid {
            message: format!("array index must be >= 0, got {index}"),
        });
    }
    Ok(index)
}

/// Whether `err` is Redis reporting that the array key no longer exists
/// (for instance after deleting its last element).
pub fn is_array_missing_error(err: &Error) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("no such key")
}

/// `ARINFO key`.
pub async fn array_info(at: &ServerDb, key: &str) -> Result<ArrayInfo> {
    let mut conn = ensure_array_support(at).await?;
    info_conn(&mut conn, key.as_bytes()).await
}

/// `ARSCAN key start end [LIMIT n]`. Both `start` and `end` must be `>= 0`.
pub async fn array_scan(
    at: &ServerDb,
    key: &str,
    start: i64,
    end: i64,
    limit: Option<usize>,
) -> Result<Vec<ArrayEntry>> {
    let mut conn = ensure_array_support(at).await?;
    scan_conn(&mut conn, key.as_bytes(), start, end, limit).await
}

/// Fetch `ARINFO` and one `ARSCAN` page starting at `start` (capped to `limit`).
pub async fn array_page(at: &ServerDb, key: &str, start: i64, limit: usize) -> Result<ArrayPage> {
    validate_index(start)?;
    let limit = limit.max(1);
    let mut conn = ensure_array_support(at).await?;
    let info = info_conn(&mut conn, key.as_bytes()).await?;
    if info.len == 0 || info.count == 0 {
        return Ok(ArrayPage {
            info,
            entries: Vec::new(),
            next_index: None,
            done: true,
        });
    }
    let end = (info.len - 1) as i64;
    if start > end {
        return Ok(ArrayPage {
            info,
            entries: Vec::new(),
            next_index: None,
            done: true,
        });
    }
    let entries = scan_conn(&mut conn, key.as_bytes(), start, end, Some(limit)).await?;
    let (next_index, done) = next_scan_cursor(&entries, end, limit);
    Ok(ArrayPage {
        info,
        entries,
        next_index,
        done,
    })
}

/// `ARGET key index`.
pub async fn array_get(at: &ServerDb, key: &str, index: i64) -> Result<Option<Vec<u8>>> {
    validate_index(index)?;
    let mut conn = ensure_array_support(at).await?;
    Ok(cmd("ARGET").arg(key).arg(index).query_async(&mut conn).await?)
}

/// `ARGREP key start end <MODE> pattern [LIMIT n] WITHVALUES [NOCASE]`.
pub async fn array_grep(at: &ServerDb, key: &str, opts: &ArrayGrepOptions) -> Result<Vec<ArrayEntry>> {
    let mut conn = ensure_array_support(at).await?;
    let command = grep_cmd(key, opts)?;
    let raw: Value = command.query_async(&mut conn).await?;
    Ok(parse_array_entries(&raw))
}

/// `ARSET key index value` — overwrites or inserts at `index`; returns modified/added count.
pub async fn array_set_at(at: &ServerDb, key: &str, index: i64, value: &[u8]) -> Result<i64> {
    validate_index(index)?;
    let mut conn = ensure_array_support(at).await?;
    Ok(cmd("ARSET")
        .arg(key)
        .arg(index)
        .arg(value)
        .query_async(&mut conn)
        .await?)
}

/// `ARMSET key idx val [idx val ...]` — sets sparse index-value pairs.
pub async fn array_mset(at: &ServerDb, key: &str, entries: &[(i64, Vec<u8>)]) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    for (idx, _) in entries {
        validate_index(*idx)?;
    }
    let mut conn = ensure_array_support(at).await?;
    mset_conn(&mut conn, key.as_bytes(), entries).await
}

/// `ARINSERT key val [val ...]` — inserts at `ARNEXT` cursor; returns last inserted index.
pub async fn array_insert(at: &ServerDb, key: &str, values: &[Vec<u8>]) -> Result<i64> {
    if values.is_empty() {
        return Err(Error::Invalid {
            message: "ARINSERT requires at least one value".to_string(),
        });
    }
    let mut conn = ensure_array_support(at).await?;
    let mut c = cmd("ARINSERT");
    c.arg(key);
    for val in values {
        c.arg(val.as_slice());
    }
    Ok(c.query_async(&mut conn).await?)
}

/// `ARRING key size val [val ...]` — requires `size >= 1` and at least one value.
/// Returns the last-written index.
pub async fn array_ring(at: &ServerDb, key: &str, size: usize, values: &[Vec<u8>]) -> Result<i64> {
    if size == 0 {
        return Err(Error::Invalid {
            message: "ARRING size must be at least 1".to_string(),
        });
    }
    if values.is_empty() {
        return Err(Error::Invalid {
            message: "ARRING requires at least one value".to_string(),
        });
    }
    let mut conn = ensure_array_support(at).await?;
    let mut c = cmd("ARRING");
    c.arg(key).arg(size);
    for val in values {
        c.arg(val.as_slice());
    }
    Ok(c.query_async(&mut conn).await?)
}

/// `ARSEEK key index` — sets the `ARINSERT` / `ARRING` cursor.
pub async fn array_seek(at: &ServerDb, key: &str, index: i64) -> Result<()> {
    validate_index(index)?;
    let mut conn = ensure_array_support(at).await?;
    cmd("ARSEEK").arg(key).arg(index).exec_async(&mut conn).await?;
    Ok(())
}

/// `ARDEL key index [index ...]` — deletes elements at specified indices.
pub async fn array_del(at: &ServerDb, key: &str, indices: &[i64]) -> Result<usize> {
    if indices.is_empty() {
        return Ok(0);
    }
    for &idx in indices {
        validate_index(idx)?;
    }
    let mut conn = ensure_array_support(at).await?;
    let mut c = cmd("ARDEL");
    c.arg(key);
    for &idx in indices {
        c.arg(idx);
    }
    Ok(c.query_async(&mut conn).await?)
}

/// `ARDELRANGE key start end` — deletes elements in `[start, end]`.
pub async fn array_del_range(at: &ServerDb, key: &str, start: i64, end: i64) -> Result<usize> {
    validate_index(start)?;
    validate_index(end)?;
    if end < start {
        return Err(Error::Invalid {
            message: format!("range end ({end}) must be >= start ({start})"),
        });
    }
    let mut conn = ensure_array_support(at).await?;
    Ok(cmd("ARDELRANGE")
        .arg(key)
        .arg(start)
        .arg(end)
        .query_async(&mut conn)
        .await?)
}

// ---------------------------------------------------------------------------
// Connection-level helpers shared with transfer / export / import
// ---------------------------------------------------------------------------

pub(crate) async fn info_conn(conn: &mut RedisAsyncConn, key: &[u8]) -> Result<ArrayInfo> {
    let raw: Value = cmd("ARINFO").arg(key).query_async(conn).await?;
    parse_array_info(&raw)
}

pub(crate) async fn scan_conn(
    conn: &mut RedisAsyncConn,
    key: &[u8],
    start: i64,
    end: i64,
    limit: Option<usize>,
) -> Result<Vec<ArrayEntry>> {
    validate_index(start)?;
    validate_index(end)?;
    if end < start {
        return Ok(Vec::new());
    }
    let c = scan_cmd(key, start, end, limit);
    let raw: Value = c.query_async(conn).await?;
    Ok(parse_array_entries(&raw))
}

async fn mset_conn(conn: &mut RedisAsyncConn, key: &[u8], entries: &[(i64, Vec<u8>)]) -> Result<()> {
    let mut c = cmd("ARMSET");
    c.arg(key);
    for (idx, val) in entries {
        c.arg(*idx).arg(val.as_slice());
    }
    c.exec_async(conn).await?;
    Ok(())
}

/// Copy a Redis Array across connections via `ARSCAN` -> `ARMSET` batches,
/// preserving sparse indices and the `ARNEXT` insert cursor (`ARSEEK`).
/// Callers must have verified `floors::ARRAY` on both connections.
pub(crate) async fn copy_array_conn(
    src: &mut RedisAsyncConn,
    dst: &mut RedisAsyncConn,
    key: &[u8],
    batch: usize,
) -> Result<()> {
    let info = info_conn(src, key).await?;
    if info.len == 0 || info.count == 0 {
        return Ok(());
    }
    let batch = batch.max(1);
    let end = (info.len - 1) as i64;
    let mut start = 0i64;
    let mut wrote_any = false;
    while start <= end {
        let page = scan_conn(src, key, start, end, Some(batch)).await?;
        if page.is_empty() {
            break;
        }
        let page_len = page.len();
        let last_idx = page.last().map(|e| e.index);
        let pairs: Vec<(i64, Vec<u8>)> = page.into_iter().map(|e| (e.index, e.value)).collect();
        mset_conn(dst, key, &pairs).await?;
        wrote_any = true;
        if page_len < batch {
            break;
        }
        match last_idx {
            Some(last) if last < end => start = last + 1,
            _ => break,
        }
    }
    if wrote_any && info.next_insert_index >= 0 {
        cmd("ARSEEK")
            .arg(key)
            .arg(info.next_insert_index)
            .exec_async(dst)
            .await?;
    }
    Ok(())
}

/// Read a Redis Array into `(index, lossy_value)` pairs for readable export / compare,
/// bounded by `page` and `max_elems`. Returns `(items, truncated)`.
pub(crate) async fn read_array_conn(
    conn: &mut RedisAsyncConn,
    key: &str,
    page_size: usize,
    max_elems: usize,
) -> Result<(Vec<(i64, String)>, bool)> {
    let info = info_conn(conn, key.as_bytes()).await?;
    if info.len == 0 || info.count == 0 {
        return Ok((Vec::new(), false));
    }
    let page_size = page_size.max(1);
    let end = (info.len - 1) as i64;
    let mut start = 0i64;
    let mut items: Vec<(i64, String)> = Vec::with_capacity(info.count.min(page_size));
    while start <= end {
        let page = scan_conn(conn, key.as_bytes(), start, end, Some(page_size)).await?;
        if page.is_empty() {
            break;
        }
        let page_len = page.len();
        let last_idx = page.last().map(|e| e.index);
        items.extend(
            page.into_iter()
                .map(|e| (e.index, String::from_utf8_lossy(&e.value).into_owned())),
        );
        if items.len() >= max_elems {
            items.truncate(max_elems);
            return Ok((items, info.count > max_elems));
        }
        if page_len < page_size {
            break;
        }
        match last_idx {
            Some(last) if last < end => start = last + 1,
            _ => break,
        }
    }
    Ok((items, false))
}

/// Write `(index, text)` pairs into a Redis Array in `ARMSET` batches.
pub(crate) async fn write_array_conn(
    conn: &mut RedisAsyncConn,
    key: &str,
    items: &[(i64, String)],
    batch: usize,
) -> Result<()> {
    let batch = batch.max(1);
    for page in items.chunks(batch) {
        let mut c = cmd("ARMSET");
        c.arg(key);
        for (index, v) in page {
            validate_index(*index)?;
            c.arg(*index).arg(v.as_str());
        }
        c.exec_async(conn).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Command builders & reply parsers
// ---------------------------------------------------------------------------

fn scan_cmd(key: &[u8], start: i64, end: i64, limit: Option<usize>) -> Cmd {
    let mut c = cmd("ARSCAN");
    c.arg(key).arg(start).arg(end);
    if let Some(limit) = limit {
        c.arg("LIMIT").arg(limit.max(1));
    }
    c
}

fn grep_cmd(key: &str, opts: &ArrayGrepOptions) -> Result<Cmd> {
    let mut c = cmd("ARGREP");
    c.arg(key);
    match opts.start {
        Some(s) => {
            validate_index(s)?;
            c.arg(s);
        }
        None => {
            c.arg("-");
        }
    }
    match opts.end {
        Some(e) => {
            validate_index(e)?;
            c.arg(e);
        }
        None => {
            c.arg("+");
        }
    }
    c.arg(opts.mode.keyword()).arg(opts.pattern.as_str());
    if let Some(limit) = opts.limit {
        c.arg("LIMIT").arg(limit.max(1));
    }
    c.arg("WITHVALUES");
    if opts.nocase {
        c.arg("NOCASE");
    }
    Ok(c)
}

fn next_scan_cursor(entries: &[ArrayEntry], end: i64, limit: usize) -> (Option<i64>, bool) {
    if entries.len() < limit {
        return (None, true);
    }
    match entries.last() {
        Some(last) if last.index < end => (Some(last.index + 1), false),
        _ => (None, true),
    }
}

pub(crate) fn parse_array_info(value: &Value) -> Result<ArrayInfo> {
    let pairs = reply::pairs(value).ok_or_else(|| Error::Invalid {
        message: "unexpected ARINFO reply shape".to_string(),
    })?;
    let mut info = ArrayInfo::default();
    for (k, v) in pairs {
        match k.as_str() {
            "count" => info.count = reply::uint(&v).unwrap_or(0) as usize,
            "len" => info.len = reply::uint(&v).unwrap_or(0) as usize,
            "next-insert-index" => info.next_insert_index = reply::int(&v).unwrap_or(0),
            "slices" => info.slices = reply::uint(&v).unwrap_or(0) as usize,
            "directory-size" => info.directory_size = reply::uint(&v).unwrap_or(0) as usize,
            "super-dir-entries" => info.super_dir_entries = reply::uint(&v).unwrap_or(0) as usize,
            "slice-size" => info.slice_size = reply::uint(&v).unwrap_or(0) as usize,
            "ring-size" | "ring-capacity" | "ring" => {
                info.ring_capacity = reply::uint(&v).map(|n| n as usize);
            }
            _ => info.extra.push((k, reply::display(&v))),
        }
    }
    Ok(info)
}

fn extract_value_bytes(value: &Value) -> Option<Vec<u8>> {
    reply::bytes(value).or_else(|| reply::text(value).map(String::into_bytes))
}

pub(crate) fn parse_array_entries(value: &Value) -> Vec<ArrayEntry> {
    match reply::unwrap_attribute(value) {
        Value::Array(items) | Value::Set(items) => items
            .iter()
            .filter_map(|item| {
                let Value::Array(pair) = reply::unwrap_attribute(item) else {
                    return None;
                };
                if pair.len() < 2 {
                    return None;
                }
                let index = reply::int(&pair[0])?;
                let bytes = extract_value_bytes(&pair[1]).unwrap_or_default();
                Some(ArrayEntry { index, value: bytes })
            })
            .collect(),
        Value::Map(pairs) => pairs
            .iter()
            .filter_map(|(k, v)| {
                let index = reply::int(k)?;
                let bytes = extract_value_bytes(v).unwrap_or_default();
                Some(ArrayEntry { index, value: bytes })
            })
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use redis::Arg;

    fn words(c: &Cmd) -> Vec<String> {
        c.args_iter()
            .map(|a| match a {
                Arg::Simple(bytes) => String::from_utf8_lossy(bytes).into_owned(),
                _ => String::new(),
            })
            .collect()
    }

    fn bs(s: &str) -> Value {
        Value::BulkString(s.as_bytes().to_vec())
    }

    #[test]
    fn array_info_parses_resp2_and_resp3_and_computes_sparsity() {
        let resp2 = Value::Array(vec![
            bs("count"),
            Value::Int(2),
            bs("len"),
            Value::Int(10),
            bs("next-insert-index"),
            Value::Int(10),
            bs("slices"),
            Value::Int(1),
            bs("directory-size"),
            Value::Int(1),
            bs("super-dir-entries"),
            Value::Int(0),
            bs("slice-size"),
            Value::Int(64),
        ]);
        let info = parse_array_info(&resp2).expect("parse resp2 ARINFO");
        assert_eq!(info.count, 2);
        assert_eq!(info.len, 10);
        assert_eq!(info.next_insert_index, 10);
        assert_eq!(info.slices, 1);
        assert_eq!(info.directory_size, 1);
        assert_eq!(info.super_dir_entries, 0);
        assert_eq!(info.slice_size, 64);
        assert_eq!(info.sparsity_percent(), Some(80.0));

        let resp3 = Value::Map(vec![
            (bs("count"), Value::Int(5)),
            (bs("len"), Value::Int(5)),
            (bs("next-insert-index"), Value::Int(5)),
        ]);
        let dense = parse_array_info(&resp3).expect("parse resp3 ARINFO");
        assert_eq!(dense.count, 5);
        assert_eq!(dense.len, 5);
        assert_eq!(dense.sparsity_percent(), None);
    }

    #[test]
    fn array_entries_parse_sparse_and_binary_values() {
        let raw = Value::Array(vec![
            Value::Array(vec![Value::Int(0), bs("hello")]),
            Value::Array(vec![Value::Int(42), Value::BulkString(vec![0xff, 0x00, 0xfe])]),
        ]);
        let entries = parse_array_entries(&raw);
        assert_eq!(
            entries,
            vec![
                ArrayEntry {
                    index: 0,
                    value: b"hello".to_vec(),
                },
                ArrayEntry {
                    index: 42,
                    value: vec![0xff, 0x00, 0xfe],
                },
            ]
        );
    }

    #[test]
    fn scan_and_grep_cmds_spell_expected_arguments() {
        assert_eq!(
            words(&scan_cmd(b"arr", 0, 99, Some(100))),
            ["ARSCAN", "arr", "0", "99", "LIMIT", "100"]
        );

        let grep = ArrayGrepOptions {
            start: None,
            end: None,
            mode: ArrayGrepMode::Match,
            pattern: "foo".to_string(),
            nocase: true,
            limit: Some(50),
        };
        assert_eq!(
            words(&grep_cmd("arr", &grep).expect("valid grep")),
            [
                "ARGREP",
                "arr",
                "-",
                "+",
                "MATCH",
                "foo",
                "LIMIT",
                "50",
                "WITHVALUES",
                "NOCASE"
            ]
        );

        let bounded = ArrayGrepOptions {
            start: Some(5),
            end: Some(20),
            mode: ArrayGrepMode::Regex,
            pattern: "^bar".to_string(),
            nocase: false,
            limit: None,
        };
        assert_eq!(
            words(&grep_cmd("arr", &bounded).expect("valid grep")),
            ["ARGREP", "arr", "5", "20", "RE", "^bar", "WITHVALUES"]
        );

        let invalid = ArrayGrepOptions {
            start: Some(-1),
            ..Default::default()
        };
        assert!(grep_cmd("arr", &invalid).is_err());
    }

    #[test]
    fn scan_cursor_stops_at_end_or_short_page() {
        let entries = vec![
            ArrayEntry {
                index: 0,
                value: b"a".to_vec(),
            },
            ArrayEntry {
                index: 5,
                value: b"b".to_vec(),
            },
        ];
        assert_eq!(next_scan_cursor(&entries, 10, 2), (Some(6), false));
        assert_eq!(next_scan_cursor(&entries, 5, 2), (None, true));
        assert_eq!(next_scan_cursor(&entries, 10, 3), (None, true));
    }
}
