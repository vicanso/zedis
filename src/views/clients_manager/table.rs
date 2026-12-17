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

//! Raw client table definition, filter predicate, cell styling/anomaly
//! rendering, and kill-confirmation dialog.

use super::model::*;
use super::*;
use gpui::{ClickEvent, Edges};
use zedis_ui::{CellRenderer, CellStyle, CellStyleProvider, RowPredicate, TextColumn, ZedisDialog, ZedisTextTable};

/// One entry of the client-type filter. `flag` is the letter `CLIENT LIST`
/// reports in its `flags=` field, so filtering is a plain `contains`:
/// `N` normal · `S` replica · `M` master · `O` monitor · `P` pub/sub ·
/// `b` blocked. `None` is the unfiltered default.
#[derive(Clone, Debug)]
pub(super) struct FlagOption {
    pub(super) label: SharedString,
    pub(super) flag: Option<char>,
}

impl SelectItem for FlagOption {
    type Value = Option<char>;
    fn title(&self) -> SharedString {
        self.label.clone()
    }
    fn value(&self) -> &Self::Value {
        &self.flag
    }
}

/// The filter's entries, in menu order. `i18n` labels are resolved by the caller.
pub(super) const FLAG_FILTERS: [(&str, Option<char>); 7] = [
    ("flag_all", None),
    ("flag_normal", Some('N')),
    ("flag_replica", Some('S')),
    ("flag_master", Some('M')),
    ("flag_monitor", Some('O')),
    ("flag_pubsub", Some('P')),
    ("flag_blocked", Some('b')),
];

/// The action column holds exactly one xsmall icon button (kill), centered — so
/// it is sized once and never flexes. 80px also lets the "Action" header sit
/// unclipped, provided the column drops the 10px side paddings the text columns
/// use (the button is centered, so it needs none).
const ACTION_COLUMN_WIDTH: f32 = 80.0;

/// A row the batch kill reaches — not a replica link, listed from a known
/// node — as its client id and that node.
pub(super) fn killable_target<'a>(
    cells: &'a [SharedString],
    nodes: &'a HashMap<String, RedisServer>,
) -> Option<(&'a SharedString, &'a RedisServer)> {
    if cells.get(FLAGS_COLUMN).is_some_and(|flags| is_replica_link(flags)) {
        return None;
    }
    Some((cells.get(ID_COLUMN)?, nodes.get(cells.get(CELL_NODE)?.as_ref())?))
}

/// A replica link (`S`) or the master's link on a replica (`M`): never a
/// kill target.
pub(super) fn is_replica_link(flags: &str) -> bool {
    flags.contains('S') || flags.contains('M')
}

/// What the per-row kill button needs beyond the row: whether kills are
/// allowed at all, the server (for the PROD-escalated wording), the
/// callback, and the nodes the rows were listed from, by [`node_key`] (the
/// row's [`CELL_NODE`]). Shared between the view, which refreshes it with
/// every `CLIENT LIST`, and the table's cell renderer.
#[derive(Default)]
pub(super) struct KillContext {
    pub(super) readonly: bool,
    pub(super) server_id: String,
    pub(super) callback: Option<KillCallback>,
    pub(super) nodes: HashMap<String, RedisServer>,
}

/// The question before a kill. A disconnected client is not given back its
/// connection, so this is the destructive shape: Kill is the danger button
/// and Return answers Cancel.
pub(super) fn confirm_kill(
    title: impl Into<SharedString>,
    prompt: impl Into<SharedString>,
    on_ok: impl Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    ZedisDialog::new_alert(title, prompt)
        .danger()
        .ok_text(i18n_clients_manager(cx, "kill_filter_ok"))
        .cancel_text(i18n_common(cx, "cancel"))
        .ok_shortcut(humanize_keystroke("secondary-enter"))
        .on_ok(on_ok)
        .open(window, cx);
}

/// The client grid: thirteen text columns (including `qbuf`, `omem`, and
/// `tot-mem`) plus, when the user may kill clients, an action column with
/// the per-row button.
pub(super) fn build_table(
    readonly: bool,
    kill: Rc<RefCell<KillContext>>,
    window: &mut Window,
    cx: &mut gpui::App,
) -> ZedisTextTable {
    let content_width = content_area_width(window, cx);
    let id_width = 150.;
    let name_width = 180.;
    let addr_width = 240.;
    let user_width = 150.;
    let age_width = 110.;
    let idle_width = 110.;
    let db_width = 90.;
    let flags_width = 80.;
    let lib_width = 120.;
    let qbuf_width = 96.;
    let omem_width = 104.;
    let tot_mem_width = 104.;
    let can_kill = Capability::KillClient.allowed(readonly);
    let action_width = if can_kill { ACTION_COLUMN_WIDTH } else { 0. };
    let cmd_width = 160.;
    let widths = [
        id_width,
        addr_width,
        name_width,
        user_width,
        age_width,
        idle_width,
        db_width,
        flags_width,
        cmd_width,
        lib_width,
        qbuf_width,
        omem_width,
        tot_mem_width,
    ];
    let mut columns: Vec<TextColumn> = CLIENT_COLUMNS
        .iter()
        .zip(widths)
        .map(|(&key, width)| {
            let column = TextColumn::new(key, i18n_clients_manager(cx, key), width);
            match key {
                COLUMN_ID => column.sortable().numeric(),
                COLUMN_AGE => column.sort_by_cell(CELL_AGE),
                COLUMN_IDLE => column.sort_by_cell(CELL_IDLE),
                COLUMN_QBUF => column.sort_by_cell(CELL_QBUF),
                COLUMN_OMEM => column.sort_by_cell(CELL_OMEM),
                COLUMN_TOT_MEM => column.sort_by_cell(CELL_TOT_MEM),
                COLUMN_CMD => column.sortable().fills(),
                COLUMN_ADDR | COLUMN_USER | COLUMN_DB | COLUMN_FLAGS | COLUMN_LIB => column.sortable(),
                _ => column,
            }
        })
        .collect();
    if can_kill {
        columns.push(TextColumn::new(COLUMN_ACTION, i18n_clients_manager(cx, COLUMN_ACTION), action_width).unpadded());
    }

    let this_app_label = i18n_common(cx, "this_app");
    let style: CellStyleProvider = Rc::new(move |col_ix, cells, _cx| {
        if col_ix == NAME_COLUMN && cells.get(CELL_IS_OWN).is_some_and(|flag| flag.as_ref() == "1") {
            return CellStyle {
                badge: Some(this_app_label.clone()),
                ..Default::default()
            };
        }
        if col_ix != FLAGS_COLUMN {
            return CellStyle::default();
        }
        let flags = cells.get(FLAGS_COLUMN).map(|f| f.as_ref()).unwrap_or("");
        let icon = if flags.contains('S') {
            Some(Icon::new(IconName::HardDrive))
        } else if flags.contains('N') {
            Some(Icon::new(IconName::Laptop))
        } else {
            None
        };
        CellStyle {
            icon_only: icon.is_some(),
            icon,
            ..Default::default()
        }
    });

    let render: CellRenderer = Rc::new(move |row_ix, col_ix, cells, _window, cx| {
        let cell = |ix: usize| cells.get(ix).cloned().unwrap_or_default();
        let raw_bytes = |ix: usize| cells.get(ix).and_then(|c| c.parse::<u64>().ok()).unwrap_or(0);

        if col_ix == CMD_COLUMN && cell(CMD_COLUMN).as_ref() == REDIS_NO_COMMAND {
            let tooltip = i18n_clients_manager(cx, "cmd_none_tooltip");
            return Some(
                h_flex()
                    .id(("cmd-none", row_ix))
                    .size_full()
                    .paddings(Edges {
                        top: px(2.),
                        bottom: px(2.),
                        left: px(10.),
                        right: px(10.),
                    })
                    .child(Label::new("—").text_color(cx.theme().muted_foreground))
                    .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                    .into_any_element(),
            );
        }
        if col_ix == QBUF_COLUMN {
            return render_memory_alert_cell(
                row_ix,
                MemoryAlertCell {
                    id_prefix: "client-qbuf-alert",
                    display: cell(QBUF_COLUMN),
                    bytes: raw_bytes(CELL_QBUF),
                    warn_threshold: WARN_BUFFER_BYTES,
                    danger_threshold: DANGER_BUFFER_BYTES,
                    tooltip: i18n_clients_manager(cx, "qbuf_warn_tooltip"),
                },
                cx,
            );
        }
        if col_ix == OMEM_COLUMN {
            return render_memory_alert_cell(
                row_ix,
                MemoryAlertCell {
                    id_prefix: "client-omem-alert",
                    display: cell(OMEM_COLUMN),
                    bytes: raw_bytes(CELL_OMEM),
                    warn_threshold: WARN_BUFFER_BYTES,
                    danger_threshold: DANGER_BUFFER_BYTES,
                    tooltip: i18n_clients_manager(cx, "omem_warn_tooltip"),
                },
                cx,
            );
        }
        if col_ix == TOT_MEM_COLUMN {
            return render_memory_alert_cell(
                row_ix,
                MemoryAlertCell {
                    id_prefix: "client-totmem-alert",
                    display: cell(TOT_MEM_COLUMN),
                    bytes: raw_bytes(CELL_TOT_MEM),
                    warn_threshold: WARN_TOT_MEM_BYTES,
                    danger_threshold: DANGER_TOT_MEM_BYTES,
                    tooltip: i18n_clients_manager(cx, "tot_mem_warn_tooltip"),
                },
                cx,
            );
        }
        if col_ix != ACTION_COLUMN {
            return None;
        }
        if is_replica_link(cell(FLAGS_COLUMN).as_ref()) {
            return Some(div().into_any_element());
        }
        let client_id = cell(ID_COLUMN);
        let client_addr = cell(ADDR_COLUMN);
        let (kill_callback, client_node, server_id) = {
            let ctx = kill.borrow();
            (
                ctx.callback.clone(),
                ctx.nodes.get(cell(CELL_NODE).as_ref()).cloned(),
                ctx.server_id.clone(),
            )
        };
        let client_node = client_node?;
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let title = i18n_clients_manager(cx, "kill_confirm_title");
        let prompt = t!(
            "clients_manager.kill_confirm_prompt",
            addr = client_addr.as_ref(),
            id = client_id.as_ref(),
            locale = locale
        )
        .to_string();
        let prompt = escalate_dangerous_body(cx, &server_id, prompt);
        Some(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Button::new(("kill-client", row_ix))
                        .icon(Icon::new(IconName::FileXCorner))
                        .xsmall()
                        .tooltip(i18n_clients_manager(cx, "kill_tooltip"))
                        .on_click(move |_, window, cx: &mut gpui::App| {
                            let kill_callback = kill_callback.clone();
                            let client_id = client_id.clone();
                            let client_addr = client_addr.clone();
                            let client_node = client_node.clone();
                            confirm_kill(
                                title.clone(),
                                prompt.clone(),
                                move |_, window, cx| {
                                    if let Some(ref cb) = kill_callback {
                                        cb(client_id.clone(), client_addr.clone(), client_node.clone());
                                    }
                                    window.close_dialog(cx);
                                    true
                                },
                                window,
                                cx,
                            );
                        }),
                )
                .into_any_element(),
        )
    });

    ZedisTextTable::new(columns, i18n_common(cx, "copied_to_clipboard"))
        .copy_tooltip(i18n_common(cx, "copy_cell_tooltip"))
        .filter_columns(&[
            COLUMN_ADDR,
            COLUMN_NAME,
            COLUMN_USER,
            COLUMN_ID,
            COLUMN_DB,
            COLUMN_FLAGS,
            COLUMN_CMD,
            COLUMN_LIB,
        ])
        .cell_style(style)
        .cell_render(render)
        .fitted_to(content_width)
}

/// The structured part of the filter — `min_idle` / `min_age` in seconds,
/// the client-type flag letter (see [`FLAG_FILTERS`]), and whether Zedis's own
/// connections are included; `None` when unfiltered.
pub(super) fn row_predicate(
    min_idle: Option<u64>,
    min_age: Option<u64>,
    flag: Option<char>,
    show_own: bool,
) -> Option<RowPredicate> {
    if min_idle.is_none() && min_age.is_none() && flag.is_none() && show_own {
        return None;
    }
    Some(Rc::new(move |cells: &[SharedString]| {
        if !show_own && cells.get(CELL_IS_OWN).is_some_and(|v| v.as_ref() == "1") {
            return false;
        }
        let secs = |ix: usize| cells.get(ix).and_then(|c| c.parse::<u64>().ok()).unwrap_or(0);
        if let Some(n) = min_idle
            && secs(CELL_IDLE) < n
        {
            return false;
        }
        if let Some(n) = min_age
            && secs(CELL_AGE) < n
        {
            return false;
        }
        if let Some(flag) = flag
            && !cells.get(FLAGS_COLUMN).is_some_and(|f| f.contains(flag))
        {
            return false;
        }
        true
    }))
}
