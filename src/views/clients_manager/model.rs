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

//! Data model, `CLIENT LIST` line parser, IP/User aggregation, and shared
//! buffer-anomaly cell formatting for `ZedisClientsManager`.

use super::*;
use gpui::{AnyElement, Edges};
use std::collections::BTreeMap;

/// Warning / danger thresholds for per-client query or output buffers (`qbuf` / `omem`).
pub(super) const WARN_BUFFER_BYTES: u64 = 1_048_576; // 1 MiB
pub(super) const DANGER_BUFFER_BYTES: u64 = 16 * 1_048_576; // 16 MiB
/// Warning / danger thresholds for total per-client memory (`tot-mem`).
pub(super) const WARN_TOT_MEM_BYTES: u64 = 10 * 1_048_576; // 10 MiB
pub(super) const DANGER_TOT_MEM_BYTES: u64 = 64 * 1_048_576; // 64 MiB

/// What the clients table is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ClientViewMode {
    #[default]
    All,
    ByIp,
    ByUser,
}

impl ClientViewMode {
    pub(super) const ALL: [ClientViewMode; 3] = [Self::All, Self::ByIp, Self::ByUser];

    pub(super) fn label_key(self) -> &'static str {
        match self {
            Self::All => "view_all",
            Self::ByIp => "view_by_ip",
            Self::ByUser => "view_by_user",
        }
    }

    pub(super) fn button_id(self) -> &'static str {
        match self {
            Self::All => "clients-view-all",
            Self::ByIp => "clients-view-by-ip",
            Self::ByUser => "clients-view-by-user",
        }
    }
}

/// What Redis puts in `cmd=` for a connection that has never run a command —
/// the literal four letters, not an absent field (see `catClientInfoString`).
pub(super) const REDIS_NO_COMMAND: &str = "NULL";

pub(super) const COLUMN_ID: &str = "id";
pub(super) const COLUMN_ADDR: &str = "addr";
pub(super) const COLUMN_NAME: &str = "name";
pub(super) const COLUMN_USER: &str = "user";
pub(super) const COLUMN_AGE: &str = "age";
pub(super) const COLUMN_IDLE: &str = "idle";
pub(super) const COLUMN_DB: &str = "db";
pub(super) const COLUMN_FLAGS: &str = "flags";
pub(super) const COLUMN_CMD: &str = "cmd";
pub(super) const COLUMN_LIB: &str = "lib";
pub(super) const COLUMN_QBUF: &str = "qbuf";
pub(super) const COLUMN_OMEM: &str = "omem";
pub(super) const COLUMN_TOT_MEM: &str = "tot_mem";
pub(super) const COLUMN_ACTION: &str = "action";

pub(super) const CLIENT_COLUMNS: [&str; 13] = [
    COLUMN_ID,
    COLUMN_ADDR,
    COLUMN_NAME,
    COLUMN_USER,
    COLUMN_AGE,
    COLUMN_IDLE,
    COLUMN_DB,
    COLUMN_FLAGS,
    COLUMN_CMD,
    COLUMN_LIB,
    COLUMN_QBUF,
    COLUMN_OMEM,
    COLUMN_TOT_MEM,
];
pub(super) const ID_COLUMN: usize = 0;
pub(super) const ADDR_COLUMN: usize = 1;
pub(super) const NAME_COLUMN: usize = 2;
pub(super) const FLAGS_COLUMN: usize = 7;
pub(super) const CMD_COLUMN: usize = 8;
pub(super) const QBUF_COLUMN: usize = 10;
pub(super) const OMEM_COLUMN: usize = 11;
pub(super) const TOT_MEM_COLUMN: usize = 12;
/// The kill-button column, present only when `CLIENT KILL` is usable.
pub(super) const ACTION_COLUMN: usize = 13;
/// Payload cells behind the humanised columns — raw seconds and bytes —
/// for sorting, threshold checks, and the `>=` filters. Always present, so
/// the indexes hold whether or not the action column is shown.
pub(super) const CELL_AGE: usize = 14;
pub(super) const CELL_IDLE: usize = 15;
pub(super) const CELL_QBUF: usize = 16;
pub(super) const CELL_OMEM: usize = 17;
pub(super) const CELL_TOT_MEM: usize = 18;
/// The node the row was listed from, as `host:port` — the key the kill
/// button and the batch kill find that node by. A client id alone is not:
/// every node numbers its own clients, so on a cluster the same id is a
/// different connection on each master.
pub(super) const CELL_NODE: usize = 19;
/// `"1"` when the connection's `CLIENT LIST` name belongs to Zedis (`zedis:v…`).
pub(super) const CELL_IS_OWN: usize = 20;

/// Callback type for killing a client: (id, addr, node).
pub(super) type KillCallback = Arc<dyn Fn(SharedString, SharedString, RedisServer) + Send + Sync + 'static>;

/// A single parsed client from `CLIENT LIST` output.
#[derive(Clone, Debug)]
pub(super) struct ClientRow {
    pub(super) id: SharedString,
    pub(super) addr: SharedString,
    pub(super) name: SharedString,
    /// ACL user (`user=`, Redis 6+); empty before that.
    pub(super) user: SharedString,
    /// Connection age in seconds.
    pub(super) age: u64,
    pub(super) age_display: SharedString,
    /// Idle time in seconds.
    pub(super) idle: u64,
    pub(super) idle_display: SharedString,
    pub(super) db: SharedString,
    pub(super) flags: SharedString,
    pub(super) command: SharedString,
    /// `lib-name lib-ver` as the client announced with `CLIENT SETINFO`
    /// (Redis 7.2+); empty for clients that never did.
    pub(super) lib: SharedString,
    /// Query buffer bytes (`qbuf=`): a large one means a command is still
    /// being received — or a client that never finishes one.
    pub(super) qbuf: u64,
    pub(super) qbuf_display: SharedString,
    /// Output buffer bytes (`omem=`, Redis 6.2+): a rising one flags a slow
    /// consumer or blocked `PUBSUB`/`MONITOR` reader.
    pub(super) omem: u64,
    pub(super) omem_display: SharedString,
    /// Total memory the connection holds (`tot-mem=`, Redis 7.0+): buffers,
    /// pub/sub state, the `MULTI` queue — what `maxmemory-clients` counts.
    pub(super) tot_mem: u64,
    pub(super) tot_mem_display: SharedString,
    /// The node this client is connected to (for targeted CLIENT KILL).
    pub(super) node: RedisServer,
    /// Whether this client name identifies a connection owned by Zedis.
    pub(super) is_own: bool,
}

impl ClientRow {
    pub(super) fn cells(&self) -> Vec<SharedString> {
        vec![
            self.id.clone(),
            self.addr.clone(),
            self.name.clone(),
            self.user.clone(),
            self.age_display.clone(),
            self.idle_display.clone(),
            self.db.clone(),
            self.flags.clone(),
            self.command.clone(),
            self.lib.clone(),
            self.qbuf_display.clone(),
            self.omem_display.clone(),
            self.tot_mem_display.clone(),
            SharedString::default(),
            self.age.to_string().into(),
            self.idle.to_string().into(),
            self.qbuf.to_string().into(),
            self.omem.to_string().into(),
            self.tot_mem.to_string().into(),
            node_key(&self.node).into(),
            if self.is_own {
                "1".into()
            } else {
                SharedString::default()
            },
        ]
    }
}

/// Bytes as the table shows them; `0` stays a bare zero.
pub(super) fn format_bytes(bytes: u64) -> SharedString {
    if bytes == 0 {
        return "0".into();
    }
    humansize::format_size(bytes, humansize::FormatSizeOptions::default().decimal_places(1)).into()
}

/// Extracts the host/IP (or socket path) from a `CLIENT LIST` `addr=` value,
/// stripping its `:port` suffix while preserving IPv4, IPv6, and Unix paths.
pub(super) fn strip_client_port(addr: &str) -> &str {
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return "—";
    }
    if let Some(rest) = trimmed.strip_prefix('[')
        && let Some(end) = rest.find(']')
    {
        return &rest[..end];
    }
    if let Some((host, port)) = trimmed.rsplit_once(':')
        && !host.is_empty()
        && !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
    {
        return host;
    }
    trimmed
}

/// The key a listed node is found by in [`KillContext::nodes`].
pub(super) fn node_key(node: &RedisServer) -> String {
    format!("{}:{}", node.host, node.port)
}

/// Parses the raw `CLIENT LIST` output (one line per client) into rows.
pub(super) fn parse_client_list(raw: &str, node: &RedisServer) -> Vec<ClientRow> {
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| {
            let mut id = String::new();
            let mut addr = String::new();
            let mut name = String::new();
            let mut user = String::new();
            let mut age: u64 = 0;
            let mut idle: u64 = 0;
            let mut db = String::new();
            let mut flags = String::new();
            let mut command = String::new();
            let mut lib_name = String::new();
            let mut lib_ver = String::new();
            let mut qbuf: u64 = 0;
            let mut omem: u64 = 0;
            let mut tot_mem: u64 = 0;

            for part in line.split_whitespace() {
                if let Some((key, value)) = part.split_once('=') {
                    match key {
                        "id" => id = value.to_string(),
                        "addr" => addr = value.to_string(),
                        "name" => name = value.to_string(),
                        "user" => user = value.to_string(),
                        "age" => age = value.parse().unwrap_or(0),
                        "idle" => idle = value.parse().unwrap_or(0),
                        "db" => db = value.to_string(),
                        "flags" => flags = value.to_string(),
                        "cmd" => command = value.to_string(),
                        "lib-name" => lib_name = value.to_string(),
                        "lib-ver" => lib_ver = value.to_string(),
                        "qbuf" => qbuf = value.parse().unwrap_or(0),
                        "omem" => omem = value.parse().unwrap_or(0),
                        "tot-mem" => tot_mem = value.parse().unwrap_or(0),
                        _ => {}
                    }
                }
            }

            if id.is_empty() {
                return None;
            }

            let lib = format!("{lib_name} {lib_ver}").trim().to_string();
            let is_own = is_zedis_client_name(&name);
            Some(ClientRow {
                id: id.into(),
                addr: addr.into(),
                name: name.into(),
                user: user.into(),
                age,
                age_display: format_duration_units(Duration::from_secs(age)).into(),
                idle,
                idle_display: format_duration_units(Duration::from_secs(idle)).into(),
                db: db.into(),
                flags: flags.into(),
                command: command.into(),
                lib: lib.into(),
                qbuf,
                qbuf_display: format_bytes(qbuf),
                omem,
                omem_display: format_bytes(omem),
                tot_mem,
                tot_mem_display: format_bytes(tot_mem),
                node: node.clone(),
                is_own,
            })
        })
        .collect()
}

/// Aggregated connection summary row for `By IP` or `By User` mode.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ClientGroupRow {
    pub(super) label: SharedString,
    pub(super) filter_token: SharedString,
    pub(super) count: usize,
    pub(super) share_pct: f64,
    pub(super) total_mem: u64,
    pub(super) max_omem: u64,
    pub(super) max_idle: u64,
}

impl ClientGroupRow {
    pub(super) fn cells(&self) -> Vec<SharedString> {
        let share_bp = (self.share_pct * 100.0).round() as u64;
        vec![
            self.label.clone(),
            self.count.to_string().into(),
            format!("{:.1}%", self.share_pct).into(),
            format_bytes(self.total_mem),
            format_bytes(self.max_omem),
            format_duration_units(Duration::from_secs(self.max_idle)).into(),
            SharedString::default(),
            share_bp.to_string().into(),
            self.total_mem.to_string().into(),
            self.max_omem.to_string().into(),
            self.max_idle.to_string().into(),
            self.filter_token.clone(),
        ]
    }
}

/// Aggregates `rows` by source IP (port stripped) or ACL user, ranked by
/// connection count descending, then total memory descending.
pub(super) fn aggregate_clients(rows: &[ClientRow], mode: ClientViewMode) -> Vec<ClientGroupRow> {
    if rows.is_empty() || mode == ClientViewMode::All {
        return Vec::new();
    }
    struct Acc {
        filter_token: String,
        count: usize,
        total_mem: u64,
        max_omem: u64,
        max_idle: u64,
    }
    let mut map: BTreeMap<String, Acc> = BTreeMap::new();
    let total_rows = rows.len() as f64;
    for row in rows {
        let (label, token) = match mode {
            ClientViewMode::All => unreachable!(),
            ClientViewMode::ByIp => {
                let ip = strip_client_port(row.addr.as_ref());
                let token = if ip == "—" { "" } else { ip };
                (ip.to_string(), token.to_string())
            }
            ClientViewMode::ByUser => {
                let user = row.user.trim();
                if user.is_empty() {
                    ("—".to_string(), String::new())
                } else {
                    (user.to_string(), user.to_string())
                }
            }
        };
        let entry = map.entry(label).or_insert_with(|| Acc {
            filter_token: token,
            count: 0,
            total_mem: 0,
            max_omem: 0,
            max_idle: 0,
        });
        entry.count += 1;
        // Pre-7.0 servers do not report `tot-mem`; fall back to qbuf + omem.
        let mem = row.tot_mem.max(row.qbuf.saturating_add(row.omem));
        entry.total_mem = entry.total_mem.saturating_add(mem);
        entry.max_omem = entry.max_omem.max(row.omem);
        entry.max_idle = entry.max_idle.max(row.idle);
    }

    let mut out: Vec<ClientGroupRow> = map
        .into_iter()
        .map(|(label, acc)| ClientGroupRow {
            label: label.into(),
            filter_token: acc.filter_token.into(),
            count: acc.count,
            share_pct: (acc.count as f64 / total_rows) * 100.0,
            total_mem: acc.total_mem,
            max_omem: acc.max_omem,
            max_idle: acc.max_idle,
        })
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| b.total_mem.cmp(&a.total_mem)));
    out
}

/// Callback invoked when drilling down from an aggregated row (`By IP` / `By User`) back to `All`.
pub(super) type DrillDownCallback = Rc<dyn Fn(SharedString, &mut Window, &mut App)>;

/// Display and threshold inputs for a buffered/total memory anomaly table cell.
pub(super) struct MemoryAlertCell {
    pub(super) id_prefix: &'static str,
    pub(super) display: SharedString,
    pub(super) bytes: u64,
    pub(super) warn_threshold: u64,
    pub(super) danger_threshold: u64,
    pub(super) tooltip: SharedString,
}

/// Renders a warning/danger icon + colored mono value + tooltip when `bytes`
/// crosses `warn_threshold`; returns `None` for healthy cells so they use the
/// table's fast default text path.
pub(super) fn render_memory_alert_cell(row_ix: usize, cell: MemoryAlertCell, cx: &App) -> Option<AnyElement> {
    if cell.bytes < cell.warn_threshold {
        return None;
    }
    let color = if cell.bytes >= cell.danger_threshold {
        cx.theme().danger
    } else {
        cx.theme().warning
    };
    let tooltip = cell.tooltip;
    Some(
        h_flex()
            .id((cell.id_prefix, row_ix))
            .size_full()
            .gap_1()
            .items_center()
            .paddings(Edges {
                top: px(2.),
                bottom: px(2.),
                left: px(10.),
                right: px(10.),
            })
            .child(Icon::new(IconName::TriangleAlert).text_color(color))
            .child(Label::new(cell.display).text_color(color))
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .into_any_element(),
    )
}
