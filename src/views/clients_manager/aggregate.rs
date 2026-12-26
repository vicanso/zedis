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

//! Virtualized `By IP` and `By User` aggregation table for `ZedisClientsManager`.

use super::model::*;
use super::*;
use gpui::Edges;
use gpui_kit::component::progress::Progress;
use zedis_ui::{CellRenderer, TextColumn, ZedisTextTable};

const AGG_SHARE_COL: usize = 2;
const AGG_MAX_OMEM_COL: usize = 4;
const AGG_ACTION_COL: usize = 6;

const AGG_CELL_SHARE: usize = 7;
const AGG_CELL_TOTAL_MEM: usize = 8;
const AGG_CELL_MAX_OMEM: usize = 9;
const AGG_CELL_MAX_IDLE: usize = 10;
const AGG_CELL_FILTER_TOKEN: usize = 11;

pub(super) fn build_agg_table(
    mode: ClientViewMode,
    on_drill_down: DrillDownCallback,
    window: &mut Window,
    cx: &App,
) -> ZedisTextTable {
    let content_width = content_area_width(window, cx);
    let group_title_key = match mode {
        ClientViewMode::ByUser => "agg_user",
        ClientViewMode::All | ClientViewMode::ByIp => "agg_ip",
    };
    let columns = vec![
        TextColumn::new("group", i18n_clients_manager(cx, group_title_key), 220.)
            .sortable()
            .fills(),
        TextColumn::new("connections", i18n_clients_manager(cx, "agg_connections"), 110.)
            .sortable()
            .numeric(),
        TextColumn::new("share", i18n_clients_manager(cx, "agg_share"), 180.).sort_by_cell(AGG_CELL_SHARE),
        TextColumn::new("total_mem", i18n_clients_manager(cx, "agg_total_mem"), 120.).sort_by_cell(AGG_CELL_TOTAL_MEM),
        TextColumn::new("max_omem", i18n_clients_manager(cx, "agg_max_omem"), 140.).sort_by_cell(AGG_CELL_MAX_OMEM),
        TextColumn::new("max_idle", i18n_clients_manager(cx, "agg_max_idle"), 110.).sort_by_cell(AGG_CELL_MAX_IDLE),
        TextColumn::new("action", i18n_clients_manager(cx, COLUMN_ACTION), 96.).unpadded(),
    ];

    let render: CellRenderer = Rc::new(move |row_ix, col_ix, cells, _window, cx| {
        let cell = |ix: usize| cells.get(ix).cloned().unwrap_or_default();
        let raw_u64 = |ix: usize| cells.get(ix).and_then(|c| c.parse::<u64>().ok()).unwrap_or(0);
        match col_ix {
            AGG_SHARE_COL => {
                let pct = raw_u64(AGG_CELL_SHARE) as f32 / 100.0;
                let pct_text = cell(AGG_SHARE_COL);
                Some(
                    h_flex()
                        .id(("client-agg-share-cell", row_ix))
                        .size_full()
                        .gap_2()
                        .items_center()
                        .paddings(Edges {
                            top: px(2.),
                            bottom: px(2.),
                            left: px(10.),
                            right: px(10.),
                        })
                        .child(div().w(rems(3.5)).child(Label::new(pct_text).text_xs()))
                        .child(
                            div()
                                .flex_1()
                                .child(Progress::new(("client-agg-share", row_ix)).value(pct)),
                        )
                        .into_any_element(),
                )
            }
            AGG_MAX_OMEM_COL => render_memory_alert_cell(
                row_ix,
                MemoryAlertCell {
                    id_prefix: "client-agg-omem-alert",
                    display: cell(AGG_MAX_OMEM_COL),
                    bytes: raw_u64(AGG_CELL_MAX_OMEM),
                    warn_threshold: WARN_BUFFER_BYTES,
                    danger_threshold: DANGER_BUFFER_BYTES,
                    tooltip: i18n_clients_manager(cx, "omem_warn_tooltip"),
                },
                cx,
            ),
            AGG_ACTION_COL => {
                let token = cell(AGG_CELL_FILTER_TOKEN);
                let drill_down = on_drill_down.clone();
                let label = i18n_clients_manager(cx, "agg_filter_rows");
                Some(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Button::new(("client-agg-view", row_ix))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Search)
                                .label(label)
                                .on_click(move |_, window, cx| {
                                    drill_down(token.clone(), window, cx);
                                }),
                        )
                        .into_any_element(),
                )
            }
            _ => None,
        }
    });

    ZedisTextTable::new(columns, i18n_common(cx, "copied_to_clipboard"))
        .copy_tooltip(i18n_common(cx, "copy_cell_tooltip"))
        .filter_columns(&["group"])
        .cell_render(render)
        .fitted_to(content_width)
}
